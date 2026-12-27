//! Method application state reduction, predecessor withdrawal witness resolution,
//! and applied owner post-image verification over single `MemoryMutationReceipt` proofs.

use std::collections::BTreeMap;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    reduce_agent_tool_method_task_contributions, MemoryMutationReceipt,
    MethodTaskContributionRefV1, MethodTaskContributionV1, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobV2, ProceduralLearningWorkV1,
    ProceduralProducerBindingV1, ProceduralProducerToolV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, TranscriptTurnHeader, MAX_PROCEDURAL_SUBJECT_SCOPES,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_material_key, AgentToolExperienceBodyV1,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRetainedRevisionDigestV3,
    AgentToolExperienceRevisionMaterialV4, AgentToolExperienceStatus, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::procedural_receipts::{
    validate_feedback_application_completion_single_receipt,
    validate_reconciliation_completion_single_receipt,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{Mutation, Precondition};

use super::control_cascades::BoundedSnapshotReader;
use super::feedback_common::TranscriptLearningSource;
use super::{
    decode, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_PRODUCER_BINDING_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE,
};

#[allow(unused_imports)]
pub(crate) use super::method_promotion::{
    read_method_adopted_materials_for_header_with, read_method_adopted_materials_for_record_with,
    validate_promotable_task_state, validate_runtime_skill_promotion_sources,
};

/// Prepares the exact read set required by method state reduction before the
/// operation plan digest is formed, inside one snapshot.
#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) fn method_application_preconditions_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &ProceduralFeedbackJobV2,
    mutations: &[Mutation],
    applied_owner_bindings: &[ProceduralAppliedOwnerBindingV1],
    existing_preconditions: &[Precondition],
    capacity: StoreCapacityBudget,
    completed_at: u64,
) -> Result<Vec<Precondition>> {
    let stage = "method_application_read_set";
    let materials = mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::PutJson {
                namespace, value, ..
            } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => Some(value),
            _ => None,
        })
        .map(|value| decode::<AgentToolExperienceRevisionMaterialV4>(value, stage))
        .collect::<Result<Vec<_>>>()?;
    if !materials
        .iter()
        .any(|material| matches!(material.body, AgentToolExperienceBodyV1::Method { .. }))
    {
        return Ok(Vec::new());
    }
    let mut reader = BoundedSnapshotReader::new(snap, existing_preconditions, capacity, || {
        Error::config(
            "method_application_reduction",
            "method dependency read failed",
        )
    });
    let mut read = |namespace: &str, key: &str| {
        reader.before(namespace, key)?.ok_or_else(|| {
            Error::config(
                stage,
                format!("method dependency unavailable: {namespace}/{key}"),
            )
        })
    };
    let fence = TranscriptLearningSource::procedural(job)?;
    let value = read(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &fence.storage_key())?;
    fence.validate_record(&value)?;
    let source: TranscriptTurnHeader = decode(&value, stage)?;
    let evidence = source
        .learning_evidence
        .as_deref()
        .ok_or_else(|| Error::config(stage, "source evidence unavailable"))?;
    let root: ProceduralSubjectValidityRootV1 = decode(
        &read(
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
        let key = agent_tool_experience_material_key(
            &reference.memory_space_id,
            &AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: reference.mounted_subject_id.clone(),
            },
            &reference.owner_revision.owner_ref,
            reference.owner_revision.owner_revision,
        )?;
        decode(
            &read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?,
            stage,
        )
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
    Ok(reader.observed_preconditions())
}

/// Rebuilds the task and execution witnesses of an immutable application ledger
/// from its canonical transcript source. A legitimately withdrawn transcript is
/// not corruption when its identity still matches.
pub(crate) fn validate_method_ledger_witnesses(
    material: &AgentToolExperienceRevisionMaterialV4,
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    job: &ProceduralFeedbackJobV2,
    read: &mut impl FnMut(&str, &str) -> Result<Value>,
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
    let expected = ledger
        .method_task_contributions
        .iter()
        .filter(|task| {
            task.adoption.method.owner_revision.owner_ref == material.owner_ref
                && task.method_content_digest == digest
        })
        .cloned()
        .collect::<Vec<_>>();
    let fence = TranscriptLearningSource::procedural(job)?;
    let value = read(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &fence.storage_key())?;
    let turn: TranscriptTurnHeader = decode(&value, stage)?;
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
    let producer: ProceduralProducerBindingV1 = decode(
        &read(
            PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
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
        let key = agent_tool_experience_material_key(
            &adopted.memory_space_id,
            &AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: adopted.mounted_subject_id.clone(),
            },
            &adopted.owner_revision.owner_ref,
            adopted.owner_revision.owner_revision,
        )?;
        let adopted_material: AgentToolExperienceRevisionMaterialV4 = decode(
            &read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?,
            stage,
        )?;
        let task = MethodTaskContributionV1::build_from_header(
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
    rebuilt.compact_sort_by(|left, right| left.contribution_id.cmp(&right.contribution_id));
    if rebuilt != expected {
        return Err(Error::conflict(
            stage,
            "application omitted or invented a task evaluation",
        ));
    }
    let mut execution = evidence.execution_contributions_for_job(job)?;
    execution.compact_sort_by(|left, right| left.contribution_id.cmp(&right.contribution_id));
    if execution != ledger.execution_contributions {
        return Err(Error::conflict(
            stage,
            "execution witnesses differ from canonical source",
        ));
    }
    Ok(())
}

/// Resolves the exact task references whose withdrawal was committed by the
/// subject reconciliation lane for `previous` at `application.validity_epoch`,
/// verified via single `MemoryMutationReceipt` proof.
pub(crate) fn method_predecessor_withdrawn_task_refs(
    previous: &AgentToolExperienceRevisionMaterialV4,
    application: &ProceduralFeedbackApplicationLedgerV3,
    read: &mut impl FnMut(&str, &str) -> Result<Value>,
) -> Result<Vec<MethodTaskContributionRefV1>> {
    if application.validity_epoch <= 1 {
        return Ok(Vec::new());
    }
    let stage = "method_predecessor_withdrawal";
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: application.identity.memory_space_id.clone(),
        mounted_subject_id: application.identity.mounted_subject_id.clone(),
    };
    let root: ProceduralSubjectValidityRootV1 = decode(
        &read(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &scope.root_key()?)?,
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
        &read(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, reconcile_job_id)?,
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
    let mutation: MemoryMutationReceipt =
        decode(&read(MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?, stage)?;
    validate_reconciliation_completion_single_receipt(&job, &mutation)?;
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

pub(crate) fn validate_method_application_state(
    material: &AgentToolExperienceRevisionMaterialV4,
    current: &ProceduralFeedbackApplicationLedgerV3,
    current_job: &ProceduralFeedbackJobV2,
    mut read: impl FnMut(&str, &str) -> Result<Value>,
) -> Result<()> {
    if !matches!(material.body, AgentToolExperienceBodyV1::Method { .. }) {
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
                &read(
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
    if let AgentToolExperienceBodyV1::Method {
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
            Some(
                status @ (AgentToolExperienceStatus::Stale | AgentToolExperienceStatus::Rejected),
            ) => status,
            _ => AgentToolExperienceStatus::Candidate,
        };
        if expected_body != material.body || material.status != expected {
            return Err(Error::conflict(
                stage,
                "authorship alone cannot authorize an active method",
            ));
        }
        return validate_method_ledger_witnesses(material, current, current_job, &mut read);
    }
    let mut ledgers = BTreeMap::from([(current.job_id.clone(), current.clone())]);
    let mut jobs = BTreeMap::from([(current_job.job_id.clone(), current_job.clone())]);
    for reference in references.values() {
        if ledgers.contains_key(&reference.source_job_id) {
            continue;
        }
        let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(
            &read(
                PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                &reference.source_job_id,
            )?,
            stage,
        )?;
        let job: ProceduralFeedbackJobV2 = decode(
            &read(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &reference.source_job_id)?,
            stage,
        )?;
        let key = job
            .receipt
            .as_ref()
            .ok_or_else(|| Error::conflict(stage, "historical receipt missing"))?
            .mutation_receipt_key();
        let receipt: MemoryMutationReceipt =
            decode(&read(MEMORY_MUTATION_RECEIPT_NAMESPACE, key)?, stage)?;
        validate_feedback_application_completion_single_receipt(&job, &ledger, &receipt)?;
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
    let tool = ProceduralProducerToolV1 {
        registry_ref: first.adoption.method.registry_ref.clone(),
        tool_id: material.tool_id.clone(),
        schema_fingerprint: material.schema_fingerprint.clone(),
    };
    let executions = executions.into_values().collect::<Vec<_>>();
    let (body, status) = reduce_agent_tool_method_task_contributions(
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

pub(crate) fn validate_new_applied_post_images(
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    mutations: &[Mutation],
) -> Result<()> {
    let stage = "procedural_feedback_applied_post_image";
    let owner_post_images = mutations
        .iter()
        .filter(|mutation| {
            matches!(
                mutation,
                Mutation::PutJson { namespace, .. }
                    if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                        || namespace == RUNTIME_SKILL_RECORD_NAMESPACE
            )
        })
        .count();
    if owner_post_images != ledger.applied_owner_bindings.len() {
        return Err(Error::invalid_input(
            stage,
            "owner mutations and applied bindings must form an exact bijection",
        ));
    }
    for binding in &ledger.applied_owner_bindings {
        let mut matches = 0usize;
        for mutation in mutations {
            let Mutation::PutJson {
                namespace,
                key,
                value,
            } = mutation
            else {
                continue;
            };
            match binding {
                ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision,
                    content_digest,
                } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                    let material: AgentToolExperienceRevisionMaterialV4 = decode(value, stage)?;
                    if matches!(
                        &material.body,
                        AgentToolExperienceBodyV1::Method {
                            usage_contributions,
                            ..
                        } if usage_contributions.is_empty()
                            && material.status == AgentToolExperienceStatus::Active
                    ) {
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
                            == (AgentToolExperienceOwningScopeV1::Subject {
                                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
                            })
                    {
                        matches += 1;
                    }
                }
                ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding }
                    if namespace == RUNTIME_SKILL_RECORD_NAMESPACE =>
                {
                    let owner: RuntimeSkillOwnerRecord = decode(value, stage)?;
                    if owner.memory_space_id == ledger.identity.memory_space_id
                        && owner.owning_scope
                            == (RuntimeSkillOwningScope::Subject {
                                mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
                            })
                        && owner.physical_key == *key
                        && RuntimeSkillOwnerBinding::from_record(&owner)? == *binding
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
