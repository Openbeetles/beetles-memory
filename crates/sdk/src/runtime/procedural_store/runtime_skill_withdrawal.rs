//! Runtime-skill source withdrawal planning and prior-erasure proof verification
//! over `MemoryStorage` single-receipt commitments.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, MemoryMutationReceipt, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, PostTurnGovernanceMethodApplicationV1,
    ProceduralAppliedOwnerBindingV1, ProceduralFeedbackApplicationLedgerV3,
    ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralLearningWorkV1,
    TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnHeader,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_scope_manifest_key, canonical_runtime_skill_owner_id,
    canonical_runtime_skill_owner_key, runtime_skill_scope_manifest_key,
    AgentToolExperienceHeadBindingV1, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceScopeManifestV1, AgentToolExperienceSourceJobRefV1, RuntimeSkillCreationRef,
    RuntimeSkillEvidenceKind, RuntimeSkillLifecycleState, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope, RuntimeSkillScopeManifest,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::procedural_receipts::validate_feedback_application_completion_single_receipt;
use crate::runtime::recall_store::procedural_semantic::verify_semantic_method_application_in_snapshot;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{Mutation, Precondition, StoreEventScope};

use super::control_cascades::BoundedSnapshotReader;
use super::feedback_common::{checked_increment, TranscriptLearningSource};
use super::{
    decode, encode, json_exact_or_absent, merge_preconditions_with_stage, put_json,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
    PROCEDURAL_FEEDBACK_JOB_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
    RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

const STAGE: &str = "procedural_runtime_skill_source_withdrawal";

fn erasure_read_error() -> Error {
    Error::config(
        STAGE,
        "runtime skill erasure proof exceeded bounded read budget or precondition fence",
    )
}

pub(super) fn previously_erased_runtime_promotion_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    budget: &RuntimeBudgetReport,
    runtime_owner: &GovernedMemoryOwnerRef,
    preconditions: &mut Vec<Precondition>,
) -> Result<bool> {
    let expected = preconditions.clone();
    let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
    let mut reads = BoundedSnapshotReader::new(snap, &expected, capacity, erasure_read_error);
    let proven = (|| -> Result<bool> {
        let runtime_scope = RuntimeSkillOwningScope::Subject {
            mounted_subject_id: scope.subject_id.clone(),
        };
        let runtime_key = canonical_runtime_skill_owner_key(
            &scope.memory_space_id,
            &runtime_scope,
            &runtime_owner.owner_id,
        )?;
        if reads
            .before(RUNTIME_SKILL_RECORD_NAMESPACE, &runtime_key)?
            .is_some()
        {
            return Ok(false);
        }
        reads.before(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &runtime_skill_scope_manifest_key(&scope.memory_space_id, &runtime_scope)?,
        )?;
        let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: scope.subject_id.clone(),
        };
        let manifest_key =
            agent_tool_experience_scope_manifest_key(&scope.memory_space_id, &owning_scope)?;
        let Some(value) = reads.before(
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        )?
        else {
            return Ok(false);
        };
        let manifest: AgentToolExperienceScopeManifestV1 = decode(&value, STAGE)?;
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
            return Err(Error::config(STAGE, "erasure proof manifest crosses scope"));
        }
        let mut matched = None;
        for binding in &manifest.bindings {
            let creation = RuntimeSkillCreationRef::AgentToolExperiencePromotion {
                experience_owner_ref: binding.owner_ref.clone(),
            };
            if canonical_runtime_skill_owner_id(&scope.memory_space_id, &runtime_scope, &creation)?
                == runtime_owner.owner_id
            {
                matched = Some(binding);
                break;
            }
        }
        let Some(binding) = matched else {
            return Ok(false);
        };
        let Some(head_val) =
            reads.before(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &binding.head_key)?
        else {
            return Ok(false);
        };
        let head: AgentToolExperienceOwnerHeadV3 = decode(&head_val, STAGE)?;
        if AgentToolExperienceHeadBindingV1::from_head(&head)? != *binding
            || head.memory_space_id != scope.memory_space_id
            || head.owning_scope != owning_scope
        {
            return Err(Error::config(
                STAGE,
                "erasure proof differs from exact method tombstone",
            ));
        }
        if head.state != AgentToolExperienceHeadStateV3::Tombstoned {
            return Ok(false);
        }
        for source_ref in &head.tombstone_source_jobs {
            if verify_tombstone_source_raw_deleted(&mut reads, scope, &head, source_ref)? {
                return Ok(true);
            }
        }
        Ok(false)
    })()?;
    if proven {
        merge_preconditions_with_stage(preconditions, reads.observed_preconditions(), STAGE)?;
    }
    Ok(proven)
}

fn verify_tombstone_source_raw_deleted(
    reads: &mut BoundedSnapshotReader<'_>,
    scope: &StoreEventScope,
    head: &AgentToolExperienceOwnerHeadV3,
    source_ref: &AgentToolExperienceSourceJobRefV1,
) -> Result<bool> {
    match source_ref {
        AgentToolExperienceSourceJobRefV1::Semantic { job_id } => {
            let value = reads
                .before(POST_TURN_GOVERNANCE_JOB_NAMESPACE, job_id)?
                .ok_or_else(|| Error::config(STAGE, "semantic erasure source job is missing"))?;
            let job: PostTurnGovernanceJob = decode(&value, STAGE)?;
            job.validate()?;
            if job.job_id != *job_id
                || job.identity.memory_space_id != scope.memory_space_id
                || job.identity.mounted_subject_id != scope.subject_id
            {
                return Err(Error::config(
                    STAGE,
                    "semantic erasure source job differs or crosses scope",
                ));
            }
            if job.status != PostTurnGovernanceJobStatusV2::Succeeded {
                return Ok(false);
            }
            let Some(receipt) = &job.receipt else {
                return Ok(false);
            };
            let PostTurnGovernanceMethodApplicationV1::Applied { owner_bindings, .. } =
                &receipt.method_application
            else {
                return Ok(false);
            };
            if !owner_bindings.iter().any(|binding| {
                matches!(
                    binding,
                    ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                        owner_revision,
                        content_digest,
                    } if owner_revision.owner_ref == head.owner_ref
                        && head.retained_revisions.iter().any(|retained| {
                            retained.owner_revision == owner_revision.owner_revision
                                && &retained.content_digest == content_digest
                        })
                )
            }) {
                return Ok(false);
            }
            verify_semantic_method_application_in_snapshot(&job, |ns, key| {
                Ok(reads.before(ns, key)?.unwrap_or(Value::Null))
            })?;
            let source = TranscriptLearningSource::semantic(&job)?;
            let turn_val = reads
                .before(
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &source.storage_key(),
                )?
                .ok_or_else(|| Error::config(STAGE, "semantic erasure source is missing"))?;
            let turn: TranscriptTurnHeader = decode(&turn_val, STAGE)?;
            turn.validate_header()?;
            if !turn.turn_phase.is_settled()
                || turn.key != source.key
                || turn.mounted_subject_id != source.subject_id
                || turn.turn_id != source.turn_id
                || turn.turn_seq != source.sequence
            {
                return Err(Error::config(
                    STAGE,
                    "semantic erasure source identity differs",
                ));
            }
            Ok(turn.lifecycle_state == TranscriptLifecycleState::RawDeleted
                && turn.redaction_state == TranscriptRedactionState::RawDeleted
                && turn.learning_evidence.is_none())
        }
        AgentToolExperienceSourceJobRefV1::Procedural { job_id } => {
            let value = reads
                .before(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, job_id)?
                .ok_or_else(|| Error::config(STAGE, "erasure proof retained job is missing"))?;
            let job: ProceduralFeedbackJobV2 = decode(&value, STAGE)?;
            job.validate()?;
            if job.job_id != *job_id
                || !matches!(job.work, ProceduralLearningWorkV1::Feedback { .. })
            {
                return Err(Error::config(
                    STAGE,
                    "erasure proof retained job differs or has incompatible work",
                ));
            }
            if job.status != ProceduralFeedbackJobStatusV1::Succeeded {
                return Ok(false);
            }
            let ledger_val = reads
                .before(
                    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                    &job.job_id,
                )?
                .ok_or_else(|| Error::config(STAGE, "erasure proof application is missing"))?;
            let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(&ledger_val, STAGE)?;
            ledger.validate()?;
            if ledger.identity.memory_space_id != scope.memory_space_id
                || ledger.identity.mounted_subject_id != scope.subject_id
            {
                return Err(Error::config(
                    STAGE,
                    "erasure proof application crosses scope",
                ));
            }
            if !ledger.applied_owner_bindings.iter().any(|applied| {
                matches!(
                    applied,
                    ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                        owner_revision,
                        content_digest,
                    } if owner_revision.owner_ref == head.owner_ref
                        && head.retained_revisions.iter().any(|retained| {
                            retained.owner_revision == owner_revision.owner_revision
                                && &retained.content_digest == content_digest
                        })
                )
            }) {
                return Ok(false);
            }
            let receipt_key = job
                .receipt
                .as_ref()
                .ok_or_else(|| Error::config(STAGE, "erasure proof receipt is missing"))?
                .mutation_receipt_key();
            let receipt_val = reads
                .before(MEMORY_MUTATION_RECEIPT_NAMESPACE, receipt_key)?
                .ok_or_else(|| Error::config(STAGE, "erasure proof mutation is missing"))?;
            let receipt: MemoryMutationReceipt = decode(&receipt_val, STAGE)?;
            validate_feedback_application_completion_single_receipt(&job, &ledger, &receipt)?;
            let fence = TranscriptLearningSource::procedural(&job)?;
            let turn_val = reads
                .before(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &fence.storage_key())?
                .ok_or_else(|| Error::config(STAGE, "erasure proof source is missing"))?;
            let turn: TranscriptTurnHeader = decode(&turn_val, STAGE)?;
            turn.validate_header()?;
            if !turn.turn_phase.is_settled()
                || turn.key != fence.key
                || turn.mounted_subject_id != scope.subject_id
                || turn.turn_id != ledger.identity.turn_id
                || turn.turn_seq != job.feedback_source()?.transcript_sequence
            {
                return Err(Error::config(
                    STAGE,
                    "erasure proof source identity differs",
                ));
            }
            Ok(turn.lifecycle_state == TranscriptLifecycleState::RawDeleted
                && turn.redaction_state == TranscriptRedactionState::RawDeleted
                && turn.learning_evidence.is_none())
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_runtime_skill_source_withdrawal_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    budget: &RuntimeBudgetReport,
    owners: &BTreeSet<GovernedMemoryOwnerRef>,
    withdrawn_sources: &BTreeMap<String, String>,
    erase_raw: bool,
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    if owners.is_empty() && withdrawn_sources.is_empty() {
        return Ok(());
    }
    let runtime_owners: BTreeSet<GovernedMemoryOwnerRef> = owners
        .iter()
        .filter(|owner| owner.owner_plane == GovernedMemoryOwnerPlane::RuntimeSkill)
        .cloned()
        .collect();
    let owning_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: scope.subject_id.clone(),
    };
    let manifest_key = runtime_skill_scope_manifest_key(&scope.memory_space_id, &owning_scope)?;
    let Some(raw_manifest) =
        snap.get_json(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE, &manifest_key)?
    else {
        for owner in &runtime_owners {
            if !previously_erased_runtime_promotion_in_snapshot(
                snap,
                scope,
                budget,
                owner,
                preconditions,
            )? {
                return Err(Error::config(
                    STAGE,
                    "derived runtime skill manifest is missing without exact creation erasure proof",
                ));
            }
        }
        merge_preconditions_with_stage(
            preconditions,
            [Precondition::JsonAbsent {
                namespace: RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key,
            }],
            STAGE,
        )?;
        return Ok(());
    };
    let before: RuntimeSkillScopeManifest = decode(&raw_manifest, STAGE)?;
    let limit = budget
        .governed_state_budget
        .max_retained_runtime_skill_owners_per_scope;
    before.validate_exact(
        &scope.memory_space_id,
        &owning_scope,
        before.owner_bindings.clone(),
        limit,
    )?;
    merge_preconditions_with_stage(
        preconditions,
        [Precondition::JsonExact {
            namespace: RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: manifest_key.clone(),
            expected: raw_manifest,
        }],
        STAGE,
    )?;

    let mut bindings = before.owner_bindings.clone();
    let mut changed = false;
    let mut erased = BTreeSet::new();
    for owner in runtime_owners
        .iter()
        .filter(|owner| !bindings.iter().any(|binding| &binding.owner_ref == *owner))
    {
        if !previously_erased_runtime_promotion_in_snapshot(
            snap,
            scope,
            budget,
            owner,
            preconditions,
        )? {
            return Err(Error::config(
                STAGE,
                "derived runtime skill is absent without exact creation erasure proof",
            ));
        }
    }

    for binding in &mut bindings {
        let raw_owner = snap
            .get_json(RUNTIME_SKILL_RECORD_NAMESPACE, &binding.owner_physical_key)?
            .ok_or_else(|| Error::config(STAGE, "derived runtime skill owner is missing"))?;
        let owner: RuntimeSkillOwnerRecord = decode(&raw_owner, STAGE)?;
        if owner.memory_space_id != scope.memory_space_id
            || owner.owning_scope != owning_scope
            || RuntimeSkillOwnerBinding::from_record(&owner)? != *binding
        {
            return Err(Error::config(
                STAGE,
                "derived runtime skill differs from exact scope binding",
            ));
        }
        let withdrawn_dependency =
            owner
                .intrinsic_contract
                .evidence_bindings
                .iter()
                .any(|evidence| {
                    evidence.kind == RuntimeSkillEvidenceKind::ProceduralFeedbackSource
                        && withdrawn_sources.get(&evidence.safe_ref)
                            == Some(&evidence.source_digest)
                });
        let withdrawn_method_owner = matches!(
            &owner.creation_ref,
            RuntimeSkillCreationRef::AgentToolExperiencePromotion {
                experience_owner_ref
            } if owners.contains(experience_owner_ref)
        );
        if !runtime_owners.contains(&owner.owner_ref)
            && !withdrawn_dependency
            && !withdrawn_method_owner
        {
            continue;
        }
        if erase_raw && (withdrawn_dependency || withdrawn_method_owner) {
            preconditions.push(json_exact_or_absent(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                &owner.physical_key,
                Some(&owner),
                STAGE,
            )?);
            mutations.push(Mutation::DeleteJson {
                namespace: RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
                key: owner.physical_key.clone(),
            });
            erased.insert(owner.owner_ref.clone());
            changed = true;
            continue;
        }
        if matches!(
            owner.lifecycle.state,
            RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
        ) {
            preconditions.push(json_exact_or_absent(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                &owner.physical_key,
                Some(&owner),
                STAGE,
            )?);
            continue;
        }
        let retired = owner.retire(now_secs)?;
        preconditions.push(json_exact_or_absent(
            RUNTIME_SKILL_RECORD_NAMESPACE,
            &owner.physical_key,
            Some(&owner),
            STAGE,
        )?);
        mutations.push(put_json(
            RUNTIME_SKILL_RECORD_NAMESPACE,
            &owner.physical_key,
            encode(&retired, STAGE)?,
        ));
        *binding = RuntimeSkillOwnerBinding::from_record(&retired)?;
        changed = true;
    }

    if changed {
        bindings.retain(|binding| !erased.contains(&binding.owner_ref));
        if bindings.is_empty() {
            mutations.push(Mutation::DeleteJson {
                namespace: RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: manifest_key,
            });
        } else {
            let after = RuntimeSkillScopeManifest::build(
                checked_increment(before.revision, STAGE, "manifest revision exhausted")?,
                &scope.memory_space_id,
                owning_scope,
                bindings,
                limit,
            )?;
            mutations.push(put_json(
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                &manifest_key,
                encode(&after, STAGE)?,
            ));
        }
    }
    let pending = std::mem::take(preconditions);
    merge_preconditions_with_stage(preconditions, pending, STAGE)?;
    Ok(())
}
