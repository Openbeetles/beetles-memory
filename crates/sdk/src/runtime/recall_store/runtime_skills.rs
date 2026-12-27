//! RuntimeSkill scope closure, premise evidence, and task evidence binding on `RecallReadContext`.

use std::collections::BTreeSet;

use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    evidence_document_visible_to_subject, scoped_governed_evidence_document_key,
    validate_governed_evidence_document, GovernedEvidenceDocument, PremiseTypedSource,
    ProceduralLearningReadAvailabilityV1,
};
use bm_core::skills::{
    runtime_skill_scope_manifest_key, RuntimeSkillCreationRef, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope, RuntimeSkillPremise,
    RuntimeSkillScopeManifest,
};
use bm_core::task_execution::{TaskLearningRecord, TaskRunRecord};
use bm_core::{Error, Result};

use super::context::RecallReadContext;
use super::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use super::{RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MaterializedRuntimeSkillScopeClosure {
    pub(crate) memory_space_id: String,
    pub(crate) owning_scope: RuntimeSkillOwningScope,
    pub(crate) manifest: Option<Box<RuntimeSkillScopeManifest>>,
    pub(crate) records: Vec<RuntimeSkillOwnerRecord>,
    pub(crate) read_availability: ProceduralLearningReadAvailabilityV1,
}

impl MaterializedRuntimeSkillScopeClosure {
    pub(crate) fn read_availability(&self) -> ProceduralLearningReadAvailabilityV1 {
        self.read_availability
    }

    pub(crate) fn memory_space_id(&self) -> &str {
        &self.memory_space_id
    }

    pub(crate) fn owning_scope(&self) -> &RuntimeSkillOwningScope {
        &self.owning_scope
    }

    pub(crate) fn manifest(&self) -> Option<&RuntimeSkillScopeManifest> {
        self.manifest.as_deref()
    }

    pub(crate) fn records(&self) -> &[RuntimeSkillOwnerRecord] {
        &self.records
    }
}

pub(crate) fn depends_on_feedback(record: &RuntimeSkillOwnerRecord) -> bool {
    matches!(
        record.creation_ref,
        RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
    ) || !record
        .lifecycle
        .usage_outcome
        .retained_contributions
        .is_empty()
}

impl RecallReadContext<'_> {
    pub(crate) fn materialize_runtime_skill_scope(
        &mut self,
        memory_space_id: &str,
        owning_scope: &RuntimeSkillOwningScope,
        max_owners_per_scope: usize,
    ) -> Result<Option<Vec<RuntimeSkillOwnerRecord>>> {
        if max_owners_per_scope == 0 {
            return Err(Error::config(
                "recall_runtime_skill_scope",
                "request-pinned runtime skill owner bound must be positive",
            ));
        }
        let scope_key = (memory_space_id.to_string(), owning_scope.clone());
        if let Some(closure) = self.runtime_skill_scope_closures.get(&scope_key) {
            if closure.records.len() > max_owners_per_scope {
                return Err(Error::config(
                    "recall_runtime_skill_scope",
                    "materialized runtime skill scope exceeds the current request-pinned bound",
                ));
            }
            return Ok(closure.manifest.is_some().then(|| closure.records.clone()));
        }
        let manifest_key = runtime_skill_scope_manifest_key(memory_space_id, owning_scope)?;
        let fence = match owning_scope {
            RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
                self.materialize_subject_learning_fence(memory_space_id, mounted_subject_id)?
            }
            RuntimeSkillOwningScope::SharedProgram => {
                Some(ProceduralLearningReadAvailabilityV1::Ready)
            }
        };
        let Some(manifest) = self.read_json::<RuntimeSkillScopeManifest>(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        )?
        else {
            self.runtime_skill_scope_closures.insert(
                scope_key,
                MaterializedRuntimeSkillScopeClosure {
                    read_availability: fence.unwrap_or(ProceduralLearningReadAvailabilityV1::Ready),
                    memory_space_id: memory_space_id.to_string(),
                    owning_scope: owning_scope.clone(),
                    manifest: None,
                    records: Vec::new(),
                },
            );
            return Ok(None);
        };
        if manifest.physical_key != manifest_key
            || manifest.memory_space_id != memory_space_id
            || &manifest.owning_scope != owning_scope
            || manifest.owner_count != manifest.owner_bindings.len()
            || manifest.owner_count > max_owners_per_scope
            || manifest
                .owner_bindings
                .iter()
                .map(|b| &b.owner_ref)
                .collect_btree_set()
                .len()
                != manifest.owner_bindings.len()
            || manifest
                .owner_bindings
                .iter()
                .map(|b| &b.owner_physical_key)
                .collect_btree_set()
                .len()
                != manifest.owner_bindings.len()
        {
            return Err(Error::config(
                "recall_runtime_skill_scope",
                "runtime skill scope manifest identity, scope, or bound drift",
            ));
        }
        let owner_addresses = manifest
            .owner_bindings
            .iter()
            .map(|b| {
                (
                    RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                    b.owner_physical_key.clone(),
                )
            })
            .collect::<Vec<_>>();
        let mut records = self
            .read_json_values(&owner_addresses)?
            .into_iter()
            .map(|((_, key), value)| {
                value
                    .ok_or_else(|| {
                        Error::config(
                            "recall_runtime_skill_scope",
                            format!("bound runtime skill owner is missing at {key}"),
                        )
                    })
                    .and_then(|value| {
                        bm_core::compact_runtime::json::from_value::<RuntimeSkillOwnerRecord>(value)
                            .map_err(|error| {
                                Error::config(
                                    "recall_runtime_skill_scope",
                                    format!("invalid runtime skill owner at {key}: {error}"),
                                )
                            })
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let bindings = records
            .iter()
            .map(RuntimeSkillOwnerBinding::from_record)
            .collect::<Result<Vec<_>>>()?;
        manifest.validate_exact(
            memory_space_id,
            owning_scope,
            bindings,
            max_owners_per_scope,
        )?;
        if fence.is_none() && records.iter().any(depends_on_feedback) {
            return Err(Error::config(
                "procedural_read_authority",
                "feedback-derived RuntimeSkill exists without subject initialization",
            ));
        }
        if fence.is_some_and(|value| !value.is_ready()) {
            for record in records.iter().filter(|r| depends_on_feedback(r)) {
                self.json_cache.remove(&(
                    RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                    record.physical_key.clone(),
                ));
            }
            records.retain(|record| !depends_on_feedback(record));
        } else if let RuntimeSkillOwningScope::Subject { mounted_subject_id } = owning_scope {
            records = self.filter_feedback_derived_runtime_skills(
                memory_space_id,
                mounted_subject_id,
                records,
            )?;
        }
        self.runtime_skill_scope_closures.insert(
            scope_key,
            MaterializedRuntimeSkillScopeClosure {
                read_availability: fence.unwrap_or(ProceduralLearningReadAvailabilityV1::Ready),
                memory_space_id: memory_space_id.to_string(),
                owning_scope: owning_scope.clone(),
                manifest: Some(Box::new(manifest)),
                records: records.clone(),
            },
        );
        Ok(Some(records))
    }

    pub(crate) fn materialize_runtime_skill_scopes(
        &mut self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        max_owners_per_scope: usize,
    ) -> Result<(usize, usize)> {
        self.materialize_runtime_skill_scope(
            memory_space_id,
            &RuntimeSkillOwningScope::Subject {
                mounted_subject_id: mounted_subject_id.to_string(),
            },
            max_owners_per_scope,
        )?;
        self.materialize_runtime_skill_scope(
            memory_space_id,
            &RuntimeSkillOwningScope::SharedProgram,
            max_owners_per_scope,
        )?;
        let closures = [
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: mounted_subject_id.to_string(),
            },
            RuntimeSkillOwningScope::SharedProgram,
        ]
        .into_iter()
        .map(|scope| {
            self.runtime_skill_scope_closures
                .get(&(memory_space_id.to_string(), scope))
                .ok_or_else(|| {
                    Error::config(
                        "recall_runtime_skill_scope",
                        "materializer did not retain both exact scope observations",
                    )
                })
        })
        .collect::<Result<Vec<_>>>()?;
        let owner_key_count = closures.iter().try_fold(0usize, |total, closure| {
            total.checked_add(closure.records.len()).ok_or_else(|| {
                Error::config(
                    "recall_runtime_skill_scope",
                    "runtime skill owner-key count overflow",
                )
            })
        })?;
        Ok((closures.len(), owner_key_count))
    }

    pub(crate) fn materialize_runtime_skill_premise_evidence(
        &mut self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        viewer_incarnation: u64,
        max_evidence_reads_per_owner: usize,
    ) -> Result<()> {
        if max_evidence_reads_per_owner == 0 {
            return Err(Error::config(
                "recall_runtime_skill_premise_evidence",
                "premise evidence read budget must be positive",
            ));
        }
        let mut evidence_refs = BTreeSet::new();
        for closure in self.runtime_skill_scope_closures.values() {
            for owner in &closure.records {
                let mut owner_refs = BTreeSet::new();
                for requirement in &owner.intrinsic_contract.premises {
                    if let RuntimeSkillPremise::GovernedEnvironmentEvidence {
                        evidence_revision_ref,
                    } = &requirement.premise
                    {
                        owner_refs.insert(evidence_revision_ref.clone());
                    }
                    owner_refs.extend(requirement.governed_evidence_refs.iter().cloned());
                }
                if owner_refs.len() > max_evidence_reads_per_owner {
                    return Err(Error::config(
                        "recall_runtime_skill_premise_evidence",
                        "runtime skill premise evidence read budget exceeded before owner IO",
                    ));
                }
                evidence_refs.extend(owner_refs);
            }
        }
        let addresses = evidence_refs
            .iter()
            .map(|evidence_ref| {
                Ok((
                    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                    scoped_governed_evidence_document_key(
                        memory_space_id,
                        &evidence_ref.owner_ref.owner_id,
                    )?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        self.read_json_values(&addresses)?;
        for (evidence_ref, (_, key)) in evidence_refs.into_iter().zip(addresses) {
            let present = match self.cached_json::<GovernedEvidenceDocument>(
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
                &key,
            )? {
                Some(document) => {
                    validate_governed_evidence_document(&document).map_err(|rejection| {
                        Error::config(
                            "recall_runtime_skill_premise_evidence",
                            format!("invalid governed evidence owner: {rejection:?}"),
                        )
                    })?;
                    document.memory_space_id == memory_space_id
                        && evidence_document_visible_to_subject(
                            document.scope,
                            document.privacy,
                            &document.mounted_subject_id,
                            document.owner_incarnation,
                            mounted_subject_id,
                            viewer_incarnation,
                        )
                        && document.document_id == evidence_ref.owner_ref.owner_id
                        && document.owner_revision == evidence_ref.owner_revision
                }
                None => false,
            };
            self.runtime_skill_premise_evidence
                .insert(evidence_ref, present);
        }
        Ok(())
    }

    pub(crate) fn bind_runtime_skill_task_run_evidence(
        &mut self,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
        record: &TaskRunRecord,
    ) -> Result<()> {
        if record.run.source_channel != channel_id
            || record.run.source_chat_id != chat_id
            || record.run.run_id.trim().is_empty()
        {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "TaskRun evidence scope or identity drift",
            ));
        }
        self.bind_runtime_skill_task_evidence(
            PremiseTypedSource::TaskRun,
            &record.run.run_id,
            memory_space_id,
            channel_id,
            chat_id,
        )
    }

    pub(crate) fn bind_runtime_skill_task_learning_evidence(
        &mut self,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
        record: &TaskLearningRecord,
    ) -> Result<()> {
        if record.source_channel != channel_id
            || record.source_chat_id != chat_id
            || record.learning_id.trim().is_empty()
        {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "TaskLearning evidence scope or identity drift",
            ));
        }
        self.bind_runtime_skill_task_evidence(
            PremiseTypedSource::TaskLearning,
            &record.learning_id,
            memory_space_id,
            channel_id,
            chat_id,
        )
    }

    fn bind_runtime_skill_task_evidence(
        &mut self,
        source: PremiseTypedSource,
        safe_ref: &str,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<()> {
        let key = (source, safe_ref.to_string());
        let binding = (
            memory_space_id.to_string(),
            channel_id.to_string(),
            chat_id.to_string(),
        );
        if self
            .runtime_skill_task_evidence
            .get(&key)
            .is_some_and(|existing| existing != &binding)
        {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "typed task evidence has conflicting session scope",
            ));
        }
        self.runtime_skill_task_evidence.insert(key, binding);
        Ok(())
    }
}
