#![allow(unused_imports)]
use super::*;

pub(super) fn previously_erased_runtime_promotion(
    platform: &StorePlatform,
    scope: &StoreEventScope,
    runtime_owner: &bm_core::memory::GovernedMemoryOwnerRef,
    plan: &mut super::super::platform::StoreOwnerMutationPlan,
) -> Result<bool> {
    use bm_core::skills::{
        AgentToolExperienceHeadBindingV1, AgentToolExperienceHeadStateV3,
        AgentToolExperienceOwningScopeV1, AgentToolExperienceScopeManifestV1,
        RuntimeSkillCreationRef, RuntimeSkillOwningScope,
    };
    let stage = "procedural_runtime_skill_source_withdrawal";
    let budget = platform.current_runtime_budget(super::super::platform::current_unix_secs());
    let expected = plan.preconditions.clone();
    let mut reads = source_dependents::ReadPlan::for_conditions(
        platform,
        &expected,
        super::super::StoreCapacityBudget::from_runtime_budget(budget.store_budget),
    );
    let proven = (|| -> Result<bool> {
        let runtime_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: scope.subject_id.clone(),
        };
        let runtime_key = bm_core::skills::canonical_runtime_skill_owner_key(
            &scope.memory_space_id,
            &runtime_scope,
            &runtime_owner.owner_id,
        )?;
        if reads
            .before(
                super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE,
                &runtime_key,
            )?
            .is_some()
        {
            return Ok(false);
        }
        reads.before(
            super::super::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &bm_core::skills::runtime_skill_scope_manifest_key(
                &scope.memory_space_id,
                &runtime_scope,
            )?,
        )?;
        let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: scope.subject_id.clone(),
        };
        let manifest_key = bm_core::skills::agent_tool_experience_scope_manifest_key(
            &scope.memory_space_id,
            &owning_scope,
        )?;
        let Some(value) = reads.before(
            super::super::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        )?
        else {
            return Ok(false);
        };
        let manifest: AgentToolExperienceScopeManifestV1 = decode(value, stage)?;
        manifest.validate_exact(
            manifest.bindings.clone(),
            budget
                .governed_state_budget
                .max_agent_tool_experience_owners_per_subject,
        )?;
        if manifest.memory_space_id != scope.memory_space_id
            || manifest.owning_scope != owning_scope
            || manifest.physical_key != manifest_key
        {
            return Err(Error::config(stage, "erasure proof manifest crosses scope"));
        }
        let mut matched = None;
        for binding in &manifest.bindings {
            let creation = RuntimeSkillCreationRef::AgentToolExperiencePromotion {
                experience_owner_ref: binding.owner_ref.clone(),
            };
            if bm_core::skills::canonical_runtime_skill_owner_id(
                &scope.memory_space_id,
                &runtime_scope,
                &creation,
            )? == runtime_owner.owner_id
            {
                matched = Some(binding);
                break;
            }
        }
        let Some(binding) = matched else {
            return Ok(false);
        };
        let Some(value) = reads.before(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &binding.head_key)?
        else {
            return Ok(false);
        };
        let head: AgentToolExperienceOwnerHeadV3 = decode(value, stage)?;
        if AgentToolExperienceHeadBindingV1::from_head(&head)? != *binding
            || head.memory_space_id != scope.memory_space_id
            || head.owning_scope != owning_scope
        {
            return Err(Error::config(
                stage,
                "erasure proof differs from exact method tombstone",
            ));
        }
        if head.state != AgentToolExperienceHeadStateV3::Tombstoned {
            return Ok(false);
        }
        // Resolve O(1) directly from immutable source job locators persisted on the
        // tombstoned head rather than scanning bounded 256-item recent terminal windows.
        for source_ref in &head.tombstone_source_jobs {
            match source_ref {
                bm_core::skills::AgentToolExperienceSourceJobRefV1::Semantic { job_id } => {
                    let value = reads
                        .before(POST_TURN_GOVERNANCE_JOB_NAMESPACE, job_id)?
                        .ok_or_else(|| {
                            Error::config(stage, "semantic erasure source job is missing")
                        })?;
                    let job: PostTurnGovernanceJob = decode(value, stage)?;
                    job.validate()?;
                    if job.job_id != *job_id
                        || job.identity.memory_space_id != scope.memory_space_id
                        || job.identity.mounted_subject_id != scope.subject_id
                    {
                        return Err(Error::config(
                            stage,
                            "semantic erasure source job differs or crosses scope",
                        ));
                    }
                    if job.status != bm_core::memory::PostTurnGovernanceJobStatusV2::Succeeded {
                        continue;
                    }
                    let Some(receipt) = &job.receipt else {
                        continue;
                    };
                    let bm_core::memory::PostTurnGovernanceMethodApplicationV1::Applied {
                        owner_bindings,
                        ..
                    } = &receipt.method_application
                    else {
                        continue;
                    };
                    if !owner_bindings.iter().any(|binding| matches!(binding,
                        ProceduralAppliedOwnerBindingV1::AgentToolExperience { owner_revision, content_digest }
                        if owner_revision.owner_ref == head.owner_ref && head.retained_revisions.iter().any(|retained|
                            retained.owner_revision == owner_revision.owner_revision && &retained.content_digest == content_digest)))
                    {
                        continue;
                    }
                    super::super::post_turn_governance::verify_semantic_method_application(
                        &job,
                        |namespace, key| {
                            Ok(reads
                                .before(namespace, key)?
                                .unwrap_or(serde_json::Value::Null))
                        },
                    )?;
                    let source = TranscriptLearningSource::semantic(&job)?;
                    let value = reads
                        .before(
                            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                            &source.storage_key(),
                        )?
                        .ok_or_else(|| {
                            Error::config(stage, "semantic erasure source is missing")
                        })?;
                    let turn: bm_core::memory::TranscriptTurnHeader = decode(value, stage)?;
                    turn.validate_header()?;
                    if !turn.turn_phase.is_settled()
                        || turn.key != source.key
                        || turn.mounted_subject_id != source.subject_id
                        || turn.turn_id != source.turn_id
                        || turn.turn_seq != source.sequence
                    {
                        return Err(Error::config(
                            stage,
                            "semantic erasure source identity differs",
                        ));
                    }
                    if turn.lifecycle_state == bm_core::memory::TranscriptLifecycleState::RawDeleted
                        && turn.redaction_state
                            == bm_core::memory::TranscriptRedactionState::RawDeleted
                        && turn.learning_evidence.is_none()
                    {
                        return Ok(true);
                    }
                }
                bm_core::skills::AgentToolExperienceSourceJobRefV1::Procedural { job_id } => {
                    let value = reads
                        .before(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, job_id)?
                        .ok_or_else(|| {
                            Error::config(stage, "erasure proof retained job is missing")
                        })?;
                    let job: ProceduralFeedbackJobV2 = decode(value, stage)?;
                    job.validate()?;
                    if job.job_id != *job_id
                        || !matches!(
                            job.work,
                            bm_core::memory::ProceduralLearningWorkV1::Feedback { .. }
                        )
                    {
                        return Err(Error::config(
                            stage,
                            "erasure proof retained job differs or has incompatible work",
                        ));
                    }
                    if job.status != ProceduralFeedbackJobStatusV1::Succeeded {
                        continue;
                    }
                    let value = reads
                        .before(
                            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                            &job.job_id,
                        )?
                        .ok_or_else(|| {
                            Error::config(stage, "erasure proof application is missing")
                        })?;
                    let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(value, stage)?;
                    ledger.validate()?;
                    if ledger.identity.memory_space_id != scope.memory_space_id
                        || ledger.identity.mounted_subject_id != scope.subject_id
                    {
                        return Err(Error::config(
                            stage,
                            "erasure proof application crosses scope",
                        ));
                    }
                    if !ledger.applied_owner_bindings.iter().any(|applied| matches!(applied,
                        ProceduralAppliedOwnerBindingV1::AgentToolExperience { owner_revision, content_digest }
                        if owner_revision.owner_ref == head.owner_ref && head.retained_revisions.iter().any(|retained|
                            retained.owner_revision == owner_revision.owner_revision && &retained.content_digest == content_digest)))
                    {
                        continue;
                    }
                    let receipt_key = job
                        .receipt
                        .as_ref()
                        .ok_or_else(|| Error::config(stage, "erasure proof receipt is missing"))?
                        .mutation_receipt_key();
                    let receipt: MemoryMutationReceipt = decode(
                        reads
                            .before(
                                bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE,
                                receipt_key,
                            )?
                            .ok_or_else(|| {
                                Error::config(stage, "erasure proof mutation is missing")
                            })?,
                        stage,
                    )?;
                    let audit: MemoryMutationAuditRecord = decode(
                        reads
                            .before(
                                bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE,
                                receipt_key,
                            )?
                            .ok_or_else(|| {
                                Error::config(stage, "erasure proof audit is missing")
                            })?,
                        stage,
                    )?;
                    validate_feedback_application_completion(&job, &ledger, &receipt, &audit)?;
                    let fence = TranscriptLearningSource::procedural(&job)?;
                    let value = reads
                        .before(
                            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                            &fence.storage_key(),
                        )?
                        .ok_or_else(|| Error::config(stage, "erasure proof source is missing"))?;
                    let turn: bm_core::memory::TranscriptTurnHeader = decode(value, stage)?;
                    turn.validate_header()?;
                    if !turn.turn_phase.is_settled()
                        || turn.key != fence.key
                        || turn.mounted_subject_id != scope.subject_id
                        || turn.turn_id != ledger.identity.turn_id
                        || turn.turn_seq != job.feedback_source()?.transcript_sequence
                    {
                        return Err(Error::config(
                            stage,
                            "erasure proof source identity differs",
                        ));
                    }
                    if turn.lifecycle_state == bm_core::memory::TranscriptLifecycleState::RawDeleted
                        && turn.redaction_state
                            == bm_core::memory::TranscriptRedactionState::RawDeleted
                        && turn.learning_evidence.is_none()
                    {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    })()?;
    if proven {
        super::super::transaction::merge_json_preconditions(
            &mut plan.preconditions,
            reads
                .observed
                .into_iter()
                .map(|((namespace, key), value)| match value {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace,
                        key,
                        value,
                    },
                    None => StoreJsonPrecondition::Absent { namespace, key },
                }),
        )?;
    }
    Ok(proven)
}

pub(super) fn plan_runtime_skill_source_withdrawal(
    platform: &StorePlatform,
    scope: &StoreEventScope,
    owners: &BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>,
    withdrawn_sources: &BTreeMap<String, String>,
    erase_raw: bool,
    now_secs: u64,
    plan: &mut super::super::platform::StoreOwnerMutationPlan,
) -> Result<()> {
    use super::super::schema::{
        RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
    };
    use bm_core::skills::{
        runtime_skill_scope_manifest_key, RuntimeSkillLifecycleState, RuntimeSkillOwnerBinding,
        RuntimeSkillOwnerRecord, RuntimeSkillOwningScope, RuntimeSkillScopeManifest,
    };
    if owners.is_empty() && withdrawn_sources.is_empty() {
        return Ok(());
    }
    let stage = "procedural_runtime_skill_source_withdrawal";
    let runtime_owners = owners
        .iter()
        .filter(|owner| owner.owner_plane == GovernedMemoryOwnerPlane::RuntimeSkill)
        .cloned()
        .collect_btree_set();
    let owning_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: scope.subject_id.clone(),
    };
    let key = runtime_skill_scope_manifest_key(&scope.memory_space_id, &owning_scope)?;
    let document = platform
        .read_json_docs_by_keys(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            std::slice::from_ref(&key),
        )?
        .into_iter()
        .next();
    let Some(document) = document else {
        for owner in &runtime_owners {
            if !previously_erased_runtime_promotion(platform, scope, owner, plan)? {
                return Err(Error::config(stage, "derived runtime skill manifest is missing without exact creation erasure proof"));
            }
        }
        return Ok(());
    };
    let before: RuntimeSkillScopeManifest = decode(document.value, stage)?;
    let limit = platform
        .current_runtime_budget(super::super::platform::current_unix_secs())
        .governed_state_budget
        .max_retained_runtime_skill_owners_per_scope;
    before.validate_exact(
        &scope.memory_space_id,
        &owning_scope,
        before.owner_bindings.clone(),
        limit,
    )?;
    let mut bindings = before.owner_bindings.clone();
    let mut changed = false;
    let mut erased = BTreeSet::new();
    for owner in runtime_owners
        .iter()
        .filter(|owner| !bindings.iter().any(|binding| &binding.owner_ref == *owner))
    {
        if !previously_erased_runtime_promotion(platform, scope, owner, plan)? {
            return Err(Error::config(
                stage,
                "derived runtime skill is absent without exact creation erasure proof",
            ));
        }
    }
    for binding in &mut bindings {
        let document = platform
            .read_json_docs_by_keys(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                std::slice::from_ref(&binding.owner_physical_key),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| Error::config(stage, "derived runtime skill owner is missing"))?;
        let owner: RuntimeSkillOwnerRecord = decode(document.value, stage)?;
        if owner.memory_space_id != scope.memory_space_id
            || owner.owning_scope != owning_scope
            || RuntimeSkillOwnerBinding::from_record(&owner)? != *binding
        {
            return Err(Error::config(
                stage,
                "derived runtime skill differs from exact scope binding",
            ));
        }
        let withdrawn_dependency =
            owner
                .intrinsic_contract
                .evidence_bindings
                .iter()
                .any(|evidence| {
                    evidence.kind
                        == bm_core::skills::RuntimeSkillEvidenceKind::ProceduralFeedbackSource
                        && withdrawn_sources.get(&evidence.safe_ref)
                            == Some(&evidence.source_digest)
                });
        let withdrawn_method_owner = matches!(&owner.creation_ref,
            bm_core::skills::RuntimeSkillCreationRef::AgentToolExperiencePromotion { experience_owner_ref }
            if owners.contains(experience_owner_ref));
        if !runtime_owners.contains(&owner.owner_ref)
            && !withdrawn_dependency
            && !withdrawn_method_owner
        {
            continue;
        }
        if erase_raw && (withdrawn_dependency || withdrawn_method_owner) {
            // Retiring only disables execution and deliberately keeps content.
            // Transcript DeleteRaw erases copies whose creation actually depends
            // on the deleted source, including already retired copies. A usage
            // observation alone does not own the independently authored body.
            // Exact ledger/MOR commitments and the source
            // method tombstone remain, but no RuntimeSkill body survives.
            plan.preconditions.push(exact(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                &owner.physical_key,
                &owner,
                stage,
            )?);
            plan.mutations.push(StoreMutation::delete_json(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                owner.physical_key.clone(),
                MemoryStoreEventKind::MemoryDelete,
            ));
            erased.insert(owner.owner_ref.clone());
            changed = true;
            continue;
        }
        if matches!(
            owner.lifecycle.state,
            RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
        ) {
            continue;
        }
        let retired = owner.retire(now_secs)?;
        plan.preconditions.push(exact(
            RUNTIME_SKILL_RECORD_NAMESPACE,
            &owner.physical_key,
            &owner,
            stage,
        )?);
        plan.mutations.push(put_json(
            RUNTIME_SKILL_RECORD_NAMESPACE,
            &owner.physical_key,
            encode(&retired, stage)?,
        ));
        *binding = RuntimeSkillOwnerBinding::from_record(&retired)?;
        changed = true;
    }
    if changed {
        bindings.retain(|binding| !erased.contains(&binding.owner_ref));
        plan.preconditions.push(exact(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &key,
            &before,
            stage,
        )?);
        if bindings.is_empty() {
            plan.mutations.push(StoreMutation::delete_json(
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                key,
                MemoryStoreEventKind::MemoryDelete,
            ));
        } else {
            let after = RuntimeSkillScopeManifest::build(
                checked_increment(before.revision, stage, "manifest revision exhausted")?,
                &scope.memory_space_id,
                owning_scope,
                bindings,
                limit,
            )?;
            plan.mutations.push(put_json(
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                &key,
                encode(&after, stage)?,
            ));
        }
    }
    Ok(())
}

/// Resolve the immutable revisions actually adopted, never the proposed
/// post-image. Used by planning and locked/open closure with their own reader.
pub(crate) fn read_method_adopted_materials(
    turn: &bm_core::memory::TranscriptTurnRecord,
    read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<Vec<AgentToolExperienceRevisionMaterialV4>> {
    read_method_adopted_materials_from_evidence(turn.learning_evidence.as_ref(), read)
}

pub(crate) fn read_method_adopted_materials_for_header(
    header: &bm_core::memory::TranscriptTurnHeader,
    read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<Vec<AgentToolExperienceRevisionMaterialV4>> {
    read_method_adopted_materials_from_evidence(header.learning_evidence.as_deref(), read)
}

fn read_method_adopted_materials_from_evidence(
    learning_evidence: Option<&bm_core::memory::PostTurnLearningEvidenceV3>,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<Vec<AgentToolExperienceRevisionMaterialV4>> {
    let stage = "method_adoption_material";
    let Some(evidence) = learning_evidence else {
        return Ok(Vec::new());
    };
    let mut materials = BTreeMap::new();
    for adoption in &evidence.method_adoptions {
        let reference = &adoption.method;
        let key = bm_core::skills::agent_tool_experience_material_key(
            &reference.memory_space_id,
            &bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: reference.mounted_subject_id.clone(),
            },
            &reference.owner_revision.owner_ref,
            reference.owner_revision.owner_revision,
        )?;
        let material: AgentToolExperienceRevisionMaterialV4 =
            decode(read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?, stage)?;
        if !material.validate_contract().accepted
            || material.physical_key != key
            || material.owner_revision_ref() != reference.owner_revision
            || material.content_digest != reference.content_digest
            || material.memory_space_id != reference.memory_space_id
            || material.owning_scope.mounted_subject_id() != reference.mounted_subject_id
        {
            return Err(Error::config(
                stage,
                "adoption differs from immutable material",
            ));
        }
        materials.insert(key, material);
    }
    Ok(materials.into_values().collect())
}

pub(super) fn validate_promotable_task_state(
    material: &AgentToolExperienceRevisionMaterialV4,
    tasks: &[bm_core::memory::MethodTaskContributionV1],
    executions: &[bm_core::memory::ToolExecutionContributionV1],
) -> Result<()> {
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let tool = bm_core::memory::ProceduralProducerToolV1 {
        registry_ref: bm_core::skills::AgentToolRegistryRef {
            registry_id: material.registry_id.clone(),
            scope: material.registry_scope.clone(),
            fingerprint: tasks
                .first()
                .map(|task| task.adoption.method.registry_ref.fingerprint.clone())
                .unwrap_or_default(),
        },
        tool_id: material.tool_id.clone(),
        schema_fingerprint: material.schema_fingerprint.clone(),
    };
    let (body, status) = bm_core::memory::reduce_agent_tool_method_task_contributions(
        &scope,
        &tool,
        &material.body,
        tasks,
        executions,
        None,
        material
            .body
            .contribution_count()
            .max(tasks.len())
            .max(executions.len()),
    )
    .map_err(|_| {
        Error::conflict(
            "method_task_promotion",
            "task contribution proof is invalid",
        )
    })?;
    if body != material.body || status != bm_core::skills::AgentToolExperienceStatus::Active {
        return Err(Error::conflict(
            "method_task_promotion",
            "independent adopted task evidence does not authorize promotion",
        ));
    }
    Ok(())
}

pub(super) fn validate_runtime_skill_promotion_sources(
    current_job: &ProceduralFeedbackJobV2,
    mutations: &[StoreMutation],
    preconditions: &[StoreJsonPrecondition],
) -> Result<()> {
    use bm_core::skills::{
        RuntimeSkillCreationRef, RuntimeSkillEvidenceKind, RuntimeSkillOwnerRecord,
    };
    let stage = "procedural_runtime_skill_promotion_sources";
    let exact_value = |namespace: &str, key: &str| {
        preconditions
            .iter()
            .find_map(|condition| match condition {
                StoreJsonPrecondition::Exact {
                    namespace: candidate_namespace,
                    key: candidate_key,
                    value,
                } if candidate_namespace == namespace && candidate_key == key => {
                    Some(value.clone())
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::conflict(stage, "promotion requires every exact source precondition")
            })
    };
    for mutation in mutations {
        let StoreMutation::PutJson {
            namespace, value, ..
        } = mutation
        else {
            continue;
        };
        if namespace != super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE {
            continue;
        }
        let owner: RuntimeSkillOwnerRecord = decode(value.clone(), stage)?;
        let RuntimeSkillCreationRef::AgentToolExperiencePromotion {
            experience_owner_ref,
        } = &owner.creation_ref
        else {
            continue;
        };
        if owner.owner_revision != 1 {
            continue;
        }
        if !preconditions.iter().any(|condition| matches!(condition,
            StoreJsonPrecondition::Absent { namespace, key }
            if namespace == super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE && key == &owner.physical_key)) {
            return Err(Error::conflict(stage, "promotion requires absent owner CAS"));
        }
        let material = mutations
            .iter()
            .find_map(|mutation| match mutation {
                StoreMutation::PutJson {
                    namespace, value, ..
                } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                    bm_core::compact_runtime::json::from_value::<
                        AgentToolExperienceRevisionMaterialV4,
                    >(value.clone())
                    .ok()
                    .filter(|material| &material.owner_ref == experience_owner_ref)
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::conflict(
                    stage,
                    "promotion requires its exact accepted experience post-image",
                )
            })?;
        let bm_core::skills::AgentToolExperienceBodyV1::Method {
            procedure,
            constraints,
            ..
        } = &material.body
        else {
            return Err(Error::conflict(
                stage,
                "execution statistics cannot create a RuntimeSkill",
            ));
        };
        let expected_constraints = constraints
            .iter()
            .map(|tag| bm_core::skills::RuntimeSkillConstraint {
                kind: bm_core::skills::RuntimeSkillConstraintKind::ObservedToolBoundary,
                policy_safe_ref: tag.clone(),
            })
            .collect::<Vec<_>>();
        if owner.intrinsic_contract.constraints != expected_constraints
            || owner.intrinsic_contract.applicability
                != bm_core::skills::runtime_skill_applicability_for_tool_scope(
                    &material.registry_scope,
                )?
            || owner.lifecycle.observed_at < material.updated_at
            || owner.procedural_content.procedure != *procedure
            || owner.privacy_class != material.privacy_class
        {
            return Err(Error::conflict(
                stage,
                "promotion must preserve source content, time, privacy and boundary constraints",
            ));
        }
        let mut task_proofs = Vec::new();
        let mut execution_proofs = Vec::new();
        if owner.intrinsic_contract.evidence_bindings.is_empty() {
            return Err(Error::conflict(
                stage,
                "promotion requires repeated canonical sources",
            ));
        }
        for binding in &owner.intrinsic_contract.evidence_bindings {
            if binding.kind != RuntimeSkillEvidenceKind::ProceduralFeedbackSource {
                return Err(Error::conflict(
                    stage,
                    "promotion source kind is not authoritative",
                ));
            }
            let source: ProceduralFeedbackJobV2 = if binding.safe_ref == current_job.job_id {
                current_job.clone()
            } else {
                decode(
                    exact_value(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &binding.safe_ref)?,
                    stage,
                )?
            };
            source.validate()?;
            if source.job_id != binding.safe_ref
                || source.feedback_source()?.learning_evidence_digest != binding.source_digest
                || source.feedback_source()?.identity.memory_space_id
                    != current_job.feedback_source()?.identity.memory_space_id
                || source.feedback_source()?.identity.mounted_subject_id
                    != current_job.feedback_source()?.identity.mounted_subject_id
            {
                return Err(Error::conflict(stage, "promotion source identity differs"));
            }
            if source.job_id != current_job.job_id {
                if source.status != ProceduralFeedbackJobStatusV1::Succeeded {
                    return Err(Error::conflict(
                        stage,
                        "historical promotion source was not accepted",
                    ));
                }
                let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(
                    exact_value(
                        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                        &source.job_id,
                    )?,
                    stage,
                )?;
                ledger.validate()?;
                if ledger.identity != source.feedback_source()?.identity
                    || ledger.learning_evidence_digest
                        != source.feedback_source()?.learning_evidence_digest
                {
                    return Err(Error::conflict(
                        stage,
                        "historical application source differs",
                    ));
                }
                let mut retained_proof = false;
                for applied in &ledger.applied_owner_bindings {
                    let ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                        owner_revision,
                        content_digest,
                    } = applied
                    else {
                        continue;
                    };
                    if &owner_revision.owner_ref != experience_owner_ref {
                        continue;
                    }
                    let key = bm_core::skills::agent_tool_experience_material_key(
                        &material.memory_space_id,
                        &material.owning_scope,
                        experience_owner_ref,
                        owner_revision.owner_revision,
                    )?;
                    let retained: AgentToolExperienceRevisionMaterialV4 = decode(
                        exact_value(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?,
                        stage,
                    )?;
                    retained_proof |= retained.validate_contract().accepted
                        && retained.content_digest == *content_digest
                        && retained.owner_ref == *experience_owner_ref
                        && retained.owner_revision == owner_revision.owner_revision;
                }
                if !retained_proof {
                    return Err(Error::conflict(
                        stage,
                        "historical source lacks accepted material proof",
                    ));
                }
            }
            let fence = TranscriptLearningSource::procedural(&source)?;
            fence.require_precondition(preconditions)?;
            let turn: bm_core::memory::TranscriptTurnHeader = decode(
                exact_value(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &fence.storage_key(),
                )?,
                stage,
            )?;
            let evidence = turn
                .learning_evidence
                .as_deref()
                .ok_or_else(|| Error::conflict(stage, "source evidence is missing"))?;
            if matches!(&material.registry_scope, bm_core::skills::AgentToolRegistryScope::Conversation { conversation_id } if conversation_id != &turn.key.conversation_id)
                || evidence.selection_receipt.as_ref().is_some_and(|receipt| {
                    !receipt
                        .applicability
                        .permits_registry_scope(&material.registry_scope)
                })
            {
                return Err(Error::conflict(stage, "promotion source context differs"));
            }
            if owner.lifecycle.observed_at < source.updated_at
                || owner.lifecycle.observed_at < turn.updated_at
            {
                return Err(Error::conflict(
                    stage,
                    "promotion cannot predate its canonical sources",
                ));
            }
            if !evidence.validate_contract()
                || evidence.authority.is_model_inferred()
                || turn.external_content_used
            {
                return Err(Error::conflict(
                    stage,
                    "promotion source authority is denied",
                ));
            }
            let adopted = read_method_adopted_materials_for_header(&turn, &exact_value)?;
            let tasks = bm_core::skills::agent_tool_method_task_contributions_from_header(
                &material, &source, &turn, &adopted,
            )
            .map_err(|_| {
                Error::conflict(
                    stage,
                    "promotion task witness differs from adopted material",
                )
            })?;
            if tasks.is_empty() {
                return Err(Error::conflict(
                    stage,
                    "promotion source has no task witness",
                ));
            }
            task_proofs.extend(tasks);
            execution_proofs.extend(evidence.execution_contributions_for_job(&source)?);
        }
        validate_promotable_task_state(&material, &task_proofs, &execution_proofs)?;
    }
    Ok(())
}

/// Prepares the exact read set required by the Store reduction before the
/// operation plan digest is formed. It uses the same validator as completion
/// and Store-open; the temporary ledger is entirely derived from real inputs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn method_application_preconditions(
    platform: &StorePlatform,
    job: &ProceduralFeedbackJobV2,
    mutations: &[StoreMutation],
    applied_owner_bindings: &[ProceduralAppliedOwnerBindingV1],
    existing_preconditions: &[StoreJsonPrecondition],
    runtime_budget: &RuntimeBudgetReport,
    completed_at: u64,
) -> Result<Vec<StoreJsonPrecondition>> {
    let stage = "method_application_read_set";
    let materials = mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => Some(value),
            _ => None,
        })
        .map(|value| decode::<AgentToolExperienceRevisionMaterialV4>(value.clone(), stage))
        .collect::<Result<Vec<_>>>()?;
    if !materials.iter().any(|material| {
        matches!(
            material.body,
            bm_core::skills::AgentToolExperienceBodyV1::Method { .. }
        )
    }) {
        return Ok(Vec::new());
    }
    let mut plan = source_dependents::ReadPlan::for_conditions(
        platform,
        existing_preconditions,
        super::super::StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget),
    );
    let mut read = |namespace: &str, key: &str| {
        plan.before(namespace, key)?.ok_or_else(|| {
            Error::config(
                stage,
                format!("method dependency unavailable: {namespace}/{key}"),
            )
        })
    };
    let fence = TranscriptLearningSource::procedural(job)?;
    let value = read(
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &fence.storage_key(),
    )?;
    fence.validate_record(&value)?;
    let source: bm_core::memory::TranscriptTurnHeader = decode(value, stage)?;
    let evidence = source
        .learning_evidence
        .as_deref()
        .ok_or_else(|| Error::config(stage, "source evidence unavailable"))?;
    let root: ProceduralSubjectValidityRootV1 = decode(
        read(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &job.work.subject_scope().root_key()?,
        )?,
        stage,
    )?;
    if !root.permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)?
        || root.scope != job.work.subject_scope()
    {
        return Err(Error::conflict(
            stage,
            "subject reconciliation must finish before task application",
        ));
    }
    let tasks = evidence.method_task_contributions_for_job_header(job, &source, |reference| {
        let key = bm_core::skills::agent_tool_experience_material_key(
            &reference.memory_space_id,
            &bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: reference.mounted_subject_id.clone(),
            },
            &reference.owner_revision.owner_ref,
            reference.owner_revision.owner_revision,
        )?;
        decode(read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?, stage)
    })?;
    let ledger = ProceduralFeedbackApplicationLedgerV3::build(
        job,
        applied_owner_bindings.to_vec(),
        evidence.execution_contributions_for_job(job)?,
        evidence.runtime_skill_contributions_for_job(job, source.created_at)?,
        tasks,
        root.validity_epoch,
        root.completion_job_id().map(str::to_owned),
        completed_at,
    )?;
    validate_new_applied_post_images(&ledger, mutations)?;
    for material in &materials {
        validate_method_application_state(material, &ledger, job, &mut read)?;
    }
    Ok(plan
        .observed
        .into_iter()
        .map(|((namespace, key), value)| match value {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace,
                key,
                value,
            },
            None => StoreJsonPrecondition::Absent { namespace, key },
        })
        .collect())
}

/// Rebuilds the task part of an immutable application from its real source.
/// A legitimately withdrawn Transcript is not corruption: the exact historical
/// receipt remains the commitment and current availability is owned by the
/// subject validity barrier. No new completion can use that withdrawn source.
pub(super) fn validate_method_ledger_witnesses(
    material: &AgentToolExperienceRevisionMaterialV4,
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    job: &ProceduralFeedbackJobV2,
    read: &mut impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<()> {
    let stage = "method_application_source";
    ledger.validate()?;
    if ledger.job_id != job.job_id
        || ledger.identity != job.feedback_source()?.identity
        || ledger.learning_evidence_digest != job.feedback_source()?.learning_evidence_digest
    {
        return Err(Error::conflict(
            stage,
            "application and canonical job differ",
        ));
    }
    let digest = material
        .body
        .method_content_digest()?
        .ok_or_else(|| Error::conflict(stage, "method body missing"))?;
    let relevant = |task: &&bm_core::memory::MethodTaskContributionV1| {
        task.adoption.method.owner_revision.owner_ref == material.owner_ref
            && task.method_content_digest == digest
    };
    let expected = ledger
        .method_task_contributions
        .iter()
        .filter(relevant)
        .cloned()
        .collect::<Vec<_>>();
    let fence = TranscriptLearningSource::procedural(job)?;
    let value = read(
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &fence.storage_key(),
    )?;
    let turn: bm_core::memory::TranscriptTurnHeader = decode(value.clone(), stage)?;
    if !turn.permits_post_turn_learning() {
        if turn.key != fence.key
            || turn.mounted_subject_id != ledger.identity.mounted_subject_id
            || turn.turn_id != ledger.identity.turn_id
            || turn.turn_seq != job.feedback_source()?.transcript_sequence
        {
            return Err(Error::conflict(stage, "withdrawn source identity differs"));
        }
        return Ok(());
    }
    fence.validate_record(&value)?;
    let evidence = turn
        .learning_evidence
        .as_deref()
        .ok_or_else(|| Error::conflict(stage, "source evidence missing"))?;
    let reference = evidence
        .authority
        .producer_revision()
        .ok_or_else(|| Error::conflict(stage, "task producer missing"))?;
    let producer: bm_core::memory::ProceduralProducerBindingV1 = decode(
        read(
            super::super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
            &reference.material_key(),
        )?,
        stage,
    )?;
    if producer.revision_ref()? != *reference {
        return Err(Error::conflict(stage, "task producer revision differs"));
    }
    producer
        .authorize_evidence_with_current(&producer, &producer.spec.scope, evidence)
        .map_err(|_| Error::conflict(stage, "original producer cannot witness task evidence"))?;
    let mut rebuilt = Vec::new();
    for (ordinal, evaluation) in evidence.method_task_evaluations.iter().enumerate() {
        if evaluation.method.owner_revision.owner_ref != material.owner_ref {
            continue;
        }
        let adoptions = evidence
            .method_adoptions
            .iter()
            .enumerate()
            .filter(|(_, adoption)| {
                adoption.method == evaluation.method && adoption.task_id == evaluation.task_id
            })
            .collect::<Vec<_>>();
        if adoptions.len() != 1 {
            return Err(Error::conflict(
                stage,
                "evaluation lacks one exact adoption",
            ));
        }
        let adopted = &evaluation.method;
        let key = bm_core::skills::agent_tool_experience_material_key(
            &adopted.memory_space_id,
            &bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: adopted.mounted_subject_id.clone(),
            },
            &adopted.owner_revision.owner_ref,
            adopted.owner_revision.owner_revision,
        )?;
        let adopted_material: AgentToolExperienceRevisionMaterialV4 =
            decode(read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?, stage)?;
        let task = bm_core::memory::MethodTaskContributionV1::build_from_header(
            job,
            &turn,
            adoptions[0].0 as u32,
            ordinal as u32,
            &adopted_material,
        )?;
        if task.method_content_digest == digest {
            rebuilt.push(task);
        }
    }
    rebuilt.compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
    if rebuilt != expected {
        return Err(Error::conflict(
            stage,
            "application omitted or invented a task evaluation",
        ));
    }
    let mut execution = evidence.execution_contributions_for_job(job)?;
    execution.compact_sort_by(|a, b| a.contribution_id.cmp(&b.contribution_id));
    if execution != ledger.execution_contributions {
        return Err(Error::conflict(
            stage,
            "execution witnesses differ from canonical source",
        ));
    }
    Ok(())
}

/// The same pure owner reduction runs for planning, locked post-image and
/// Store-open. Ordinary feedback must retain previous positive AND negative
/// witnesses; only the separate source reconciliation owner can withdraw them.
/// A later declaration may drop only the exact task references whose withdrawal
/// was committed by the existing reconciliation lane for that exact predecessor.
/// A conservative Withdrawn read decision alone grants no evidence erasure.
/// This uses the application epoch's retained completion, never today's mutable
/// producer permissions, so subsequent restoration does not rewrite history.
pub(super) fn method_predecessor_withdrawn_task_refs(
    previous: &AgentToolExperienceRevisionMaterialV4,
    application: &ProceduralFeedbackApplicationLedgerV3,
    read: &mut impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<Vec<bm_core::memory::MethodTaskContributionRefV1>> {
    use bm_core::memory::ProceduralLearningWorkV1;
    if application.validity_epoch <= 1 {
        return Ok(Vec::new());
    }
    let stage = "method_predecessor_withdrawal";
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: application.identity.memory_space_id.clone(),
        mounted_subject_id: application.identity.mounted_subject_id.clone(),
    };
    let root: ProceduralSubjectValidityRootV1 = decode(
        read(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &scope.root_key()?)?,
        stage,
    )?;
    root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    if root.scope != scope {
        return Err(Error::conflict(stage, "withdrawal root crosses subject"));
    }
    let Some(reconcile_job_id) = application.validity_reconciliation_job_id.as_deref() else {
        return Err(Error::conflict(
            stage,
            "application epoch has no reconciliation job id",
        ));
    };
    let job: ProceduralFeedbackJobV2 = decode(
        read(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, reconcile_job_id)?,
        stage,
    )?;
    let ProceduralLearningWorkV1::Reconcile { source } = &job.work else {
        return Err(Error::conflict(
            stage,
            "application epoch is not reconciliation",
        ));
    };
    let reference = source.reference()?;
    if source.scope != scope
        || source.target_epoch != application.validity_epoch
        || source.target_epoch > root.validity_epoch
        || job.discovery_root_key != root.physical_key
        || job.job_id != reconcile_job_id
        || (source.target_epoch >= root.first_retained_epoch()
            && !root
                .retained_work
                .iter()
                .any(|w| w.target_epoch == source.target_epoch && *w == reference))
    {
        return Err(Error::conflict(
            stage,
            "withdrawal work differs from retained epoch",
        ));
    }
    let Some(receipt) = &job.receipt else {
        return Ok(Vec::new());
    };
    let key = receipt.mutation_receipt_key();
    let mutation: MemoryMutationReceipt = decode(
        read(bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?,
        stage,
    )?;
    let audit: MemoryMutationAuditRecord = decode(
        read(bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE, key)?,
        stage,
    )?;
    validate_reconciliation_completion(&job, &mutation, &audit)?;
    if mutation.committed_at_unix_secs > application.completed_at {
        return Err(Error::conflict(
            stage,
            "withdrawal completion follows its purported consumer",
        ));
    }
    let binding = ProceduralAppliedOwnerBindingV1::AgentToolExperience {
        owner_revision: previous.owner_revision_ref(),
        content_digest: previous.content_digest.clone(),
    };
    Ok(job
        .checkpoint
        .as_ref()
        .and_then(|checkpoint| {
            checkpoint
                .verified_owners
                .iter()
                .find(|proof| proof.binding == binding)
        })
        .map(|proof| proof.withdrawn_task_refs.clone())
        .unwrap_or_default())
}

pub(super) fn validate_method_application_state(
    material: &AgentToolExperienceRevisionMaterialV4,
    current: &ProceduralFeedbackApplicationLedgerV3,
    current_job: &ProceduralFeedbackJobV2,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<()> {
    use bm_core::skills::{AgentToolExperienceBodyV1 as Body, AgentToolExperienceStatus as Status};
    if !matches!(material.body, Body::Method { .. }) {
        return Ok(());
    }
    let stage = "method_application_reduction";
    if !material.validate_contract().accepted
        || material.updated_at != current.completed_at
        || material.memory_space_id != current.identity.memory_space_id
        || material.owning_scope.mounted_subject_id() != current.identity.mounted_subject_id
    {
        return Err(Error::conflict(
            stage,
            "method application identity or time differs",
        ));
    }
    let previous = material
        .predecessor
        .as_ref()
        .map(|reference| {
            let prior: AgentToolExperienceRevisionMaterialV4 = decode(
                read(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    &reference.material_key,
                )?,
                stage,
            )?;
            if AgentToolExperienceRetainedRevisionDigestV3::from_material(&prior)? != *reference
                || prior.owner_ref != material.owner_ref
                || prior.memory_space_id != material.memory_space_id
                || prior.owning_scope != material.owning_scope
                || prior.body.method_content_digest()? != material.body.method_content_digest()?
            {
                return Err(Error::conflict(stage, "method predecessor differs"));
            }
            Ok(prior)
        })
        .transpose()?;
    let digest = material
        .body
        .method_content_digest()?
        .ok_or_else(|| Error::conflict(stage, "method content identity missing"))?;
    let mut references = BTreeMap::new();
    if let Some(prior) = &previous {
        let drops_previous = prior
            .body
            .method_usage_contributions()
            .iter()
            .any(|reference| {
                !material
                    .body
                    .method_usage_contributions()
                    .contains(reference)
            });
        let withdrawn = if drops_previous {
            method_predecessor_withdrawn_task_refs(prior, current, &mut read)?
        } else {
            Vec::new()
        };
        for reference in prior.body.method_usage_contributions() {
            if !withdrawn.contains(reference) {
                references.insert(reference.contribution_id.clone(), reference.clone());
            }
        }
    }
    for task in &current.method_task_contributions {
        if task.adoption.method.owner_revision.owner_ref == material.owner_ref
            && task.method_content_digest == digest
        {
            let reference = task.reference()?;
            if references
                .insert(reference.contribution_id.clone(), reference.clone())
                .is_some_and(|old| old != reference)
            {
                return Err(Error::conflict(
                    stage,
                    "task contribution identity conflicts",
                ));
            }
        }
    }
    let mut expected_body = material.body.clone();
    if let Body::Method {
        usage_contributions,
        ..
    } = &mut expected_body
    {
        *usage_contributions = references.values().cloned().collect();
    }
    if expected_body != material.body {
        return Err(Error::conflict(
            stage,
            "ordinary feedback dropped or invented retained task witnesses",
        ));
    }
    if references.is_empty() {
        let expected = match previous.as_ref().map(|prior| prior.status) {
            Some(status @ (Status::Stale | Status::Rejected)) => status,
            _ => Status::Candidate,
        };
        if expected_body != material.body || material.status != expected {
            return Err(Error::conflict(
                stage,
                "authorship alone cannot authorize an active method",
            ));
        }
        // Even an empty caller ledger must not hide an actual failed task.
        return validate_method_ledger_witnesses(material, current, current_job, &mut read);
    }
    let mut ledgers = BTreeMap::from([(current.job_id.clone(), current.clone())]);
    let mut jobs = BTreeMap::from([(current_job.job_id.clone(), current_job.clone())]);
    for reference in references.values() {
        if ledgers.contains_key(&reference.source_job_id) {
            continue;
        }
        let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(
            read(
                PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                &reference.source_job_id,
            )?,
            stage,
        )?;
        let job: ProceduralFeedbackJobV2 = decode(
            read(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &reference.source_job_id)?,
            stage,
        )?;
        let key = job
            .receipt
            .as_ref()
            .ok_or_else(|| Error::conflict(stage, "historical receipt missing"))?
            .mutation_receipt_key();
        let receipt: MemoryMutationReceipt = decode(
            read(bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?,
            stage,
        )?;
        let audit: MemoryMutationAuditRecord = decode(
            read(bm_core::memory::MEMORY_MUTATION_AUDIT_NAMESPACE, key)?,
            stage,
        )?;
        validate_feedback_application_completion(&job, &ledger, &receipt, &audit)?;
        if ledger.identity.memory_space_id != current.identity.memory_space_id
            || ledger.identity.mounted_subject_id != current.identity.mounted_subject_id
        {
            return Err(Error::conflict(stage, "task ledger crosses subject scope"));
        }
        jobs.insert(job.job_id.clone(), job);
        ledgers.insert(ledger.job_id.clone(), ledger);
    }
    for (id, ledger) in &ledgers {
        validate_method_ledger_witnesses(material, ledger, &jobs[id], &mut read)?;
    }
    let mut tasks = Vec::new();
    let mut executions = BTreeMap::new();
    for reference in references.values() {
        let ledger = &ledgers[&reference.source_job_id];
        let task = ledger
            .method_task_contributions
            .iter()
            .find(|task| task.contribution_id == reference.contribution_id)
            .ok_or_else(|| Error::conflict(stage, "task witness is missing"))?;
        if task.reference()? != *reference {
            return Err(Error::conflict(stage, "task witness digest differs"));
        }
        for execution_ref in &task.execution_refs {
            let execution = ledger
                .execution_contributions
                .iter()
                .find(|execution| execution.contribution_id == execution_ref.contribution_id)
                .ok_or_else(|| Error::conflict(stage, "task execution witness is missing"))?;
            if execution
                .reference()
                .map_err(|_| Error::conflict(stage, "execution witness is non-canonical"))?
                != *execution_ref
            {
                return Err(Error::conflict(stage, "execution witness digest differs"));
            }
            executions.insert(execution.contribution_id.clone(), execution.clone());
        }
        tasks.push(task.clone());
    }
    let first = tasks
        .first()
        .ok_or_else(|| Error::conflict(stage, "method has no actual task witness"))?;
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let tool = bm_core::memory::ProceduralProducerToolV1 {
        registry_ref: first.adoption.method.registry_ref.clone(),
        tool_id: material.tool_id.clone(),
        schema_fingerprint: material.schema_fingerprint.clone(),
    };
    let executions = executions.into_values().collect::<Vec<_>>();
    let (body, status) = bm_core::memory::reduce_agent_tool_method_task_contributions(
        &scope,
        &tool,
        &expected_body,
        &tasks,
        &executions,
        previous.as_ref().map(|prior| prior.status),
        expected_body
            .contribution_count()
            .max(tasks.len())
            .max(executions.len()),
    )
    .map_err(|_| Error::conflict(stage, "task witness reduction failed"))?;
    if body != material.body || status != material.status {
        return Err(Error::conflict(
            stage,
            "method body/status differs from actual task evidence",
        ));
    }
    Ok(())
}

pub(super) fn validate_new_applied_post_images(
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    mutations: &[StoreMutation],
) -> Result<()> {
    let stage = "procedural_feedback_applied_post_image";
    let owner_post_images = mutations.iter().filter(|mutation| matches!(mutation,
        StoreMutation::PutJson { namespace, .. } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
            || namespace == super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE)).count();
    if owner_post_images != ledger.applied_owner_bindings.len() {
        return Err(Error::invalid_input(
            stage,
            "owner mutations and applied bindings must form an exact bijection",
        ));
    }
    for binding in &ledger.applied_owner_bindings {
        let mut matches = 0;
        for mutation in mutations {
            let StoreMutation::PutJson {
                namespace,
                key,
                value,
                ..
            } = mutation
            else {
                continue;
            };
            match binding {
                ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision,
                    content_digest,
                } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                    let material: AgentToolExperienceRevisionMaterialV4 =
                        decode(value.clone(), stage)?;
                    if matches!(&material.body, bm_core::skills::AgentToolExperienceBodyV1::Method { usage_contributions, .. }
                        if usage_contributions.is_empty() && material.status == bm_core::skills::AgentToolExperienceStatus::Active)
                    {
                        return Err(Error::conflict(
                            stage,
                            "active method has no task application witnesses",
                        ));
                    }
                    if material.owner_ref == owner_revision.owner_ref
                        && material.owner_revision == owner_revision.owner_revision
                        && material.content_digest == *content_digest
                        && material.physical_key == *key
                        && material.memory_space_id == ledger.identity.memory_space_id
                        && material.owning_scope
                            == (bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
                            })
                    {
                        matches += 1;
                    }
                }
                ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding }
                    if namespace == super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE =>
                {
                    let owner: bm_core::skills::RuntimeSkillOwnerRecord =
                        decode(value.clone(), stage)?;
                    if owner.memory_space_id == ledger.identity.memory_space_id
                        && owner.owning_scope
                            == (bm_core::skills::RuntimeSkillOwningScope::Subject {
                                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
                            })
                        && owner.physical_key == *key
                        && bm_core::skills::RuntimeSkillOwnerBinding::from_record(&owner)?
                            == *binding
                    {
                        matches += 1;
                    }
                }
                _ => {}
            }
        }
        if matches != 1 {
            return Err(Error::invalid_input(
                stage,
                "applied binding requires one exact owner mutation post-image",
            ));
        }
    }
    Ok(())
}
