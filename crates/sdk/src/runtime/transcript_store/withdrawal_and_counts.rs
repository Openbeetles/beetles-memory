//! Governance source message counting, projected turn loading, and staged visual withdrawal.

use std::collections::BTreeMap;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    ConversationCatalogHead, ConversationKey, DerivedMemoryRef, TranscriptAttrEnvelope,
    TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};

use crate::runtime::recall_store::index::{RecallIndexAddress, RecallIndexAddressKind};
use crate::runtime::transcript_store::keys::{
    catalog_head_key, exact_derived_owner_subject, transcript_attr_storage_key,
    transcript_derived_ref_storage_key, validate_derived_ref_matches_key,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
};
use crate::storage::types::Precondition;

use super::keyring_and_pages::{
    conversation_page_for_sequence, load_and_project_turn_record_in_snapshot,
    load_catalog_head_exact_in_snapshot, load_conversation_aux_in_snapshot,
    load_conversation_recall_manifest_in_snapshot, load_validated_page_headers_in_snapshot,
    load_validated_page_records_in_snapshot,
};
use super::{decode_json_value, TranscriptStore};

impl TranscriptStore {
    /// Cumulative raw message position at the leased source turn.
    pub(crate) fn governance_source_message_count(
        &self,
        source: &TranscriptTurnRecord,
    ) -> Result<usize> {
        self.storage()
            .with_snapshot(|snap| governance_source_message_count_in_snapshot(snap, source))
    }

    /// Loads and projects a single settled or open transcript turn record for `header`.
    pub(crate) fn load_and_project_turn_record(
        &self,
        header: &TranscriptTurnHeader,
    ) -> Result<TranscriptTurnRecord> {
        self.storage()
            .with_snapshot(|snap| load_and_project_turn_record_in_snapshot(snap, header))
    }

    /// Plans multi-conversation catalog/head preconditions and turn loads for a visual
    /// withdrawal without committing yet (so callers can compose into a single Soul withdrawal).
    pub(crate) fn plan_visual_transcript_withdrawal_in_snapshot(
        snap: &dyn StorageSnapshot,
        turns: &[(ConversationKey, String, String)],
    ) -> Result<(
        Vec<TranscriptTurnRecord>,
        Vec<Precondition>,
        BTreeMap<(String, String), ConversationCatalogHead>,
    )> {
        let mut records = Vec::with_capacity(turns.len());
        let mut preconditions = Vec::new();
        let mut heads = BTreeMap::new();
        let mut pinned_heads = std::collections::BTreeSet::new();
        for (key, subject, turn_id) in turns {
            let turn_key = TranscriptTurnHeader::storage_key_for(key, subject, turn_id);
            let Some(raw) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            else {
                preconditions.push(Precondition::JsonAbsent {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key,
                });
                continue;
            };
            let header: TranscriptTurnHeader = decode_json_value(raw.clone())?;
            preconditions.push(Precondition::JsonExact {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key,
                expected: raw,
            });
            let head_key = catalog_head_key(key, subject);
            if pinned_heads.insert(head_key.clone()) {
                let raw_head = snap.get_json(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, &head_key)?;
                preconditions.push(match raw_head {
                    Some(expected) => Precondition::JsonExact {
                        namespace: TRANSCRIPT_CATALOG_HEAD_NAMESPACE.to_string(),
                        key: head_key,
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: TRANSCRIPT_CATALOG_HEAD_NAMESPACE.to_string(),
                        key: head_key,
                    },
                });
            }
            if let Some(head) = load_catalog_head_exact_in_snapshot(snap, key, subject)? {
                heads
                    .entry((key.storage_key(), subject.clone()))
                    .or_insert(head);
            }
            records.push(load_and_project_turn_record_in_snapshot(snap, &header)?);
        }
        Ok((records, preconditions, heads))
    }
}

pub(crate) fn governance_source_message_count_in_snapshot(
    snap: &dyn StorageSnapshot,
    source: &TranscriptTurnRecord,
) -> Result<usize> {
    let stage = "governance_source_snapshot";
    let head = load_catalog_head_exact_in_snapshot(snap, &source.key, &source.subject)?
        .ok_or_else(|| {
            Error::config(
                stage,
                "source transcript is missing its conversation catalog",
            )
        })?;
    let end = head
        .last_sequence
        .ok_or_else(|| Error::config(stage, "source conversation has no final sequence"))?;
    if source.sequence == 0 || source.sequence > end {
        return Err(Error::config(
            stage,
            "leased source is outside the conversation catalog",
        ));
    }
    let count = if source.sequence == end {
        head.message_count
    } else {
        let (_, manifest, _) =
            load_conversation_recall_manifest_in_snapshot(snap, &source.key, &source.subject)?;
        let manifest = manifest
            .ok_or_else(|| Error::config(stage, "source conversation manifest is missing"))?;
        if manifest.revision != head.revision || manifest.head_digest != head.head_digest {
            return Err(Error::conflict(
                stage,
                "source conversation changed while reading the extraction position",
            ));
        }
        let prefix = source.sequence <= end - source.sequence;
        let (first, last) = if prefix {
            (1, source.sequence)
        } else {
            (source.sequence + 1, end)
        };
        let mut messages = 0u64;
        for page in super::keyring_and_pages::conversation_page_for_sequence(first)?
            ..=super::keyring_and_pages::conversation_page_for_sequence(last)?
        {
            let records = load_validated_page_records_in_snapshot(
                snap,
                &source.key,
                &source.subject,
                &manifest,
                page,
            )?;
            for record in records
                .into_iter()
                .filter(|r| (first..=last).contains(&r.sequence))
            {
                messages = messages
                    .checked_add(
                        (record.input_messages.len() + record.assistant_messages.len()) as u64,
                    )
                    .ok_or_else(|| {
                        Error::config(stage, "source conversation message count overflow")
                    })?;
            }
        }
        if prefix {
            messages
        } else {
            head.message_count.checked_sub(messages).ok_or_else(|| {
                Error::config(stage, "source message suffix exceeds conversation count")
            })?
        }
    };
    usize::try_from(count)
        .map_err(|_| Error::config(stage, "source message position does not fit the host"))
}

pub(crate) fn load_validated_target_turns_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: Option<&str>,
) -> Result<Vec<TranscriptTurnRecord>> {
    match turn_id {
        Some(tid) => {
            let owner_key = TranscriptTurnHeader::storage_key_for(key, mounted_subject_id, tid);
            let Some(value) = snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &owner_key)?
            else {
                return Ok(Vec::new());
            };
            let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value(value)
                .map_err(|error| {
                    Error::config("conversation_transcript_page", error.to_string())
                })?;
            if header.turn_phase.is_open() {
                return Ok(Vec::new());
            }
            if header.key != *key || header.mounted_subject_id != mounted_subject_id {
                return Err(Error::config(
                    "conversation_recall_manifest",
                    "transcript owner scope differs from the requested subject root",
                ));
            }
            let (_, head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
            let head = head.ok_or_else(|| {
                Error::config(
                    "conversation_transcript_head",
                    "transcript owner exists without its required head",
                )
            })?;
            if head.mounted_subject_id != mounted_subject_id {
                return Err(Error::config(
                    "conversation_recall_manifest",
                    "transcript manifest subject differs from requested mounted subject",
                ));
            }
            let page_id = conversation_page_for_sequence(header.turn_seq)?;
            let headers = load_validated_page_headers_in_snapshot(
                snap,
                key,
                mounted_subject_id,
                &head,
                page_id,
            )?;
            if !headers.iter().any(|candidate| candidate == &header) {
                return Err(Error::config(
                    "conversation_transcript_page",
                    "transcript owner is not bound by its sequence page",
                ));
            }
            Ok(vec![load_and_project_turn_record_in_snapshot(
                snap, &header,
            )?])
        }
        None => {
            let (_, head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
            let Some(head) = head else {
                return Ok(Vec::new());
            };
            if head.mounted_subject_id != mounted_subject_id {
                return Err(Error::config(
                    "conversation_recall_manifest",
                    "transcript manifest subject differs from requested mounted subject",
                ));
            }
            let mut records = Vec::new();
            for page_id in 0..head.page_count {
                records.extend(load_validated_page_records_in_snapshot(
                    snap,
                    key,
                    mounted_subject_id,
                    &head,
                    page_id,
                )?);
            }
            Ok(records)
        }
    }
}

pub(crate) fn read_transcript_attrs_for_turns_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turns: &[TranscriptTurnRecord],
) -> Result<Vec<TranscriptAttrEnvelope>> {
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
            attr.validate_for_record(turn)?;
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
}

pub(crate) fn read_derived_memory_refs_for_turns_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turns: &[TranscriptTurnRecord],
) -> Result<Vec<DerivedMemoryRef>> {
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
            let derived: DerivedMemoryRef = bm_core::compact_runtime::json::from_value_ref(&value)
                .map_err(|error| Error::config("conversation_transcript_aux", error.to_string()))?;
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
}
