//! One portable index row per eligible message. Body text stays with the turn.
use super::transcript_query::{message_locators, search_message_manifest_key, term_digest};
use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    utf8_preview_prefix, TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleState,
    TranscriptLocator, TranscriptRedactionState, TranscriptSearchNormalizerV1,
    TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::memory::{TranscriptUtcRange, MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};

pub(crate) const NAMESPACE: &str = "conversation_message_index";
pub(crate) const STAGE: &str = "conversation_transcript_query_repair_required";

/// Normalizes a zero-budget ESP profile to the minimum portable `StorePlatform`
/// message-index budget (`DeviceLinuxCompact`) so host-side `StorePlatform`
/// snapshots remain self-consistent across profiles.
#[cfg(not(feature = "target-esp"))]
pub(crate) fn portable_message_index_budget(
    budget: &TranscriptGovernanceBudget,
) -> TranscriptGovernanceBudget {
    if budget.transcript_index_max_bytes == 0 || budget.transcript_index_max_terms == 0 {
        TranscriptGovernanceBudget::for_profile(
            bm_core::feature_gate::ProfileId::LinuxDeviceEmbeddedSdk,
        )
    } else {
        *budget
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageIndexRow {
    pub locator: TranscriptLocator,
    pub message_sequence: u64,
    pub lifecycle: TranscriptLifecycleState,
    pub redaction: TranscriptRedactionState,
    pub terms: Vec<String>,
    #[serde(default)]
    pub indexed_truncated: bool,
}

impl MessageIndexRow {
    pub(crate) fn for_turn(record: &TranscriptTurnRecord) -> Result<Vec<Self>> {
        message_locators(record)
            .into_iter()
            .map(|(locator, content, message_sequence)| {
                let (mut terms, indexed_truncated) = if record.is_searchable_for_presentation() {
                    let (raw_terms, trunc) = TranscriptSearchNormalizerV1::index_terms_bounded(
                        content,
                        MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING,
                    )?;
                    (
                        raw_terms
                            .into_iter()
                            .map(|term| term_digest(&term))
                            .collect(),
                        trunc,
                    )
                } else {
                    (Vec::new(), false)
                };
                terms.sort_unstable();
                terms.dedup();
                Ok(Self {
                    locator,
                    message_sequence,
                    lifecycle: record.lifecycle_state,
                    redaction: record.redaction_state,
                    terms,
                    indexed_truncated,
                })
            })
            .collect()
    }

    /// Builds profile-bounded v32 message index rows from a turn header and its items,
    /// reading up to `profile.transcript_index_max_bytes` from `BlobBacked` message bodies
    /// when a blob reader is provided. Never indexes `ToolCall`, `ToolResult`, `SystemEvent`,
    /// `WorkMilestone`, `synthetic`, `external_content`, or restricted authority items.
    pub(crate) fn for_turn_header_and_items_with_blobs<F>(
        header: &TranscriptTurnHeader,
        items: &[TranscriptItemRecord],
        budget: &TranscriptGovernanceBudget,
        mut read_blob: F,
    ) -> Result<Vec<Self>>
    where
        F: FnMut(&str) -> Result<Option<Vec<u8>>>,
    {
        if budget.transcript_index_max_bytes == 0 || budget.transcript_index_max_terms == 0 {
            return Ok(Vec::new());
        }
        // Assign message_sequence in exact canonical turn order (all non-synthetic UserMessages
        // followed by all non-synthetic non-empty AssistantMessages, 1-based) so v32 message index
        // rows match `MessageIndexRow::for_turn` and `message_query` hydration invariants.
        let mut ordered_items: Vec<&TranscriptItemRecord> = Vec::new();
        for item in items {
            if !item.synthetic && matches!(item.payload, TranscriptItemPayload::UserMessage(_)) {
                ordered_items.push(item);
            }
        }
        for item in items {
            if !item.synthetic {
                if let TranscriptItemPayload::AssistantMessage(body) = &item.payload {
                    if item.redaction_state == TranscriptRedactionState::RawAvailable
                        && body.text.preview_str().trim().is_empty()
                    {
                        continue;
                    }
                    ordered_items.push(item);
                }
            }
        }
        let mut rows = Vec::new();
        let searchable_turn = header.is_searchable_for_presentation();
        for (idx, item) in ordered_items.into_iter().enumerate() {
            let message_sequence = u64::try_from(idx).unwrap_or(u64::MAX).saturating_add(1);
            if item.external_content
                || matches!(
                    item.authority,
                    bm_core::memory::MemoryEvidenceAuthority::PrivateGardenInternal
                        | bm_core::memory::MemoryEvidenceAuthority::SoulGovernance
                        | bm_core::memory::MemoryEvidenceAuthority::OperatorDiagnostic
                        | bm_core::memory::MemoryEvidenceAuthority::ExternalContent
                )
            {
                continue;
            }
            let text_ref = match &item.payload {
                TranscriptItemPayload::UserMessage(body) => &body.text,
                TranscriptItemPayload::AssistantMessage(body) => &body.text,
                TranscriptItemPayload::ToolCall(_)
                | TranscriptItemPayload::ToolResult(_)
                | TranscriptItemPayload::SystemEvent(_)
                | TranscriptItemPayload::WorkMilestone(_) => continue,
            };
            let effective_lifecycle =
                if item.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                    TranscriptLifecycleState::RawDeleted
                } else if matches!(
                    header.lifecycle_state,
                    TranscriptLifecycleState::Superseded
                        | TranscriptLifecycleState::Masked
                        | TranscriptLifecycleState::RawDeleted
                ) {
                    header.lifecycle_state
                } else {
                    item.lifecycle_state
                };
            let searchable_item = searchable_turn
                && item.redaction_state == TranscriptRedactionState::RawAvailable
                && matches!(
                    effective_lifecycle,
                    TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                );
            let (mut terms, indexed_truncated) = if searchable_item {
                let (full_text, source_len): (std::borrow::Cow<'_, str>, usize) = match text_ref {
                    bm_core::memory::TextBodyRef::Inline { text } => {
                        (std::borrow::Cow::Borrowed(text.as_str()), text.len())
                    }
                    bm_core::memory::TextBodyRef::BlobBacked {
                        preview,
                        blob_key,
                        byte_len,
                        ..
                    } => {
                        if let Some(bytes) = read_blob(blob_key)? {
                            let s = String::from_utf8_lossy(&bytes).into_owned();
                            let len = usize::try_from(*byte_len).unwrap_or(s.len()).max(s.len());
                            (std::borrow::Cow::Owned(s), len)
                        } else {
                            let len = usize::try_from(*byte_len)
                                .unwrap_or(preview.len())
                                .max(preview.len());
                            (std::borrow::Cow::Borrowed(preview.as_str()), len)
                        }
                    }
                };
                if full_text.trim().is_empty() {
                    (Vec::new(), false)
                } else {
                    let bytes_truncated = source_len > budget.transcript_index_max_bytes;
                    let bounded =
                        utf8_preview_prefix(full_text.as_ref(), budget.transcript_index_max_bytes);
                    let (raw_terms, terms_truncated) =
                        TranscriptSearchNormalizerV1::index_terms_bounded(
                            &bounded,
                            budget.transcript_index_max_terms,
                        )?;
                    (
                        raw_terms
                            .into_iter()
                            .map(|term| term_digest(&term))
                            .collect(),
                        bytes_truncated || terms_truncated,
                    )
                }
            } else {
                (Vec::new(), false)
            };
            terms.sort_unstable();
            terms.dedup();
            let locator = TranscriptLocator {
                key: item.key.clone(),
                mounted_subject_id: item.mounted_subject_id.clone(),
                turn_id: item.turn_id.clone(),
                message_id: Some(item.item_id.clone()),
                turn_sequence: item.turn_seq,
                observed_at: item.observed_at,
            };
            rows.push(Self {
                locator,
                message_sequence,
                lifecycle: effective_lifecycle,
                redaction: item.redaction_state,
                terms,
                indexed_truncated,
            });
        }
        Ok(rows)
    }

    pub(crate) fn for_turn_header_and_items(
        header: &TranscriptTurnHeader,
        items: &[TranscriptItemRecord],
        budget: &TranscriptGovernanceBudget,
    ) -> Result<Vec<Self>> {
        Self::for_turn_header_and_items_with_blobs(header, items, budget, |_| Ok(None))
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
            || self.terms.len() > MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING
            || (!self.visible(true) && !self.terms.is_empty())
            || self.terms.windows(2).any(|terms| terms[0] >= terms[1])
            || self.terms.iter().any(|term| {
                term.len() != 32
                    || !term
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            return Err(Error::config(STAGE, "invalid transcript message index row"));
        }
        Ok(())
    }

    /// Compares a stored `MessageIndexRow` against an expected row computed from the
    /// authoritative settled turn header and items. Normal (non-truncated) rows must match
    /// bit-for-bit; cross-profile truncated long-text rows enforce exact locator, sequence,
    /// lifecycle, redaction, and schema validity invariants.
    pub(crate) fn verify_against_expected(&self, expected: &Self) -> Result<()> {
        self.validate(&self.key())?;
        if self.locator != expected.locator
            || self.message_sequence != expected.message_sequence
            || self.lifecycle != expected.lifecycle
            || self.redaction != expected.redaction
        {
            return Err(Error::config(
                STAGE,
                "message index row differs from canonical turn",
            ));
        }
        if !self.visible(true) {
            if !self.terms.is_empty() || self.indexed_truncated {
                return Err(Error::config(
                    STAGE,
                    "non-visible message index row retains searchable terms",
                ));
            }
            return Ok(());
        }
        if !self.indexed_truncated && !expected.indexed_truncated && self != expected {
            return Err(Error::config(
                STAGE,
                "message index row terms differ from canonical turn",
            ));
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
