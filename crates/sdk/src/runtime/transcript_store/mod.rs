//! Clean unified conversation transcript repository over `MemoryStorage`.
//!
//! Zero legacy store production imports. `cursor` compiles on both `target-esp` and non-ESP;
//! all persistence/query/compaction/lifecycle modules are gated `#[cfg(not(feature = "target-esp"))]`.

pub(crate) mod cursor;

#[cfg(not(feature = "target-esp"))]
pub(crate) mod catalog_state;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod compaction;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod item_delete_fence;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod keyring;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod keyring_and_pages;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod keys;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod lifecycle;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod lifecycle_delete;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod lifecycle_plan;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod lifecycle_scoped;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod maintenance;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod message_index;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod query_catalog;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod query_ops;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod query_search;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod settlement;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod withdrawal_and_counts;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod write_conversation;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod write_finish;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod write_intake;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod write_items;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod write_turn;

#[cfg(all(test, not(feature = "target-esp")))]
mod tests;
#[cfg(all(test, feature = "sqlite-store", not(feature = "target-esp")))]
mod tests_sqlite;

#[cfg(not(feature = "target-esp"))]
mod facade {
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    use bm_core::{Error, Result};
    use serde::Serialize;

    use crate::storage::error::StoreMutationBatchReport;
    use crate::storage::MemoryStorage;

    use super::cursor::MountCursorSeed;

    pub(crate) const OPS_STAGE: &str = "unified_transcript_store_ops";

    /// Unified single-source mutation batch report aliased from `storage::error`.
    pub(crate) type TranscriptBatchCommitReport = StoreMutationBatchReport;

    impl StoreMutationBatchReport {
        pub(crate) fn from_commit(
            report: crate::storage::types::WriteCommitReport,
            mutations: usize,
            events: usize,
            changed_json: usize,
            changed_blobs: usize,
            event_ids: Vec<String>,
        ) -> Self {
            Self {
                transaction_id: report.transaction_id,
                admitted: true,
                committed: true,
                mutations,
                events,
                changed_json,
                changed_blobs,
                learning_work_enqueued: false,
                budget_report: report.budget,
                event_ids,
            }
        }

        pub(crate) fn empty() -> Self {
            Self::default()
        }
    }

    pub(crate) type TranscriptDurableExecution<T> = crate::ops::V32DurableMutationExecution<T>;
    pub(crate) type TranscriptBeginTurnReport = crate::ops::V32BeginTurnReport;
    pub(crate) type TranscriptAppendTurnItemsReport = crate::ops::V32AppendTurnItemsReport;
    pub(crate) type TranscriptFinishTurnReport = crate::ops::V32FinishTurnReport;
    pub(crate) type TranscriptTransitionLifecycleReport = crate::ops::V32TransitionLifecycleReport;
    pub(crate) type TranscriptDeleteRawReport = crate::ops::V32DeleteRawReport;

    /// Domain repository owning all unified conversation transcript reads, writes,
    /// indexing, lifecycle/DeleteRaw withdrawal, compaction checkpoints, and repair.
    #[derive(Clone)]
    pub(crate) struct TranscriptStore {
        storage: MemoryStorage,
        mount_cursor_seed: Arc<MountCursorSeed>,
        write_lock: Arc<Mutex<()>>,
    }

    impl TranscriptStore {
        pub(crate) fn new(storage: MemoryStorage) -> Result<Self> {
            Ok(Self {
                storage,
                mount_cursor_seed: Arc::new(MountCursorSeed::new()?),
                write_lock: Arc::new(Mutex::new(())),
            })
        }

        pub(crate) fn with_seed(
            storage: MemoryStorage,
            mount_cursor_seed: Arc<MountCursorSeed>,
        ) -> Self {
            Self {
                storage,
                mount_cursor_seed,
                write_lock: Arc::new(Mutex::new(())),
            }
        }

        pub(crate) fn storage(&self) -> &MemoryStorage {
            &self.storage
        }

        pub(crate) fn mount_cursor_seed(&self) -> &Arc<MountCursorSeed> {
            &self.mount_cursor_seed
        }

        pub(crate) fn lock_write(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
            self.write_lock
                .lock()
                .map_err(|_| Error::config_code(OPS_STAGE, "transcript_write_lock_poisoned"))
        }

        pub(crate) fn commit_batch_with_report(
            &self,
            batch: crate::storage::types::WriteBatch,
        ) -> Result<(
            crate::storage::types::WriteCommitReport,
            TranscriptBatchCommitReport,
        )> {
            let mut_count = batch.mutations.len();
            let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
            let enqueued = batch_enqueues_learning_work(&batch.mutations);
            let commit_rep = self.storage().commit(batch)?;
            let mut rep = TranscriptBatchCommitReport::from_commit(
                commit_rep.clone(),
                mut_count,
                ev,
                json,
                blobs,
                ev_ids,
            );
            rep.learning_work_enqueued = commit_rep.replayed_receipt.is_none() && enqueued;
            Ok((commit_rep, rep))
        }

        pub(crate) fn commit_transcript_batch(
            &self,
            batch: crate::storage::types::WriteBatch,
        ) -> Result<TranscriptBatchCommitReport> {
            self.commit_batch_with_report(batch).map(|(_, rep)| rep)
        }
    }

    pub(crate) fn batch_enqueues_learning_work(
        mutations: &[crate::storage::types::Mutation],
    ) -> bool {
        use crate::runtime::procedural_store::{
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        };
        use crate::storage::types::Mutation;
        use bm_core::memory::{
            PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2, ProceduralFeedbackJobStatusV1,
            ProceduralFeedbackJobV2, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        };

        mutations.iter().any(|m| match m {
            Mutation::PutJson {
                namespace, value, ..
            } => {
                if namespace == PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE {
                    true
                } else if namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE {
                    bm_core::compact_runtime::json::from_value_ref::<PostTurnGovernanceJob>(value)
                        .is_ok_and(|job| job.status == PostTurnGovernanceJobStatusV2::Pending)
                } else if namespace == PROCEDURAL_FEEDBACK_JOB_NAMESPACE {
                    bm_core::compact_runtime::json::from_value_ref::<ProceduralFeedbackJobV2>(value)
                        .is_ok_and(|job| job.status == ProceduralFeedbackJobStatusV1::Pending)
                } else {
                    false
                }
            }
            _ => false,
        })
    }

    pub(crate) fn current_unix_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    pub(crate) fn to_json_value<T: Serialize>(value: &T) -> Result<serde_json::Value> {
        bm_core::compact_runtime::json::to_value(value)
            .map_err(|e| Error::config(OPS_STAGE, e.to_string()))
    }

    pub(crate) fn decode_json_value<T: serde::de::DeserializeOwned>(
        value: serde_json::Value,
    ) -> Result<T> {
        bm_core::compact_runtime::json::from_value(value)
            .map_err(|e| Error::config(OPS_STAGE, e.to_string()))
    }

    pub(crate) fn append_transcript_write_events(
        snap: &dyn crate::storage::backend::StorageSnapshot,
        key: &bm_core::memory::ConversationKey,
        subject_id: &str,
        operation: &str,
        now_secs: u64,
        batch: &mut crate::storage::types::WriteBatch,
    ) -> Result<()> {
        let scope = crate::storage::types::StoreEventScope::new(
            "runtime",
            &key.memory_space_id,
            &key.channel_id,
            &key.conversation_id,
        )
        .with_memory_space(key.memory_space_id.clone())
        .with_subject(subject_id.to_string())
        .with_conversation(key.conversation_id.clone());
        let tx_id = batch.transaction_id.clone();
        crate::runtime::scoped_adapters::commit_validators::append_governed_write_events_for_mutations(
            snap,
            &scope,
            operation,
            &tx_id,
            now_secs.max(1),
            batch,
        )
    }

    pub(crate) fn count_batch_changes(
        mutations: &[crate::storage::types::Mutation],
    ) -> (usize, usize, usize, Vec<String>) {
        use crate::storage::types::Mutation;
        let mut json = 0usize;
        let mut blobs = 0usize;
        let mut events = 0usize;
        let mut event_ids = Vec::new();
        for m in mutations {
            match m {
                Mutation::PutJson { .. }
                | Mutation::DeleteJson { .. }
                | Mutation::DeleteJsonIfPresent { .. } => json += 1,
                Mutation::PutBlob { .. }
                | Mutation::DeleteBlob { .. }
                | Mutation::DeleteBlobIfPresent { .. } => blobs += 1,
                Mutation::AppendEvent(ev) => {
                    events += 1;
                    event_ids.push(ev.event_id.clone());
                }
                Mutation::DeleteEventIfPresent { .. } => {}
            }
        }
        (events, json, blobs, event_ids)
    }
}

#[cfg(not(feature = "target-esp"))]
pub(crate) use facade::*;
