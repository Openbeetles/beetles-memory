//! The existing learning worker's subject-wide, bounded reconciliation branch.
//! No fabricated turn, second queue or host-owned permission state is involved.
use super::*;
use crate::runtime::procedural_store::feedback_common::validate_subject_reconciliation_job;
use crate::runtime::procedural_store::method_reconciliation::{
    reconciliation_method_preconditions_in_snapshot, reconciliation_retained_task_refs_in_snapshot,
    reconciliation_withdrawn_task_refs_in_snapshot,
};
use crate::runtime::procedural_store::producer::read_verified_producer_in_snapshot;
use crate::runtime::procedural_store::reconciliation::{
    commit_reconciliation_page, replay_reconciliation_page, ProceduralReconciliationCommit,
    ProceduralReconciliationPageAction as PageAction, ProceduralReconciliationPageInput,
};
use crate::runtime::procedural_store::reconciliation_support::resume_reconciliation_capacity;
use crate::runtime::procedural_store::source_dependents_verify::read_verified_source_dependents_in_snapshot;
use crate::runtime::recall_store::procedural_receipts::{
    validate_reconciliation_checkpoint_commitment,
    validate_reconciliation_completion_single_receipt,
};
use crate::runtime::recall_store::procedural_semantic::VerifiedProceduralProducer;
use crate::runtime::recall_store::{
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{GovernedOwnerRevisionRef, ProceduralFeedbackJobStatusV1};
use bm_core::memory::{
    ProceduralAppliedOwnerBindingV1 as Binding, ProceduralFeedbackApplicationLedgerV3,
    ProceduralLearningWorkV1, ProceduralProducerStateV1, ProceduralProducerToolV1,
    ProceduralReconciliationCheckpointV1, ProceduralReconciliationCursorV1 as Cursor,
    ProceduralReconciliationDependencyPinV1 as Dependency,
    ProceduralReconciliationManifestPinV1 as Pin, ProceduralReconciliationManifestPinsV1 as Pins,
    ProceduralReconciliationOwnerProofV1 as Proof,
    ProceduralReconciliationReadDispositionV1 as Disposition, ProceduralSubjectValidityRootV1,
    ToolExecutionContributionV1,
};
use bm_core::skills::{
    AgentToolExperienceBodyV1 as Body, AgentToolExperienceHeadStateV3, AgentToolExperienceStatus,
};

struct Source {
    ledger: ProceduralFeedbackApplicationLedgerV3,
    evidence: Option<PostTurnLearningEvidenceV3>,
    producer: Option<VerifiedProceduralProducer>,
    permitted: bool,
}

/// Read availability and task history are separate: losing a method author
/// does not erase independent, still-authorized task outcomes.
pub(super) struct ReconciledToolMaterial {
    pub body: Option<(Body, AgentToolExperienceStatus)>,
    pub retained_tasks: Vec<bm_core::memory::MethodTaskContributionRefV1>,
}

fn repair() -> Error {
    feedback_error(crate::ProceduralLearningErrorKeyV1::RepairRequired)
}

/// Only immutable revisions of this exact asset can attest that a source was
/// actually applied. A declaration merely present in a ledger is not enough.
/// Counters here are deliberately not reused; the Core reducer rebuilds them
/// after current authority has selected the valid subset.
fn complete_applied_tool_body(
    current: &AgentToolExperienceRevisionMaterialV4,
    history: &[AgentToolExperienceRevisionMaterialV4],
    max_references: usize,
) -> Result<Body> {
    let mut body = current.body.clone();
    let merge_refs = |target: &mut Vec<bm_core::memory::ProceduralContributionRefV1>,
                      incoming: &[bm_core::memory::ProceduralContributionRefV1]|
     -> Result<()> {
        let mut refs = target
            .iter()
            .map(|reference| (reference.contribution_id.clone(), reference.clone()))
            .collect_btree_map();
        for reference in incoming {
            if refs
                .insert(reference.contribution_id.clone(), reference.clone())
                .is_some_and(|before| before != *reference)
            {
                return Err(repair());
            }
        }
        *target = refs.into_values().collect();
        Ok(())
    };
    for material in history {
        if material.owner_ref != current.owner_ref
            || material.memory_space_id != current.memory_space_id
            || material.owning_scope != current.owning_scope
            || !material.validate_contract().accepted
        {
            return Err(repair());
        }
        match (&mut body, &material.body) {
            (
                Body::Execution { contributions, .. },
                Body::Execution {
                    contributions: old, ..
                },
            ) => merge_refs(contributions, old)?,
            (
                Body::Method {
                    task_signature,
                    procedure,
                    sources,
                    usage_contributions,
                    ..
                },
                Body::Method {
                    task_signature: old_task,
                    procedure: old_procedure,
                    sources: old_sources,
                    usage_contributions: old_usage,
                    ..
                },
            ) => {
                if task_signature != old_task || procedure != old_procedure {
                    continue;
                }
                for source in old_sources {
                    if let Some(retained) = sources.iter_mut().find(|retained| {
                        retained.canonical_identity() == source.canonical_identity()
                    }) {
                        if retained.method_digest() != source.method_digest() {
                            return Err(repair());
                        }
                        match (retained, source) {
                            (
                                bm_core::skills::AgentToolMethodSourceRefV2::ProducerDeclaration {
                                    execution_refs,
                                    ..
                                },
                                bm_core::skills::AgentToolMethodSourceRefV2::ProducerDeclaration {
                                    execution_refs: old_refs,
                                    ..
                                },
                            ) => merge_refs(execution_refs, old_refs)?,
                            (left, right) if left == right => {}
                            _ => return Err(repair()),
                        }
                    } else {
                        sources.push(source.clone());
                    }
                }
                bm_core::skills::AgentToolMethodSourceRefV2::canonicalize(sources)?;
                for reference in old_usage {
                    if let Some(existing) = usage_contributions
                        .iter()
                        .find(|existing| existing.contribution_id == reference.contribution_id)
                    {
                        if existing != reference {
                            return Err(repair());
                        }
                    } else {
                        usage_contributions.push(reference.clone());
                    }
                }
                usage_contributions
                    .compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
            }
            _ => return Err(repair()),
        }
        if body.contribution_count() > max_references {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::BudgetExceeded,
            ));
        }
    }
    Ok(body)
}

fn read<T: serde::de::DeserializeOwned>(
    store: &StorePlatform,
    namespace: &str,
    key: &str,
    conditions: &mut Vec<Precondition>,
) -> Result<Option<T>> {
    let value = store
        .read_json_docs_by_keys(namespace, &[key.to_owned()])?
        .pop()
        .map(|(_, value)| value);
    conditions.push(match &value {
        Some(expected) => Precondition::JsonExact {
            namespace: namespace.into(),
            key: key.into(),
            expected: expected.clone(),
        },
        None => Precondition::JsonAbsent {
            namespace: namespace.into(),
            key: key.into(),
        },
    });
    value
        .map(|value| bm_core::compact_runtime::json::from_value(value).map_err(|_| repair()))
        .transpose()
}

impl MemoryRuntime {
    pub fn procedural_reconciliation_status(
        &self,
        request: crate::MemoryProceduralReconciliationStatusRequest,
    ) -> Result<crate::MemoryProceduralReconciliationStatusReport> {
        use bm_core::memory::{
            MemoryMutationReceipt, ProceduralLearningReadAvailabilityV1 as Availability,
            ProceduralReconciliationBlockV1, ProceduralSubjectValidityStateV1 as State,
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
        };
        let operation = crate::ProceduralLearningSdkOperation::Status;
        (|| {
            let _lease_scope = self.ensure_active_runtime_budget_lease()?;
            // Revalidate the issuer as well as the supplied non-wire seal.
            self.learning_attachment_status_authority().map_err(|_| {
                procedural_error(
                    operation,
                    crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
                )
            })?;
            if !request
                .authority
                .authorizes(&self.governance_attachment_identity()?)
            {
                return Err(procedural_error(
                    operation,
                    crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
                ));
            }
            let store = &self.config.store_platform;
            let outcome = store.recall_store().with_read_session(
                &self.runtime_budget(),
                store.subject_authority().map(Arc::as_ref),
                |context| {
                    let mut report = crate::MemoryProceduralReconciliationStatusReport {
                        read_availability: Availability::Ready,
                        block_reason: None,
                        recovery: None,
                    };
                    let Some(root) = context.read_subject_learning_root(
                        &self.config.memory_space_id,
                        &self.config.scoped_runtime.mounted_subject_id,
                    )?
                    else {
                        return Ok(report);
                    };
                    let reference = match &root.state {
                        State::Ready { completion } => {
                            completion.as_ref().map(|completion| &completion.work)
                        }
                        State::Reconciling { work } => {
                            report.read_availability = Availability::Reconciling;
                            Some(work)
                        }
                        State::Blocked { work, reason } => {
                            report.read_availability = Availability::Blocked;
                            report.block_reason = Some(*reason);
                            Some(work)
                        }
                    };
                    let Some(reference) = reference else {
                        return Ok(report);
                    };
                    let job: ProceduralFeedbackJobV2 = context
                        .read_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &reference.job_id)?
                        .ok_or_else(repair)?;
                    validate_subject_reconciliation_job(&root, &job)?;
                    if let Some(authority) = &job.checkpoint_authority {
                        let key = authority.operation.storage_key();
                        let receipt: MemoryMutationReceipt = context
                            .read_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?
                            .ok_or_else(repair)?;
                        validate_reconciliation_checkpoint_commitment(&job, &receipt)?;
                    }
                    if let Some(completion) = &job.receipt {
                        let key = completion.mutation_receipt_key();
                        let receipt: MemoryMutationReceipt = context
                            .read_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?
                            .ok_or_else(repair)?;
                        validate_reconciliation_completion_single_receipt(&job, &receipt)?;
                    }
                    if report.block_reason == Some(ProceduralReconciliationBlockV1::Capacity) {
                        report.recovery =
                            Some(crate::MemoryProceduralReconciliationRecoveryTarget {
                                job_id: job.job_id,
                                expected_state_revision: job.state_revision,
                            });
                    }
                    Ok(report)
                },
            )?;
            Ok(outcome.value)
        })()
        .map_err(|error| {
            crate::ProceduralLearningSdkError::from_owner_error(operation, &error).into_core_error()
        })
    }

    pub fn resume_procedural_reconciliation(
        &self,
        request: crate::MemoryProceduralReconciliationResumeRequest,
    ) -> Result<crate::MemoryProceduralReconciliationResumeReport> {
        let operation = crate::ProceduralLearningSdkOperation::ResumeReconciliation;
        (|| {
            self.ensure_visible(
                "write.procedural_reconciliation_resume",
                self.capabilities.write,
            )
            .map_err(|_| {
                procedural_error(
                    operation,
                    crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable,
                )
            })?;
            if !self.procedural_subject_active() {
                return Err(procedural_error(
                    operation,
                    crate::ProceduralLearningErrorKeyV1::ScopeMismatch,
                ));
            }
            let governor = self
                .exact_system_governor_actor("procedural_reconciliation_resume")
                .map_err(|_| {
                    procedural_error(
                        operation,
                        crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
                    )
                })?;
            let identity = bm_core::memory::MemoryMutationOperationIdentity::new(
                &request.operation_id,
                &self.config.memory_space_id,
                &self.config.scoped_runtime.mounted_subject_id,
                governor,
                bm_core::memory::MemoryMutationOperationKind::ProceduralLearning,
            )?;
            let store = &self.config.store_platform;
            let report = resume_reconciliation_capacity(
                store.storage(),
                &self.memory_write_transaction_scope(),
                &self.runtime_budget(),
                identity,
                request,
                self.config.clock.now_secs(),
            )?;
            if !report.replayed {
                self.notify_learning_wake_sinks();
            }
            Ok(report)
        })()
        .map_err(|error| {
            crate::ProceduralLearningSdkError::from_owner_error(operation, &error).into_core_error()
        })
    }

    pub(crate) fn run_claimed_procedural_reconciliation_job(
        &self,
        job: &ProceduralFeedbackJobV2,
        lease_owner: &str,
    ) -> Result<ProceduralReconciliationCommit> {
        if !self.capabilities.procedural_learning.worker.visible
            || !self.procedural_subject_active()
            || job.work.subject_scope().memory_space_id != self.config.memory_space_id
            || job.work.subject_scope().mounted_subject_id
                != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(feedback_error(
                crate::ProceduralLearningErrorKeyV1::ProducerAuthorityDenied,
            ));
        }
        let ProceduralLearningWorkV1::Reconcile { source: work } = &job.work else {
            return Err(repair());
        };
        let store = &self.config.store_platform;
        if let Some(replay) = replay_reconciliation_page(
            store.storage(),
            &self.memory_write_transaction_scope(),
            job,
            lease_owner,
            &self.config.scoped_runtime.actor_subject_id,
        )? {
            return Ok(replay);
        }
        let budget = self.runtime_budget();
        let now = self.config.clock.now_secs();
        let mut conditions = Vec::new();
        let root: ProceduralSubjectValidityRootV1 = read(
            store,
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &job.discovery_root_key,
            &mut conditions,
        )?
        .ok_or_else(repair)?;
        root.validate(bm_core::memory::MAX_PROCEDURAL_SUBJECT_SCOPES)?;
        let tool_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: work.scope.mounted_subject_id.clone(),
        };
        let skill_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: work.scope.mounted_subject_id.clone(),
        };
        let tool_key =
            agent_tool_experience_scope_manifest_key(&work.scope.memory_space_id, &tool_scope)?;
        let skill_key =
            runtime_skill_scope_manifest_key(&work.scope.memory_space_id, &skill_scope)?;
        let mut tools: Option<AgentToolExperienceScopeManifestV1> = read(
            store,
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &tool_key,
            &mut conditions,
        )?;
        let mut skills: Option<RuntimeSkillScopeManifest> = read(
            store,
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &skill_key,
            &mut conditions,
        )?;
        if let Some(manifest) = &tools {
            manifest.validate_exact(
                manifest.bindings.clone(),
                budget
                    .governed_state_budget
                    .max_agent_tool_experience_owners_per_subject,
            )?;
        }
        if let Some(manifest) = &skills {
            manifest.validate_exact(
                &work.scope.memory_space_id,
                &skill_scope,
                manifest.owner_bindings.clone(),
                budget
                    .governed_state_budget
                    .max_retained_runtime_skill_owners_per_scope,
            )?;
        }
        let pins = |tools: &Option<AgentToolExperienceScopeManifestV1>,
                    skills: &Option<RuntimeSkillScopeManifest>| Pins {
            agent_tool: tools.as_ref().map_or(Pin::Absent, |manifest| Pin::Present {
                revision: manifest.revision,
                bindings_digest: manifest.bindings_digest.clone(),
            }),
            runtime_skill: skills
                .as_ref()
                .map_or(Pin::Absent, |manifest| Pin::Present {
                    revision: manifest.revision,
                    bindings_digest: manifest.bindings_digest.clone(),
                }),
        };
        let mut checkpoint = match &job.checkpoint {
            Some(checkpoint) => checkpoint.clone(),
            None => ProceduralReconciliationCheckpointV1::begin(
                work,
                &root,
                pins(&tools, &skills),
                now,
            )?,
        };
        checkpoint.validate_for(work)?;
        let snapshot_changed = checkpoint.root_revision != root.revision
            || checkpoint.root_digest != root.content_digest
            || checkpoint.current_manifests != pins(&tools, &skills);
        let dependencies_changed = if snapshot_changed {
            false
        } else {
            match self
                .refresh_reconciliation_dependencies(&checkpoint.dependencies, &mut conditions)
            {
                Ok(()) => false,
                Err(Error::Conflict { .. }) => true,
                Err(error) => return Err(error),
            }
        };
        if snapshot_changed || dependencies_changed {
            let checkpoint = ProceduralReconciliationCheckpointV1::begin(
                work,
                &root,
                pins(&tools, &skills),
                now,
            )?;
            let mut exact_conditions = Vec::new();
            merge_all_preconditions(&mut exact_conditions, conditions)?;
            return commit_reconciliation_page(
                store.storage(),
                &self.memory_write_transaction_scope(),
                &budget,
                ProceduralReconciliationPageInput {
                    claimed_job: job.clone(),
                    lease_owner: lease_owner.into(),
                    actor_subject_id: self.config.scoped_runtime.actor_subject_id.clone(),
                    checkpoint,
                    mutations: Vec::new(),
                    preconditions: exact_conditions,
                    action: PageAction::RestartSnapshot,
                    now,
                },
            );
        }
        let finish = matches!(checkpoint.cursor, Cursor::Complete);
        let mut mutations = Vec::new();
        let mut sources = BTreeMap::new();
        match checkpoint.cursor.clone() {
            Cursor::AgentTool { after } => {
                let next = tools
                    .as_ref()
                    .and_then(|manifest| {
                        manifest.bindings.iter().find(|binding| {
                            after
                                .as_ref()
                                .is_none_or(|previous| binding.owner_ref > previous.owner_ref)
                        })
                    })
                    .cloned();
                if let Some(binding) = next {
                    let head: AgentToolExperienceOwnerHeadV3 = read(
                        store,
                        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                        &binding.head_key,
                        &mut conditions,
                    )?
                    .ok_or_else(repair)?;
                    if AgentToolExperienceHeadBindingV1::from_head(&head)? != binding {
                        return Err(repair());
                    }
                    if head.retained_revisions.len()
                        > budget
                            .governed_state_budget
                            .max_agent_tool_experience_revisions_per_owner
                    {
                        return Err(feedback_error(
                            crate::ProceduralLearningErrorKeyV1::BudgetExceeded,
                        ));
                    }
                    let mut current_material = None;
                    let mut applied_materials = Vec::new();
                    for retained in &head.retained_revisions {
                        let exact = Binding::AgentToolExperience {
                            owner_revision: GovernedOwnerRevisionRef::try_new(
                                head.owner_ref.clone(),
                                retained.owner_revision,
                            )?,
                            content_digest: retained.content_digest.clone(),
                        };
                        let mut withdrawn_task_refs = Vec::new();
                        let disposition = if head.state
                            == AgentToolExperienceHeadStateV3::Tombstoned
                        {
                            Disposition::Withdrawn
                        } else {
                            let material: AgentToolExperienceRevisionMaterialV4 = read(
                                store,
                                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                                &retained.material_key,
                                &mut conditions,
                            )?
                            .ok_or_else(repair)?;
                            if !material.validate_contract().accepted
                                || material.content_digest != retained.content_digest
                                || material.owner_ref != head.owner_ref
                                || material.owner_revision != retained.owner_revision
                            {
                                return Err(repair());
                            }
                            let reduced = self.reconcile_tool_material(
                                &material,
                                &material.body,
                                &mut sources,
                                &mut checkpoint.dependencies,
                                &mut conditions,
                            )?;
                            let permitted = reduced.body.as_ref().is_some_and(|(body, status)| {
                                body == &material.body && status == &material.status
                            });
                            let (withdrawn, task_conditions) =
                                store.storage().with_snapshot(|snap| {
                                    reconciliation_withdrawn_task_refs_in_snapshot(
                                        snap,
                                        &work.scope,
                                        &material,
                                        &checkpoint,
                                        &conditions,
                                        store.capacity(),
                                    )
                                })?;
                            withdrawn_task_refs = withdrawn;
                            merge_all_preconditions(&mut conditions, task_conditions)?;
                            if material.owner_revision == head.current_revision {
                                current_material = Some(material.clone());
                            }
                            applied_materials.push(material);
                            if permitted {
                                Disposition::Visible
                            } else {
                                Disposition::Withdrawn
                            }
                        };
                        checkpoint.verified_owners.push(Proof {
                            binding: exact,
                            disposition,
                            withdrawn_task_refs,
                        });
                    }
                    let current_reduction = if let Some(material) = current_material {
                        let complete = complete_applied_tool_body(
                            &material,
                            &applied_materials,
                            budget
                                .governed_state_budget
                                .max_agent_tool_experience_evidence_refs_per_owner,
                        )?;
                        let reduced = self.reconcile_tool_material(
                            &material,
                            &complete,
                            &mut sources,
                            &mut checkpoint.dependencies,
                            &mut conditions,
                        )?;
                        Some((material, reduced.body))
                    } else {
                        None
                    };
                    let mut last_revision = head.current_revision;
                    if let Some((material, Some((body, status)))) = current_reduction {
                        if body != material.body || status != material.status {
                            let revision =
                                head.current_revision.checked_add(1).ok_or_else(repair)?;
                            if revision as usize
                                > budget
                                    .governed_state_budget
                                    .max_agent_tool_experience_revisions_per_owner
                            {
                                return Err(feedback_error(
                                    crate::ProceduralLearningErrorKeyV1::BudgetExceeded,
                                ));
                            }
                            let next_material = AgentToolExperienceRevisionMaterialV4::build(
                                &material.memory_space_id,
                                material.owning_scope.clone(),
                                &material.registry_id,
                                material.registry_scope.clone(),
                                &material.tool_id,
                                &material.schema_fingerprint,
                                revision,
                                body,
                                status,
                                material.privacy_class,
                                material.created_at,
                                now,
                                Some(AgentToolExperienceRetainedRevisionDigestV3::from_material(
                                    &material,
                                )?),
                            )?;
                            let mut retained = head.retained_revisions.clone();
                            retained.push(
                                AgentToolExperienceRetainedRevisionDigestV3::from_material(
                                    &next_material,
                                )?,
                            );
                            let next_head = AgentToolExperienceOwnerHeadV3::build(
                                &material.memory_space_id,
                                material.owning_scope.clone(),
                                head.owner_ref.clone(),
                                revision,
                                retained,
                            )?;
                            let manifest = tools.as_ref().ok_or_else(repair)?;
                            let mut bindings = manifest.bindings.clone();
                            bindings.retain(|binding| binding.owner_ref != head.owner_ref);
                            bindings.push(
                                AgentToolExperienceHeadBindingV1::from_head_and_material(
                                    &next_head,
                                    &next_material,
                                )?,
                            );
                            let next_manifest = AgentToolExperienceScopeManifestV1::build(
                                manifest.revision.checked_add(1).ok_or_else(repair)?,
                                &manifest.memory_space_id,
                                manifest.owning_scope.clone(),
                                bindings,
                                budget
                                    .governed_state_budget
                                    .max_agent_tool_experience_owners_per_subject,
                            )?;
                            let proof = Binding::AgentToolExperience {
                                owner_revision: next_material.owner_revision_ref(),
                                content_digest: next_material.content_digest.clone(),
                            };
                            let plan = AgentToolExperienceStoreMutationPlanV1::try_new(
                                format!("reconcile-{}", job.job_id),
                                self.config.scoped_runtime.actor_subject_id.clone(),
                                self.memory_write_transaction_scope(),
                                Some(head.clone()),
                                tools.clone(),
                                next_material,
                                next_head,
                                next_manifest.clone(),
                                now,
                            )?;
                            let (planned, expected, _) = combine_agent_tool_experience_plans(
                                &[plan],
                                budget
                                    .governed_state_budget
                                    .max_agent_tool_experience_owners_per_subject,
                            )?;
                            mutations.extend(planned);
                            merge_all_preconditions(&mut conditions, expected)?;
                            tools = Some(next_manifest);
                            last_revision = revision;
                            checkpoint.verified_owners.push(Proof {
                                binding: proof,
                                disposition: Disposition::Visible,
                                withdrawn_task_refs: Vec::new(),
                            });
                        }
                    }
                    checkpoint.cursor = Cursor::AgentTool {
                        after: Some(GovernedOwnerRevisionRef::try_new(
                            head.owner_ref,
                            last_revision,
                        )?),
                    };
                } else {
                    checkpoint.cursor = Cursor::RuntimeSkill { after: None };
                }
            }
            Cursor::RuntimeSkill { after } => {
                let next = skills
                    .as_ref()
                    .and_then(|manifest| {
                        manifest.owner_bindings.iter().find(|binding| {
                            after
                                .as_ref()
                                .is_none_or(|previous| binding.owner_ref > previous.owner_ref)
                        })
                    })
                    .cloned();
                if let Some(binding) = next {
                    let current: RuntimeSkillOwnerRecord = read(
                        store,
                        RUNTIME_SKILL_RECORD_NAMESPACE,
                        &binding.owner_physical_key,
                        &mut conditions,
                    )?
                    .ok_or_else(repair)?;
                    if RuntimeSkillOwnerBinding::from_record(&current)? != binding {
                        return Err(repair());
                    }
                    let mut allowed = true;
                    if let RuntimeSkillCreationRef::AgentToolExperiencePromotion {
                        experience_owner_ref,
                    } = &current.creation_ref
                    {
                        let tool_binding = tools
                            .as_ref()
                            .and_then(|manifest| {
                                manifest
                                    .bindings
                                    .iter()
                                    .find(|binding| &binding.owner_ref == experience_owner_ref)
                            })
                            .ok_or_else(repair)?;
                        let method_revision = GovernedOwnerRevisionRef::try_new(
                            experience_owner_ref.clone(),
                            tool_binding.current_revision,
                        )?;
                        let method_proof = checkpoint
                            .verified_owners
                            .iter()
                            .find(|proof| proof.binding.owner_revision_ref() == method_revision)
                            .ok_or_else(repair)?;
                        allowed = method_proof.disposition == Disposition::Visible;
                        if allowed {
                            let method: AgentToolExperienceRevisionMaterialV4 = read(
                                store,
                                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                                &tool_binding.material_key,
                                &mut conditions,
                            )?
                            .ok_or_else(repair)?;
                            if method_proof.binding
                                != (Binding::AgentToolExperience {
                                    owner_revision: method.owner_revision_ref(),
                                    content_digest: method.content_digest.clone(),
                                })
                            {
                                return Err(repair());
                            }
                            // Creation must reproduce the accepted method. Later
                            // revisions are governed by the RuntimeSkill owner;
                            // source permission is not an eternal text override.
                            allowed = method.status == AgentToolExperienceStatus::Active
                                && matches!(&method.body,
                                Body::Method { procedure, .. } if current.owner_revision != 1
                                    || procedure == &current.procedural_content.procedure);
                        }
                        for evidence in &current.intrinsic_contract.evidence_bindings {
                            self.reconciliation_source(
                                &evidence.safe_ref,
                                &mut sources,
                                &mut checkpoint.dependencies,
                                &mut conditions,
                            )?;
                            allowed &= sources
                                .get(&evidence.safe_ref)
                                .is_some_and(|source| source.permitted);
                        }
                    }
                    let mut usage = Vec::new();
                    for reference in &current.lifecycle.usage_outcome.retained_contributions {
                        self.reconciliation_source(
                            &reference.source_job_id,
                            &mut sources,
                            &mut checkpoint.dependencies,
                            &mut conditions,
                        )?;
                        let source = sources.get(&reference.source_job_id).ok_or_else(repair)?;
                        let contribution = source
                            .ledger
                            .runtime_skill_contributions
                            .iter()
                            .find(|value| value.reference().ok().as_ref() == Some(reference))
                            .ok_or_else(repair)?;
                        if source.permitted
                            && source.producer.as_ref().is_some_and(|producer| {
                                producer.current.spec.claims.usage_feedback
                                    && producer.historical.spec.claims.usage_feedback
                            })
                        {
                            usage.push(contribution.clone());
                        }
                    }
                    // Terminal owners retain only previously accepted sources;
                    // Core may update their statistics without reactivating or
                    // reauthoring them. Retirement is not a privacy exemption.
                    let next = current.apply_usage_contributions(
                        &usage,
                        budget
                            .governed_state_budget
                            .max_agent_tool_experience_evidence_refs_per_owner,
                        now,
                    )?;
                    if next != current {
                        let plan = self.plan_runtime_skill_owner_records(
                            &current.owning_scope,
                            vec![next.clone()],
                        )?;
                        if plan.preconditions.iter().any(|p| {
                            matches!(
                                p,
                                Precondition::BlobExactSha256 { .. }
                                    | Precondition::BlobAbsent { .. }
                            )
                        }) {
                            return Err(repair());
                        }
                        mutations.extend(plan.mutations);
                        merge_all_preconditions(&mut conditions, plan.preconditions)?;
                        let manifest = skills.as_ref().ok_or_else(repair)?;
                        let mut bindings = manifest.owner_bindings.clone();
                        bindings.retain(|binding| binding.owner_ref != current.owner_ref);
                        bindings.push(RuntimeSkillOwnerBinding::from_record(&next)?);
                        skills = Some(RuntimeSkillScopeManifest::build(
                            manifest.revision.checked_add(1).ok_or_else(repair)?,
                            &manifest.memory_space_id,
                            manifest.owning_scope.clone(),
                            bindings,
                            budget
                                .governed_state_budget
                                .max_retained_runtime_skill_owners_per_scope,
                        )?);
                    }
                    checkpoint.verified_owners.push(Proof {
                        withdrawn_task_refs: Vec::new(),
                        binding: Binding::RuntimeSkill {
                            binding: RuntimeSkillOwnerBinding::from_record(&next)?,
                        },
                        disposition: if allowed {
                            Disposition::Visible
                        } else {
                            Disposition::Withdrawn
                        },
                    });
                    checkpoint.cursor = Cursor::RuntimeSkill {
                        after: Some(next.owner_revision_ref()),
                    };
                } else {
                    checkpoint.cursor = Cursor::Complete;
                }
            }
            Cursor::Complete => {}
        }
        if !finish {
            checkpoint.page_number = checkpoint.page_number.checked_add(1).ok_or_else(repair)?;
            checkpoint.updated_at = now;
            checkpoint.current_manifests = pins(&tools, &skills);
            checkpoint
                .verified_owners
                .compact_sort_by_key(|proof| proof.binding.owner_revision_ref());
            let mut ordered = checkpoint
                .dependencies
                .into_iter()
                .map(|pin| {
                    bm_core::compact_runtime::json::to_vec(&pin)
                        .map(|key| (key, pin))
                        .map_err(|_| repair())
                })
                .collect::<Result<Vec<_>>>()?;
            ordered.compact_sort_by(|left, right| left.0.cmp(&right.0));
            ordered.dedup_by(|left, right| left.0 == right.0);
            checkpoint.dependencies = ordered.into_iter().map(|(_, pin)| pin).collect();
            checkpoint.content_digest = checkpoint.canonical_digest()?;
        }
        let mut exact_conditions = Vec::new();
        merge_all_preconditions(&mut exact_conditions, conditions)?;
        let method_conditions = store.storage().with_snapshot(|snap| {
            reconciliation_method_preconditions_in_snapshot(
                snap,
                &job.work.subject_scope(),
                &checkpoint,
                &mutations,
                &exact_conditions,
                store.capacity(),
            )
        })?;
        merge_all_preconditions(&mut exact_conditions, method_conditions)?;
        commit_reconciliation_page(
            store.storage(),
            &self.memory_write_transaction_scope(),
            &budget,
            ProceduralReconciliationPageInput {
                claimed_job: job.clone(),
                lease_owner: lease_owner.into(),
                actor_subject_id: self.config.scoped_runtime.actor_subject_id.clone(),
                checkpoint,
                mutations,
                preconditions: exact_conditions,
                action: if finish {
                    PageAction::Publish
                } else {
                    PageAction::Advance
                },
                now,
            },
        )
    }

    fn reconciliation_source(
        &self,
        job_id: &str,
        sources: &mut BTreeMap<String, Source>,
        dependencies: &mut Vec<Dependency>,
        conditions: &mut Vec<Precondition>,
    ) -> Result<()> {
        if sources.contains_key(job_id) {
            return Ok(());
        }
        let store = &self.config.store_platform;
        let ledger: ProceduralFeedbackApplicationLedgerV3 = read(
            store,
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            job_id,
            conditions,
        )?
        .ok_or_else(repair)?;
        ledger.validate()?;
        let job: ProceduralFeedbackJobV2 =
            read(store, PROCEDURAL_FEEDBACK_JOB_NAMESPACE, job_id, conditions)?
                .ok_or_else(repair)?;
        job.validate()?;
        if job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || ledger.identity != job.feedback_source()?.identity
            || ledger.identity.memory_space_id != self.config.memory_space_id
            || ledger.identity.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(repair());
        }
        let key = ConversationKey::new(
            &ledger.identity.memory_space_id,
            &ledger.identity.channel_id,
            &ledger.identity.conversation_id,
        )?;
        let physical_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &key,
            &ledger.identity.mounted_subject_id,
            &ledger.identity.turn_id,
        );
        let record: bm_core::memory::TranscriptTurnHeader = read(
            store,
            crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &physical_key,
            conditions,
        )?
        .ok_or_else(repair)?;
        dependencies.push(Dependency::Transcript {
            identity: ledger.identity.clone(),
            sequence: record.turn_seq,
            content_digest: bm_core::memory::procedural_turn_header_state_digest(&record)?,
            lifecycle: record.lifecycle_state,
        });
        let mut source = Source {
            ledger,
            evidence: None,
            producer: None,
            permitted: false,
        };
        if record.permits_post_turn_learning() {
            let evidence = *record.learning_evidence.ok_or_else(repair)?;
            if !evidence.validate_contract()
                || evidence.learning_evidence_digest != source.ledger.learning_evidence_digest
            {
                return Err(repair());
            }
            let reference = evidence.authority.producer_revision().ok_or_else(repair)?;
            let producer = store
                .storage()
                .with_snapshot(|snap| read_verified_producer_in_snapshot(snap, reference))?;
            producer
                .historical
                .authorize_evidence_with_current(
                    &producer.historical,
                    &source.ledger.identity.producer_scope(),
                    &evidence,
                )
                .map_err(|_| repair())?;
            conditions.push(Precondition::JsonExact {
                namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                key: producer.head.binding_key.clone(),
                expected: bm_core::compact_runtime::json::to_value(&producer.head)
                    .map_err(|_| repair())?,
            });
            source.permitted = self.reconciliation_producer_permitted(&producer, conditions)?;
            if let bm_core::memory::ProceduralProducerSourceAuthorityV1::GovernedSource {
                source_revision,
            } = &producer.historical.spec.source_authority
            {
                let (root, expected) = store.storage().with_snapshot(|snap| {
                    read_verified_source_dependents_in_snapshot(
                        snap,
                        &self.config.memory_space_id,
                        &source_revision.owner_ref,
                        crate::storage::config::StoreCapacityBudget::from_runtime_budget(
                            self.runtime_budget().store_budget,
                        ),
                    )
                })?;
                let root = root.ok_or_else(repair)?;
                merge_all_preconditions(conditions, expected)?;
                dependencies.push(Dependency::Source {
                    owner_ref: root.owner_ref,
                    post_image: root.current,
                    owner_state_digest: root.content_digest,
                });
            }
            dependencies.push(Dependency::Producer {
                original_revision: reference.clone(),
                current_revision: producer.head.current.clone(),
                permitted: source.permitted,
            });
            source.evidence = Some(evidence);
            source.producer = Some(producer);
        }
        sources.insert(job_id.into(), source);
        Ok(())
    }

    fn reconciliation_producer_permitted(
        &self,
        producer: &VerifiedProceduralProducer,
        conditions: &mut Vec<Precondition>,
    ) -> Result<bool> {
        let mut permitted = producer.current.state == ProceduralProducerStateV1::Active;
        let governance = self.validate_procedural_current_governance(
            &producer.historical,
            &producer.current,
            crate::ProceduralLearningSdkOperation::ApplyFeedback,
        );
        let source = self.resolve_procedural_source_authority(
            &producer.historical.spec.source_authority,
            crate::ProceduralLearningSdkOperation::ApplyFeedback,
        );
        for result in [governance.map(|_| Vec::new()), source] {
            match result {
                Ok(expected) => merge_all_preconditions(conditions, expected)?,
                Err(Error::Other { source, .. })
                    if source
                        .downcast_ref::<crate::ProceduralLearningSdkError>()
                        .is_some_and(|error| {
                            error.disposition
                                == crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected
                        }) =>
                {
                    permitted = false
                }
                Err(error) => return Err(error),
            }
        }
        Ok(permitted)
    }

    /// Feedback and reconciliation select retained sources through the same
    /// current authority boundary. Historical material is not a read grant.
    pub(super) fn authorized_retained_tool_body(
        &self,
        material: &AgentToolExperienceRevisionMaterialV4,
        conditions: &mut Vec<Precondition>,
    ) -> Result<Option<Body>> {
        self.authorized_retained_tool_material(material, conditions)
            .map(|reduced| reduced.body.map(|(body, _)| body))
    }

    pub(super) fn authorized_retained_tool_material(
        &self,
        material: &AgentToolExperienceRevisionMaterialV4,
        conditions: &mut Vec<Precondition>,
    ) -> Result<ReconciledToolMaterial> {
        self.reconcile_tool_material(
            material,
            &material.body,
            &mut BTreeMap::new(),
            &mut Vec::new(),
            conditions,
        )
    }

    fn reconciliation_governance_source(
        &self,
        source: &bm_core::memory::GovernanceMethodExtractionSourceV1,
        dependencies: &mut Vec<Dependency>,
        conditions: &mut Vec<Precondition>,
    ) -> Result<bool> {
        use bm_core::memory::{
            PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceExecutionBindingV1,
            PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        };
        let store = &self.config.store_platform;
        let job: PostTurnGovernanceJob = read(
            store,
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &source.source_job_id,
            conditions,
        )?
        .ok_or_else(repair)?;
        job.validate()?;
        if job.status != PostTurnGovernanceJobStatusV2::Succeeded
            || job.identity != source.identity
            || source.identity.memory_space_id != self.config.memory_space_id
            || source.identity.mounted_subject_id != self.config.scoped_runtime.mounted_subject_id
        {
            return Err(repair());
        }
        let PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id,
            binding_revision,
        } = &job.execution_binding
        else {
            return Err(repair());
        };
        let binding: PostTurnGovernanceBindingSnapshotV1 = read(
            store,
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            &format!("{binding_id}:{binding_revision}"),
            conditions,
        )?
        .ok_or_else(repair)?;
        let key = ConversationKey::new(
            &source.identity.memory_space_id,
            &source.identity.channel_id,
            &source.identity.conversation_id,
        )?;
        let physical = bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &key,
            &source.identity.mounted_subject_id,
            &source.identity.turn_id,
        );
        let record: bm_core::memory::TranscriptTurnHeader = read(
            store,
            crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &physical,
            conditions,
        )?
        .ok_or_else(repair)?;
        dependencies.push(Dependency::SemanticTranscript {
            identity: source.identity.clone(),
            sequence: record.turn_seq,
            content_digest: bm_core::memory::procedural_turn_header_state_digest(&record)?,
            lifecycle: record.lifecycle_state,
        });
        if !record.permits_post_turn_learning() {
            return Ok(false);
        }
        source.validate_against_header(&job, &binding, &record)?;
        let evidence = record.learning_evidence.as_deref().ok_or_else(repair)?;
        let reference = evidence.authority.producer_revision().ok_or_else(repair)?;
        let producer = store
            .storage()
            .with_snapshot(|snap| read_verified_producer_in_snapshot(snap, reference))?;
        let producer_scope = bm_core::memory::ProceduralProducerScopeV1 {
            memory_space_id: source.identity.memory_space_id.clone(),
            mounted_subject_id: source.identity.mounted_subject_id.clone(),
            channel_id: source.identity.channel_id.clone(),
            chat_id: source.identity.chat_id.clone(),
        };
        producer
            .historical
            .authorize_evidence_with_current(&producer.historical, &producer_scope, evidence)
            .map_err(|_| repair())?;
        let producer_permitted = self.reconciliation_producer_permitted(&producer, conditions)?;
        let mut permitted = producer_permitted
            && producer
                .historical
                .authorize_evidence_with_current(&producer.current, &producer_scope, evidence)
                .is_ok();
        conditions.push(Precondition::JsonExact {
            namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
            key: producer.head.binding_key.clone(),
            expected: bm_core::compact_runtime::json::to_value(&producer.head)
                .map_err(|_| repair())?,
        });
        dependencies.push(Dependency::Producer {
            original_revision: reference.clone(),
            current_revision: producer.head.current.clone(),
            permitted: producer_permitted,
        });
        for material in &source.materials {
            let bm_core::memory::MethodLearningMaterialSourceV1::GovernedRevision {
                revision, ..
            } = &material.source
            else {
                continue;
            };
            match self.resolve_procedural_source_authority(
                &bm_core::memory::ProceduralProducerSourceAuthorityV1::GovernedSource {
                    source_revision: revision.clone(),
                },
                crate::ProceduralLearningSdkOperation::ApplyFeedback,
            ) {
                Ok(expected) => merge_all_preconditions(conditions, expected)?,
                Err(Error::Other { source, .. })
                    if source
                        .downcast_ref::<crate::ProceduralLearningSdkError>()
                        .is_some_and(|error| {
                            error.disposition
                                == crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected
                        }) =>
                {
                    permitted = false
                }
                Err(error) => return Err(error),
            }
            let (root, expected) = store.storage().with_snapshot(|snap| {
                read_verified_source_dependents_in_snapshot(
                    snap,
                    &self.config.memory_space_id,
                    &revision.owner_ref,
                    crate::storage::config::StoreCapacityBudget::from_runtime_budget(
                        self.runtime_budget().store_budget,
                    ),
                )
            })?;
            let root = root.ok_or_else(repair)?;
            merge_all_preconditions(conditions, expected)?;
            dependencies.push(Dependency::Source {
                owner_ref: root.owner_ref,
                post_image: root.current,
                owner_state_digest: root.content_digest,
            });
        }
        Ok(permitted)
    }

    fn reconcile_tool_material(
        &self,
        material: &AgentToolExperienceRevisionMaterialV4,
        applied_body: &Body,
        sources: &mut BTreeMap<String, Source>,
        dependencies: &mut Vec<Dependency>,
        conditions: &mut Vec<Precondition>,
    ) -> Result<ReconciledToolMaterial> {
        let mut body = applied_body.clone();
        let mut references = match &body {
            Body::Execution { contributions, .. } => contributions.clone(),
            Body::Method { sources, .. } => sources
                .iter()
                .flat_map(|source| source.execution_refs().iter().cloned())
                .collect(),
        };
        let mut valid_tasks = Vec::new();
        for reference in body.method_usage_contributions() {
            self.reconciliation_source(
                &reference.source_job_id,
                sources,
                dependencies,
                conditions,
            )?;
            let source = sources.get(&reference.source_job_id).ok_or_else(repair)?;
            let task = source
                .ledger
                .method_task_contributions
                .iter()
                .find(|task| task.reference().ok().as_ref() == Some(reference))
                .ok_or_else(repair)?;
            references.extend(task.execution_refs.clone());
            valid_tasks.push(task.clone());
        }
        let store_platform = &self.config.store_platform;
        let (retained_tasks, task_conditions) = store_platform.storage().with_snapshot(|snap| {
            reconciliation_retained_task_refs_in_snapshot(
                snap,
                material,
                applied_body,
                dependencies,
                conditions,
                store_platform.capacity(),
            )
        })?;
        merge_all_preconditions(conditions, task_conditions)?;
        valid_tasks.retain(|task| {
            retained_tasks
                .iter()
                .any(|reference| reference.contribution_id == task.contribution_id)
        });
        // Registry fingerprints belong to immutable producer evidence, not to
        // the experience's asset identity. Never synthesize one from the owner.
        let mut tool = None;
        if let Some(reference) = references.first() {
            self.reconciliation_source(
                &reference.source_job_id,
                sources,
                dependencies,
                conditions,
            )?;
            tool = sources
                .get(&reference.source_job_id)
                .and_then(|source| {
                    source
                        .ledger
                        .execution_contributions
                        .iter()
                        .find(|fact| fact.reference().ok().as_ref() == Some(reference))
                })
                .map(|fact| fact.tool.clone());
        } else if let Body::Method {
            sources: method_sources,
            ..
        } = &body
        {
            for method in method_sources {
                if let Some(extraction) = method.governance_extraction() {
                    tool = Some(extraction.tool.clone());
                    break;
                }
                self.reconciliation_source(
                    method.source_job_id(),
                    sources,
                    dependencies,
                    conditions,
                )?;
                tool = sources
                    .get(method.source_job_id())
                    .and_then(|source| source.evidence.as_ref())
                    .and_then(|evidence| {
                        evidence.agent_tool_feedback.iter().find(|feedback| {
                            feedback.registry_ref.registry_id == material.registry_id
                                && feedback.registry_ref.scope == material.registry_scope
                                && feedback.tool_id == material.tool_id
                                && feedback.schema_fingerprint == material.schema_fingerprint
                        })
                    })
                    .map(|feedback| ProceduralProducerToolV1 {
                        registry_ref: feedback.registry_ref.clone(),
                        tool_id: feedback.tool_id.clone(),
                        schema_fingerprint: feedback.schema_fingerprint.clone(),
                    });
                if tool.is_some() {
                    break;
                }
            }
        } else {
            return Ok(ReconciledToolMaterial {
                body: Some((body, material.status)),
                retained_tasks,
            });
        }
        let Some(tool) = tool else {
            return Ok(ReconciledToolMaterial {
                body: None,
                retained_tasks,
            });
        };
        if tool.registry_ref.registry_id != material.registry_id
            || tool.registry_ref.scope != material.registry_scope
            || tool.tool_id != material.tool_id
            || tool.schema_fingerprint != material.schema_fingerprint
        {
            return Err(repair());
        }
        let mut valid_facts = BTreeMap::<String, ToolExecutionContributionV1>::new();
        for reference in references {
            self.reconciliation_source(
                &reference.source_job_id,
                sources,
                dependencies,
                conditions,
            )?;
            let source = sources.get(&reference.source_job_id).ok_or_else(repair)?;
            let fact = source
                .ledger
                .execution_contributions
                .iter()
                .find(|fact| fact.reference().ok().as_ref() == Some(&reference))
                .ok_or_else(repair)?;
            if fact.tool != tool {
                return Err(repair());
            }
            if valid_tasks
                .iter()
                .any(|task| task.execution_refs.contains(&reference))
                || source.permitted
                    && source.producer.as_ref().is_some_and(|producer| {
                        let feedback = bm_core::memory::AgentToolUsageFeedbackV3 {
                            registry_ref: tool.registry_ref.clone(),
                            tool_id: tool.tool_id.clone(),
                            schema_fingerprint: tool.schema_fingerprint.clone(),
                            execution_facts: vec![fact.fact.clone()],
                            method_evidence: Vec::new(),
                        };
                        [&producer.historical, &producer.current]
                            .into_iter()
                            .all(|binding| {
                                binding
                                    .authorize_tool_feedback(
                                        &producer.historical.spec.principal,
                                        &source.ledger.identity.producer_scope(),
                                        &feedback,
                                    )
                                    .is_ok()
                            })
                    })
            {
                valid_facts.insert(reference.contribution_id, fact.clone());
            }
        }
        match &mut body {
            Body::Execution { contributions, .. } => contributions
                .retain(|reference| valid_facts.contains_key(&reference.contribution_id)),
            Body::Method {
                sources: method_sources,
                ..
            } => {
                let mut retained = Vec::new();
                for mut method_source in method_sources.clone() {
                    if let Some(extraction) = method_source.governance_extraction() {
                        if self.reconciliation_governance_source(
                            extraction,
                            dependencies,
                            conditions,
                        )? {
                            retained.push(method_source);
                        }
                        continue;
                    }
                    let declaration_ref =
                        method_source.producer_declaration().ok_or_else(repair)?;
                    self.reconciliation_source(
                        declaration_ref.source_job_id,
                        sources,
                        dependencies,
                        conditions,
                    )?;
                    let source = sources
                        .get(declaration_ref.source_job_id)
                        .ok_or_else(repair)?;
                    let declaration = source
                        .evidence
                        .as_ref()
                        .and_then(|evidence| {
                            evidence.agent_tool_feedback.iter().find(|feedback| {
                                feedback.registry_ref == tool.registry_ref
                                    && feedback.tool_id == tool.tool_id
                                    && feedback.schema_fingerprint == tool.schema_fingerprint
                            })
                        })
                        .and_then(|feedback| {
                            feedback
                                .method_evidence
                                .iter()
                                .find(|method| method.method_id == declaration_ref.method_id)
                        });
                    let allowed = source.permitted
                        && declaration.is_some_and(|method| {
                            source.producer.as_ref().is_some_and(|producer| {
                                let feedback = bm_core::memory::AgentToolUsageFeedbackV3 {
                                    registry_ref: tool.registry_ref.clone(),
                                    tool_id: tool.tool_id.clone(),
                                    schema_fingerprint: tool.schema_fingerprint.clone(),
                                    execution_facts: Vec::new(),
                                    method_evidence: vec![method.clone()],
                                };
                                [&producer.historical, &producer.current].into_iter().all(
                                    |binding| {
                                        binding
                                            .authorize_tool_feedback(
                                                &producer.historical.spec.principal,
                                                &source.ledger.identity.producer_scope(),
                                                &feedback,
                                            )
                                            .is_ok()
                                    },
                                )
                            })
                        });
                    if allowed {
                        if let bm_core::skills::AgentToolMethodSourceRefV2::ProducerDeclaration {
                            execution_refs,
                            ..
                        } = &mut method_source
                        {
                            execution_refs.retain(|reference| {
                                valid_facts.contains_key(&reference.contribution_id)
                            });
                        }
                        retained.push(method_source);
                    }
                }
                *method_sources = retained;
                if method_sources.is_empty() {
                    return Ok(ReconciledToolMaterial {
                        body: None,
                        retained_tasks,
                    });
                }
            }
        }
        let contributions = valid_facts.into_values().collect::<Vec<_>>();
        bm_core::memory::reduce_agent_tool_experience_contributions(
            &bm_core::memory::ProceduralSubjectScopeV1 {
                memory_space_id: material.memory_space_id.clone(),
                mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
            },
            &tool,
            &body,
            &contributions,
            &valid_tasks,
            Some(material.status),
            self.runtime_budget()
                .governed_state_budget
                .max_agent_tool_experience_evidence_refs_per_owner,
        )
        .map(|body| ReconciledToolMaterial {
            body: Some(body),
            retained_tasks,
        })
        .map_err(|_| repair())
    }

    fn refresh_reconciliation_dependencies(
        &self,
        dependencies: &[Dependency],
        conditions: &mut Vec<Precondition>,
    ) -> Result<()> {
        let store = &self.config.store_platform;
        for dependency in dependencies {
            match dependency {
                Dependency::Producer {
                    original_revision,
                    current_revision,
                    permitted,
                } => {
                    let verified = store.storage().with_snapshot(|snap| {
                        read_verified_producer_in_snapshot(snap, original_revision)
                    })?;
                    if verified.head.current != *current_revision {
                        return Err(Error::conflict(
                            "procedural_reconciliation",
                            "producer pin changed",
                        ));
                    }
                    conditions.push(Precondition::JsonExact {
                        namespace: PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                        key: current_revision.binding_key.clone(),
                        expected: bm_core::compact_runtime::json::to_value(&verified.head)
                            .map_err(|_| repair())?,
                    });
                    if self.reconciliation_producer_permitted(&verified, conditions)? != *permitted
                    {
                        return Err(Error::conflict(
                            "procedural_reconciliation",
                            "original source authority changed",
                        ));
                    }
                }
                Dependency::Transcript {
                    identity,
                    sequence,
                    content_digest,
                    lifecycle,
                } => {
                    let key = ConversationKey::new(
                        &identity.memory_space_id,
                        &identity.channel_id,
                        &identity.conversation_id,
                    )?;
                    let physical = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                        &key,
                        &identity.mounted_subject_id,
                        &identity.turn_id,
                    );
                    let record: bm_core::memory::TranscriptTurnHeader = read(
                        store,
                        crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        &physical,
                        conditions,
                    )?
                    .ok_or_else(repair)?;
                    if record.turn_seq != *sequence
                        || record.lifecycle_state != *lifecycle
                        || bm_core::memory::procedural_turn_header_state_digest(&record)?
                            != *content_digest
                    {
                        return Err(Error::conflict(
                            "procedural_reconciliation",
                            "transcript pin changed",
                        ));
                    }
                }
                Dependency::SemanticTranscript {
                    identity,
                    sequence,
                    content_digest,
                    lifecycle,
                } => {
                    let key = ConversationKey::new(
                        &identity.memory_space_id,
                        &identity.channel_id,
                        &identity.conversation_id,
                    )?;
                    let physical = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                        &key,
                        &identity.mounted_subject_id,
                        &identity.turn_id,
                    );
                    let record: bm_core::memory::TranscriptTurnHeader = read(
                        store,
                        crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        &physical,
                        conditions,
                    )?
                    .ok_or_else(repair)?;
                    if record.turn_seq != *sequence
                        || record.lifecycle_state != *lifecycle
                        || bm_core::memory::procedural_turn_header_state_digest(&record)?
                            != *content_digest
                    {
                        return Err(Error::conflict(
                            "procedural_reconciliation",
                            "semantic transcript pin changed",
                        ));
                    }
                }
                Dependency::Source {
                    owner_ref,
                    post_image,
                    owner_state_digest,
                } => {
                    let (root, expected) = store.storage().with_snapshot(|snap| {
                        read_verified_source_dependents_in_snapshot(
                            snap,
                            &self.config.memory_space_id,
                            owner_ref,
                            crate::storage::config::StoreCapacityBudget::from_runtime_budget(
                                self.runtime_budget().store_budget,
                            ),
                        )
                    })?;
                    let root = root.ok_or_else(repair)?;
                    merge_all_preconditions(conditions, expected)?;
                    if root.current != *post_image || root.content_digest != *owner_state_digest {
                        return Err(Error::conflict(
                            "procedural_reconciliation",
                            "source pin changed",
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
