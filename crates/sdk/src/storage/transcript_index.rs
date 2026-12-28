//! Pure storage-layer indexed transcript query primitives shared across all backends.
//!
//! Zero reverse dependencies on `crate::runtime`, `crate::learning`, or `crate::ops`.

use bm_core::memory::{
    ConversationCatalogHead, ConversationKey, TranscriptLifecycleState, TranscriptLocator,
    TranscriptRedactionState, TranscriptReplayView, TranscriptUtcRange,
    MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING,
};
use bm_core::{Error, Result};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::storage::schema::{
    MESSAGE_INDEX_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_CATALOG_STATE_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};

pub(crate) const TRANSCRIPT_QUERY_REPAIR_STAGE: &str =
    "conversation_transcript_query_repair_required";

/// Parameters for an indexed conversation catalog window query.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogWindowQuery<'a> {
    pub space: &'a str,
    pub subject: &'a str,
    pub channel: Option<&'a str>,
    pub conversation: Option<&'a str>,
    pub view: TranscriptReplayView,
    pub include_archived: bool,
    pub after: Option<(u64, &'a str, &'a str)>,
    pub limit: usize,
}

/// Parameters for an indexed transcript message window query (time scan or term scan).
#[derive(Clone, Copy, Debug)]
pub(crate) struct MessageIndexWindowQuery<'a> {
    pub space: &'a str,
    pub subject: &'a str,
    pub channel: Option<&'a str>,
    pub conversation: Option<&'a str>,
    pub range: Option<TranscriptUtcRange>,
    pub include_archived: bool,
    pub terms: &'a [String],
    pub after_observed_at: Option<u64>,
    pub after_key: Option<&'a str>,
    pub limit: usize,
}

/// Compact message hit returned by [`crate::storage::backend::StorageSnapshot::query_message_index_window`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MessageIndexWindowHit {
    pub key: String,
    pub locator: TranscriptLocator,
    pub message_sequence: u64,
    pub lifecycle: TranscriptLifecycleState,
    pub redaction: TranscriptRedactionState,
    pub score: u32,
}

pub(crate) fn is_derived_transcript_query_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE
            | TRANSCRIPT_CATALOG_STATE_NAMESPACE
            | MESSAGE_INDEX_NAMESPACE
            | TRANSCRIPT_QUERY_KEYRING_NAMESPACE
    )
}

fn hash_parts(domain: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in std::iter::once(domain).chain(parts.iter().copied()) {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(crate) fn catalog_head_key(key: &ConversationKey, subject: &str) -> String {
    hash_parts(
        "catalog_head",
        &[
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
        ],
    )
}

pub(crate) fn search_message_manifest_key(locator: &TranscriptLocator) -> String {
    hash_parts(
        "conversation_transcript_search_message_manifest_v1",
        &[
            &locator.key.memory_space_id,
            &locator.mounted_subject_id,
            &locator.key.channel_id,
            &locator.key.conversation_id,
            &locator.turn_id,
            locator.message_id.as_deref().unwrap_or(""),
        ],
    )
}

#[cfg(feature = "sqlite-store")]
pub(crate) fn decode_term_digest_16(hex32: &str) -> Result<[u8; 16]> {
    if hex32.len() != 32 {
        return Err(Error::config(
            TRANSCRIPT_QUERY_REPAIR_STAGE,
            "term digest must be 32 lowercase hex characters",
        ));
    }
    let mut out = [0u8; 16];
    let bytes = hex32.as_bytes();
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = decode_hex_nibble(bytes[idx * 2])?;
        let lo = decode_hex_nibble(bytes[idx * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

#[cfg(feature = "sqlite-store")]
fn decode_hex_nibble(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(Error::config(
            TRANSCRIPT_QUERY_REPAIR_STAGE,
            "term digest must be lowercase hex",
        )),
    }
}

fn catalog_order<'h>(
    q: &CatalogWindowQuery<'_>,
    h: &'h ConversationCatalogHead,
) -> (u64, &'h str, &'h str) {
    (
        h.catalog_disclosure(q.view)
            .last_observed_at(q.include_archived)
            .unwrap_or(0),
        &h.key.conversation_id,
        &h.key.channel_id,
    )
}

/// Shared portable catalog window evaluator for B-tree backends (`InMemory` / `Embedded`).
pub(crate) fn select_catalog_window(
    query: &CatalogWindowQuery<'_>,
    rows: impl Iterator<Item = Result<(String, Value)>>,
) -> Result<Vec<(String, ConversationCatalogHead)>> {
    if query.limit == 0 {
        return Ok(Vec::new());
    }
    let mut selected: Vec<(String, ConversationCatalogHead)> = Vec::new();
    for item in rows {
        let (address, raw) = item?;
        let head: ConversationCatalogHead = serde_json::from_value(raw)
            .map_err(|e| Error::config("store_catalog_read_session", e.to_string()))?;
        if head.key.memory_space_id != query.space
            || head.mounted_subject_id != query.subject
            || query
                .conversation
                .is_some_and(|id| id != head.key.conversation_id)
            || query.channel.is_some_and(|ch| ch != head.key.channel_id)
        {
            continue;
        }
        head.validate()?;
        if catalog_head_key(&head.key, query.subject) != address {
            return Err(Error::config(
                "store_catalog_read_session",
                "catalog head identity differs from its address",
            ));
        }
        let stats = head.catalog_disclosure(query.view);
        if stats.active.turn_count == 0
            && (!query.include_archived || stats.archived.turn_count == 0)
        {
            continue;
        }
        let order = catalog_order(query, &head);
        if query.after.is_some_and(|boundary| order >= boundary) {
            continue;
        }
        let pos = selected.partition_point(|(_, other)| catalog_order(query, other) > order);
        if pos < query.limit {
            selected.insert(pos, (address, head));
            selected.truncate(query.limit);
        }
    }
    Ok(selected)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredMessageIndexRow {
    locator: TranscriptLocator,
    message_sequence: u64,
    lifecycle: TranscriptLifecycleState,
    redaction: TranscriptRedactionState,
    terms: Vec<String>,
    #[serde(default)]
    #[allow(dead_code)]
    indexed_truncated: bool,
}

impl StoredMessageIndexRow {
    fn visible(&self, include_archived: bool) -> bool {
        self.redaction == TranscriptRedactionState::RawAvailable
            && (self.lifecycle == TranscriptLifecycleState::Active
                || (include_archived && self.lifecycle == TranscriptLifecycleState::Archived))
    }

    fn matches(&self, q: &MessageIndexWindowQuery<'_>) -> bool {
        let key = &self.locator.key;
        q.space == key.memory_space_id
            && q.subject == self.locator.mounted_subject_id
            && q.channel.is_none_or(|c| c == key.channel_id)
            && q.conversation.is_none_or(|c| c == key.conversation_id)
            && q.range.is_none_or(|r| r.contains(self.locator.observed_at))
            && self.visible(q.include_archived)
            && (q.terms.is_empty() || q.terms.iter().any(|t| self.terms.binary_search(t).is_ok()))
    }

    fn validate(&self, address: &str) -> Result<()> {
        self.locator.validate()?;
        let valid_hex = |t: &String| {
            t.len() == 32
                && t.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        if self.locator.message_id.is_none()
            || self.message_sequence == 0
            || search_message_manifest_key(&self.locator) != address
            || self.terms.len() > MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING
            || (!self.visible(true) && !self.terms.is_empty())
            || self.terms.windows(2).any(|p| p[0] >= p[1])
            || !self.terms.iter().all(valid_hex)
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_REPAIR_STAGE,
                "invalid transcript message index row",
            ));
        }
        Ok(())
    }
}

/// Shared portable message index window evaluator for B-tree backends (`InMemory` / `Embedded`).
pub(crate) fn select_message_index_window(
    query: &MessageIndexWindowQuery<'_>,
    rows: impl Iterator<Item = Result<(String, Value)>>,
) -> Result<Vec<MessageIndexWindowHit>> {
    if query.limit == 0 {
        return Ok(Vec::new());
    }
    let by_time = query.terms.is_empty();
    let mut page: Vec<MessageIndexWindowHit> = Vec::new();
    for item in rows {
        let (key, raw) = item?;
        if !by_time && query.after_key.is_some_and(|after| key.as_str() <= after) {
            continue;
        }
        let row: StoredMessageIndexRow = serde_json::from_value(raw)
            .map_err(|e| Error::config(TRANSCRIPT_QUERY_REPAIR_STAGE, e.to_string()))?;
        if !row.matches(query) {
            continue;
        }
        row.validate(&key)?;
        let score = query
            .terms
            .iter()
            .filter(|t| row.terms.binary_search(t).is_ok())
            .count() as u32;
        let hit = MessageIndexWindowHit {
            key,
            locator: row.locator,
            message_sequence: row.message_sequence,
            lifecycle: row.lifecycle,
            redaction: row.redaction,
            score,
        };
        if by_time {
            let pos = (hit.locator.observed_at, hit.key.as_str());
            if let (Some(ts), Some(ak)) = (query.after_observed_at, query.after_key) {
                if pos <= (ts, ak) {
                    continue;
                }
            }
            let slot = page.partition_point(|o| (o.locator.observed_at, o.key.as_str()) < pos);
            if slot < query.limit {
                if page.len() == query.limit {
                    page.pop();
                }
                page.insert(slot, hit);
            }
        } else {
            page.push(hit);
            if page.len() == query.limit {
                break;
            }
        }
    }
    Ok(page)
}
