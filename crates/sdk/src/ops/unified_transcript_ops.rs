use bm_core::memory::{
    ConversationMeta, MemoryMutationReceipt, TranscriptItemRecord, TranscriptTurnHeader,
};
use serde::{Deserialize, Serialize};

use crate::store_internal::StoreMutationBatchReport;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct V32DurableMutationExecution<T> {
    pub report: Option<T>,
    pub receipt: MemoryMutationReceipt,
    pub replayed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct V32BeginTurnReport {
    pub meta: ConversationMeta,
    pub header: TranscriptTurnHeader,
    pub items: Vec<TranscriptItemRecord>,
    pub auto_interrupted_turn_id: Option<String>,
    pub already_committed: bool,
    pub mutation_report: Option<StoreMutationBatchReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct V32AppendTurnItemsReport {
    pub header: TranscriptTurnHeader,
    pub items: Vec<TranscriptItemRecord>,
    pub skipped_duplicate_tool_results: usize,
    pub already_applied: bool,
    pub mutation_report: Option<StoreMutationBatchReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct V32FinishTurnReport {
    pub meta: ConversationMeta,
    pub header: TranscriptTurnHeader,
    pub synthetic_orphan_items: Vec<TranscriptItemRecord>,
    pub permits_post_turn_learning: bool,
    pub mutation_report: StoreMutationBatchReport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct V32TransitionLifecycleReport {
    pub affected_turns: usize,
    pub affected_items: usize,
    pub mutation_report: StoreMutationBatchReport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct V32DeleteRawReport {
    pub deleted_blobs: usize,
    pub affected_items: usize,
    pub affected_turns: usize,
    pub invalidated_compaction_checkpoint: bool,
    pub mutation_report: StoreMutationBatchReport,
}
