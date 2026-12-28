//! Non-production replay and test harness helpers on [`ScopedStoragePlatform`].
//!
//! Compiled strictly under `#[cfg(any(test, feature = "nonproduction-replay-harness"))]`.

use bm_core::memory::MemoryStore;
use bm_core::Result;
use serde_json::Value;

use crate::storage::types::{Mutation, WriteBatch, WritePrivilege};
#[cfg(feature = "nonproduction-replay-harness")]
use crate::storage::types::{Precondition, StoreEventScope};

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
    ) -> Result<()> {
        let mut plan =
            GovernedMutationPlan::new(batch.transaction_id, batch.operation, batch.scope);
        plan.preconditions = preconditions
            .iter()
            .map(|p| match p {
                ReplayJsonPrecondition::Exact {
                    namespace,
                    key,
                    value,
                } => Precondition::JsonExact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    expected: value.clone(),
                },
                ReplayJsonPrecondition::Absent { namespace, key } => Precondition::JsonAbsent {
                    namespace: namespace.clone(),
                    key: key.clone(),
                },
            })
            .collect();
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
            })
            .collect();
        let _ = self.commit_governed_mutation_plan(plan)?;
        Ok(())
    }
    /// Overwrites a raw JSON document for fault-injection and corruption-detection tests.
    pub fn tamper_json_document_for_nonproduction_harness(
        &self,
        namespace: &str,
        key: &str,
        value: Value,
    ) -> Result<()> {
        let batch = WriteBatch::new("nonproduction_harness_tamper")
            .with_privilege(WritePrivilege::Retirement)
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
            .with_privilege(WritePrivilege::Retirement)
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
