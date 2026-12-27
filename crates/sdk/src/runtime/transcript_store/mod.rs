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

    use bm_core::memory::{
        ConversationMeta, MemoryMutationReceipt, TranscriptItemRecord, TranscriptTurnHeader,
    };
    use bm_core::{Error, Result};
    use serde::{Deserialize, Serialize};

    use crate::storage::error::StoreMutationBudgetReport;
    use crate::storage::types::WriteCommitReport;
    use crate::storage::MemoryStorage;

    use super::cursor::MountCursorSeed;

    pub(crate) const OPS_STAGE: &str = "unified_transcript_store_ops";

    /// Clean storage-backed mutation batch report mirroring `StoreMutationBatchReport`.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct TranscriptBatchCommitReport {
        pub transaction_id: String,
        pub admitted: bool,
        pub committed: bool,
        pub mutations: usize,
        pub events: usize,
        pub changed_json: usize,
        pub changed_blobs: usize,
        pub learning_work_enqueued: bool,
        pub budget_report: StoreMutationBudgetReport,
        pub event_ids: Vec<String>,
    }

    impl TranscriptBatchCommitReport {
        pub(crate) fn from_commit(
            report: WriteCommitReport,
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

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct TranscriptDurableExecution<T> {
        pub report: Option<T>,
        pub receipt: MemoryMutationReceipt,
        pub replayed: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct TranscriptBeginTurnReport {
        pub meta: ConversationMeta,
        pub header: TranscriptTurnHeader,
        pub items: Vec<TranscriptItemRecord>,
        pub auto_interrupted_turn_id: Option<String>,
        pub already_committed: bool,
        pub mutation_report: Option<TranscriptBatchCommitReport>,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct TranscriptAppendTurnItemsReport {
        pub header: TranscriptTurnHeader,
        pub items: Vec<TranscriptItemRecord>,
        pub skipped_duplicate_tool_results: usize,
        pub already_applied: bool,
        pub mutation_report: Option<TranscriptBatchCommitReport>,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct TranscriptFinishTurnReport {
        pub meta: ConversationMeta,
        pub header: TranscriptTurnHeader,
        pub synthetic_orphan_items: Vec<TranscriptItemRecord>,
        pub permits_post_turn_learning: bool,
        pub mutation_report: TranscriptBatchCommitReport,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct TranscriptTransitionLifecycleReport {
        pub affected_turns: usize,
        pub affected_items: usize,
        pub mutation_report: TranscriptBatchCommitReport,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct TranscriptDeleteRawReport {
        pub deleted_blobs: usize,
        pub affected_items: usize,
        pub affected_turns: usize,
        pub invalidated_compaction_checkpoint: bool,
        pub mutation_report: TranscriptBatchCommitReport,
    }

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
            }
        }
        (events, json, blobs, event_ids)
    }
}

#[cfg(not(feature = "target-esp"))]
pub(crate) use facade::*;
