//! Three-granularity transcript lifecycle transitions (`Archive`, `Mask`, `Restore`, `DeleteRaw`),
//! cross-plane withdrawal hook seam, compaction retraction, and `verify_raw_deleted`.

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    ConversationKey, MemoryMutationOperationIdentity, PrivateFactScope,
    TranscriptLifecycleGranularity, TranscriptLifecycleRequest, TranscriptLifecycleState,
    TranscriptLifecycleTransition, TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::{Error, Result};

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    COMPACTION_CHECKPOINT_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    MESSAGE_INDEX_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch, WritePrivilege};

use super::compaction::stored_compaction_in_snapshot;
use super::keyring_and_pages::load_turn_items_in_snapshot;
use super::keys::catalog_head_key;
use super::message_index::{portable_message_index_budget, MessageIndexRow};
use super::settlement::merge_preconditions;
use super::{
    count_batch_changes, decode_json_value, to_json_value, TranscriptBatchCommitReport,
    TranscriptStore, TranscriptTransitionLifecycleReport, OPS_STAGE,
};

pub(super) const LIFECYCLE_STAGE: &str = "transcript_lifecycle";

/// Additional atomic cross-plane withdrawal mutations planned inside the same `WriteBatch`
/// (factual/facet/graph, procedural feedback/transcript_control, perception, Subject Soul).
#[derive(Default)]
pub(crate) struct LifecycleCascadeDelta {
    pub privilege: WritePrivilege,
    pub preconditions: Vec<Precondition>,
    pub mutations: Vec<Mutation>,
}

/// Optional cross-domain hook for turn/conversation lifecycle withdrawal cascades.
pub(crate) trait TranscriptLifecycleHooks {
    fn plan_cross_plane_withdrawal(
        &self,
        snap: &dyn StorageSnapshot,
        request: &TranscriptLifecycleRequest,
        mounted_subject_id: &str,
        changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        operation: &MemoryMutationOperationIdentity,
        batch: &mut WriteBatch,
    ) -> Result<()> {
        let _ = (
            snap,
            request,
            mounted_subject_id,
            changed_records,
            operation,
            batch,
        );
        Ok(())
    }
}

pub(crate) struct NoopLifecycleHooks;
impl TranscriptLifecycleHooks for NoopLifecycleHooks {}

pub(crate) fn reject_explicit_forbidden_restore(
    transition: TranscriptLifecycleTransition,
    current: TranscriptLifecycleState,
) -> Result<()> {
    if transition != TranscriptLifecycleTransition::Restore {
        return Ok(());
    }
    match current {
        TranscriptLifecycleState::Superseded => Err(Error::config_code(
            OPS_STAGE,
            "superseded_turn_cannot_be_restored",
        )),
        TranscriptLifecycleState::RawDeleted => Err(Error::config_code(
            OPS_STAGE,
            "raw_deleted_cannot_be_restored",
        )),
        TranscriptLifecycleState::Masked => Err(Error::config_code(
            OPS_STAGE,
            "masked_turn_cannot_be_restored",
        )),
        TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived => Ok(()),
    }
}

pub(crate) fn retract_compaction_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
    first_affected_turn_seq: u64,
    first_affected_item_seq: Option<u64>,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<bool> {
    let cp_key = catalog_head_key(key, subject);
    let raw_cp = snap.get_json(COMPACTION_CHECKPOINT_NAMESPACE, &cp_key)?;
    let stored = stored_compaction_in_snapshot(snap, key, subject)?;
    merge_preconditions(
        preconditions,
        [match raw_cp {
            Some(expected) => Precondition::JsonExact {
                namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
                key: cp_key.clone(),
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
                key: cp_key.clone(),
            },
        }],
    )?;
    let overlaps = stored.is_some_and(|row| {
        let cp = &row.checkpoint;
        first_affected_turn_seq <= cp.through_sequence
            || first_affected_item_seq
                .is_some_and(|item_seq| cp.through_item_seq > 0 && item_seq <= cp.through_item_seq)
    });
    if overlaps {
        mutations.push(Mutation::DeleteJson {
            namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
            key: cp_key,
        });
    }
    Ok(overlaps)
}

impl TranscriptStore {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transition_in_scope(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        transition: TranscriptLifecycleTransition,
        now_secs: u64,
        budget: &TranscriptGovernanceBudget,
        access: Option<&PrivateFactScope>,
        hooks: &dyn TranscriptLifecycleHooks,
    ) -> Result<TranscriptTransitionLifecycleReport> {
        if transition == TranscriptLifecycleTransition::DeleteRaw {
            let report = self.delete_raw_in_scope(
                subject_id,
                key,
                granularity,
                now_secs,
                budget,
                access,
                hooks,
            )?;
            return Ok(TranscriptTransitionLifecycleReport {
                affected_turns: report.affected_turns,
                affected_items: report.affected_items,
                mutation_report: report.mutation_report,
            });
        }
        let TranscriptLifecycleGranularity::Item { turn_id, item_id } = granularity else {
            let req = TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: match granularity {
                    TranscriptLifecycleGranularity::Turn { turn_id } => Some(turn_id.clone()),
                    _ => None,
                },
                transition,
                reason: "transcript_lifecycle".into(),
                requested_by: access
                    .map_or(subject_id, |s| s.actor().subject_id.as_str())
                    .into(),
                requested_at: now_secs.max(1),
            };
            let (report, affected_items, _, batch_rep) =
                self.apply_scoped_transcript_lifecycle(subject_id, &req, budget, access, hooks)?;
            return Ok(TranscriptTransitionLifecycleReport {
                affected_turns: report.affected_turns,
                affected_items,
                mutation_report: batch_rep.unwrap_or_else(TranscriptBatchCommitReport::empty),
            });
        };

        let _guard = self.lock_write()?;
        let now_secs = now_secs.max(1);
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let batch = self.storage().with_snapshot(|snap| {
            let raw_header = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
            let header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
            if access.is_some_and(|scope| !scope.permits_turn_header(&header)) {
                return Err(Error::not_found(OPS_STAGE, "turn not found"));
            }
            if transition == TranscriptLifecycleTransition::Restore {
                if header.lifecycle_state == TranscriptLifecycleState::Superseded {
                    return Err(Error::config_code(
                        OPS_STAGE,
                        "superseded_turn_cannot_be_restored",
                    ));
                }
                if header.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                    return Err(Error::config_code(
                        OPS_STAGE,
                        "raw_deleted_cannot_be_restored",
                    ));
                }
            }
            let mut items = load_turn_items_in_snapshot(snap, subject_id, &header)?;
            let target_idx = items
                .iter()
                .position(|c| &c.item_id == item_id)
                .ok_or_else(|| Error::config_code(OPS_STAGE, "transcript_item_not_found"))?;
            reject_explicit_forbidden_restore(transition, items[target_idx].lifecycle_state)?;
            let item_key = items[target_idx].storage_key();
            let raw_item = to_json_value(&items[target_idx])?;
            let (next_life, next_redaction) = transition.states_after(
                items[target_idx].lifecycle_state,
                items[target_idx].redaction_state,
            );
            items[target_idx].lifecycle_state = next_life;
            items[target_idx].redaction_state = next_redaction;
            items[target_idx].validate_item()?;

            let mut preconditions = vec![
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key,
                    expected: raw_header,
                },
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item_key.clone(),
                    expected: raw_item,
                },
            ];
            let mut mutations = vec![Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: item_key,
                value: to_json_value(&items[target_idx])?,
            }];
            // Fix legacy quirk: pass ALL turn items + blob reader so `message_sequence` and
            // BlobBacked search terms stay accurate on item Restore/Archive/Mask.
            if !header.turn_phase.is_open() {
                let index_budget = portable_message_index_budget(budget);
                let target_id = items[target_idx].item_id.clone();
                let all_rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
                    &header,
                    &items,
                    &index_budget,
                    |blob_key| snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key),
                )?;
                for row in all_rows
                    .into_iter()
                    .filter(|r| r.locator.message_id.as_deref() == Some(target_id.as_str()))
                {
                    let row_key = row.key();
                    let before_row = snap.get_json(MESSAGE_INDEX_NAMESPACE, &row_key)?;
                    merge_preconditions(
                        &mut preconditions,
                        [match before_row {
                            Some(expected) => Precondition::JsonExact {
                                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                                key: row_key.clone(),
                                expected,
                            },
                            None => Precondition::JsonAbsent {
                                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                                key: row_key.clone(),
                            },
                        }],
                    )?;
                    mutations.push(Mutation::PutJson {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key,
                        value: to_json_value(&row)?,
                    });
                }
            }
            let mut b =
                WriteBatch::new(format!("v32-lifecycle:{}:{now_secs}", key.conversation_id));
            b.preconditions = preconditions;
            b.mutations = mutations;
            super::append_transcript_write_events(
                snap,
                key,
                subject_id,
                "conversation_transcript_lifecycle",
                now_secs,
                &mut b,
            )?;
            Ok(b)
        })?;
        let mut_count = batch.mutations.len();
        let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
        let commit_rep = self.storage().commit(batch)?;
        Ok(TranscriptTransitionLifecycleReport {
            affected_turns: 0,
            affected_items: 1,
            mutation_report: TranscriptBatchCommitReport::from_commit(
                commit_rep, mut_count, ev, json, blobs, ev_ids,
            ),
        })
    }
}
