//! One portable index row per eligible message. Body text stays with the turn.
use super::transcript_query::{message_locators, search_message_manifest_key, term_digest};
use bm_core::memory::{
    TranscriptLifecycleState, TranscriptLocator, TranscriptRedactionState,
    TranscriptSearchNormalizerV1, TranscriptTurnRecord,
};
use bm_core::memory::{TranscriptUtcRange, MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};

pub(crate) const NAMESPACE: &str = "conversation_message_index";
pub(crate) const STAGE: &str = "conversation_transcript_query_repair_required";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageIndexRow {
    pub locator: TranscriptLocator,
    pub message_sequence: u64,
    pub lifecycle: TranscriptLifecycleState,
    pub redaction: TranscriptRedactionState,
    pub terms: Vec<String>,
}

impl MessageIndexRow {
    pub(crate) fn for_turn(record: &TranscriptTurnRecord) -> Result<Vec<Self>> {
        message_locators(record)
            .into_iter()
            .map(|(locator, content, message_sequence)| {
                let mut terms = if record.is_searchable_for_presentation() {
                    TranscriptSearchNormalizerV1::index_terms(
                        content,
                        MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE,
                    )?
                    .into_iter()
                    .map(|term| term_digest(&term))
                    .collect()
                } else {
                    Vec::new()
                };
                terms.sort_unstable();
                terms.dedup();
                Ok(Self {
                    locator,
                    message_sequence,
                    lifecycle: record.lifecycle_state,
                    redaction: record.redaction_state,
                    terms,
                })
            })
            .collect()
    }

    pub(crate) fn key(&self) -> String {
        search_message_manifest_key(&self.locator)
    }

    pub(crate) fn visible(&self, archived: bool) -> bool {
        self.redaction == TranscriptRedactionState::RawAvailable
            && (self.lifecycle == TranscriptLifecycleState::Active
                || (archived && self.lifecycle == TranscriptLifecycleState::Archived))
    }

    pub(crate) fn validate(&self, key: &str) -> Result<()> {
        self.locator.validate()?;
        if self.locator.message_id.is_none()
            || self.message_sequence == 0
            || self.key() != key
            || self.terms.len() > MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE
            || (!self.visible(true) && !self.terms.is_empty())
            || self.terms.windows(2).any(|terms| terms[0] >= terms[1])
            || self.terms.iter().any(|term| {
                term.len() != 71
                    || !term.strip_prefix("sha256:").is_some_and(|s| {
                        s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    })
            })
        {
            return Err(Error::config(STAGE, "invalid transcript message index row"));
        }
        Ok(())
    }
}

/// A query keeps the locator and score, never an array of all terms for each
/// result in a batch. Time scans seek by (observed_at, document_key) in SQLite.
pub struct MessageIndexCandidate {
    pub locator: TranscriptLocator,
    pub message_sequence: u64,
    pub lifecycle: TranscriptLifecycleState,
    pub redaction: TranscriptRedactionState,
    pub score: u32,
}

pub struct MessageIndexPosition {
    pub key: String,
    pub observed_at: u64,
}

/// Bound predicates for one ordered scan. A missing term list selects activity
/// rows, including eligible messages with no searchable terms.
pub struct MessageSelection<'a> {
    pub space: &'a str,
    pub subject: &'a str,
    pub channel: Option<&'a str>,
    pub conversation: Option<&'a str>,
    pub range: Option<TranscriptUtcRange>,
    pub include_archived: bool,
    pub terms: &'a [String],
}

impl MessageSelection<'_> {
    /// B-tree backends without a native time index use the same stable cursor
    /// as SQLite, keeping at most one page of compact candidates in memory.
    pub(crate) fn portable_window(
        &self,
        after: Option<&MessageIndexPosition>,
        limit: usize,
        rows: impl Iterator<Item = Result<(String, MessageIndexRow)>>,
    ) -> Result<Vec<(String, MessageIndexCandidate)>> {
        let mut page: Vec<(String, MessageIndexCandidate)> = Vec::new();
        if limit == 0 {
            return Ok(page);
        }
        let by_time = self.terms.is_empty();
        for item in rows {
            let (key, row) = item?;
            let Some(candidate) = self.candidate(&key, row)? else {
                continue;
            };
            if by_time {
                let position = (candidate.locator.observed_at, key.as_str());
                if after.is_some_and(|a| position <= (a.observed_at, a.key.as_str())) {
                    continue;
                }
                let slot = page.partition_point(|(key, row)| {
                    (row.locator.observed_at, key.as_str()) < position
                });
                if slot < limit {
                    if page.len() == limit {
                        page.pop();
                    }
                    page.insert(slot, (key, candidate));
                }
            } else {
                page.push((key, candidate));
                if page.len() == limit {
                    break;
                }
            }
        }
        Ok(page)
    }
    pub(crate) fn first_key<'a>(&self, after: Option<&'a MessageIndexPosition>) -> &'a str {
        if self.terms.is_empty() {
            ""
        } else {
            after.map_or("", |position| position.key.as_str())
        }
    }

    pub(crate) fn candidate(
        &self,
        address: &str,
        row: MessageIndexRow,
    ) -> Result<Option<MessageIndexCandidate>> {
        if !self.matches(&row) {
            return Ok(None);
        }
        row.validate(address)?;
        let score = self
            .terms
            .iter()
            .filter(|term| row.terms.binary_search(term).is_ok())
            .count() as u32;
        Ok(Some(MessageIndexCandidate {
            locator: row.locator,
            message_sequence: row.message_sequence,
            lifecycle: row.lifecycle,
            redaction: row.redaction,
            score,
        }))
    }

    pub(crate) fn matches(&self, row: &MessageIndexRow) -> bool {
        let key = &row.locator.key;
        self.space == key.memory_space_id
            && self.subject == row.locator.mounted_subject_id
            && self.channel.is_none_or(|c| c == key.channel_id)
            && self.conversation.is_none_or(|c| c == key.conversation_id)
            && self
                .range
                .is_none_or(|r| r.contains(row.locator.observed_at))
            && row.visible(self.include_archived)
            && (self.terms.is_empty()
                || self
                    .terms
                    .iter()
                    .any(|t| row.terms.binary_search(t).is_ok()))
    }
}
