//! Support helpers and capacity-resume commit path for paged subject
//! reconciliation over `MemoryStorage`.

use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    GovernedOwnerRevisionRef, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralLearningWorkV1,
    ProceduralReconciliationBlockV1, ProceduralReconciliationCheckpointV1,
    ProceduralReconciliationManifestPinV1 as Pin, ProceduralReconciliationManifestPinsV1 as Pins,
    ProceduralSubjectScopeV1, ProceduralSubjectValidityStateV1, MAX_PROCEDURAL_SUBJECT_SCOPES,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_scope_manifest_key, runtime_skill_scope_manifest_key,
    AgentToolExperienceHeadBindingV1, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceScopeManifestV1, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope, RuntimeSkillScopeManifest,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::learning::{
    MemoryProceduralReconciliationResumeReport, MemoryProceduralReconciliationResumeRequest,
};
use crate::runtime::governance_store::digest::hash_mutations_and_preconditions;
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{IdempotencySpec, Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::experience::{
    validate_agent_tool_experience_post_image_in_snapshot,
    validate_agent_tool_experience_transition_preconditions, verify_json_preconditions_in_snapshot,
    AgentToolExperienceStoreBudget,
};
use super::experience_graph::validate_runtime_skill_owner_post_image_in_snapshot;
use super::feedback_common::{
    read_job_in_snapshot, read_required_subject_root_in_snapshot, validate_scope,
};
use super::source_dependents_verify::validate_source_dependents_image_in_snapshot;
use super::{
    decode, digest_serialized, encode, json_exact_or_absent, merge_preconditions_with_stage,
    overlay_get, put_json, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

/// Restricts caller-supplied procedural learning mutations to canonical `PutJson`
/// writes in the five owned Agent Tool experience and Runtime Skill namespaces.
pub(super) fn validate_procedural_caller_mutations(
    mutations: &[Mutation],
    stage: &'static str,
) -> Result<()> {
    const ALLOWED: [&str; 5] = [
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        RUNTIME_SKILL_RECORD_NAMESPACE,
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
    ];
    for mutation in mutations {
        match mutation {
            Mutation::PutJson { namespace, .. } if ALLOWED.contains(&namespace.as_str()) => {}
            _ => {
                return Err(Error::invalid_input(
                    stage,
                    "caller mutation targets a forbidden namespace or operation",
                ));
            }
        }
    }
    Ok(())
}

/// Runs all commit-time experience, runtime-skill, and source-dependents post-image
/// validators against the assembled batch (with `batch.idempotency` already populated).
pub(super) fn validate_procedural_commit_post_images_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &WriteBatch,
    budget: &RuntimeBudgetReport,
) -> Result<()> {
    validate_agent_tool_experience_transition_preconditions(
        scope,
        &batch.mutations,
        &batch.preconditions,
    )?;
    validate_agent_tool_experience_post_image_in_snapshot(
        snap,
        scope,
        batch,
        AgentToolExperienceStoreBudget::from_runtime_budget(budget),
    )?;
    validate_runtime_skill_owner_post_image_in_snapshot(
        snap,
        scope,
        &batch.mutations,
        budget
            .governed_state_budget
            .max_retained_runtime_skill_owners_per_scope,
    )?;
    for mutation in &batch.mutations {
        let Mutation::PutJson { namespace, key, .. } = mutation else {
            continue;
        };
        let is_immutable_material = namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE;
        let is_cas_manifest_or_owner = matches!(
            namespace.as_str(),
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                | AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
                | RUNTIME_SKILL_RECORD_NAMESPACE
                | RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
        );
        if !is_immutable_material && !is_cas_manifest_or_owner {
            continue;
        }
        let has_cas = batch.preconditions.iter().any(|pre| match pre {
            Precondition::JsonAbsent {
                namespace: ns,
                key: k,
            } => ns == namespace && k == key,
            Precondition::JsonExact {
                namespace: ns,
                key: k,
                ..
            } if !is_immutable_material => ns == namespace && k == key,
            _ => false,
        });
        if !has_cas {
            let stage = if namespace == RUNTIME_SKILL_RECORD_NAMESPACE
                || namespace == RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE
            {
                "memory_write_transaction_runtime_skill_post_image_invalid"
            } else {
                "agent_tool_experience_transition"
            };
            return Err(Error::config(
                stage,
                "procedural owner or manifest mutation requires exact prior CAS",
            ));
        }
    }
    validate_source_dependents_image_in_snapshot(snap, &batch.mutations, batch.idempotency.as_ref())
}

pub(crate) fn resume_reconciliation_capacity(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    budget: &RuntimeBudgetReport,
    identity: MemoryMutationOperationIdentity,
    request: MemoryProceduralReconciliationResumeRequest,
    now_secs: u64,
) -> Result<MemoryProceduralReconciliationResumeReport> {
    let stage = "procedural_reconciliation_resume";
    budget.validate_for_admission(super::current_unix_secs())?;
    if request.job_id.trim().is_empty()
        || request.job_id.trim() != request.job_id
        || request.expected_state_revision == 0
    {
        return Err(Error::invalid_input(
            stage,
            "exact job identity and expected state revision are required",
        ));
    }
    let expected_identity = MemoryMutationOperationIdentity::new(
        &request.operation_id,
        &scope.memory_space_id,
        &scope.subject_id,
        identity.actor_subject_id(),
        MemoryMutationOperationKind::ProceduralLearning,
    )?;
    if identity.operation_id_digest() != expected_identity.operation_id_digest()
        || identity.memory_space_id() != scope.memory_space_id
        || identity.mounted_subject_id() != scope.subject_id
        || identity.operation_kind() != MemoryMutationOperationKind::ProceduralLearning
    {
        return Err(Error::invalid_input(
            stage,
            "capacity resume operation identity differs from request or scope",
        ));
    }
    let intent = digest_serialized(
        "procedural_reconciliation_resume_intent_v1",
        &(&request.job_id, request.expected_state_revision),
        stage,
    )?;
    let receipt_storage_key = identity.storage_key();

    let read_committed = |snap: &dyn StorageSnapshot,
                          receipt: MemoryMutationReceipt|
     -> Result<MemoryProceduralReconciliationResumeReport> {
        receipt.validate_contract()?;
        receipt.business_result_digest()?;
        if receipt.identity != identity
            || receipt.intent_digest != intent
            || receipt.effect != MemoryMutationEffect::Changed
        {
            return Err(Error::conflict(
                stage,
                "capacity resume idempotency conflict with existing receipt",
            ));
        }
        let job = read_job_in_snapshot(snap, &request.job_id)?
            .ok_or_else(|| Error::config(stage, "resumed work is missing"))?;
        job.validate()?;
        validate_scope(scope, &job, stage)?;
        let ProceduralLearningWorkV1::Reconcile { source } = &job.work else {
            return Err(Error::config(
                stage,
                "resume receipt cannot refer to feedback",
            ));
        };
        let root = read_required_subject_root_in_snapshot(snap, &job.discovery_root_key, stage)?;
        let reference = source.reference()?;
        let recognized_work = root.retained_work.contains(&reference)
            || (root.is_rotated_reconciliation_epoch(source.target_epoch)
                && job.status.is_terminal()
                && source.scope == root.scope
                && job.discovery_root_key == root.physical_key);
        if job.state_revision <= request.expected_state_revision || !recognized_work {
            return Err(Error::config(
                stage,
                "resume receipt differs from durable progress",
            ));
        }
        Ok(MemoryProceduralReconciliationResumeReport {
            job,
            receipt,
            replayed: true,
        })
    };

    enum ResumePlan {
        Replay(Box<MemoryProceduralReconciliationResumeReport>),
        Commit {
            batch: WriteBatch,
            after_job: Box<ProceduralFeedbackJobV2>,
            receipt: Box<MemoryMutationReceipt>,
        },
    }

    let plan = storage.with_snapshot(|snap| {
        if let Some(existing_value) =
            snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_storage_key)?
        {
            let existing: MemoryMutationReceipt = decode(&existing_value, stage)?;
            return Ok(ResumePlan::Replay(Box::new(read_committed(
                snap, existing,
            )?)));
        }

        let before = read_job_in_snapshot(snap, &request.job_id)?
            .ok_or_else(|| Error::not_found(stage, "reconciliation job not found"))?;
        before.validate()?;
        validate_scope(scope, &before, stage)?;
        let ProceduralLearningWorkV1::Reconcile { source } = &before.work else {
            return Err(Error::invalid_input(
                stage,
                "capacity resume cannot change feedback",
            ));
        };
        let root = read_required_subject_root_in_snapshot(snap, &before.discovery_root_key, stage)?;
        if before.state_revision != request.expected_state_revision
            || before.status != ProceduralFeedbackJobStatusV1::BlockedCapacity
            || !matches!(
                &root.state,
                ProceduralSubjectValidityStateV1::Blocked { work, reason }
                    if *work == source.reference()?
                        && *reason == ProceduralReconciliationBlockV1::Capacity
            )
        {
            return Err(Error::conflict(
                stage,
                "capacity resume requires the exact current blocked work",
            ));
        }
        let resumed_root = root.resume(source, MAX_PROCEDURAL_SUBJECT_SCOPES)?;
        let mut conditions = vec![
            json_exact_or_absent(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &before.job_id,
                Some(&before),
                stage,
            )?,
            json_exact_or_absent(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                &root.physical_key,
                Some(&root),
                stage,
            )?,
        ];
        let empty_overlay = BTreeMap::new();
        let pins = manifest_pins_in_snapshot(
            snap,
            &source.scope,
            &empty_overlay,
            budget,
            &mut conditions,
        )?;
        let checkpoint =
            ProceduralReconciliationCheckpointV1::begin(source, &resumed_root, pins, now_secs)?;
        let after = before.resume_reconciliation_capacity(checkpoint, now_secs)?;

        let tx_id = digest_serialized(
            "procedural_reconciliation_resume_tx_v1",
            &(&identity, &intent),
            stage,
        )?;
        let mutations = vec![
            put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &after.job_id,
                encode(&after, stage)?,
            ),
            put_json(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                &resumed_root.physical_key,
                encode(&resumed_root, stage)?,
            ),
        ];
        let mut merged_preconditions = Vec::new();
        merge_preconditions_with_stage(&mut merged_preconditions, conditions, stage)?;
        verify_json_preconditions_in_snapshot(snap, &merged_preconditions)?;

        let effect_digest =
            hash_mutations_and_preconditions(&mutations, &merged_preconditions, stage)?;
        let receipt = MemoryMutationReceipt::new(
            identity.clone(),
            intent.clone(),
            effect_digest,
            tx_id.clone(),
            MemoryMutationEffect::Changed,
            mutations.len(),
            now_secs,
        )?;
        receipt.validate_contract()?;
        receipt.business_result_digest()?;

        let quota = budget.retention_quota_report().mutation_operation_receipts;
        let mut batch = WriteBatch::new(tx_id).with_idempotency(IdempotencySpec {
            receipt_storage_key: receipt_storage_key.clone(),
            intent_digest: intent.clone(),
            receipt: receipt.clone(),
            quota: Some(quota),
            max_receipts: None,
        });
        batch.preconditions = merged_preconditions;
        batch.mutations = mutations;

        Ok(ResumePlan::Commit {
            batch,
            after_job: Box::new(after),
            receipt: Box::new(receipt),
        })
    })?;

    match plan {
        ResumePlan::Replay(report) => Ok(*report),
        ResumePlan::Commit {
            batch,
            after_job,
            receipt,
        } => {
            let report = storage
                .commit(batch)
                .map_err(super::map_sqlite_busy_error)?;
            if let Some(replayed_receipt) = report.replayed_receipt {
                return storage.with_snapshot(|snap| read_committed(snap, replayed_receipt));
            }
            Ok(MemoryProceduralReconciliationResumeReport {
                job: *after_job,
                receipt: *receipt,
                replayed: false,
            })
        }
    }
}

pub(super) fn manifest_pins_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &ProceduralSubjectScopeV1,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    budget: &RuntimeBudgetReport,
    conditions: &mut Vec<Precondition>,
) -> Result<Pins> {
    let stage = "procedural_reconciliation_manifest";
    let tool_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: scope.mounted_subject_id.clone(),
    };
    let skill_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: scope.mounted_subject_id.clone(),
    };
    let tool_key = agent_tool_experience_scope_manifest_key(&scope.memory_space_id, &tool_scope)?;
    let skill_key = runtime_skill_scope_manifest_key(&scope.memory_space_id, &skill_scope)?;
    let mut pins = Vec::with_capacity(2);
    for (namespace, key) in [
        (AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, tool_key),
        (RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE, skill_key),
    ] {
        let value = overlay_get(snap, overlay, namespace, &key)?;
        let pin = match value.as_ref() {
            None => Pin::Absent,
            Some(value) if namespace == AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE => {
                let manifest: AgentToolExperienceScopeManifestV1 = decode(value, stage)?;
                manifest.validate_exact(
                    manifest.bindings.clone(),
                    budget
                        .governed_state_budget
                        .max_agent_tool_experience_owners_per_subject,
                )?;
                if manifest.memory_space_id != scope.memory_space_id
                    || manifest.owning_scope != tool_scope
                    || manifest.physical_key != key
                {
                    return Err(Error::config(
                        stage,
                        "tool manifest crosses exact subject scope",
                    ));
                }
                Pin::Present {
                    revision: manifest.revision,
                    bindings_digest: manifest.bindings_digest,
                }
            }
            Some(value) => {
                let manifest: RuntimeSkillScopeManifest = decode(value, stage)?;
                manifest.validate_exact(
                    &scope.memory_space_id,
                    &skill_scope,
                    manifest.owner_bindings.clone(),
                    budget
                        .governed_state_budget
                        .max_retained_runtime_skill_owners_per_scope,
                )?;
                Pin::Present {
                    revision: manifest.revision,
                    bindings_digest: manifest.bindings_digest,
                }
            }
        };
        conditions.push(match value {
            Some(expected) => Precondition::JsonExact {
                namespace: namespace.to_string(),
                key,
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: namespace.to_string(),
                key,
            },
        });
        pins.push(pin);
    }
    Ok(Pins {
        agent_tool: pins.remove(0),
        runtime_skill: pins.remove(0),
    })
}

pub(super) fn validate_output_inventory_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &ProceduralSubjectScopeV1,
    checkpoint: &ProceduralReconciliationCheckpointV1,
    overlay: &BTreeMap<(String, String), Option<Value>>,
    budget: &RuntimeBudgetReport,
    require_complete: bool,
) -> Result<()> {
    let stage = "procedural_reconciliation_inventory";
    let tool_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: scope.mounted_subject_id.clone(),
    };
    let skill_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: scope.mounted_subject_id.clone(),
    };
    let mut inventory = Vec::new();
    let tool_key = agent_tool_experience_scope_manifest_key(&scope.memory_space_id, &tool_scope)?;
    if let Some(value) = overlay_get(
        snap,
        overlay,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        &tool_key,
    )? {
        let manifest: AgentToolExperienceScopeManifestV1 = decode(&value, stage)?;
        for binding in manifest.bindings {
            let head_val = overlay_get(
                snap,
                overlay,
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                &binding.head_key,
            )?
            .ok_or_else(|| Error::config(stage, "tool inventory head is missing"))?;
            let head: AgentToolExperienceOwnerHeadV3 = decode(&head_val, stage)?;
            if AgentToolExperienceHeadBindingV1::from_head(&head)? != binding
                || head.retained_revisions.len()
                    > budget
                        .governed_state_budget
                        .max_agent_tool_experience_revisions_per_owner
            {
                return Err(Error::config(stage, "tool inventory head binding differs"));
            }
            for material in head.retained_revisions {
                inventory.push(ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision: GovernedOwnerRevisionRef::try_new(
                        head.owner_ref.clone(),
                        material.owner_revision,
                    )?,
                    content_digest: material.content_digest,
                });
            }
        }
    }
    let skill_key = runtime_skill_scope_manifest_key(&scope.memory_space_id, &skill_scope)?;
    if let Some(value) = overlay_get(
        snap,
        overlay,
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        &skill_key,
    )? {
        let manifest: RuntimeSkillScopeManifest = decode(&value, stage)?;
        for binding in manifest.owner_bindings {
            let owner_val = overlay_get(
                snap,
                overlay,
                RUNTIME_SKILL_RECORD_NAMESPACE,
                &binding.owner_physical_key,
            )?
            .ok_or_else(|| Error::config(stage, "runtime inventory owner is missing"))?;
            let owner: RuntimeSkillOwnerRecord = decode(&owner_val, stage)?;
            if RuntimeSkillOwnerBinding::from_record(&owner)? != binding {
                return Err(Error::config(stage, "runtime inventory binding differs"));
            }
            inventory.push(ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding });
        }
    }
    if checkpoint
        .verified_owners
        .iter()
        .any(|proof| !inventory.contains(&proof.binding))
        || (require_complete
            && inventory.iter().any(|binding| {
                !checkpoint
                    .verified_owners
                    .iter()
                    .any(|proof| &proof.binding == binding)
            }))
    {
        return Err(Error::config(
            stage,
            "checkpoint output is not the exact retained inventory",
        ));
    }
    Ok(())
}
