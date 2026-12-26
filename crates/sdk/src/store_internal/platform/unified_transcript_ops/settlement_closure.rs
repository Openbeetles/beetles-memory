//! Store v33 physical single-source-of-truth settlement closure.
//!
//! Replaces the legacy v32 `settlement_bridge.rs` dual-write mirror. Every settled turn lives
//! exclusively in `conversation_transcript_turn` + `conversation_transcript_item` +
//! `conversation_transcript_blob`, and `ConversationTranscriptPageIndex` binds directly to
//! `conversation_transcript_turn` headers.

use std::collections::BTreeMap;

use super::*;
use crate::store_internal::message_index::{MessageIndexRow, NAMESPACE as MESSAGE_INDEX_NAMESPACE};
use crate::store_internal::transcript_query::CatalogAccumulator;
use crate::store_internal::unified_transcript::{
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    project_settled_turn_record, PreparedBlobWrite, TranscriptItemRecord, TranscriptTurnHeader,
    TranscriptTurnRecord,
};

pub(crate) struct SettledTurnClosureInput<'a> {
    pub header: &'a mut TranscriptTurnHeader,
    pub items: &'a [TranscriptItemRecord],
    pub staged_blobs: &'a [PreparedBlobWrite],
}

pub(crate) struct V33SettlementClosurePlan {
    pub owner_mutations: Vec<StoreMutation>,
    pub index_plans: Vec<RecallIndexMutationPlan>,
    pub extra_preconditions: Vec<StoreJsonPrecondition>,
}

impl StorePlatform {
    pub(in super::super) fn transcript_factual_guard(
        &self,
        key: &ConversationKey,
    ) -> Result<(u64, StoreJsonPrecondition)> {
        let factual_root_key =
            long_term_version_scope_manifest_key(&key.memory_space_id, &key.memory_space_id)?;
        let factual_root_before = self.engine.get_json_value(
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &factual_root_key,
        )?;
        let factual_revision =
            factual_root_before
                .as_ref()
                .map(|value| {
                    bm_core::compact_runtime::json::from_value_ref::<
                        LongTermMemoryVersionScopeManifest,
                    >(&value)
                })
                .transpose()
                .map_err(|error| Error::config("transcript_factual_admission", error.to_string()))?
                .map(|root| root.manifest_revision)
                .unwrap_or(0);

        let precondition = match factual_root_before {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                    .to_string(),
                key: factual_root_key,
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                    .to_string(),
                key: factual_root_key,
            },
        };

        Ok((factual_revision, precondition))
    }

    /// Hydrates a settled v33 `TranscriptTurnHeader` on demand into a read-only in-memory
    /// `TranscriptTurnRecord` projection (including `BlobBacked` message bodies).
    pub(crate) fn load_and_project_turn_record(
        &self,
        header: &TranscriptTurnHeader,
    ) -> Result<TranscriptTurnRecord> {
        let items = self.load_turn_items(&header.mounted_subject_id, header)?;
        project_settled_turn_record(header, &items, |blob_key| {
            self.engine
                .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
        })
    }

    pub(crate) fn transcript_catalog_head_after_append_headers(
        previous: Option<&ConversationCatalogHead>,
        manifest: &ConversationRecallManifest,
        appended: &[&TranscriptTurnHeader],
    ) -> Result<ConversationCatalogHead> {
        let first = appended.first().ok_or_else(|| {
            Error::config(
                "conversation_transcript_catalog_index",
                "appended header batch cannot be empty",
            )
        })?;
        if let Some(previous) = previous {
            if previous.revision.saturating_add(1) != manifest.revision
                || previous.head_digest == manifest.head_digest
                || previous.key != first.key
                || previous.mounted_subject_id != first.mounted_subject_id
            {
                return Err(Error::config(
                    "conversation_transcript_catalog_index",
                    "catalog head is not the exact predecessor of the transcript head",
                ));
            }
        }
        let mut catalog = previous
            .map(CatalogAccumulator::from_head)
            .unwrap_or_default();
        for header in appended {
            header.validate_header()?;
            catalog.observe_header(header);
        }
        catalog.finish(manifest, previous.map_or(1, |head| head.content_generation))
    }

    pub(crate) fn transcript_catalog_head_from_headers(
        manifest: &ConversationRecallManifest,
        headers: &[TranscriptTurnHeader],
    ) -> Result<ConversationCatalogHead> {
        let mut catalog = CatalogAccumulator::default();
        for header in headers {
            header.validate_header()?;
            catalog.observe_header(header);
        }
        catalog.finish(manifest, manifest.revision)
    }

    /// Plans the Store v33 single-source-of-truth settlement closure for 1 or more contiguous
    /// settled turns in the same conversation (for example, an `AutoInterrupt` stale turn
    /// followed by a newly settled turn) plus an optional `superseded_old` turn.
    pub(crate) fn plan_v33_settled_closure(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        turns: &mut [SettledTurnClosureInput<'_>],
        budget: &TranscriptGovernanceBudget,
        superseded_old: Option<(&TranscriptTurnHeader, &[TranscriptItemRecord])>,
    ) -> Result<V33SettlementClosurePlan> {
        if turns.is_empty() {
            return Err(Error::config_code(STAGE, "empty_settlement_closure"));
        }
        let (_, head, head_before) = self.load_conversation_recall_manifest(key, subject_id)?;
        if let Some(head) = head.as_ref() {
            self.validate_conversation_manifest_subject(head, subject_id)?;
        }

        let (factual_revision, factual_guard) = self.transcript_factual_guard(key)?;
        let mut owner_mutations = Vec::new();
        let mut extra_preconditions = vec![factual_guard];

        let mut pages = BTreeMap::<
            u64,
            (
                Option<ConversationTranscriptPageIndex>,
                Option<serde_json::Value>,
                Vec<RecallIndexAddress>,
            ),
        >::new();

        let ensure_page = |pages: &mut BTreeMap<
            u64,
            (
                Option<ConversationTranscriptPageIndex>,
                Option<serde_json::Value>,
                Vec<RecallIndexAddress>,
            ),
        >,
                           page_id: u64|
         -> Result<()> {
            if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(page_id) {
                let (_, page, before) =
                    self.load_conversation_transcript_page(key, subject_id, page_id)?;
                let entries = page.as_ref().map(|p| p.entries.clone()).unwrap_or_default();
                entry.insert((page, before, entries));
            }
            Ok(())
        };

        if let Some((old_header, old_items)) = superseded_old {
            let old_page_id = Self::conversation_page_for_sequence(old_header.turn_seq)?;
            ensure_page(&mut pages, old_page_id)?;
            let old_key = old_header.storage_key();
            let old_val = to_json_value(old_header)?;
            let page_state = pages.get_mut(&old_page_id).expect("page loaded");
            let old_addr = RecallIndexAddress::json(
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &old_key,
                next_entry_revision(
                    &page_state.2,
                    RecallIndexAddressKind::Json,
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &old_key,
                ),
                old_header.updated_at,
                &old_val,
            )?;
            page_state.2 = replace_recall_index_address(&page_state.2, old_addr);

            let index_budget =
                crate::store_internal::message_index::portable_message_index_budget(budget);
            for row in
                MessageIndexRow::for_turn_header_and_items(old_header, old_items, &index_budget)?
            {
                let row_key = row.key();
                let before_row = self
                    .engine
                    .get_json_value(MESSAGE_INDEX_NAMESPACE, &row_key)?;
                extra_preconditions.push(match before_row {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                    },
                });
                owner_mutations.push(StoreMutation::PutJson {
                    namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                    key: row_key.clone(),
                    value: to_json_value(&row)?,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: MESSAGE_INDEX_NAMESPACE.to_string(),
                    record_key: row_key,
                });
            }
        }

        let mut next_sequence = head
            .as_ref()
            .map(|h| h.last_sequence.saturating_add(1))
            .unwrap_or(1);

        for turn in turns.iter_mut() {
            turn.header.factual_admission_revision = factual_revision;
            if turn.header.turn_seq != next_sequence {
                return Err(Error::config_code(
                    STAGE,
                    "settled_turn_sequence_must_match_manifest_next",
                ));
            }
            turn.header.validate_header()?;
            let turn_key = turn.header.storage_key();
            let header_value = to_json_value(&*turn.header)?;
            let page_id = Self::conversation_page_for_sequence(next_sequence)?;
            ensure_page(&mut pages, page_id)?;
            let page_state = pages.get_mut(&page_id).expect("page loaded");
            let address = RecallIndexAddress::json(
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                &turn_key,
                next_entry_revision(
                    &page_state.2,
                    RecallIndexAddressKind::Json,
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &turn_key,
                ),
                turn.header.updated_at,
                &header_value,
            )?;
            page_state.2 = replace_recall_index_address(&page_state.2, address);

            let staged_blobs = turn.staged_blobs;
            let index_budget =
                crate::store_internal::message_index::portable_message_index_budget(budget);
            let msg_rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
                turn.header,
                turn.items,
                &index_budget,
                |blob_key| {
                    if let Some(staged) = staged_blobs.iter().find(|b| b.blob_key == blob_key) {
                        return Ok(Some(staged.bytes.clone()));
                    }
                    self.engine
                        .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                },
            )?;
            for row in msg_rows {
                let row_key = row.key();
                let before_row = self
                    .engine
                    .get_json_value(MESSAGE_INDEX_NAMESPACE, &row_key)?;
                extra_preconditions.push(match before_row {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key.clone(),
                    },
                });
                owner_mutations.push(StoreMutation::PutJson {
                    namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                    key: row_key.clone(),
                    value: to_json_value(&row)?,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: MESSAGE_INDEX_NAMESPACE.to_string(),
                    record_key: row_key,
                });
            }
            next_sequence = next_sequence.saturating_add(1);
        }

        let final_sequence = next_sequence.saturating_sub(1);
        let head_plan = self.plan_conversation_head(
            key,
            subject_id,
            head.as_ref(),
            head_before,
            final_sequence,
            final_sequence,
        )?;
        let next_manifest: ConversationRecallManifest = decode_json_value(head_plan.2.clone())?;
        let previous_catalog_head = self.load_catalog_head_exact(key, subject_id)?;
        let catalog_head = if let Some((old_header, _)) = superseded_old {
            let mut all_headers = Vec::new();
            if let Some(prev_head) = head.as_ref() {
                for pid in 0..prev_head.page_count {
                    let page_headers = self.load_validated_conversation_page_headers(
                        key, subject_id, prev_head, pid,
                    )?;
                    for mut h in page_headers {
                        if h.turn_id == old_header.turn_id {
                            h = old_header.clone();
                        }
                        all_headers.push(h);
                    }
                }
            }
            for turn in turns.iter() {
                all_headers.push(turn.header.clone());
            }
            Self::transcript_catalog_head_from_headers(&next_manifest, &all_headers)?
        } else {
            let appended_refs: Vec<&TranscriptTurnHeader> =
                turns.iter().map(|t| &*t.header).collect();
            Self::transcript_catalog_head_after_append_headers(
                previous_catalog_head.as_ref(),
                &next_manifest,
                &appended_refs,
            )?
        };

        let mut index_plans = Vec::with_capacity(pages.len() + 4);
        index_plans.push(head_plan);
        for (page_id, (page, page_before, entries)) in pages {
            index_plans.push(self.plan_conversation_transcript_page(
                key,
                subject_id,
                page_id,
                page.as_ref(),
                page_before,
                entries,
            )?);
        }
        index_plans.extend(self.plan_catalog_updates(std::slice::from_ref(&catalog_head))?);
        if let Some(keyring) = self.plan_query_keyring(&key.memory_space_id)? {
            index_plans.push(keyring);
        }

        Ok(V33SettlementClosurePlan {
            owner_mutations,
            index_plans,
            extra_preconditions,
        })
    }
}
