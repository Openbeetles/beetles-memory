//! Verified auxiliary transcript reads (`list_transcript_attrs`, `list_derived_memory_refs`,
//! and `inspect_repair_records`) over single point-in-time `MemoryStorage` snapshots.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    ConversationKey, DerivedMemoryRef, TranscriptAttrEnvelope, TranscriptRepairInspection,
    TranscriptRepairIssue, TranscriptRepairIssueKind,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::index::{
    decode_typed_recall_index, ConversationTranscriptAuxManifest, RecallIndexAddress,
    RecallIndexAddressKind, CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
};
use crate::runtime::transcript_store::keyring_and_pages::{
    load_conversation_aux_in_snapshot, load_conversation_recall_manifest_in_snapshot,
    load_validated_page_records_in_snapshot,
};
use crate::runtime::transcript_store::keys::{
    exact_derived_owner_subject, transcript_attr_storage_key, transcript_derived_ref_storage_key,
    validate_derived_ref_matches_key,
};
use crate::storage::MemoryStorage;

use super::transcript_store_adapter::{
    get_validated_turn_in_snapshot, list_validated_turns_in_snapshot, validate_manifest_subject,
};

fn transcript_attr_repair_target_from_value(value: &Value) -> (String, Option<String>) {
    let Some(target) = value.get("target") else {
        return ("*".to_string(), None);
    };
    let turn_id = target
        .get("turn_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("*")
        .to_string();
    let message_id = target
        .get("message_id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);
    (turn_id, message_id)
}

pub(super) fn list_transcript_attrs_in_storage(
    storage: &MemoryStorage,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: Option<&str>,
) -> Result<Vec<TranscriptAttrEnvelope>> {
    storage.with_snapshot(|snap| {
        let turns = match turn_id {
            Some(tid) => get_validated_turn_in_snapshot(snap, key, mounted_subject_id, tid)?
                .into_iter()
                .collect::<Vec<_>>(),
            None => list_validated_turns_in_snapshot(snap, key, mounted_subject_id, usize::MAX)?,
        };
        let mut attrs = Vec::new();
        for turn in turns {
            let (_, manifest, _) =
                load_conversation_aux_in_snapshot(snap, key, mounted_subject_id, &turn.turn_id)?;
            let Some(manifest) = manifest else {
                continue;
            };
            if manifest.memory_space_id != key.memory_space_id
                || manifest.mounted_subject_id != mounted_subject_id
                || manifest.channel_id != key.channel_id
                || manifest.conversation_id != key.conversation_id
                || manifest.turn_id != turn.turn_id
            {
                return Err(Error::config(
                    "conversation_transcript_aux",
                    "transcript aux scope differs from its target turn",
                ));
            }
            for entry in &manifest.entries {
                if entry.kind != RecallIndexAddressKind::Json
                    || entry.namespace != "conversation_transcript_attr"
                {
                    continue;
                }
                let value = snap
                    .get_json("conversation_transcript_attr", &entry.key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_aux",
                            "indexed transcript attr owner is missing",
                        )
                    })?;
                let attr: TranscriptAttrEnvelope =
                    bm_core::compact_runtime::json::from_value_ref(&value).map_err(|error| {
                        Error::config("conversation_transcript_aux", error.to_string())
                    })?;
                let expected_address = RecallIndexAddress::json(
                    "conversation_transcript_attr",
                    &entry.key,
                    entry.revision,
                    entry.updated_at,
                    &value,
                )?;
                if expected_address.content_sha256 != entry.content_sha256
                    || attr.target.key != *key
                    || attr.target.turn_id != turn.turn_id
                    || transcript_attr_storage_key(key, mounted_subject_id, &attr) != entry.key
                {
                    return Err(Error::config(
                        "conversation_transcript_aux",
                        "transcript attr owner binding differs from its turn aux",
                    ));
                }
                attr.validate_for_record(&turn)?;
                attrs.push(attr);
            }
        }
        attrs.compact_sort_by(|left, right| {
            left.target
                .turn_id
                .cmp(&right.target.turn_id)
                .then_with(|| left.target.message_id.cmp(&right.target.message_id))
                .then_with(|| left.created_at.cmp(&right.created_at))
                .then_with(|| left.attr_id.cmp(&right.attr_id))
        });
        Ok(attrs)
    })
}

pub(super) fn inspect_repair_records_in_storage(
    storage: &MemoryStorage,
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> Result<TranscriptRepairInspection> {
    storage.with_snapshot(|snap| {
        let (_, head, _) =
            load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
        let mut inspection = TranscriptRepairInspection::default();
        if let Some(head) = head {
            validate_manifest_subject(&head, mounted_subject_id)?;
            for page_id in 0..head.page_count {
                inspection.turns.extend(load_validated_page_records_in_snapshot(
                    snap,
                    key,
                    mounted_subject_id,
                    &head,
                    page_id,
                )?);
            }
        }
        inspection.checked_turns = inspection.turns.len();
        for (aux_key, aux_value) in
            snap.list_json_prefix(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, "")?
        {
            let aux = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                &aux_key, aux_value,
            )?;
            if aux.memory_space_id != key.memory_space_id
                || aux.mounted_subject_id != mounted_subject_id
                || aux.channel_id != key.channel_id
                || aux.conversation_id != key.conversation_id
            {
                continue;
            }
            for entry in &aux.entries {
                let Some(value) = snap.get_json(&entry.namespace, &entry.key)? else {
                    inspection.issues.push(TranscriptRepairIssue {
                        kind: TranscriptRepairIssueKind::CorruptRecord,
                        turn_id: aux.turn_id.clone(),
                        message_id: None,
                        derived_ref: None,
                        reason: format!(
                            "conversation_aux_owner_missing:{}:{}",
                            entry.namespace, entry.key
                        ),
                    });
                    continue;
                };
                match entry.namespace.as_str() {
                    "conversation_transcript_attr" => {
                        inspection.checked_attrs = inspection.checked_attrs.saturating_add(1);
                        match bm_core::compact_runtime::json::from_value_ref::<
                            TranscriptAttrEnvelope,
                        >(&value)
                        {
                            Ok(attr)
                                if attr.target.key == *key
                                    && attr.target.turn_id == aux.turn_id
                                    && transcript_attr_storage_key(
                                        key,
                                        mounted_subject_id,
                                        &attr,
                                    ) == entry.key =>
                            {
                                inspection.attrs.push(attr);
                            }
                            Ok(attr) => inspection.issues.push(TranscriptRepairIssue {
                                kind: TranscriptRepairIssueKind::MismatchedAttrSourceKey,
                                turn_id: attr.target.turn_id,
                                message_id: attr.target.message_id,
                                derived_ref: None,
                                reason: "transcript_attr_owner_scope_or_storage_key_mismatch"
                                    .to_string(),
                            }),
                            Err(error) => {
                                let (turn_id, message_id) =
                                    transcript_attr_repair_target_from_value(&value);
                                inspection.issues.push(TranscriptRepairIssue {
                                    kind:
                                        TranscriptRepairIssueKind::CorruptTranscriptAttrRecord,
                                    turn_id,
                                    message_id,
                                    derived_ref: None,
                                    reason: format!("transcript_attr_decode_failed:{error}"),
                                });
                            }
                        }
                    }
                    "conversation_transcript_derived_ref" => {
                        inspection.checked_derived_refs =
                            inspection.checked_derived_refs.saturating_add(1);
                        match bm_core::compact_runtime::json::from_value::<DerivedMemoryRef>(
                            value,
                        ) {
                            Ok(derived)
                                if validate_derived_ref_matches_key(key, &derived).is_ok()
                                    && derived.source.turn_id == aux.turn_id
                                    && exact_derived_owner_subject(&derived).ok()
                                        == Some(mounted_subject_id)
                                    && transcript_derived_ref_storage_key(
                                        key,
                                        mounted_subject_id,
                                        &derived,
                                    )
                                    .ok()
                                    .as_deref()
                                        == Some(entry.key.as_str()) =>
                            {
                                inspection.derived_refs.push(derived);
                            }
                            Ok(derived) => inspection.issues.push(TranscriptRepairIssue {
                                kind: TranscriptRepairIssueKind::MismatchedSourceKey,
                                turn_id: derived.source.turn_id.clone(),
                                message_id: derived.source.message_id.clone(),
                                derived_ref: Some(derived),
                                reason: "derived_memory_ref_owner_scope_or_storage_key_mismatch"
                                    .to_string(),
                            }),
                            Err(error) => inspection.issues.push(TranscriptRepairIssue {
                                kind: TranscriptRepairIssueKind::CorruptRecord,
                                turn_id: aux.turn_id.clone(),
                                message_id: None,
                                derived_ref: None,
                                reason: format!("derived_memory_ref_decode_failed:{error}"),
                            }),
                        }
                    }
                    _ => inspection.issues.push(TranscriptRepairIssue {
                        kind: TranscriptRepairIssueKind::CorruptRecord,
                        turn_id: aux.turn_id.clone(),
                        message_id: None,
                        derived_ref: None,
                        reason: format!(
                            "conversation_aux_contains_non_aux_owner:{}",
                            entry.namespace
                        ),
                    }),
                }
            }
        }
        Ok(inspection)
    })
}

pub(super) fn list_derived_memory_refs_in_storage(
    storage: &MemoryStorage,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: Option<&str>,
) -> Result<Vec<DerivedMemoryRef>> {
    storage.with_snapshot(|snap| {
        let turns = match turn_id {
            Some(tid) => get_validated_turn_in_snapshot(snap, key, mounted_subject_id, tid)?
                .into_iter()
                .collect::<Vec<_>>(),
            None => list_validated_turns_in_snapshot(snap, key, mounted_subject_id, usize::MAX)?,
        };
        let mut refs = Vec::new();
        for turn in turns {
            let (_, manifest, _) =
                load_conversation_aux_in_snapshot(snap, key, mounted_subject_id, &turn.turn_id)?;
            let Some(manifest) = manifest else {
                continue;
            };
            if manifest.memory_space_id != key.memory_space_id
                || manifest.mounted_subject_id != mounted_subject_id
                || manifest.channel_id != key.channel_id
                || manifest.conversation_id != key.conversation_id
                || manifest.turn_id != turn.turn_id
            {
                return Err(Error::config(
                    "conversation_transcript_aux",
                    "transcript aux scope differs from its target turn",
                ));
            }
            for entry in &manifest.entries {
                if entry.kind != RecallIndexAddressKind::Json
                    || entry.namespace != "conversation_transcript_derived_ref"
                {
                    continue;
                }
                let value = snap
                    .get_json("conversation_transcript_derived_ref", &entry.key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_aux",
                            "indexed transcript derived owner is missing",
                        )
                    })?;
                let derived: DerivedMemoryRef =
                    bm_core::compact_runtime::json::from_value_ref(&value).map_err(|error| {
                        Error::config("conversation_transcript_aux", error.to_string())
                    })?;
                let expected_address = RecallIndexAddress::json(
                    "conversation_transcript_derived_ref",
                    &entry.key,
                    entry.revision,
                    entry.updated_at,
                    &value,
                )?;
                validate_derived_ref_matches_key(key, &derived)?;
                if expected_address.content_sha256 != entry.content_sha256
                    || derived.source.turn_id != turn.turn_id
                    || exact_derived_owner_subject(&derived)? != mounted_subject_id
                    || transcript_derived_ref_storage_key(key, mounted_subject_id, &derived)?
                        != entry.key
                {
                    return Err(Error::config(
                        "conversation_transcript_aux",
                        "transcript derived owner binding differs from its turn aux",
                    ));
                }
                refs.push(derived);
            }
        }
        refs.compact_sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.store_key.cmp(&right.store_key))
                .then_with(|| left.source.turn_id.cmp(&right.source.turn_id))
                .then_with(|| left.source.message_id.cmp(&right.source.message_id))
        });
        Ok(refs)
    })
}
