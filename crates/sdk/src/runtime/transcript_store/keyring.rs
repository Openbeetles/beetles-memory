//! Query keyring management and raw-deletion / auxiliary-manifest membership verification.

use bm_core::memory::{
    ConversationKey, DerivedMemoryRef, SubjectWorkingContinuityV1, TranscriptAttrEnvelope,
    TranscriptLifecycleState, TranscriptTurnHeader, SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::index::{
    ConversationTranscriptAuxManifest, RecallIndexAddress, TypedRecallIndex,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::error::StoreMountMode;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::cursor::{fresh_keyring, TranscriptQueryKeyringV1};
use super::keyring_and_pages::aux_storage_key;
use super::keys::{
    exact_derived_owner_subject, keyring_key, transcript_attr_storage_key,
    transcript_attr_storage_key_prefix, transcript_derived_ref_storage_key,
    validate_derived_ref_matches_key,
};
use super::message_index::PlannedIndexUpdate;
use super::{current_unix_secs, TranscriptStore};

pub(crate) fn stored_query_keyring_with_reader(
    memory_space_id: &str,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<Option<TranscriptQueryKeyringV1>> {
    let key = keyring_key(memory_space_id);
    let Some(value) = read_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &key)? else {
        return Ok(None);
    };
    let keyring: TranscriptQueryKeyringV1 = bm_core::compact_runtime::json::from_value(value)
        .map_err(|error| {
            Error::config("conversation_transcript_query_cursor", error.to_string())
        })?;
    keyring.validate_for_memory_space(memory_space_id)?;
    Ok(Some(keyring))
}

pub(crate) fn load_query_keyring_with_reader(
    memory_space_id: &str,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<TranscriptQueryKeyringV1> {
    stored_query_keyring_with_reader(memory_space_id, read_json)?.ok_or_else(|| {
        Error::config(
            "conversation_transcript_query_cursor",
            "query keyring is missing",
        )
    })
}

pub(crate) fn plan_query_keyring_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    now: u64,
) -> Result<Option<PlannedIndexUpdate>> {
    let key = keyring_key(memory_space_id);
    let before = snap.get_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &key)?;
    let previous = before
        .as_ref()
        .map(|value| {
            bm_core::compact_runtime::json::from_value_ref::<TranscriptQueryKeyringV1>(value)
        })
        .transpose()
        .map_err(|error| {
            Error::config("conversation_transcript_query_cursor", error.to_string())
        })?;
    if let Some(existing) = previous.as_ref() {
        existing.validate_for_memory_space(memory_space_id)?;
        if existing.current.expires_at > now.saturating_add(604_800) {
            if existing
                .previous
                .as_ref()
                .is_some_and(|k| k.expires_at <= now)
            {
                let mut pruned = existing.clone();
                pruned.previous = None;
                return Ok(Some((
                    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                    key,
                    bm_core::compact_runtime::json::to_value(pruned).map_err(|e| {
                        Error::config("conversation_transcript_query_cursor", e.to_string())
                    })?,
                    before,
                )));
            }
            return Ok(None);
        }
    }
    let mut keyring = fresh_keyring(memory_space_id, now)?;
    if let Some(previous) = previous {
        keyring.incarnation = previous.incarnation;
        keyring.previous = Some(previous.current).filter(|k| k.expires_at > now);
    }
    Ok(Some((
        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
        key,
        bm_core::compact_runtime::json::to_value(keyring)
            .map_err(|e| Error::config("conversation_transcript_query_cursor", e.to_string()))?,
        before,
    )))
}

impl TranscriptStore {
    pub(crate) fn ensure_query_keyring(
        &self,
        memory_space_id: &str,
    ) -> Result<TranscriptQueryKeyringV1> {
        let now = current_unix_secs().max(1);
        if self.storage().open_report().mount_mode == StoreMountMode::ReadOnlyCapacity {
            if let Some(ring) = self.storage().with_snapshot(|snap| {
                stored_query_keyring_with_reader(memory_space_id, &mut |ns, k| snap.get_json(ns, k))
            })? {
                if ring.current.expires_at > now {
                    return Ok(ring);
                }
            }
            return Ok(self.mount_cursor_seed().keyring(memory_space_id, now));
        }
        let _guard = self.lock_write()?;
        let planned = self
            .storage()
            .with_snapshot(|snap| plan_query_keyring_in_snapshot(snap, memory_space_id, now))?;
        if let Some((ns, k, v, before)) = planned {
            let mut batch =
                WriteBatch::new(format!("transcript-keyring-rotate:{memory_space_id}:{now}"));
            batch.preconditions.push(match before {
                Some(expected) => Precondition::JsonExact {
                    namespace: ns.to_string(),
                    key: k.clone(),
                    expected,
                },
                None => Precondition::JsonAbsent {
                    namespace: ns.to_string(),
                    key: k.clone(),
                },
            });
            batch.mutations.push(Mutation::PutJson {
                namespace: ns.to_string(),
                key: k,
                value: v,
            });
            self.storage().commit(batch)?;
        }
        self.storage().with_snapshot(|snap| {
            load_query_keyring_with_reader(memory_space_id, &mut |ns, k| snap.get_json(ns, k))
        })
    }
}

pub(crate) fn verify_raw_deleted_header(
    header: &TranscriptTurnHeader,
    has_attr: impl FnOnce(&str, &str) -> Result<bool>,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    if header.lifecycle_state != TranscriptLifecycleState::RawDeleted {
        return Ok(());
    }
    let aux_key = aux_storage_key(&header.key, &header.mounted_subject_id, &header.turn_id)?;
    if let Some(value) = read(ConversationTranscriptAuxManifest::NAMESPACE, &aux_key)? {
        let aux: ConversationTranscriptAuxManifest =
            bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                Error::config(
                    "conversation_transcript_raw_deleted_closure",
                    error.to_string(),
                )
            })?;
        if aux
            .entries
            .iter()
            .any(|entry| entry.namespace == "conversation_transcript_attr")
        {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still indexes attrs",
            ));
        }
    }
    let prefix = transcript_attr_storage_key_prefix(&header.key, &header.mounted_subject_id);
    if has_attr(&prefix, &header.turn_id)? {
        return Err(Error::config(
            "conversation_transcript_raw_deleted_closure",
            "raw-deleted transcript still owns attr text",
        ));
    }
    let swc_key = bm_core::memory::subject_working_continuity_key(
        &header.key.memory_space_id,
        &header.mounted_subject_id,
    );
    if let Some(swc_val) = read(SUBJECT_WORKING_CONTINUITY_NAMESPACE, &swc_key)? {
        let swc: SubjectWorkingContinuityV1 = bm_core::compact_runtime::json::from_value(swc_val)
            .map_err(|e| {
            Error::config("conversation_transcript_raw_deleted_closure", e.to_string())
        })?;
        if swc.pulses.iter().any(|p| {
            p.source_channel_id == header.key.channel_id
                && p.source_conversation_id == header.key.conversation_id
                && p.source_turn_id == header.turn_id
        }) {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still has subject working continuity pulse",
            ));
        }
    }
    Ok(())
}

pub(crate) fn verify_attr_membership(
    attr: &TranscriptAttrEnvelope,
    subject: &str,
    key: &str,
    value: &Value,
    read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    let stage = "conversation_transcript_query_closure";
    if transcript_attr_storage_key(&attr.target.key, subject, attr) != key {
        return Err(Error::config_code(stage, "noncanonical_transcript_attr"));
    }
    let member = RecallIndexAddress::json(
        "conversation_transcript_attr",
        key,
        1,
        attr.updated_at,
        value,
    )?;
    verify_aux_member(
        &attr.target.key,
        subject,
        &attr.target.turn_id,
        &member,
        read,
    )
}

pub(crate) fn verify_derived_membership(
    key: &str,
    value: &Value,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    let stage = "conversation_transcript_derived_ref";
    let derived: DerivedMemoryRef = bm_core::compact_runtime::json::from_value_ref(value)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    let target = ConversationKey::new(
        &derived.source.memory_space_id,
        &derived.source.channel_id,
        &derived.source.conversation_id,
    )?;
    let subject = exact_derived_owner_subject(&derived)?;
    validate_derived_ref_matches_key(&target, &derived)?;
    if transcript_derived_ref_storage_key(&target, subject, &derived)? != key {
        return Err(Error::config_code(stage, "noncanonical_derived_ref"));
    }
    let owner_key =
        TranscriptTurnHeader::storage_key_for(&target, subject, &derived.source.turn_id);
    let owner = read(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &owner_key)?
        .ok_or_else(|| Error::config_code(stage, "missing_source_turn"))?;
    let owner: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value(owner)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    if owner.turn_phase.is_open()
        || owner.mounted_subject_id != subject
        || owner.key != target
        || owner.turn_id != derived.source.turn_id
    {
        return Err(Error::config_code(stage, "foreign_source_turn"));
    }
    let member = RecallIndexAddress::json(
        "conversation_transcript_derived_ref",
        key,
        1,
        derived.created_at,
        value,
    )?;
    verify_aux_member(&target, subject, &derived.source.turn_id, &member, read)
}

fn verify_aux_member(
    owner: &ConversationKey,
    subject: &str,
    turn: &str,
    member: &RecallIndexAddress,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<()> {
    let stage = "conversation_transcript_query_closure";
    let key = aux_storage_key(owner, subject, turn)?;
    let value = read(ConversationTranscriptAuxManifest::NAMESPACE, &key)?
        .ok_or_else(|| Error::config_code(stage, "missing_transcript_aux_membership"))?;
    let aux: ConversationTranscriptAuxManifest = bm_core::compact_runtime::json::from_value(value)
        .map_err(|e| Error::config(stage, e.to_string()))?;
    let mut matches = aux.entries.iter().filter(|entry| {
        entry.kind == member.kind && entry.namespace == member.namespace && entry.key == member.key
    });
    if !matches
        .next()
        .is_some_and(|entry| entry.content_sha256 == member.content_sha256)
        || matches.next().is_some()
    {
        return Err(Error::config_code(
            stage,
            "invalid_transcript_aux_membership",
        ));
    }
    Ok(())
}
