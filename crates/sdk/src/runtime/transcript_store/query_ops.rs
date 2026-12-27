//! Point-in-time snapshot read operations for `TranscriptStore` over `StorageSnapshot` (WAL ReadPool).

use std::ops::ControlFlow;

use bm_core::memory::{
    ConversationKey, ConversationLifecycleState, ConversationMeta, DerivedMemoryRef,
    MemoryEvidenceAuthority, PrivateFactScope, ReadTranscriptBlobQuery, TextBodyRef,
    TranscriptAttrEnvelope, TranscriptBlobContent, TranscriptBlobSlot, TranscriptItemCursor,
    TranscriptItemPage, TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleState,
    TranscriptLocator, TranscriptRedactionState, TranscriptReplayView, TranscriptSearchSort,
    TranscriptTurnHeader, TranscriptTurnRecord, TranscriptTurnView, TranscriptUtcRange,
    TurnExecutionObservationQuery, TurnExecutionObservationView,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::runtime::recall_store::index::ConversationRecallManifest;
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
};
use crate::storage::transcript_index::{MessageIndexWindowHit, MessageIndexWindowQuery};

use super::cursor::TranscriptSearchPosition;
use super::keyring_and_pages::{
    conversation_page_for_sequence, load_and_project_turn_record_in_snapshot,
    load_catalog_head_exact_in_snapshot, load_turn_items_in_snapshot,
    load_validated_page_records_in_snapshot, verify_loaded_item,
};
use super::keys::{
    encode_labeled, transcript_attr_storage_key_prefix, transcript_derived_ref_storage_key_prefix,
    GatewayResponseTurnMapRecord,
};
use super::message_index::MESSAGE_INDEX_STAGE;
use super::write_turn::check_metadata_access_in_snapshot;
use super::{decode_json_value, TranscriptStore, OPS_STAGE};

pub(super) const STALE_CURSOR_STAGE: &str = "conversation_transcript_query_cursor_stale";

pub(super) fn serialized_len<T: serde::Serialize>(value: &T) -> Result<usize> {
    bm_core::compact_runtime::json::to_vec(value)
        .map(|b| b.len())
        .map_err(|e| Error::config(MESSAGE_INDEX_STAGE, e.to_string()))
}

pub(super) fn search_position(
    sort: TranscriptSearchSort,
    hit: &MessageIndexWindowHit,
) -> Result<TranscriptSearchPosition> {
    let locator = &hit.locator;
    Ok(TranscriptSearchPosition {
        score: if sort == TranscriptSearchSort::RelevanceThenObservedAt {
            hit.score
        } else {
            0
        },
        observed_at: locator.observed_at,
        turn_sequence: locator.turn_sequence,
        message_sequence: hit.message_sequence,
        message_id: locator
            .message_id
            .clone()
            .ok_or_else(|| Error::config(MESSAGE_INDEX_STAGE, "missing indexed message ID"))?,
        channel: locator.key.channel_id.clone(),
        conversation: locator.key.conversation_id.clone(),
        turn_id: locator.turn_id.clone(),
    })
}

pub(super) fn scan_message_rows_in_snapshot(
    snap: &dyn StorageSnapshot,
    base: &MessageIndexWindowQuery<'_>,
    mut visit: impl FnMut(MessageIndexWindowHit) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    const BATCH: usize = 8;
    let mut after_observed_at = None;
    let mut after_key: Option<String> = None;
    loop {
        let q = MessageIndexWindowQuery {
            after_observed_at,
            after_key: after_key.as_deref(),
            limit: BATCH,
            ..*base
        };
        let rows = snap.query_message_index_window(&q)?;
        let done = rows.len() < BATCH;
        for hit in rows {
            after_observed_at = Some(hit.locator.observed_at);
            after_key = Some(hit.key.clone());
            if visit(hit)?.is_break() {
                return Ok(false);
            }
        }
        if done {
            return Ok(true);
        }
    }
}

pub(super) fn get_settled_turn_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject_id: &str,
    turn_id: &str,
) -> Result<Option<TranscriptTurnRecord>> {
    let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
    let Some(raw) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)? else {
        return Ok(None);
    };
    let header: TranscriptTurnHeader = decode_json_value(raw)?;
    if header.turn_phase.is_open() {
        return Ok(None);
    }
    load_and_project_turn_record_in_snapshot(snap, &header).map(Some)
}

pub(super) fn indexed_turn_in_snapshot(
    snap: &dyn StorageSnapshot,
    locator: &TranscriptLocator,
) -> Result<TranscriptTurnRecord> {
    let turn = get_settled_turn_in_snapshot(
        snap,
        &locator.key,
        &locator.mounted_subject_id,
        &locator.turn_id,
    )?
    .ok_or_else(|| {
        Error::config(
            MESSAGE_INDEX_STAGE,
            "indexed message references missing turn",
        )
    })?;
    if turn.sequence != locator.turn_sequence {
        return Err(Error::config(
            MESSAGE_INDEX_STAGE,
            "indexed turn sequence differs from owner",
        ));
    }
    Ok(turn)
}

pub(super) fn hydrate_blob_text_for_search_in_snapshot(
    snap: &dyn StorageSnapshot,
    record: &TranscriptTurnRecord,
    item_id: &str,
) -> Result<Option<String>> {
    let turn_key =
        TranscriptTurnHeader::storage_key_for(&record.key, &record.subject, &record.turn_id);
    let Some(raw_header) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)? else {
        return Ok(None);
    };
    let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
    let items = load_turn_items_in_snapshot(snap, &record.subject, &header)?;
    for item in items {
        if item.item_id != item_id || item.redaction_state != TranscriptRedactionState::RawAvailable
        {
            continue;
        }
        let text_ref = match &item.payload {
            TranscriptItemPayload::UserMessage(body) => &body.text,
            TranscriptItemPayload::AssistantMessage(body) => &body.text,
            _ => return Ok(None),
        };
        if let TextBodyRef::BlobBacked { blob_key, .. } = text_ref {
            if let Some(bytes) = snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)? {
                return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
        return Ok(None);
    }
    Ok(None)
}

pub(super) fn list_transcript_attrs_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject_id: &str,
    turn_id: Option<&str>,
) -> Result<Vec<TranscriptAttrEnvelope>> {
    let prefix = transcript_attr_storage_key_prefix(key, subject_id);
    let mut attrs = Vec::new();
    for (_, raw) in snap.list_json_prefix("conversation_transcript_attr", &prefix)? {
        let env: TranscriptAttrEnvelope = decode_json_value(raw)?;
        if &env.target.key == key && turn_id.is_none_or(|t| env.target.turn_id == t) {
            attrs.push(env);
        }
    }
    attrs.sort_by(|a, b| a.attr_id.cmp(&b.attr_id));
    Ok(attrs)
}

pub(super) fn load_visible_timeline_backward_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject_id: &str,
    manifest: &ConversationRecallManifest,
    view: TranscriptReplayView,
    end_sequence: u64,
    limit: usize,
) -> Result<Vec<TranscriptTurnRecord>> {
    if end_sequence == 0 || limit == 0 || manifest.last_sequence == 0 {
        return Ok(Vec::new());
    }
    let mut page_id = conversation_page_for_sequence(end_sequence.min(manifest.last_sequence))?;
    let mut output = Vec::new();
    loop {
        let mut page =
            load_validated_page_records_in_snapshot(snap, key, subject_id, manifest, page_id)?;
        page.reverse();
        for record in page {
            if record.sequence <= end_sequence
                && record.is_searchable_for_presentation()
                && record.visible_session_messages(view).next().is_some()
            {
                output.push(record);
                if output.len() == limit {
                    output.reverse();
                    return Ok(output);
                }
            }
        }
        if page_id == 0 {
            break;
        }
        page_id -= 1;
    }
    output.reverse();
    Ok(output)
}

pub(super) fn load_visible_timeline_forward_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject_id: &str,
    manifest: &ConversationRecallManifest,
    view: TranscriptReplayView,
    start_sequence: u64,
    upper_bound: u64,
    limit: usize,
) -> Result<Vec<TranscriptTurnRecord>> {
    if start_sequence == 0 || start_sequence > upper_bound || limit == 0 {
        return Ok(Vec::new());
    }
    let first_page = conversation_page_for_sequence(start_sequence)?;
    let last_page = conversation_page_for_sequence(upper_bound)?;
    let mut output = Vec::new();
    for page_id in first_page..=last_page {
        for record in
            load_validated_page_records_in_snapshot(snap, key, subject_id, manifest, page_id)?
        {
            if (start_sequence..=upper_bound).contains(&record.sequence)
                && record.is_searchable_for_presentation()
                && record.visible_session_messages(view).next().is_some()
            {
                output.push(record);
                if output.len() == limit {
                    return Ok(output);
                }
            }
        }
    }
    Ok(output)
}

pub(super) fn first_visible_sequence_in_range_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject_id: &str,
    range: &TranscriptUtcRange,
    view: TranscriptReplayView,
) -> Result<Option<u64>> {
    let filter = MessageIndexWindowQuery {
        space: &key.memory_space_id,
        subject: subject_id,
        channel: Some(&key.channel_id),
        conversation: Some(&key.conversation_id),
        range: Some(*range),
        include_archived: true,
        terms: &[],
        after_observed_at: None,
        after_key: None,
        limit: 8,
    };
    let mut first = None;
    scan_message_rows_in_snapshot(snap, &filter, |row| {
        let time = row.locator.observed_at;
        if first.is_some_and(|(best_time, _)| time > best_time) {
            return Ok(ControlFlow::Break(()));
        }
        let turn = indexed_turn_in_snapshot(snap, &row.locator)?;
        if turn.visible_session_messages(view).any(|m| {
            Some(&m.message_id) == row.locator.message_id.as_ref() && m.observed_at == time
        }) {
            first = Some(first.map_or((time, turn.sequence), |pos| pos.min((time, turn.sequence))));
        }
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(first.map(|(_, seq)| seq))
}

impl TranscriptStore {
    pub(crate) fn read_conversation_meta(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        caller: Option<&PrivateFactScope>,
    ) -> Result<Option<ConversationMeta>> {
        key.validate()?;
        let meta_key = ConversationMeta::storage_key_for(key, subject_id);
        self.storage().with_snapshot(|snap| {
            let Some(raw) = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)? else {
                return Ok(None);
            };
            let meta: ConversationMeta = decode_json_value(raw)?;
            check_metadata_access_in_snapshot(snap, &meta, caller)?;
            Ok(Some(meta))
        })
    }

    pub(crate) fn require_conversation_owner(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
    ) -> Result<()> {
        self.storage().with_snapshot(|snap| {
            let head = load_catalog_head_exact_in_snapshot(snap, key, &scope.mounted().subject_id)?;
            if !head.as_ref().is_some_and(|h| h.exclusively_owned_by(scope)) {
                return Err(Error::not_found(
                    "conversation_transcript",
                    "conversation not found",
                ));
            }
            Ok(())
        })
    }

    pub(crate) fn list_blank_conversation_metas(
        &self,
        scope: &PrivateFactScope,
        memory_space_id: &str,
        channel_id: Option<&str>,
        include_archived: bool,
        limit: usize,
    ) -> Result<Vec<ConversationMeta>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let subject_id = &scope.mounted().subject_id;
        let prefix = match channel_id {
            Some(ch) => format!(
                "{}__{}__{}__",
                encode_labeled("subject", subject_id),
                encode_labeled("ms", memory_space_id),
                encode_labeled("ch", ch),
            ),
            None => format!(
                "{}__{}__",
                encode_labeled("subject", subject_id),
                encode_labeled("ms", memory_space_id),
            ),
        };
        self.storage().with_snapshot(|snap| {
            let mut out = Vec::new();
            for (_, raw) in snap.list_json_prefix(CONVERSATION_META_NAMESPACE, &prefix)? {
                let meta: ConversationMeta = decode_json_value(raw)?;
                if !meta.permits_metadata(scope)
                    || meta.key.memory_space_id != memory_space_id
                    || meta.last_settled_turn_seq > 0
                    || channel_id.is_some_and(|ch| meta.key.channel_id != ch)
                    || (!include_archived && meta.lifecycle != ConversationLifecycleState::Active)
                {
                    continue;
                }
                out.push(meta);
            }
            out.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| b.key.conversation_id.cmp(&a.key.conversation_id))
            });
            out.truncate(limit);
            Ok(out)
        })
    }

    pub(crate) fn lookup_gateway_response_turn(
        &self,
        scope: &PrivateFactScope,
        response_id: &str,
    ) -> Result<Option<(ConversationKey, String)>> {
        if response_id.trim().is_empty() {
            return Ok(None);
        }
        let subject_id = &scope.mounted().subject_id;
        let memory_space_id = &scope.mounted().space_id;
        let storage_key =
            GatewayResponseTurnMapRecord::storage_key_for(memory_space_id, subject_id, response_id);
        self.storage().with_snapshot(|snap| {
            let Some(raw) = snap.get_json(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &storage_key)?
            else {
                return Ok(None);
            };
            let record: GatewayResponseTurnMapRecord = decode_json_value(raw)?;
            record.validate()?;
            if record.storage_key() != storage_key {
                return Err(Error::config_code(OPS_STAGE, "response_binding_mismatch"));
            }
            let turn_key =
                TranscriptTurnHeader::storage_key_for(&record.key, subject_id, &record.turn_id);
            let Some(raw_hdr) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            else {
                return Ok(None);
            };
            let header: TranscriptTurnHeader = decode_json_value(raw_hdr)?;
            if header.storage_key() != turn_key
                || !scope.permits_turn_header(&header)
                || header.redaction_state != TranscriptRedactionState::RawAvailable
            {
                return Ok(None);
            }
            Ok(Some((record.key, record.turn_id)))
        })
    }

    pub(crate) fn read_turn_items_page(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        turn_id: &str,
        cursor: Option<&TranscriptItemCursor>,
        page_size: usize,
    ) -> Result<TranscriptTurnView> {
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        self.storage().with_snapshot(|snap| {
            let raw_header = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
            let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
            if header.storage_key() != turn_key {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "turn_header_binding_mismatch",
                ));
            }
            if header.item_count == 0 || page_size == 0 {
                return Ok(TranscriptTurnView {
                    header,
                    items_page: TranscriptItemPage {
                        items: Vec::new(),
                        next_item_cursor: None,
                        has_more: false,
                    },
                });
            }
            let prefix = TranscriptItemRecord::conversation_prefix(key, subject_id);
            let after_seq = cursor.map_or(header.first_item_seq.saturating_sub(1), |c| {
                c.after_item_seq
                    .max(header.first_item_seq.saturating_sub(1))
            });
            let after_key = (after_seq > 0)
                .then(|| TranscriptItemRecord::storage_key_for(key, subject_id, after_seq));
            let keys = snap.list_json_keys_prefix_window(
                CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                &prefix,
                after_key.as_deref(),
                page_size.saturating_add(1),
            )?;
            let mut items = Vec::with_capacity(page_size.min(keys.len()));
            let mut has_more = false;
            for item_key in keys {
                let Some(raw) = snap.get_json(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
                else {
                    continue;
                };
                let item: TranscriptItemRecord = decode_json_value(raw)?;
                if item.item_seq > header.last_item_seq {
                    break;
                }
                verify_loaded_item(&item, &header, &item_key)?;
                if items.len() == page_size {
                    has_more = true;
                    break;
                }
                items.push(item);
            }
            let next_item_cursor = has_more.then(|| {
                let last = items.last().expect("non-empty page");
                TranscriptItemCursor {
                    turn_id: header.turn_id.clone(),
                    after_item_seq: last.item_seq,
                }
            });
            Ok(TranscriptTurnView {
                header,
                items_page: TranscriptItemPage {
                    items,
                    next_item_cursor,
                    has_more,
                },
            })
        })
    }

    pub(crate) fn read_transcript_blob(
        &self,
        subject_id: &str,
        query: &ReadTranscriptBlobQuery,
    ) -> Result<TranscriptBlobContent> {
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&query.key, subject_id, &query.turn_id);
        self.storage().with_snapshot(|snap| {
            let raw_header = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
            let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
            if query.view == TranscriptReplayView::ModelContext
                && (header.turn_phase.is_open()
                    || matches!(
                        query.slot,
                        TranscriptBlobSlot::ToolOutput | TranscriptBlobSlot::ToolArguments
                    )
                    || !matches!(
                        header.lifecycle_state,
                        TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                    )
                    || header.redaction_state != TranscriptRedactionState::RawAvailable)
            {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "transcript_blob_unavailable_for_model_context",
                ));
            }
            let items = load_turn_items_in_snapshot(snap, subject_id, &header)?;
            let item = items
                .into_iter()
                .find(|c| c.item_id == query.item_id)
                .ok_or_else(|| Error::config_code(OPS_STAGE, "transcript_item_not_found"))?;
            if header.redaction_state != TranscriptRedactionState::RawAvailable
                || item.redaction_state != TranscriptRedactionState::RawAvailable
            {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "transcript_item_raw_unavailable",
                ));
            }
            if query.view == TranscriptReplayView::ModelContext
                && (!matches!(
                    item.lifecycle_state,
                    TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                ) || matches!(
                    item.authority,
                    MemoryEvidenceAuthority::PrivateGardenInternal
                        | MemoryEvidenceAuthority::SoulGovernance
                        | MemoryEvidenceAuthority::OperatorDiagnostic
                ))
            {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "transcript_blob_unavailable_for_model_context",
                ));
            }
            let Some((owned_slot, expected_byte_len, expected_sha256)) =
                item.blob_metadata_for_key(&query.blob_key)
            else {
                return Err(Error::config_code(OPS_STAGE, "blob_not_owned_by_item"));
            };
            if owned_slot != query.slot {
                return Err(Error::config_code(OPS_STAGE, "blob_slot_mismatch"));
            }
            let bytes = snap
                .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &query.blob_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "transcript_blob_not_found"))?;
            let sha256 = format!("{:x}", Sha256::digest(&bytes));
            let byte_len = bytes.len() as u64;
            if byte_len != expected_byte_len || sha256 != expected_sha256 {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "transcript_blob_integrity_mismatch",
                ));
            }
            if query.offset > byte_len {
                return Err(Error::config_code(OPS_STAGE, "blob_offset_out_of_bounds"));
            }
            let start = usize::try_from(query.offset)
                .map_err(|_| Error::config_code(OPS_STAGE, "blob_offset_out_of_bounds"))?;
            let end = match query.max_bytes {
                Some(0) => {
                    return Err(Error::config_code(
                        OPS_STAGE,
                        "blob_max_bytes_must_be_positive",
                    ));
                }
                Some(limit) => start.saturating_add(limit).min(bytes.len()),
                None => bytes.len(),
            };
            let has_more = (end as u64) < byte_len;
            let slice = if start == 0 && end == bytes.len() {
                bytes
            } else {
                bytes[start..end].to_vec()
            };
            Ok(TranscriptBlobContent {
                blob_key: query.blob_key.clone(),
                slot: owned_slot,
                sha256,
                byte_len,
                offset: query.offset,
                has_more,
                bytes: slice,
            })
        })
    }

    pub(crate) fn scoped_execution_observations(
        &self,
        subject_id: &str,
        query: &TurnExecutionObservationQuery,
        scope: Option<&PrivateFactScope>,
    ) -> Result<TurnExecutionObservationView> {
        let (prefix, rel_filter, limit) = match query {
            TurnExecutionObservationQuery::ByConversation { key, limit } => (
                format!(
                    "{}__{}",
                    encode_labeled("subject", subject_id),
                    key.turn_storage_key_prefix()
                ),
                None,
                *limit,
            ),
            TurnExecutionObservationQuery::ByRelationship {
                relationship_id,
                limit,
            } => (
                format!("{}__", encode_labeled("subject", subject_id)),
                Some(relationship_id.as_str()),
                *limit,
            ),
        };
        self.storage().with_snapshot(|snap| {
            let mut observations = Vec::new();
            for (_, raw) in
                snap.list_json_prefix(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &prefix)?
            {
                let header: TranscriptTurnHeader = decode_json_value(raw)?;
                if scope.is_some_and(|s| !s.permits_turn_header(&header))
                    || header.turn_phase.is_open()
                    || !matches!(
                        header.lifecycle_state,
                        TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                    )
                    || header.redaction_state != TranscriptRedactionState::RawAvailable
                {
                    continue;
                }
                let Some(obs) = header.execution_observation else {
                    continue;
                };
                if rel_filter.is_some_and(|rel| obs.relationship_id.as_deref() != Some(rel)) {
                    continue;
                }
                observations.push(*obs);
            }
            observations.sort_by(|a, b| {
                b.observed_at
                    .cmp(&a.observed_at)
                    .then_with(|| b.turn_seq.cmp(&a.turn_seq))
            });
            observations.truncate(limit);
            Ok(TurnExecutionObservationView { observations })
        })
    }

    pub(crate) fn get_turn(
        &self,
        key: &ConversationKey,
        subject_id: &str,
        turn_id: &str,
    ) -> Result<Option<TranscriptTurnRecord>> {
        self.storage()
            .with_snapshot(|snap| get_settled_turn_in_snapshot(snap, key, subject_id, turn_id))
    }

    pub(crate) fn list_derived_memory_refs(
        &self,
        key: &ConversationKey,
        subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<DerivedMemoryRef>> {
        let prefix = transcript_derived_ref_storage_key_prefix(key, subject_id);
        self.storage().with_snapshot(|snap| {
            let mut refs = Vec::new();
            for (_, raw) in snap.list_json_prefix("conversation_transcript_derived_ref", &prefix)? {
                let derived: DerivedMemoryRef = decode_json_value(raw)?;
                if turn_id.is_none_or(|t| derived.source.turn_id == t) {
                    refs.push(derived);
                }
            }
            Ok(refs)
        })
    }

    pub(crate) fn list_transcript_attrs(
        &self,
        key: &ConversationKey,
        subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<TranscriptAttrEnvelope>> {
        self.storage()
            .with_snapshot(|snap| list_transcript_attrs_in_snapshot(snap, key, subject_id, turn_id))
    }
}
