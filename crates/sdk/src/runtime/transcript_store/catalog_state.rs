//! Catalog state, accumulator, CAS fence, blob ownership, and open-turn snapshot scrubbing.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    transcript_message_is_query_index_eligible, ConversationCatalogHead, ConversationKey,
    ConversationMeta, MemoryEvidenceAuthority, PayloadRef, PrivateFactScope, TextBodyRef,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleAggregate,
    TranscriptLifecycleState, TranscriptLifecycleStats, TranscriptLocator,
    TranscriptRedactionState, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::runtime::recall_store::index::ConversationRecallManifest;
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::types::{Precondition, StoreSnapshot};
use crate::storage::MemoryStorage;

use super::keys::{is_valid_transcript_blob_key, KEY_STAGE};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranscriptCatalogState {
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub channel_id: Option<String>,
    pub revision: u64,
    pub entry_count: u64,
    pub disclosed_revision: u64,
    pub owner_active_count: u64,
    pub owner_active_or_archived_count: u64,
    pub active_count: u64,
    pub active_or_archived_count: u64,
}

impl TranscriptCatalogState {
    pub(crate) fn validate(&self, space: &str, subject: &str, channel: Option<&str>) -> Result<()> {
        if self.memory_space_id != space
            || self.mounted_subject_id != subject
            || self.channel_id.as_deref() != channel
            || self.revision == 0
            || self.disclosed_revision > self.revision
            || self.active_count > self.owner_active_count
            || self.active_or_archived_count > self.owner_active_or_archived_count
            || self.owner_active_count > self.owner_active_or_archived_count
            || self.owner_active_or_archived_count > self.entry_count
            || self.active_count > self.active_or_archived_count
            || self.active_or_archived_count > self.entry_count
        {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "invalid catalog scope or counts",
            ));
        }
        Ok(())
    }
}

pub(crate) fn message_locators_from_header(
    header: &TranscriptTurnHeader,
) -> Vec<TranscriptLocator> {
    use MemoryEvidenceAuthority::*;
    let Some(summary) = header.settled_summary.as_ref() else {
        return Vec::new();
    };
    summary
        .message_refs
        .iter()
        .filter(|m| {
            !matches!(
                m.authority,
                PrivateGardenInternal | SoulGovernance | OperatorDiagnostic | ExternalContent
            )
        })
        .map(|m| TranscriptLocator {
            key: header.key.clone(),
            mounted_subject_id: header.mounted_subject_id.clone(),
            turn_id: header.turn_id.clone(),
            message_id: Some(m.message_id.clone()),
            turn_sequence: header.turn_seq,
            observed_at: m.observed_at,
        })
        .collect()
}

pub(crate) fn message_locators(
    record: &TranscriptTurnRecord,
) -> Vec<(TranscriptLocator, &str, u64)> {
    record
        .input_messages
        .iter()
        .chain(record.assistant_messages.iter().map(|item| &item.message))
        .filter(|message| transcript_message_is_query_index_eligible(message))
        .map(|message| {
            (
                TranscriptLocator {
                    key: record.key.clone(),
                    mounted_subject_id: record.subject.clone(),
                    turn_id: record.turn_id.clone(),
                    message_id: Some(message.message_id.clone()),
                    turn_sequence: record.sequence,
                    observed_at: message.observed_at,
                },
                message.content.as_str(),
                message.sequence,
            )
        })
        .collect()
}

/// Folds identical conversation catalog metadata for live appends and offline rebuilds.
#[derive(Default)]
pub(crate) struct CatalogAccumulator {
    source_scope: Option<Box<PrivateFactScope>>,
    mixed_owners: bool,
    mixed_relationships: bool,
    turns: u64,
    messages: u64,
    lifecycle: TranscriptLifecycleAggregate,
    disclosed: bm_core::memory::TranscriptCatalogDisclosure,
    updated_at: u64,
}

impl CatalogAccumulator {
    pub(crate) fn from_head(head: &ConversationCatalogHead) -> Self {
        Self {
            source_scope: head.source_scope.clone(),
            mixed_owners: false,
            mixed_relationships: head.mixed_relationships,
            turns: head.turn_count,
            messages: head.message_count,
            lifecycle: head.lifecycle,
            disclosed: head.disclosed,
            updated_at: head.updated_at,
        }
    }

    pub(crate) fn add_header(&mut self, header: &TranscriptTurnHeader) -> Result<()> {
        if self.turns.checked_add(1) != Some(header.turn_seq) {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "nonconsecutive transcript sequence",
            ));
        }
        self.observe_header(header);
        Ok(())
    }

    pub(crate) fn observe_header(&mut self, header: &TranscriptTurnHeader) {
        use MemoryEvidenceAuthority::*;
        use TranscriptLifecycleState::*;
        if self.turns == 0 {
            self.source_scope = header.source_scope.clone();
        } else if self.source_scope != header.source_scope {
            match (self.source_scope.as_deref(), header.source_scope.as_deref()) {
                (Some(first), Some(current)) if first.same_account(current) => {
                    self.source_scope = Some(Box::new(first.account_partition()));
                    self.mixed_relationships = true;
                }
                _ => self.mixed_owners = true,
            }
        }
        self.turns += 1;
        self.updated_at = self.updated_at.max(header.updated_at);
        let (all, mut shown) = match header.lifecycle_state {
            Active => (&mut self.lifecycle.active, Some(&mut self.disclosed.active)),
            Archived => (
                &mut self.lifecycle.archived,
                Some(&mut self.disclosed.archived),
            ),
            Superseded => (&mut self.lifecycle.superseded, None),
            Masked => (&mut self.lifecycle.masked, None),
            RawDeleted => (&mut self.lifecycle.raw_deleted, None),
        };
        all.turn_count += 1;
        let host_ui_allowed = header.redaction_state == TranscriptRedactionState::RawAvailable
            && matches!(header.lifecycle_state, Active | Archived);
        let mut visible = false;
        if let Some(summary) = header.settled_summary.as_ref() {
            for msg in &summary.message_refs {
                self.messages += 1;
                count_message(all, msg.observed_at);
                if let Some(stats) = shown.as_deref_mut() {
                    if host_ui_allowed
                        && !msg.raw_deleted
                        && !matches!(
                            msg.authority,
                            PrivateGardenInternal | SoulGovernance | OperatorDiagnostic
                        )
                    {
                        count_message(stats, msg.observed_at);
                        visible = true;
                    }
                }
            }
        }
        if let Some(stats) = shown.filter(|_| visible) {
            stats.turn_count += 1;
        }
    }

    pub(crate) fn finish(
        self,
        manifest: &ConversationRecallManifest,
        generation: u64,
    ) -> Result<ConversationCatalogHead> {
        if self.mixed_owners {
            return Err(Error::config_code(
                "conversation_transcript_catalog_index",
                "conversation_owner_mismatch",
            ));
        }
        if self.turns != manifest.turn_count {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "turn count differs from authoritative head",
            ));
        }
        let head = ConversationCatalogHead {
            source_scope: self.source_scope,
            mixed_relationships: self.mixed_relationships,
            key: ConversationKey::new(
                &manifest.memory_space_id,
                &manifest.channel_id,
                &manifest.conversation_id,
            )?,
            mounted_subject_id: manifest.mounted_subject_id.clone(),
            revision: manifest.revision,
            head_digest: manifest.head_digest.clone(),
            turn_count: self.turns,
            message_count: self.messages,
            lifecycle: self.lifecycle,
            disclosed: self.disclosed,
            disclosed_revision: (self.disclosed.active.turn_count
                + self.disclosed.archived.turn_count)
                .min(manifest.revision),
            first_sequence: (self.turns != 0).then_some(1),
            last_sequence: (self.turns != 0).then_some(self.turns),
            content_generation: generation,
            index_generation: generation,
            updated_at: self.updated_at.max(1),
        };
        head.validate()?;
        Ok(head)
    }
}

fn count_message(stats: &mut TranscriptLifecycleStats, at: u64) {
    stats.message_count += 1;
    stats.first_observed_at = Some(stats.first_observed_at.map_or(at, |first| first.min(at)));
    stats.last_observed_at = Some(stats.last_observed_at.map_or(at, |last| last.max(at)));
}

pub(crate) struct LoadedTurnCasFence {
    pub storage_key: String,
    pub raw: Value,
    pub header: TranscriptTurnHeader,
}

impl LoadedTurnCasFence {
    pub(crate) fn into_exact_precondition(self) -> Precondition {
        TranscriptTurnCasFence::exact_precondition(self.storage_key, self.raw)
    }
}

pub(crate) struct TranscriptTurnCasFence;

impl TranscriptTurnCasFence {
    pub(crate) fn storage_key(key: &ConversationKey, subject_id: &str, turn_id: &str) -> String {
        TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id)
    }

    pub(crate) fn load_settled(
        storage: &MemoryStorage,
        key: &ConversationKey,
        subject_id: &str,
        turn_id: &str,
    ) -> Result<LoadedTurnCasFence> {
        storage.with_snapshot(|snap| {
            Self::read_settled_in_snapshot(snap, key, subject_id, turn_id, "transcript_cas_fence")
        })
    }

    pub(crate) fn read_settled_in_snapshot(
        snap: &dyn StorageSnapshot,
        key: &ConversationKey,
        subject_id: &str,
        turn_id: &str,
        stage: &'static str,
    ) -> Result<LoadedTurnCasFence> {
        let storage_key = Self::storage_key(key, subject_id, turn_id);
        let raw = snap
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &storage_key)?
            .ok_or_else(|| Error::conflict(stage, "source transcript turn is missing"))?;
        let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(&raw)
            .map_err(|error| Error::config(stage, error.to_string()))?;
        header.validate_header()?;
        if header.turn_phase.is_open()
            || header.key != *key
            || header.mounted_subject_id != subject_id
            || header.turn_id != turn_id
        {
            return Err(Error::conflict(
                stage,
                "source transcript turn header is open or scope-mismatched",
            ));
        }
        Ok(LoadedTurnCasFence {
            storage_key,
            raw,
            header,
        })
    }

    pub(crate) fn exact_precondition(storage_key: String, raw: Value) -> Precondition {
        Precondition::JsonExact {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: storage_key,
            expected: raw,
        }
    }
}

pub(crate) fn scoped_transcript_blob_owners(
    items: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, (u64, String)>> {
    let mut owners = BTreeMap::new();
    for raw in items.values() {
        let item: TranscriptItemRecord = bm_core::compact_runtime::json::from_value_ref(raw)
            .map_err(|e| Error::config(KEY_STAGE, e.to_string()))?;
        if item.lifecycle_state == TranscriptLifecycleState::RawDeleted {
            continue;
        }
        let mut insert_owner = |blob_key: &str, byte_len: u64, sha256: &str| -> Result<()> {
            if !is_valid_transcript_blob_key(blob_key) {
                return Err(Error::config_code(
                    KEY_STAGE,
                    "invalid_conversation_transcript_blob_key",
                ));
            }
            if owners
                .insert(blob_key.to_string(), (byte_len, sha256.to_string()))
                .is_some()
            {
                return Err(Error::config_code(
                    KEY_STAGE,
                    "duplicate_conversation_transcript_blob_owner",
                ));
            }
            Ok(())
        };
        match &item.payload {
            TranscriptItemPayload::UserMessage(body) => {
                if let TextBodyRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.text
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                if let TextBodyRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.text
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::ToolCall(body) => {
                if let PayloadRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.arguments_json
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::ToolResult(body) => {
                if let PayloadRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.output
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::SystemEvent(_) | TranscriptItemPayload::WorkMilestone(_) => {}
        }
    }
    Ok(owners)
}

pub(crate) fn scrub_open_v32_turns_from_snapshot(snapshot: &mut StoreSnapshot) -> Result<()> {
    let mut settled_turns = BTreeSet::new();
    let mut settled_max_item_seq: BTreeMap<(String, String, String, String), u64> = BTreeMap::new();
    if let Some(turns) = snapshot
        .json
        .get_mut(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
    {
        let prev = std::mem::take(turns);
        for (k, v) in prev {
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(&v)
                    .map_err(|e| Error::config(KEY_STAGE, e.to_string()))?;
            if header.turn_phase.is_open() {
                continue;
            }
            let conv = (
                header.key.memory_space_id.clone(),
                header.mounted_subject_id.clone(),
                header.key.channel_id.clone(),
                header.key.conversation_id.clone(),
            );
            let entry = settled_max_item_seq.entry(conv.clone()).or_insert(0);
            *entry = (*entry).max(header.last_item_seq);
            settled_turns.insert((conv.0, conv.1, conv.2, conv.3, header.turn_id));
            turns.insert(k, v);
        }
    }
    if let Some(items) = snapshot
        .json
        .get_mut(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
    {
        let prev = std::mem::take(items);
        for (k, v) in prev {
            let item: TranscriptItemRecord = bm_core::compact_runtime::json::from_value_ref(&v)
                .map_err(|e| Error::config(KEY_STAGE, e.to_string()))?;
            let id = (
                item.key.memory_space_id,
                item.mounted_subject_id,
                item.key.channel_id,
                item.key.conversation_id,
                item.turn_id,
            );
            if settled_turns.contains(&id) {
                items.insert(k, v);
            }
        }
    }
    if let Some(metas) = snapshot.json.get_mut(CONVERSATION_META_NAMESPACE) {
        for v in metas.values_mut() {
            let mut meta: ConversationMeta = bm_core::compact_runtime::json::from_value_ref(v)
                .map_err(|e| Error::config(KEY_STAGE, e.to_string()))?;
            if meta.active_turn_id.is_some() || meta.last_turn_seq > meta.last_settled_turn_seq {
                let conv = (
                    meta.key.memory_space_id.clone(),
                    meta.mounted_subject_id.clone(),
                    meta.key.channel_id.clone(),
                    meta.key.conversation_id.clone(),
                );
                meta.active_turn_id = None;
                meta.last_turn_seq = meta.last_settled_turn_seq;
                meta.last_item_seq = settled_max_item_seq.get(&conv).copied().unwrap_or(0);
                *v = bm_core::compact_runtime::json::to_value(&meta)
                    .map_err(|e| Error::config(KEY_STAGE, e.to_string()))?;
            }
        }
    }
    let owners = snapshot
        .json
        .get(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
        .map(scoped_transcript_blob_owners)
        .transpose()?
        .unwrap_or_default();
    if let Some(blobs) = snapshot
        .blobs
        .get_mut(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE)
    {
        blobs.retain(|k, _| owners.contains_key(k));
    }
    Ok(())
}
