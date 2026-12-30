//! Non-production replay and test harness helpers on [`ScopedStoragePlatform`].
//!
//! Compiled strictly under `#[cfg(any(test, feature = "nonproduction-replay-harness"))]`.

use bm_core::memory::MemoryStore;
use bm_core::Result;
use serde_json::Value;

#[cfg(feature = "nonproduction-replay-harness")]
use crate::storage::types::{MemoryStoreEvent, Precondition, StoreEventScope};
use crate::storage::types::{Mutation, WriteBatch, WritePrivilege};

#[cfg(feature = "nonproduction-replay-harness")]
use crate::runtime::procedural_store::experience::{
    AgentToolExperienceStoreBudget, AgentToolExperienceStoreLimitsV1,
    AgentToolExperienceStoreMutationOutcomeV1, AgentToolExperienceStoreMutationPlanV1,
};
#[cfg(feature = "nonproduction-replay-harness")]
use crate::storage::error::StoreMutationBatchReport;

#[cfg(feature = "nonproduction-replay-harness")]
use super::current_unix_secs;
#[cfg(feature = "nonproduction-replay-harness")]
use super::governed_commit::GovernedMutationPlan;
use super::ScopedStoragePlatform;

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug)]
pub enum ReplayGovernedMutation {
    PutJson {
        namespace: String,
        key: String,
        value: Value,
    },
    DeleteJson {
        namespace: String,
        key: String,
    },
    PutBlob {
        namespace: String,
        key: String,
        value: Vec<u8>,
    },
    AppendEvent(MemoryStoreEvent),
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug)]
pub enum ReplayJsonPrecondition {
    Exact {
        namespace: String,
        key: String,
        value: Value,
    },
    Absent {
        namespace: String,
        key: String,
    },
    BlobExactSha256 {
        namespace: String,
        key: String,
        expected_sha256: String,
    },
}

#[cfg(feature = "nonproduction-replay-harness")]
fn parse_sha256_hex32(raw: &str) -> Result<[u8; 32]> {
    let hex = raw.strip_prefix("sha256:").unwrap_or(raw);
    if hex.len() != 64 {
        return Err(bm_core::Error::invalid_input(
            "replay_harness_precondition",
            "expected 64-char sha256 hex digest",
        ));
    }
    let mut out = [0u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let pair = &hex[idx * 2..idx * 2 + 2];
        *slot = u8::from_str_radix(pair, 16).map_err(|_| {
            bm_core::Error::invalid_input(
                "replay_harness_precondition",
                "invalid hex in sha256 digest",
            )
        })?;
    }
    Ok(out)
}

#[cfg(feature = "nonproduction-replay-harness")]
#[derive(Clone, Debug)]
pub struct ReplayGovernedBatch {
    pub transaction_id: String,
    pub operation: String,
    pub scope: StoreEventScope,
    pub mutations: Vec<ReplayGovernedMutation>,
}

impl ScopedStoragePlatform {
    /// Submits a governed mutation batch through `GovernedCommitCoordinator` for negative
    /// closure and atomicity tests in the nonproduction replay harness.
    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn commit_governed_batch_for_nonproduction_harness(
        &self,
        batch: ReplayGovernedBatch,
        preconditions: &[ReplayJsonPrecondition],
    ) -> Result<StoreMutationBatchReport> {
        let mut plan =
            GovernedMutationPlan::new(batch.transaction_id, batch.operation, batch.scope);
        plan.preconditions = preconditions
            .iter()
            .map(|p| match p {
                ReplayJsonPrecondition::Exact {
                    namespace,
                    key,
                    value,
                } => Ok(Precondition::JsonExact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    expected: value.clone(),
                }),
                ReplayJsonPrecondition::Absent { namespace, key } => Ok(Precondition::JsonAbsent {
                    namespace: namespace.clone(),
                    key: key.clone(),
                }),
                ReplayJsonPrecondition::BlobExactSha256 {
                    namespace,
                    key,
                    expected_sha256,
                } => Ok(Precondition::BlobExactSha256 {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    expected_sha256: parse_sha256_hex32(expected_sha256)?,
                }),
            })
            .collect::<Result<Vec<_>>>()?;
        plan.mutations = batch
            .mutations
            .into_iter()
            .map(|m| match m {
                ReplayGovernedMutation::PutJson {
                    namespace,
                    key,
                    value,
                } => Mutation::PutJson {
                    namespace,
                    key,
                    value,
                },
                ReplayGovernedMutation::DeleteJson { namespace, key } => {
                    Mutation::DeleteJson { namespace, key }
                }
                ReplayGovernedMutation::PutBlob {
                    namespace,
                    key,
                    value,
                } => Mutation::PutBlob {
                    namespace,
                    key,
                    bytes: value,
                },
                ReplayGovernedMutation::AppendEvent(event) => Mutation::AppendEvent(event),
            })
            .collect();
        match self.commit_governed_mutation_plan(plan)? {
            super::governed_commit::GovernedCommitOutcome::Committed { batch_report, .. } => {
                Ok(batch_report)
            }
            super::governed_commit::GovernedCommitOutcome::Replayed { receipt } => {
                Ok(StoreMutationBatchReport {
                    transaction_id: receipt.transaction_id,
                    admitted: true,
                    committed: false,
                    mutations: 0,
                    events: 0,
                    changed_json: 0,
                    changed_blobs: 0,
                    event_ids: Vec::new(),
                    learning_work_enqueued: false,
                    budget_report: crate::storage::error::StoreMutationBudgetReport::default(),
                })
            }
        }
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn commit_agent_tool_experience_for_nonproduction_harness(
        &self,
        plan: AgentToolExperienceStoreMutationPlanV1,
    ) -> Result<AgentToolExperienceStoreMutationOutcomeV1> {
        let budget = self.current_runtime_budget(current_unix_secs().max(1));
        self.procedural_store()
            .commit_agent_tool_experience_mutation_with_runtime_budget(plan, &budget)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn agent_tool_experience_limits_for_nonproduction_harness(
        &self,
    ) -> AgentToolExperienceStoreLimitsV1 {
        let budget = self.current_runtime_budget(current_unix_secs().max(1));
        AgentToolExperienceStoreLimitsV1::from(AgentToolExperienceStoreBudget::from_runtime_budget(
            &budget,
        ))
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn refresh_runtime_resource_snapshot_for_nonproduction_harness(&self) -> Result<()> {
        self.refresh_runtime_resource_snapshot(current_unix_secs().max(1))
            .map(|_| ())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_create_conversation(
        &self,
        subject_id: &str,
        intent: &bm_core::memory::CreateConversationIntent,
        access: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<bm_core::memory::ConversationMeta> {
        self.transcript_store()
            .create_conversation(subject_id, intent, access)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_update_conversation_meta(
        &self,
        subject_id: &str,
        intent: &bm_core::memory::UpdateConversationMetaIntent,
        access: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<bm_core::memory::ConversationMeta> {
        self.transcript_store()
            .update_conversation_meta(subject_id, intent, access)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_begin_turn(
        &self,
        subject_id: &str,
        intent: &bm_core::memory::BeginTurnIntent,
        budget: &bm_core::budget::TranscriptGovernanceBudget,
    ) -> Result<crate::ops::V32BeginTurnReport> {
        self.transcript_store()
            .begin_turn_with_scope(subject_id, intent, budget, None, None)
            .map(|(report, _)| report)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_append_turn_items(
        &self,
        subject_id: &str,
        intent: &bm_core::memory::AppendTurnItemsIntent,
        budget: &bm_core::budget::TranscriptGovernanceBudget,
    ) -> Result<crate::ops::V32AppendTurnItemsReport> {
        self.transcript_store()
            .append_turn_items(subject_id, intent, budget)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_finish_turn(
        &self,
        subject_id: &str,
        intent: &bm_core::memory::FinishTurnIntent,
        budget: &bm_core::budget::TranscriptGovernanceBudget,
    ) -> Result<crate::ops::V32FinishTurnReport> {
        self.transcript_store()
            .finish_turn_with_chat_id(subject_id, intent, budget, None, None)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_read_turn_items_page(
        &self,
        subject_id: &str,
        key: &bm_core::memory::ConversationKey,
        turn_id: &str,
        cursor: Option<&bm_core::memory::TranscriptItemCursor>,
        page_size: usize,
    ) -> Result<bm_core::memory::TranscriptTurnView> {
        self.transcript_store()
            .read_turn_items_page(subject_id, key, turn_id, cursor, page_size)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_read_transcript_blob(
        &self,
        subject_id: &str,
        query: &bm_core::memory::ReadTranscriptBlobQuery,
    ) -> Result<bm_core::memory::TranscriptBlobContent> {
        self.transcript_store()
            .read_transcript_blob(subject_id, query)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_delete_raw(
        &self,
        subject_id: &str,
        key: &bm_core::memory::ConversationKey,
        granularity: &bm_core::memory::TranscriptLifecycleGranularity,
        now_secs: u64,
    ) -> Result<crate::ops::V32DeleteRawReport> {
        let rt_budget = self.current_runtime_budget(now_secs.max(1));
        let budget = rt_budget.transcript_governance_budget.clone();
        let hooks = super::lifecycle_hooks::SdkTranscriptLifecycleHooks::new(
            self.storage().clone(),
            self.event_scope().clone(),
            rt_budget,
        );
        let report = self.transcript_store().delete_raw_in_scope(
            subject_id,
            key,
            granularity,
            now_secs,
            &budget,
            None,
            &hooks,
        )?;
        if report.mutation_report.learning_work_enqueued {
            self.notify_learning_wake_for_conversation(key, subject_id);
        }
        Ok(report)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_verify_raw_deleted(
        &self,
        subject_id: &str,
        key: &bm_core::memory::ConversationKey,
        turn_id: &str,
    ) -> Result<()> {
        self.transcript_store()
            .verify_raw_deleted(subject_id, key, turn_id)
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_transition_lifecycle(
        &self,
        subject_id: &str,
        key: &bm_core::memory::ConversationKey,
        granularity: &bm_core::memory::TranscriptLifecycleGranularity,
        transition: bm_core::memory::TranscriptLifecycleTransition,
        now_secs: u64,
        budget: &bm_core::budget::TranscriptGovernanceBudget,
    ) -> Result<crate::ops::V32TransitionLifecycleReport> {
        let rt_budget = self.current_runtime_budget(now_secs.max(1));
        let hooks = super::lifecycle_hooks::SdkTranscriptLifecycleHooks::new(
            self.storage().clone(),
            self.event_scope().clone(),
            rt_budget,
        );
        let report = self.transcript_store().transition_in_scope(
            subject_id,
            key,
            granularity,
            transition,
            now_secs,
            budget,
            None,
            &hooks,
        )?;
        if report.mutation_report.learning_work_enqueued {
            self.notify_learning_wake_for_conversation(key, subject_id);
        }
        Ok(report)
    }
    /// Overwrites a raw JSON document for fault-injection and corruption-detection tests.
    pub fn tamper_json_document_for_nonproduction_harness(
        &self,
        namespace: &str,
        key: &str,
        value: Value,
    ) -> Result<()> {
        let batch = WriteBatch::new("nonproduction_harness_tamper")
            .with_privilege(WritePrivilege::NonproductionTamper)
            .with_mutation(Mutation::PutJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value,
            });
        self.storage().commit(batch)?;
        Ok(())
    }

    /// Deletes a raw JSON document (if present) for fault-injection and repair tests.
    pub fn delete_json_document_for_nonproduction_harness(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<()> {
        if crate::storage::schema::is_non_deletable_soul_or_relationship_root(namespace) {
            let mut snap = self.storage().export_snapshot()?;
            if let Some(ns_map) = snap.json.get_mut(namespace) {
                ns_map.remove(key);
                if ns_map.is_empty() {
                    snap.json.remove(namespace);
                }
            }
            return self.storage().replace_snapshot(snap);
        }
        let batch = WriteBatch::new("nonproduction_harness_delete")
            .with_privilege(WritePrivilege::NonproductionTamper)
            .with_mutation(Mutation::DeleteJsonIfPresent {
                namespace: namespace.to_string(),
                key: key.to_string(),
            });
        self.storage().commit(batch)?;
        Ok(())
    }

    /// Reads all JSON documents in `namespace` without schema admission filtering.
    pub fn read_json_namespace_unchecked_for_nonproduction_harness(
        &self,
        namespace: &str,
    ) -> Result<Vec<(String, Value)>> {
        self.storage().list_json_prefix(namespace, "")
    }

    /// Writes a daily note through the canonical `MemoryStore` archive-indexed blob path.
    pub fn write_daily_note(&self, name: &str, content: &str) -> Result<()> {
        MemoryStore::write_daily_note(self, name, content)
    }
}
