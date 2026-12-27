//! Governance source message counting, projected turn loading, and staged visual withdrawal.

use std::collections::BTreeMap;

use bm_core::memory::{
    ConversationCatalogHead, ConversationKey, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};

use crate::runtime::transcript_store::keys::catalog_head_key;
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
};
use crate::storage::types::Precondition;

use super::keyring_and_pages::{
    load_and_project_turn_record_in_snapshot, load_catalog_head_exact_in_snapshot,
    load_conversation_recall_manifest_in_snapshot, load_validated_page_records_in_snapshot,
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
