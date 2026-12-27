//! Clean owner-mutation planners and reverse retirement-inventory verification over
//! `ScopedStoragePlatform` / `MemoryStorage`.

use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::authorization::SubjectRef;
use bm_core::memory::{ContinuitySnapshotImportPlan, ResidueCounts, ResidueSelection, WorldSense};
use bm_core::skills::{RuntimeSkillOwnerRecord, RuntimeSkillOwningScope};
use bm_core::task_execution::{TaskArtifactRecord, TaskLearningRecord};
use bm_core::{Error, Result};
use serde::Serialize;
use serde_json::Value;

use crate::runtime::recall_store::evidence_and_bindings::plan_archive_blob_put;
use crate::runtime::recall_store::index::{
    decode_typed_recall_index, RecallIndexAddress, TaskLearningByChatIndex, TypedRecallIndex,
};
use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use crate::runtime::recall_store::RUNTIME_SKILL_RECORD_NAMESPACE;
use crate::runtime::transcript_store::keys::{scoped_task_artifact_key, scoped_task_learning_key};
use crate::storage::backend::sha256_bytes;
use crate::storage::config::budget_error;
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::{push_exact_json_precondition, ScopedStoragePlatform};

/// Unified clean owner-mutation plan (`Vec<Mutation>` + unified `Vec<Precondition>`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScopedOwnerMutationPlan {
    pub(crate) mutations: Vec<Mutation>,
    pub(crate) preconditions: Vec<Precondition>,
}

fn blob_precondition(namespace: &str, key: &str, before: Option<&[u8]>) -> Precondition {
    match before {
        Some(bytes) => Precondition::BlobExactSha256 {
            namespace: namespace.to_string(),
            key: key.to_string(),
            expected_sha256: sha256_bytes(bytes),
        },
        None => Precondition::BlobAbsent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        },
    }
}

fn encode_json(value: &impl Serialize) -> Result<Value> {
    bm_core::compact_runtime::json::to_value(value)
        .map_err(|e| Error::config("store_owner_mutation_plan", e.to_string()))
}

fn push_continuity_write<T: Serialize>(
    mutations: &mut Vec<Mutation>,
    preconditions: &mut Vec<Precondition>,
    namespace: &str,
    key: &str,
    observed: Option<&T>,
    next: &T,
) -> Result<()> {
    let observed_val = observed.map(encode_json).transpose()?;
    let next_val = encode_json(next)?;
    push_exact_json_precondition(preconditions, namespace, key, observed_val)?;
    mutations.push(Mutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: next_val,
    });
    Ok(())
}

impl ScopedStoragePlatform {
    fn plan_typed_json_owner_put<T: Serialize>(
        &self,
        namespace: &str,
        key: &str,
        value: &T,
    ) -> Result<ScopedOwnerMutationPlan> {
        let encoded = encode_json(value)?;
        let before = self.storage().get_json(namespace, key)?;
        let mut preconditions = Vec::new();
        push_exact_json_precondition(&mut preconditions, namespace, key, before)?;
        Ok(ScopedOwnerMutationPlan {
            mutations: vec![Mutation::PutJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
                value: encoded,
            }],
            preconditions,
        })
    }

    fn plan_json_owner_delete(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<ScopedOwnerMutationPlan> {
        let before = self.storage().get_json(namespace, key)?;
        let mut preconditions = Vec::new();
        push_exact_json_precondition(&mut preconditions, namespace, key, before.clone())?;
        let mutations = before
            .map(|_| Mutation::DeleteJson {
                namespace: namespace.to_string(),
                key: key.to_string(),
            })
            .into_iter()
            .collect();
        Ok(ScopedOwnerMutationPlan {
            mutations,
            preconditions,
        })
    }

    fn plan_archive_blob_owner_put(
        &self,
        namespace: &str,
        key: &str,
        content: &[u8],
        now_secs: u64,
    ) -> Result<ScopedOwnerMutationPlan> {
        let space = &self.event_scope().memory_space_id;
        let subject = &self.event_scope().subject_id;
        self.storage().with_snapshot(|snap| {
            let mut batch = WriteBatch::new("plan_archive_blob_put");
            plan_archive_blob_put(
                snap, space, subject, namespace, key, content, now_secs, &mut batch,
            )?;
            Ok(ScopedOwnerMutationPlan {
                mutations: batch.mutations,
                preconditions: batch.preconditions,
            })
        })
    }

    pub(crate) fn plan_world_sense_set(
        &self,
        scope_id: &str,
        value: &WorldSense,
    ) -> Result<ScopedOwnerMutationPlan> {
        self.plan_typed_json_owner_put("world_sense", scope_id, value)
    }

    pub(crate) fn plan_world_sense_clear(&self, scope_id: &str) -> Result<ScopedOwnerMutationPlan> {
        self.plan_json_owner_delete("world_sense", scope_id)
    }

    pub(crate) fn plan_task_learning_upsert(
        &self,
        record: &TaskLearningRecord,
    ) -> Result<ScopedOwnerMutationPlan> {
        let subject = &self.event_scope().subject_id;
        let space = &self.event_scope().memory_space_id;
        let owner_key = scoped_task_learning_key(space, subject, &record.learning_id);
        let value = encode_json(record)?;
        self.storage().with_snapshot(|snap| {
            let prev_val = snap.get_json("task_learning", &owner_key)?;
            let prev_rec: Option<TaskLearningRecord> = prev_val
                .clone()
                .map(bm_core::compact_runtime::json::from_value)
                .transpose()
                .map_err(|e| Error::config("task_learning_by_chat_index", e.to_string()))?;
            let mut preconditions = Vec::new();
            push_exact_json_precondition(
                &mut preconditions,
                "task_learning",
                &owner_key,
                prev_val,
            )?;
            let mut indexes =
                BTreeMap::<String, (Option<Value>, Option<TaskLearningByChatIndex>)>::new();
            let mut moved_chat = false;
            if let Some(prev) = prev_rec.as_ref().filter(|p| {
                p.source_channel != record.source_channel
                    || p.source_chat_id != record.source_chat_id
            }) {
                moved_chat = true;
                let old_key = TaskLearningByChatIndex::build(
                    1,
                    space,
                    &prev.source_channel,
                    &prev.source_chat_id,
                    std::iter::empty(),
                )?
                .physical_key;
                let before = snap.get_json(TaskLearningByChatIndex::NAMESPACE, &old_key)?;
                let current = before
                    .clone()
                    .map(|v| decode_typed_recall_index::<TaskLearningByChatIndex>(&old_key, v))
                    .transpose()?
                    .ok_or_else(|| {
                        Error::config(
                            "task_learning_by_chat_index",
                            "task learning exists without its prior chat index",
                        )
                    })?;
                let mut entries = current.entries().to_vec();
                entries.retain(|e| !(e.namespace == "task_learning" && e.key == owner_key));
                let next = TaskLearningByChatIndex::build(
                    current.revision().saturating_add(1),
                    space,
                    &prev.source_channel,
                    &prev.source_chat_id,
                    entries,
                )?;
                indexes.insert(old_key, (before, Some(next)));
            }
            let new_key = TaskLearningByChatIndex::build(
                1,
                space,
                &record.source_channel,
                &record.source_chat_id,
                std::iter::empty(),
            )?
            .physical_key;
            let (before, current) = if let Some(staged) = indexes.remove(&new_key) {
                staged
            } else {
                let before = snap.get_json(TaskLearningByChatIndex::NAMESPACE, &new_key)?;
                let current = before
                    .clone()
                    .map(|v| decode_typed_recall_index::<TaskLearningByChatIndex>(&new_key, v))
                    .transpose()?;
                (before, current)
            };
            if prev_rec.is_some() && !moved_chat && current.is_none() {
                return Err(Error::config(
                    "task_learning_by_chat_index",
                    "task learning exists without its required chat index",
                ));
            }
            let mut entries = current
                .as_ref()
                .map(|idx| idx.entries().to_vec())
                .unwrap_or_default();
            let entry_rev = entries
                .iter()
                .find(|e| e.namespace == "task_learning" && e.key == owner_key)
                .map(|e| e.revision.saturating_add(1))
                .unwrap_or(1);
            entries.retain(|e| !(e.namespace == "task_learning" && e.key == owner_key));
            entries.push(RecallIndexAddress::json(
                "task_learning",
                &owner_key,
                entry_rev,
                record.observed_at.max(1),
                &value,
            )?);
            let next = TaskLearningByChatIndex::build(
                current
                    .as_ref()
                    .map(|idx| idx.revision().saturating_add(1))
                    .unwrap_or(1),
                space,
                &record.source_channel,
                &record.source_chat_id,
                entries,
            )?;
            indexes.insert(new_key, (before, Some(next)));
            let mut mutations = Vec::new();
            for (idx_key, (before_idx, next_idx)) in indexes {
                push_exact_json_precondition(
                    &mut preconditions,
                    TaskLearningByChatIndex::NAMESPACE,
                    &idx_key,
                    before_idx,
                )?;
                mutations.push(Mutation::PutJson {
                    namespace: TaskLearningByChatIndex::NAMESPACE.to_string(),
                    key: idx_key,
                    value: encode_json(&next_idx.expect("staged task-learning index exists"))?,
                });
            }
            mutations.push(Mutation::PutJson {
                namespace: "task_learning".to_string(),
                key: owner_key,
                value,
            });
            Ok(ScopedOwnerMutationPlan {
                mutations,
                preconditions,
            })
        })
    }

    pub(crate) fn plan_task_artifact_put(
        &self,
        record: &TaskArtifactRecord,
    ) -> Result<ScopedOwnerMutationPlan> {
        let key = scoped_task_artifact_key(
            &self.event_scope().memory_space_id,
            &self.event_scope().subject_id,
            &record.artifact.run_id,
            &record.artifact.artifact_id,
        );
        self.plan_typed_json_owner_put("task_artifact", &key, record)
    }

    pub(crate) fn plan_task_artifact_delete(
        &self,
        run_id: &str,
        artifact_id: &str,
    ) -> Result<ScopedOwnerMutationPlan> {
        let key = scoped_task_artifact_key(
            &self.event_scope().memory_space_id,
            &self.event_scope().subject_id,
            run_id,
            artifact_id,
        );
        self.plan_json_owner_delete("task_artifact", &key)
    }

    pub(crate) fn plan_runtime_skill_write(
        &self,
        name: &str,
        content: &[u8],
    ) -> Result<ScopedOwnerMutationPlan> {
        let before = self.storage().get_blob("skills", name)?;
        Ok(ScopedOwnerMutationPlan {
            mutations: vec![Mutation::PutBlob {
                namespace: "skills".to_string(),
                key: name.to_string(),
                bytes: content.to_vec(),
            }],
            preconditions: vec![blob_precondition("skills", name, before.as_deref())],
        })
    }

    pub(crate) fn plan_runtime_skill_remove(&self, name: &str) -> Result<ScopedOwnerMutationPlan> {
        let before = self.storage().get_blob("skills", name)?;
        Ok(ScopedOwnerMutationPlan {
            mutations: before
                .as_ref()
                .map(|_| Mutation::DeleteBlob {
                    namespace: "skills".to_string(),
                    key: name.to_string(),
                })
                .into_iter()
                .collect(),
            preconditions: vec![blob_precondition("skills", name, before.as_deref())],
        })
    }

    pub(crate) fn plan_legacy_memory_set(
        &self,
        content: &str,
        now_secs: u64,
    ) -> Result<ScopedOwnerMutationPlan> {
        self.plan_archive_blob_owner_put("memory", "MEMORY.md", content.as_bytes(), now_secs)
    }

    pub(crate) fn plan_daily_note_write(
        &self,
        name: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<ScopedOwnerMutationPlan> {
        self.plan_archive_blob_owner_put("daily", name, content.as_bytes(), now_secs)
    }

    pub(crate) fn plan_continuity_snapshot_import_mutations(
        &self,
        plan: &ContinuitySnapshotImportPlan,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        let mut mutations = Vec::new();
        let mut preconditions = Vec::new();
        macro_rules! push_write {
            ($field:ident, $namespace:literal) => {
                if let Some(write) = plan.writes.$field.as_ref() {
                    push_continuity_write(
                        &mut mutations,
                        &mut preconditions,
                        $namespace,
                        &write.key,
                        write.observed.as_ref(),
                        &write.next,
                    )?;
                }
            };
        }
        push_write!(self_model, "self_model");
        push_write!(self_authored_core, "self_authored_core");
        push_write!(core_revision_ledger, "core_revision_ledger");
        push_write!(self_continuity, "self_continuity");
        push_write!(relationship_constitution, "relationship_constitution");
        push_write!(relationship_portfolio, "relationship_portfolio");
        push_write!(execution_state, "execution_state");
        Ok((mutations, preconditions))
    }

    /// Reverse-direction verification of a retired owner's manifest under the same snapshot fence.
    pub(crate) fn prove_retirement_inventory(
        &self,
        targets: &[SubjectRef],
        planes: ResidueSelection,
        counts: &ResidueCounts,
        budget: &RuntimeBudgetReport,
    ) -> Result<()> {
        let invalid =
            || Error::config_code("subject_erasure_repair_required", "owner_manifest_mismatch");
        let space = &targets.first().ok_or_else(invalid)?.space_id;
        let expected: BTreeMap<_, _> = targets
            .iter()
            .map(|r| (r.owner_component(), r.incarnation))
            .collect();
        let mut rows = budget.store_budget.kv_max_entries;
        let mut bytes = budget.store_budget.snapshot_max_bytes;
        let exceeded = || budget_error("retired owner inventory exceeds request budget");
        self.storage().with_snapshot(|snap| {
            for (selected, ns, total) in [
                (
                    planes.evidence,
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                    counts.evidence,
                ),
                (
                    planes.runtime_skills,
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                    counts.runtime_skills,
                ),
            ] {
                if !selected {
                    continue;
                }
                let mut remaining = total;
                let mut after = None;
                loop {
                    let limit = 32.min(rows.saturating_add(1));
                    let keys =
                        snap.list_json_keys_prefix_window(ns, "", after.as_deref(), limit)?;
                    rows = rows.checked_sub(keys.len()).ok_or_else(exceeded)?;
                    if keys.is_empty() {
                        break;
                    }
                    let docs = snap.get_json_batch(ns, &keys)?;
                    if docs.len() != keys.len() {
                        return Err(invalid());
                    }
                    for (_, value) in docs {
                        let enc_len = bm_core::compact_runtime::json::to_vec(&value)
                            .map_err(|_| invalid())?
                            .len();
                        bytes = bytes.checked_sub(enc_len).ok_or_else(exceeded)?;
                        if ns == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE {
                            let owner: bm_core::memory::GovernedEvidenceDocument =
                                serde_json::from_value(value).map_err(|_| invalid())?;
                            if owner.memory_space_id != *space
                                || owner.scope
                                    != bm_core::memory::EvidenceDocumentScope::SubjectPrivate
                            {
                                continue;
                            }
                            let Some(n) = expected.get(&owner.mounted_subject_id) else {
                                continue;
                            };
                            if owner.owner_incarnation != *n {
                                return Err(invalid());
                            }
                        } else {
                            let owner: RuntimeSkillOwnerRecord =
                                serde_json::from_value(value).map_err(|_| invalid())?;
                            let RuntimeSkillOwningScope::Subject { mounted_subject_id } =
                                owner.owning_scope
                            else {
                                continue;
                            };
                            if owner.memory_space_id != *space
                                || !expected.contains_key(&mounted_subject_id)
                            {
                                continue;
                            }
                        }
                        remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
                    }
                    if keys.len() < limit {
                        break;
                    }
                    after = keys.into_iter().last();
                }
                if remaining != 0 {
                    return Err(invalid());
                }
            }
            Ok(())
        })
    }
}
