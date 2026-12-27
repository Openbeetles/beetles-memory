//! Query keyring lifecycle, conversation pages, turn item hydration, and catalog planning.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    project_settled_turn_record, ConversationCatalogHead, ConversationKey, TranscriptItemRecord,
    TranscriptReplayView, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::index::{
    decode_typed_recall_index, recall_index_physical_key, ConversationRecallManifest,
    ConversationTranscriptAuxManifest, ConversationTranscriptPageIndex, RecallIndexAddress,
    RecallIndexAddressKind, TypedRecallIndex, CONVERSATION_TRANSCRIPT_PAGE_SIZE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    TRANSCRIPT_CATALOG_STATE_NAMESPACE,
};

use super::keys::{catalog_head_key, catalog_state_key, TranscriptCatalogState};
use super::message_index::PlannedIndexUpdate;
use super::{decode_json_value, to_json_value, OPS_STAGE};

pub(crate) const PAGE_STAGE: &str = "conversation_transcript_page";
pub(crate) const CATALOG_STAGE: &str = "conversation_transcript_catalog_index";

pub(crate) fn conversation_page_id(page_id: u64) -> String {
    format!("{page_id:020}")
}

pub(crate) fn conversation_page_for_sequence(sequence: u64) -> Result<u64> {
    if sequence == 0 {
        return Err(Error::config(
            PAGE_STAGE,
            "turn sequence must be greater than zero",
        ));
    }
    let page_size = u64::try_from(CONVERSATION_TRANSCRIPT_PAGE_SIZE)
        .map_err(|_| Error::config(PAGE_STAGE, "invalid page size"))?;
    Ok((sequence - 1) / page_size)
}

pub(crate) fn page_storage_key(
    key: &ConversationKey,
    subject: &str,
    page_id: u64,
) -> Result<String> {
    recall_index_physical_key(
        ConversationTranscriptPageIndex::KIND,
        &[
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
            &conversation_page_id(page_id),
        ],
    )
}

pub(crate) fn manifest_storage_key(key: &ConversationKey, subject: &str) -> Result<String> {
    recall_index_physical_key(
        ConversationRecallManifest::KIND,
        &[
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
        ],
    )
}

pub(crate) fn aux_storage_key(
    key: &ConversationKey,
    subject: &str,
    turn_id: &str,
) -> Result<String> {
    recall_index_physical_key(
        ConversationTranscriptAuxManifest::KIND,
        &[
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
            turn_id,
        ],
    )
}

pub(crate) fn load_conversation_recall_manifest_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
) -> Result<(String, Option<ConversationRecallManifest>, Option<Value>)> {
    let addr = manifest_storage_key(key, subject)?;
    let raw = snap.get_json(ConversationRecallManifest::NAMESPACE, &addr)?;
    let parsed = raw
        .clone()
        .map(|v| decode_typed_recall_index::<ConversationRecallManifest>(&addr, v))
        .transpose()?;
    Ok((addr, parsed, raw))
}

pub(crate) fn load_conversation_page_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
    page_id: u64,
) -> Result<(
    String,
    Option<ConversationTranscriptPageIndex>,
    Option<Value>,
)> {
    let addr = page_storage_key(key, subject, page_id)?;
    let raw = snap.get_json(ConversationTranscriptPageIndex::NAMESPACE, &addr)?;
    let parsed = raw
        .clone()
        .map(|v| decode_typed_recall_index::<ConversationTranscriptPageIndex>(&addr, v))
        .transpose()?;
    Ok((addr, parsed, raw))
}

pub(crate) fn load_conversation_aux_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
    turn_id: &str,
) -> Result<(
    String,
    Option<ConversationTranscriptAuxManifest>,
    Option<Value>,
)> {
    let addr = aux_storage_key(key, subject, turn_id)?;
    let raw = snap.get_json(ConversationTranscriptAuxManifest::NAMESPACE, &addr)?;
    let parsed = raw
        .clone()
        .map(|v| decode_typed_recall_index::<ConversationTranscriptAuxManifest>(&addr, v))
        .transpose()?;
    Ok((addr, parsed, raw))
}

pub(crate) fn plan_conversation_head(
    key: &ConversationKey,
    subject: &str,
    previous: Option<&ConversationRecallManifest>,
    previous_raw: Option<Value>,
    turn_count: u64,
    last_sequence: u64,
) -> Result<PlannedIndexUpdate> {
    let next_rev = previous.map_or(1, |h| h.revision.saturating_add(1));
    let next = ConversationRecallManifest::build(
        next_rev,
        &key.memory_space_id,
        subject,
        &key.channel_id,
        &key.conversation_id,
        turn_count,
        last_sequence,
    )?;
    let addr = next.physical_key.clone();
    let val = to_json_value(&next)?;
    Ok((
        ConversationRecallManifest::NAMESPACE,
        addr,
        val,
        previous_raw,
    ))
}

pub(crate) fn plan_conversation_page(
    key: &ConversationKey,
    subject: &str,
    page_id: u64,
    previous: Option<&ConversationTranscriptPageIndex>,
    previous_raw: Option<Value>,
    entries: Vec<RecallIndexAddress>,
) -> Result<PlannedIndexUpdate> {
    let next_rev = previous.map_or(1, |p| p.revision.saturating_add(1));
    let next = ConversationTranscriptPageIndex::build(
        next_rev,
        &key.memory_space_id,
        subject,
        &key.channel_id,
        &key.conversation_id,
        &conversation_page_id(page_id),
        entries,
    )?;
    let addr = next.physical_key.clone();
    let val = to_json_value(&next)?;
    Ok((
        ConversationTranscriptPageIndex::NAMESPACE,
        addr,
        val,
        previous_raw,
    ))
}

pub(crate) fn plan_conversation_aux(
    key: &ConversationKey,
    subject: &str,
    turn_id: &str,
    previous: Option<&ConversationTranscriptAuxManifest>,
    previous_raw: Option<Value>,
    entries: Vec<RecallIndexAddress>,
) -> Result<PlannedIndexUpdate> {
    let next_rev = previous.map_or(1, |a| a.revision.saturating_add(1));
    let next = ConversationTranscriptAuxManifest::build(
        next_rev,
        &key.memory_space_id,
        subject,
        &key.channel_id,
        &key.conversation_id,
        turn_id,
        entries,
    )?;
    let addr = next.physical_key.clone();
    let val = to_json_value(&next)?;
    Ok((
        ConversationTranscriptAuxManifest::NAMESPACE,
        addr,
        val,
        previous_raw,
    ))
}

/// Visits one settled turn header at a time from a validated transcript page.
pub(crate) fn visit_page_headers(
    head: &ConversationRecallManifest,
    key: &ConversationKey,
    subject: &str,
    page_id: u64,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
    mut on_header: impl FnMut(TranscriptTurnHeader),
) -> Result<()> {
    if page_id >= head.page_count
        || head.memory_space_id != key.memory_space_id
        || head.channel_id != key.channel_id
        || head.conversation_id != key.conversation_id
        || head.mounted_subject_id != subject
    {
        return Err(Error::config(
            PAGE_STAGE,
            "requested page is outside the conversation head",
        ));
    }
    let address = page_storage_key(key, subject, page_id)?;
    let value = read(ConversationTranscriptPageIndex::NAMESPACE, &address)?
        .ok_or_else(|| Error::config(PAGE_STAGE, "conversation head references a missing page"))?;
    let page = decode_typed_recall_index::<ConversationTranscriptPageIndex>(&address, value)?;
    if page.memory_space_id != key.memory_space_id
        || page.channel_id != key.channel_id
        || page.conversation_id != key.conversation_id
        || page.mounted_subject_id != subject
        || page.page_id != conversation_page_id(page_id)
    {
        return Err(Error::config(
            PAGE_STAGE,
            "page scope differs from the conversation head",
        ));
    }
    let expected_count = if page_id == head.active_page_id {
        head.active_page_entry_count
    } else {
        CONVERSATION_TRANSCRIPT_PAGE_SIZE
    };
    if page.entries.len() != expected_count {
        return Err(Error::config(
            PAGE_STAGE,
            "page entry count differs from the conversation head",
        ));
    }
    let first = page_id
        .checked_mul(CONVERSATION_TRANSCRIPT_PAGE_SIZE as u64)
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| Error::config_code(PAGE_STAGE, "page_sequence_overflow"))?;
    let mut seen = [false; CONVERSATION_TRANSCRIPT_PAGE_SIZE];
    for entry in page.entries {
        if entry.kind != RecallIndexAddressKind::Json
            || entry.namespace != CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        {
            return Err(Error::config(
                PAGE_STAGE,
                "page contains a non-transcript owner",
            ));
        }
        let value = read(&entry.namespace, &entry.key)?
            .ok_or_else(|| Error::config(PAGE_STAGE, "indexed transcript owner is missing"))?;
        let expected = RecallIndexAddress::json(
            &entry.namespace,
            &entry.key,
            entry.revision,
            entry.updated_at,
            &value,
        )?;
        let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value(value)
            .map_err(|e| Error::config(PAGE_STAGE, e.to_string()))?;
        header.validate_header()?;
        if expected.content_sha256 != entry.content_sha256
            || header.turn_phase.is_open()
            || header.key != *key
            || header.mounted_subject_id != subject
            || header.storage_key() != entry.key
        {
            return Err(Error::config(
                PAGE_STAGE,
                "transcript owner binding differs from its page",
            ));
        }
        let slot = header
            .turn_seq
            .checked_sub(first)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| seen[..expected_count].get_mut(n))
            .ok_or_else(|| {
                Error::config(PAGE_STAGE, "page contains a sequence gap or duplicate")
            })?;
        if std::mem::replace(slot, true) {
            return Err(Error::config(
                PAGE_STAGE,
                "page contains a sequence gap or duplicate",
            ));
        }
        on_header(header);
    }
    Ok(())
}

pub(crate) fn load_validated_page_headers_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
    head: &ConversationRecallManifest,
    page_id: u64,
) -> Result<Vec<TranscriptTurnHeader>> {
    let mut headers = Vec::new();
    visit_page_headers(
        head,
        key,
        subject,
        page_id,
        |ns, k| snap.get_json(ns, k),
        |h| headers.push(h),
    )?;
    headers.sort_by_key(|h| h.turn_seq);
    Ok(headers)
}

pub(crate) fn load_turn_items_in_snapshot(
    snap: &dyn StorageSnapshot,
    subject_id: &str,
    header: &TranscriptTurnHeader,
) -> Result<Vec<TranscriptItemRecord>> {
    if header.item_count == 0 {
        return Ok(Vec::new());
    }
    if header.first_item_seq == 0 || header.first_item_seq > header.last_item_seq {
        return Err(Error::config_code(OPS_STAGE, "incomplete_turn_items"));
    }
    let start_key =
        TranscriptItemRecord::storage_key_for(&header.key, subject_id, header.first_item_seq);
    let end_key =
        TranscriptItemRecord::storage_key_for(&header.key, subject_id, header.last_item_seq);
    let rows =
        snap.list_json_range(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &start_key, &end_key)?;
    let mut items = Vec::with_capacity(rows.len());
    for (key, raw) in rows {
        let item: TranscriptItemRecord = decode_json_value(raw)?;
        verify_loaded_item(&item, header, &key)?;
        items.push(item);
    }
    if items.len() as u64 != header.item_count {
        return Err(Error::config_code(OPS_STAGE, "incomplete_turn_items"));
    }
    Ok(items)
}

pub(crate) fn verify_loaded_item(
    item: &TranscriptItemRecord,
    header: &TranscriptTurnHeader,
    key: &str,
) -> Result<()> {
    if item.key != header.key
        || item.mounted_subject_id != header.mounted_subject_id
        || item.turn_id != header.turn_id
        || item.turn_seq != header.turn_seq
        || item.storage_key() != key
    {
        return Err(Error::config_code(
            OPS_STAGE,
            "transcript_item_binding_mismatch",
        ));
    }
    item.validate_item()
}

pub(crate) fn load_and_project_turn_record_in_snapshot(
    snap: &dyn StorageSnapshot,
    header: &TranscriptTurnHeader,
) -> Result<TranscriptTurnRecord> {
    let items = load_turn_items_in_snapshot(snap, &header.mounted_subject_id, header)?;
    project_settled_turn_record(header, &items, |blob_key| {
        snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
    })
}

pub(crate) fn load_validated_page_records_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
    head: &ConversationRecallManifest,
    page_id: u64,
) -> Result<Vec<TranscriptTurnRecord>> {
    let headers = load_validated_page_headers_in_snapshot(snap, key, subject, head, page_id)?;
    headers
        .iter()
        .map(|h| load_and_project_turn_record_in_snapshot(snap, h))
        .collect()
}

pub(crate) fn list_settled_turn_headers_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
) -> Result<Vec<TranscriptTurnHeader>> {
    let (_, Some(head), _) = load_conversation_recall_manifest_in_snapshot(snap, key, subject)?
    else {
        return Ok(Vec::new());
    };
    let mut all = Vec::new();
    for pid in 0..head.page_count {
        all.extend(load_validated_page_headers_in_snapshot(
            snap, key, subject, &head, pid,
        )?);
    }
    Ok(all)
}

pub(crate) fn load_catalog_head_exact_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
) -> Result<Option<ConversationCatalogHead>> {
    let Some(raw) = snap.get_json(
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        &catalog_head_key(key, subject),
    )?
    else {
        return Ok(None);
    };
    let head: ConversationCatalogHead = bm_core::compact_runtime::json::from_value(raw)
        .map_err(|e| Error::config(CATALOG_STAGE, e.to_string()))?;
    head.validate()?;
    if &head.key != key || head.mounted_subject_id != subject {
        return Err(Error::config(
            CATALOG_STAGE,
            "catalog row identity differs from its address",
        ));
    }
    Ok(Some(head))
}

pub(crate) fn load_catalog_state_in_snapshot(
    snap: &dyn StorageSnapshot,
    space: &str,
    subject: &str,
    channel: Option<&str>,
) -> Result<Option<TranscriptCatalogState>> {
    let Some(raw) = snap.get_json(
        TRANSCRIPT_CATALOG_STATE_NAMESPACE,
        &catalog_state_key(space, subject, channel),
    )?
    else {
        return Ok(None);
    };
    let state: TranscriptCatalogState = bm_core::compact_runtime::json::from_value(raw)
        .map_err(|e| Error::config(CATALOG_STAGE, e.to_string()))?;
    state.validate(space, subject, channel)?;
    Ok(Some(state))
}

pub(crate) fn participation(
    head: &ConversationCatalogHead,
    view: TranscriptReplayView,
) -> (bool, bool) {
    let stats = head.catalog_disclosure(view);
    let active = stats.active.turn_count > 0;
    (active, active || stats.archived.turn_count > 0)
}

#[derive(Default)]
struct CatalogChanges {
    inserted: u64,
    replaces_existing: bool,
    disclosed_change: bool,
    active: i64,
    active_or_archived: i64,
    owner_active: i64,
    owner_any: i64,
}

impl CatalogChanges {
    fn record(
        &mut self,
        before: Option<&ConversationCatalogHead>,
        after: &ConversationCatalogHead,
    ) {
        let delta = |view| {
            let prior = before
                .map(|head| participation(head, view))
                .unwrap_or_default();
            let next = participation(after, view);
            (
                i64::from(next.0) - i64::from(prior.0),
                i64::from(next.1) - i64::from(prior.1),
            )
        };
        let (active, any) = delta(TranscriptReplayView::HostUi);
        let (owner_active, owner_any) = delta(TranscriptReplayView::RawOwnerOnly);
        self.active += active;
        self.active_or_archived += any;
        self.owner_active += owner_active;
        self.owner_any += owner_any;
        self.replaces_existing |= before.is_some();
        self.inserted += u64::from(before.is_none());
        self.disclosed_change |= before.map(|head| head.disclosed).unwrap_or_default()
            != after.disclosed
            || before.is_some_and(|head| {
                head.content_generation != after.content_generation
                    && after.disclosed.last_observed_at(true).is_some()
            });
    }
}

pub(crate) fn plan_catalog_updates_in_snapshot(
    snap: &dyn StorageSnapshot,
    heads: &[ConversationCatalogHead],
) -> Result<Vec<PlannedIndexUpdate>> {
    let first = heads
        .first()
        .ok_or_else(|| Error::config(CATALOG_STAGE, "empty catalog update"))?;
    let space = first.key.memory_space_id.as_str();
    let subject = first.mounted_subject_id.as_str();
    let mut plans = Vec::new();
    let mut scopes = BTreeMap::<Option<&str>, CatalogChanges>::new();
    let mut keys = BTreeSet::new();
    for head in heads {
        let key = catalog_head_key(&head.key, subject);
        if head.key.memory_space_id != space
            || head.mounted_subject_id != subject
            || !keys.insert(key.clone())
        {
            return Err(Error::config(
                CATALOG_STAGE,
                "inconsistent or duplicate catalog owner in one update",
            ));
        }
        let before = load_catalog_head_exact_in_snapshot(snap, &head.key, subject)?;
        let affected_channel = head.key.channel_id.as_str();
        let mut head = head.clone();
        let prior = before.as_ref().map(|h| h.disclosed).unwrap_or_default();
        head.disclosed_revision = before
            .as_ref()
            .map_or(0, |h| h.disclosed_revision)
            .checked_add(u64::from(prior != head.disclosed))
            .ok_or_else(|| {
                Error::config(CATALOG_STAGE, "disclosed directory revision exhausted")
            })?;
        for channel in [None, Some(affected_channel)] {
            scopes
                .entry(channel)
                .or_default()
                .record(before.as_ref(), &head);
        }
        plans.push((
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            key,
            encode_catalog(&head)?,
            before.as_ref().map(encode_catalog).transpose()?,
        ));
    }
    for (channel, changes) in scopes {
        let before = load_catalog_state_in_snapshot(snap, space, subject, channel)?;
        if before.is_none() && changes.replaces_existing {
            return Err(Error::config(
                CATALOG_STAGE,
                "existing conversation is missing its catalog state",
            ));
        }
        let mut state = before.clone().unwrap_or_else(|| TranscriptCatalogState {
            memory_space_id: space.into(),
            mounted_subject_id: subject.into(),
            channel_id: channel.map(String::from),
            revision: 0,
            entry_count: 0,
            disclosed_revision: 0,
            owner_active_count: 0,
            owner_active_or_archived_count: 0,
            active_count: 0,
            active_or_archived_count: 0,
        });
        let invalid = || Error::config(CATALOG_STAGE, "invalid catalog count delta");
        state.entry_count = state
            .entry_count
            .checked_add(changes.inserted)
            .ok_or_else(invalid)?;
        state.owner_active_count = state
            .owner_active_count
            .checked_add_signed(changes.owner_active)
            .ok_or_else(invalid)?;
        state.owner_active_or_archived_count = state
            .owner_active_or_archived_count
            .checked_add_signed(changes.owner_any)
            .ok_or_else(invalid)?;
        state.disclosed_revision = state
            .disclosed_revision
            .checked_add(u64::from(changes.disclosed_change))
            .ok_or_else(invalid)?;
        state.active_count = state
            .active_count
            .checked_add_signed(changes.active)
            .ok_or_else(invalid)?;
        state.active_or_archived_count = state
            .active_or_archived_count
            .checked_add_signed(changes.active_or_archived)
            .ok_or_else(invalid)?;
        state.revision = state
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::config(CATALOG_STAGE, "catalog revision exhausted"))?;
        state.validate(space, subject, channel)?;
        plans.push((
            TRANSCRIPT_CATALOG_STATE_NAMESPACE,
            catalog_state_key(space, subject, channel),
            encode_catalog(&state)?,
            before.as_ref().map(encode_catalog).transpose()?,
        ));
    }
    Ok(plans)
}

pub(crate) use super::keyring::{load_query_keyring_with_reader, plan_query_keyring_in_snapshot};

fn encode_catalog<T: serde::Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| Error::config(CATALOG_STAGE, e.to_string()))
}
