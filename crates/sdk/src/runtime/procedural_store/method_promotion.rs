//! Adopted method-material resolution and runtime-skill promotion source validation
//! over `MemoryStorage` preconditions and mutations.

use std::collections::BTreeMap;

use bm_core::memory::{
    reduce_agent_tool_method_task_contributions, MethodTaskContributionV1,
    PostTurnLearningEvidenceV3, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2,
    ProceduralProducerToolV1, ProceduralSubjectScopeV1, ToolExecutionContributionV1,
    TranscriptTurnHeader, TranscriptTurnRecord,
};
use bm_core::skills::{
    agent_tool_experience_material_key, agent_tool_method_task_contributions_from_header,
    runtime_skill_applicability_for_tool_scope, AgentToolExperienceBodyV1,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceStatus, AgentToolRegistryRef, AgentToolRegistryScope,
    RuntimeSkillConstraint, RuntimeSkillConstraintKind, RuntimeSkillCreationRef,
    RuntimeSkillEvidenceKind, RuntimeSkillOwnerRecord,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::types::{Mutation, Precondition};

use super::feedback_common::TranscriptLearningSource;
use super::{
    decode, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE,
};

#[allow(dead_code)]
pub(crate) fn read_method_adopted_materials_for_record_with(
    turn: &TranscriptTurnRecord,
    read: impl FnMut(&str, &str) -> Result<Value>,
) -> Result<Vec<AgentToolExperienceRevisionMaterialV4>> {
    read_method_adopted_materials_from_evidence(turn.learning_evidence.as_ref(), read)
}

pub(crate) fn read_method_adopted_materials_for_header_with(
    header: &TranscriptTurnHeader,
    read: impl FnMut(&str, &str) -> Result<Value>,
) -> Result<Vec<AgentToolExperienceRevisionMaterialV4>> {
    read_method_adopted_materials_from_evidence(header.learning_evidence.as_deref(), read)
}

fn read_method_adopted_materials_from_evidence(
    learning_evidence: Option<&PostTurnLearningEvidenceV3>,
    mut read: impl FnMut(&str, &str) -> Result<Value>,
) -> Result<Vec<AgentToolExperienceRevisionMaterialV4>> {
    let stage = "method_adoption_material";
    let Some(evidence) = learning_evidence else {
        return Ok(Vec::new());
    };
    let mut materials = BTreeMap::new();
    for adoption in &evidence.method_adoptions {
        let reference = &adoption.method;
        let key = agent_tool_experience_material_key(
            &reference.memory_space_id,
            &AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: reference.mounted_subject_id.clone(),
            },
            &reference.owner_revision.owner_ref,
            reference.owner_revision.owner_revision,
        )?;
        let material: AgentToolExperienceRevisionMaterialV4 = decode(
            &read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?,
            stage,
        )?;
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

pub(crate) fn validate_promotable_task_state(
    material: &AgentToolExperienceRevisionMaterialV4,
    tasks: &[MethodTaskContributionV1],
    executions: &[ToolExecutionContributionV1],
) -> Result<()> {
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let tool = ProceduralProducerToolV1 {
        registry_ref: AgentToolRegistryRef {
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
    let (body, status) = reduce_agent_tool_method_task_contributions(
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
    if body != material.body || status != AgentToolExperienceStatus::Active {
        return Err(Error::conflict(
            "method_task_promotion",
            "independent adopted task evidence does not authorize promotion",
        ));
    }
    Ok(())
}

pub(crate) fn validate_runtime_skill_promotion_sources(
    current_job: &ProceduralFeedbackJobV2,
    mutations: &[Mutation],
    preconditions: &[Precondition],
) -> Result<()> {
    let stage = "procedural_runtime_skill_promotion_sources";
    let exact_value = |namespace: &str, key: &str| {
        preconditions
            .iter()
            .find_map(|condition| match condition {
                Precondition::JsonExact {
                    namespace: candidate_namespace,
                    key: candidate_key,
                    expected,
                } if candidate_namespace == namespace && candidate_key == key => {
                    Some(expected.clone())
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::conflict(stage, "promotion requires every exact source precondition")
            })
    };
    for mutation in mutations {
        let Mutation::PutJson {
            namespace, value, ..
        } = mutation
        else {
            continue;
        };
        if namespace != RUNTIME_SKILL_RECORD_NAMESPACE {
            continue;
        }
        let owner: RuntimeSkillOwnerRecord = decode(value, stage)?;
        let RuntimeSkillCreationRef::AgentToolExperiencePromotion {
            experience_owner_ref,
        } = &owner.creation_ref
        else {
            continue;
        };
        if owner.owner_revision != 1 {
            continue;
        }
        if !preconditions.iter().any(|condition| {
            matches!(
                condition,
                Precondition::JsonAbsent { namespace, key }
                    if namespace == RUNTIME_SKILL_RECORD_NAMESPACE && key == &owner.physical_key
            )
        }) {
            return Err(Error::conflict(
                stage,
                "promotion requires absent owner CAS",
            ));
        }
        let material = mutations
            .iter()
            .find_map(|mutation| match mutation {
                Mutation::PutJson {
                    namespace, value, ..
                } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                    bm_core::compact_runtime::json::from_value_ref::<
                        AgentToolExperienceRevisionMaterialV4,
                    >(value)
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
        let AgentToolExperienceBodyV1::Method {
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
            .map(|tag| RuntimeSkillConstraint {
                kind: RuntimeSkillConstraintKind::ObservedToolBoundary,
                policy_safe_ref: tag.clone(),
            })
            .collect::<Vec<_>>();
        if owner.intrinsic_contract.constraints != expected_constraints
            || owner.intrinsic_contract.applicability
                != runtime_skill_applicability_for_tool_scope(&material.registry_scope)?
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
                    &exact_value(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &binding.safe_ref)?,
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
                    &exact_value(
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
                    let key = agent_tool_experience_material_key(
                        &material.memory_space_id,
                        &material.owning_scope,
                        experience_owner_ref,
                        owner_revision.owner_revision,
                    )?;
                    let retained: AgentToolExperienceRevisionMaterialV4 = decode(
                        &exact_value(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?,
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
            let turn: TranscriptTurnHeader = decode(
                &exact_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &fence.storage_key())?,
                stage,
            )?;
            let evidence = turn
                .learning_evidence
                .as_deref()
                .ok_or_else(|| Error::conflict(stage, "source evidence is missing"))?;
            if matches!(
                &material.registry_scope,
                AgentToolRegistryScope::Conversation { conversation_id }
                    if conversation_id != &turn.key.conversation_id
            ) || evidence.selection_receipt.as_ref().is_some_and(|receipt| {
                !receipt
                    .applicability
                    .permits_registry_scope(&material.registry_scope)
            }) {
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
            let adopted = read_method_adopted_materials_for_header_with(&turn, &exact_value)?;
            let tasks = agent_tool_method_task_contributions_from_header(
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
