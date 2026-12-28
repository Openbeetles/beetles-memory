//! Portable per-message search index rows and bounded session-window slicing.

use std::collections::BTreeMap;

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    utf8_preview_prefix, ConversationKey, MemoryEvidenceAuthority, PrivateFactScope,
    RedactedTranscriptMessage, RedactedTranscriptSlice, SessionMessage, TextBodyRef,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleState, TranscriptLocator,
    TranscriptRedactionState, TranscriptReplayView, TranscriptSearchNormalizerV1,
    TranscriptSessionSlice, TranscriptTurnHeader, TranscriptTurnRecord, MAX_SESSION_ENTRIES,
    MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::MESSAGE_INDEX_NAMESPACE;
use crate::storage::transcript_index::{
    search_message_manifest_key, TRANSCRIPT_QUERY_REPAIR_STAGE,
};
use crate::storage::types::{Mutation, Precondition};

use super::keys::{message_locators, term_digest};

pub(crate) const MESSAGE_INDEX_STAGE: &str = TRANSCRIPT_QUERY_REPAIR_STAGE;

/// Promotes zero-budget ESP profiles to the minimum portable host message-index budget
/// (`LinuxDeviceEmbeddedSdk`) so host-side snapshots remain self-consistent across profiles.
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
pub(crate) struct MessageIndexRow {
    pub locator: TranscriptLocator,
    pub message_sequence: u64,
    pub lifecycle: TranscriptLifecycleState,
    pub redaction: TranscriptRedactionState,
    pub terms: Vec<String>,
    #[serde(default)]
    pub indexed_truncated: bool,
}

impl MessageIndexRow {
    pub(crate) fn for_turn_with_budget(
        record: &TranscriptTurnRecord,
        budget: &TranscriptGovernanceBudget,
    ) -> Result<Vec<Self>> {
        let index_budget = portable_message_index_budget(budget);
        message_locators(record)
            .into_iter()
            .map(|(locator, content, message_sequence)| {
                let (mut terms, indexed_truncated) = if record.is_searchable_for_presentation() {
                    let bytes_truncated = content.len() > index_budget.transcript_index_max_bytes;
                    let bounded =
                        utf8_preview_prefix(content, index_budget.transcript_index_max_bytes);
                    let (raw_terms, terms_truncated) =
                        TranscriptSearchNormalizerV1::index_terms_bounded(
                            &bounded,
                            index_budget.transcript_index_max_terms,
                        )?;
                    (
                        raw_terms
                            .into_iter()
                            .map(|term| term_digest(&term))
                            .collect(),
                        bytes_truncated || terms_truncated,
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

    /// Builds profile-bounded v33 message index rows from a turn header and its items,
    /// reading `BlobBacked` message bodies via `read_blob` when available.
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
        // Canonical 1-based message_sequence order: all non-synthetic UserMessages first,
        // then all non-synthetic non-empty AssistantMessages.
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
                    MemoryEvidenceAuthority::PrivateGardenInternal
                        | MemoryEvidenceAuthority::SoulGovernance
                        | MemoryEvidenceAuthority::OperatorDiagnostic
                        | MemoryEvidenceAuthority::ExternalContent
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
                    TextBodyRef::Inline { text } => {
                        (std::borrow::Cow::Borrowed(text.as_str()), text.len())
                    }
                    TextBodyRef::BlobBacked {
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
            || self.terms.windows(2).any(|pair| pair[0] >= pair[1])
            || self.terms.iter().any(|term| {
                term.len() != 32
                    || !term
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            return Err(Error::config(
                MESSAGE_INDEX_STAGE,
                "invalid transcript message index row",
            ));
        }
        Ok(())
    }

    pub(crate) fn verify_against_expected(&self, expected: &Self) -> Result<()> {
        self.validate(&self.key())?;
        if self.locator != expected.locator
            || self.message_sequence != expected.message_sequence
            || self.lifecycle != expected.lifecycle
            || self.redaction != expected.redaction
        {
            return Err(Error::config(
                MESSAGE_INDEX_STAGE,
                "message index row differs from canonical turn",
            ));
        }
        if !self.visible(true) {
            if !self.terms.is_empty() || self.indexed_truncated {
                return Err(Error::config(
                    MESSAGE_INDEX_STAGE,
                    "non-visible message index row retains searchable terms",
                ));
            }
            return Ok(());
        }
        if !self.indexed_truncated && !expected.indexed_truncated && self != expected {
            return Err(Error::config(
                MESSAGE_INDEX_STAGE,
                "message index row terms differ from canonical turn",
            ));
        }
        Ok(())
    }
}

pub(crate) type PlannedIndexUpdate = (&'static str, String, Value, Option<Value>);

pub(crate) fn plan_message_rows_in_snapshot(
    snap: &dyn StorageSnapshot,
    before: Option<&TranscriptTurnRecord>,
    after: &TranscriptTurnRecord,
    plans: &mut Vec<PlannedIndexUpdate>,
) -> Result<()> {
    let mut previous = before
        .map(MessageIndexRow::for_turn)
        .transpose()?
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.key(), row))
        .collect::<BTreeMap<_, _>>();
    for row in MessageIndexRow::for_turn(after)? {
        let key = row.key();
        let old = previous.remove(&key);
        if before.is_some() && old.is_none() {
            return Err(Error::config(
                MESSAGE_INDEX_STAGE,
                "changed transcript message identity",
            ));
        }
        let actual_before = if let Some(expected_old) = old.as_ref() {
            match snap.get_json(MESSAGE_INDEX_NAMESPACE, &key)? {
                Some(raw) => {
                    match bm_core::compact_runtime::json::from_value_ref::<MessageIndexRow>(&raw) {
                        Ok(actual_row)
                            if actual_row.validate(&key).is_ok()
                                && actual_row.locator == row.locator
                                && actual_row.message_sequence == row.message_sequence =>
                        {
                            if actual_row == row {
                                continue;
                            }
                            if actual_row.lifecycle == expected_old.lifecycle
                                && actual_row.redaction == expected_old.redaction
                            {
                                Some(raw)
                            } else {
                                Some(encode_row(expected_old)?)
                            }
                        }
                        _ => Some(encode_row(expected_old)?),
                    }
                }
                None => Some(encode_row(expected_old)?),
            }
        } else {
            None
        };
        if old.as_ref() == Some(&row) && actual_before.is_none() {
            continue;
        }
        plans.push((
            MESSAGE_INDEX_NAMESPACE,
            key,
            encode_row(&row)?,
            actual_before,
        ));
    }
    if !previous.is_empty() {
        return Err(Error::config(
            MESSAGE_INDEX_STAGE,
            "transcript lost indexed message identity",
        ));
    }
    Ok(())
}

pub(crate) fn verify_turn_message_rows_in_snapshot(
    snap: &dyn StorageSnapshot,
    record: &TranscriptTurnRecord,
) -> Result<()> {
    for expected in MessageIndexRow::for_turn(record)? {
        let key = expected.key();
        let Some(raw) = snap.get_json(MESSAGE_INDEX_NAMESPACE, &key)? else {
            return Err(Error::config(
                MESSAGE_INDEX_STAGE,
                "indexed message differs from transcript",
            ));
        };
        let actual: MessageIndexRow = bm_core::compact_runtime::json::from_value(raw)
            .map_err(|e| Error::config(MESSAGE_INDEX_STAGE, e.to_string()))?;
        let matches_exact = actual == expected;
        let matches_v32_blob_row = actual.locator == expected.locator
            && actual.message_sequence == expected.message_sequence
            && actual.lifecycle == expected.lifecycle
            && actual.redaction == expected.redaction
            && matches!(
                actual.lifecycle,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            )
            && actual.redaction == TranscriptRedactionState::RawAvailable;
        if !matches_exact && !matches_v32_blob_row {
            return Err(Error::config(
                MESSAGE_INDEX_STAGE,
                "indexed message differs from transcript",
            ));
        }
    }
    Ok(())
}

pub(crate) fn clear_item_message_index_row_in_snapshot(
    snap: &dyn StorageSnapshot,
    item: &TranscriptItemRecord,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let locator = TranscriptLocator {
        key: item.key.clone(),
        mounted_subject_id: item.mounted_subject_id.clone(),
        turn_id: item.turn_id.clone(),
        message_id: Some(item.item_id.clone()),
        turn_sequence: item.turn_seq,
        observed_at: item.observed_at,
    };
    let idx_key = search_message_manifest_key(&locator);
    if let Some(raw_existing) = snap.get_json(MESSAGE_INDEX_NAMESPACE, &idx_key)? {
        let preserved_seq =
            bm_core::compact_runtime::json::from_value_ref::<MessageIndexRow>(&raw_existing)
                .map(|row| row.message_sequence)
                .unwrap_or(item.item_seq);
        preconditions.push(Precondition::JsonExact {
            namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
            key: idx_key.clone(),
            expected: raw_existing,
        });
        let cleared = MessageIndexRow {
            locator,
            message_sequence: preserved_seq,
            lifecycle: TranscriptLifecycleState::RawDeleted,
            redaction: TranscriptRedactionState::RawDeleted,
            terms: Vec::new(),
            indexed_truncated: false,
        };
        mutations.push(Mutation::PutJson {
            namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
            key: idx_key,
            value: encode_row(&cleared)?,
        });
    }
    Ok(())
}

/// Consume validated conversation pages from newest to oldest, stopping once `message_limit`
/// visible messages are collected.
pub(crate) fn recent_session_slice(
    key: &ConversationKey,
    scope: &PrivateFactScope,
    view: TranscriptReplayView,
    message_limit: usize,
    page_count: u64,
    mut page: impl FnMut(u64) -> Result<Vec<TranscriptTurnRecord>>,
) -> Result<TranscriptSessionSlice> {
    let limit = message_limit.min(MAX_SESSION_ENTRIES);
    let mut selected = Vec::new();
    let mut visible = 0;
    for id in (0..page_count).rev() {
        if visible >= limit {
            break;
        }
        for turn in page(id)?.into_iter().rev() {
            if !scope.permits_turn(&turn) {
                continue;
            }
            let count = turn.visible_session_message_count(view);
            if count > 0 {
                visible += count;
                selected.push(turn);
                if visible >= limit {
                    break;
                }
            }
        }
    }
    selected.reverse();
    Ok(TranscriptSessionSlice::from_records(
        key.clone(),
        view,
        &selected,
    ))
}

pub(crate) fn redacted_transcript_slice_to_session_messages(
    slice: &RedactedTranscriptSlice,
) -> Vec<SessionMessage> {
    let mut messages = Vec::new();
    for turn in &slice.turns {
        for message in &turn.input_messages {
            if let Some(content) = message.content.as_deref() {
                messages.push(session_message_from_transcript_message(message, content));
            }
        }
        for entry in &turn.assistant_messages {
            let message = &entry.message;
            if let Some(content) = message.content.as_deref() {
                messages.push(session_message_from_transcript_message(message, content));
            }
        }
    }
    messages
}

pub(crate) fn session_message_from_transcript_message(
    message: &RedactedTranscriptMessage,
    content: &str,
) -> SessionMessage {
    SessionMessage::new(
        message.message_id.clone(),
        message.role.clone(),
        content.to_string(),
        message.observed_at,
        message.observed_at,
        message.actor.speaker_id.clone(),
        message.actor.speaker_kind.clone(),
    )
}

fn encode_row(row: &MessageIndexRow) -> Result<Value> {
    serde_json::to_value(row).map_err(|e| Error::config(MESSAGE_INDEX_STAGE, e.to_string()))
}

/// Plans batched `ConversationCatalogHead`, `ConversationCatalogState`, and `MessageIndexRow`
/// mutations across multiple conversations of the same subject in one snapshot.
#[cfg(not(feature = "target-esp"))]
pub(crate) fn plan_multi_transcript_query_lifecycle_indexes_in_snapshot(
    snap: &dyn StorageSnapshot,
    changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    heads: &[bm_core::memory::ConversationCatalogHead],
    budget: &TranscriptGovernanceBudget,
) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
    let first = heads.first().ok_or_else(|| {
        Error::config(
            "conversation_transcript_catalog_index",
            "no lifecycle heads",
        )
    })?;
    if heads.iter().any(|h| {
        h.key.memory_space_id != first.key.memory_space_id
            || h.mounted_subject_id != first.mounted_subject_id
    }) {
        return Err(Error::config(
            "conversation_transcript_catalog_index",
            "lifecycle heads span different subject scopes",
        ));
    }
    let head_keys: std::collections::BTreeSet<(&str, &str, &str)> = heads
        .iter()
        .map(|h| {
            (
                h.key.memory_space_id.as_str(),
                h.key.channel_id.as_str(),
                h.key.conversation_id.as_str(),
            )
        })
        .collect();
    if head_keys.len() != heads.len()
        || changed.iter().any(|(before, after)| {
            before.key != after.key
                || before.subject != after.subject
                || before.subject != first.mounted_subject_id
                || !head_keys.contains(&(
                    before.key.memory_space_id.as_str(),
                    before.key.channel_id.as_str(),
                    before.key.conversation_id.as_str(),
                ))
        })
    {
        return Err(Error::config(
            "conversation_transcript_catalog_index",
            "lifecycle turns do not match the batched heads",
        ));
    }
    let mut preconditions = Vec::new();
    let mut mutations = Vec::new();
    let catalog_plans = super::keyring_and_pages::plan_catalog_updates_in_snapshot(snap, heads)?;
    super::settlement::append_planned_index_updates(
        &mut preconditions,
        &mut mutations,
        catalog_plans,
    )?;
    let index_budget = portable_message_index_budget(budget);
    for (_, after) in changed {
        for row in MessageIndexRow::for_turn_with_budget(after, &index_budget)? {
            let rk = row.key();
            let before_row = snap.get_json(MESSAGE_INDEX_NAMESPACE, &rk)?;
            super::settlement::merge_preconditions(
                &mut preconditions,
                [match before_row {
                    Some(expected) => Precondition::JsonExact {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: rk.clone(),
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: rk.clone(),
                    },
                }],
            )?;
            mutations.push(Mutation::PutJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: rk,
                value: encode_row(&row)?,
            });
        }
    }
    Ok((mutations, preconditions))
}
