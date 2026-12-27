//! Runtime-skill usage outcome and promotion source store-image verification
//! for `ProceduralDomainVerifier`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    reduce_runtime_skill_usage_contributions, ProceduralAppliedOwnerBindingV1,
    ProceduralExecutionOutcomeV1, ProceduralFeedbackApplicationLedgerV3,
    ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralLearningWorkV1,
    ProceduralSubjectScopeV1, TranscriptTurnHeader,
};
use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_material_key,
    agent_tool_method_task_contributions_from_header, AgentToolExperienceBodyV1,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRevisionMaterialV4, RuntimeSkillCreationRef, RuntimeSkillEvidenceKind,
    RuntimeSkillLifecycleState, RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope, RuntimeSkillUsageOutcomeSummary,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::procedural_receipts::{
    validate_feedback_application_completion_single_receipt,
    validate_reconciliation_completion_single_receipt,
};
use crate::storage::backend::StorageSnapshot;

use super::feedback_common::{outside_recent_procedural_terminal_window, TranscriptLearningSource};
use super::method_promotion::{
    read_method_adopted_materials_for_header_with, validate_promotable_task_state,
};
use super::method_state::validate_method_application_state;
use super::verify::{
    read_verified_receipt, verify_reconciliation_checkpoint_in_snapshot, LearningGraphImage,
};
use super::{
    decode, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};

/// Verifies that a persisted `RuntimeSkillOwnerRecord`'s usage summary is an exact
/// projection of immutable applied usage contributions (with reverse-edge check).
pub(super) fn validate_runtime_usage_store_sources(
    owner: &RuntimeSkillOwnerRecord,
    jobs: &BTreeMap<String, Box<ProceduralFeedbackJobV2>>,
    ledgers: &BTreeMap<String, Box<ProceduralFeedbackApplicationLedgerV3>>,
    stage: &'static str,
) -> Result<()> {
    let summary = &owner.lifecycle.usage_outcome;
    if !owner.validate_contract().accepted {
        return Err(Error::config(stage, "invalid runtime usage owner"));
    }
    let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &owner.owning_scope else {
        return if *summary == RuntimeSkillUsageOutcomeSummary::default() {
            Ok(())
        } else {
            Err(Error::config(
                stage,
                "subject feedback cannot grant shared-program usage authority",
            ))
        };
    };
    let mut contributions = Vec::with_capacity(summary.contributions.len());
    for reference in &summary.retained_contributions {
        let ledger = ledgers
            .get(&reference.source_job_id)
            .ok_or_else(|| Error::config(stage, "runtime usage application proof is missing"))?;
        let job = jobs
            .get(&reference.source_job_id)
            .ok_or_else(|| Error::config(stage, "runtime usage source job is missing"))?;
        let contribution = ledger
            .runtime_skill_contributions
            .iter()
            .find(|value| {
                value
                    .reference()
                    .is_ok_and(|candidate| candidate == *reference)
            })
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "runtime usage commitment differs from its application",
                )
            })?;
        let source = job.feedback_source()?;
        if job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || ledger.identity != source.identity
            || ledger.learning_evidence_digest != source.learning_evidence_digest
            || contribution.source != ledger.identity
            || contribution.locator.owner_revision() >= owner.owner_revision
            || contribution.observed_at < owner.lifecycle.observed_at
            || contribution.observed_at > owner.lifecycle.updated_at
        {
            return Err(Error::config(
                stage,
                "runtime usage source revision, time or authority differs",
            ));
        }
        if !ledger.applied_owner_bindings.iter().any(|binding| {
            matches!(
                binding,
                ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding }
                    if binding.owner_ref == owner.owner_ref
                        && binding.owner_revision <= owner.owner_revision
            )
        }) {
            return Err(Error::config(
                stage,
                "runtime usage was not applied to this exact owner",
            ));
        }
        if summary.contributions.contains(reference) {
            contributions.push(contribution.clone());
        }
    }
    for ledger in ledgers.values().filter(|ledger| {
        ledger.identity.memory_space_id == owner.memory_space_id
            && ledger.identity.mounted_subject_id == *mounted_subject_id
            && ledger.applied_owner_bindings.iter().any(|binding| {
                matches!(
                    binding,
                    ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding }
                        if binding.owner_ref == owner.owner_ref
                            && binding.owner_revision <= owner.owner_revision
                )
            })
    }) {
        for contribution in ledger.runtime_skill_contributions.iter().filter(|c| {
            c.locator.owner_id() == owner.owner_ref.owner_id
                && c.outcome != ProceduralExecutionOutcomeV1::NotExecuted
        }) {
            let reference = contribution
                .reference()
                .map_err(|_| Error::config(stage, "invalid applied usage reference"))?;
            if !summary.retained_contributions.contains(&reference) {
                return Err(Error::config(
                    stage,
                    "runtime usage lost an applied source reference",
                ));
            }
        }
    }
    let mut expected = reduce_runtime_skill_usage_contributions(
        &owner.memory_space_id,
        mounted_subject_id,
        &owner.owner_ref.owner_id,
        &contributions,
        summary.contributions.len(),
    )
    .map_err(|_| Error::config(stage, "runtime usage contribution closure is invalid"))?;
    expected.retained_contributions = summary.retained_contributions.clone();
    if expected != *summary {
        return Err(Error::config(
            stage,
            "runtime usage summary differs from immutable contributions",
        ));
    }
    Ok(())
}

/// Verifies that a promoted `RuntimeSkillOwnerRecord` is backed by valid
/// immutable promotion proofs and (while active) live canonical transcript,
/// adopted materials, and promotable task state.
pub(super) fn validate_runtime_promotion_store_sources(
    owner: &RuntimeSkillOwnerRecord,
    mut read: impl FnMut(&str, &str) -> Result<Option<Value>>,
    jobs: &BTreeMap<String, Box<ProceduralFeedbackJobV2>>,
    ledgers: &BTreeMap<String, Box<ProceduralFeedbackApplicationLedgerV3>>,
    stage: &'static str,
) -> Result<()> {
    let RuntimeSkillCreationRef::AgentToolExperiencePromotion {
        experience_owner_ref,
    } = &owner.creation_ref
    else {
        return Ok(());
    };
    let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &owner.owning_scope else {
        return Err(Error::config(
            stage,
            "tool promotion cannot acquire shared-program authority",
        ));
    };
    let needs_live_source = !matches!(
        owner.lifecycle.state,
        RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
    );
    let mut task_proofs = Vec::new();
    let mut execution_proofs = Vec::new();
    let mut final_material: Option<AgentToolExperienceRevisionMaterialV4> = None;
    let mut creation_proved = false;
    if owner.intrinsic_contract.evidence_bindings.is_empty() {
        return Err(Error::config(
            stage,
            "runtime promotion lacks repeated source commitments",
        ));
    }
    for source_ref in &owner.intrinsic_contract.evidence_bindings {
        if source_ref.kind != RuntimeSkillEvidenceKind::ProceduralFeedbackSource {
            return Err(Error::config(
                stage,
                "runtime promotion source kind is not authoritative",
            ));
        }
        let job = jobs.get(&source_ref.safe_ref).ok_or_else(|| {
            Error::config(stage, "runtime promotion references a missing source job")
        })?;
        let ledger = ledgers.get(&source_ref.safe_ref).ok_or_else(|| {
            Error::config(
                stage,
                "runtime promotion references a missing source application",
            )
        })?;
        let feedback_src = job.feedback_source()?;
        if job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || feedback_src.learning_evidence_digest != source_ref.source_digest
            || feedback_src.identity.memory_space_id != owner.memory_space_id
            || feedback_src.identity.mounted_subject_id != *mounted_subject_id
            || ledger.identity != feedback_src.identity
            || ledger.learning_evidence_digest != feedback_src.learning_evidence_digest
        {
            return Err(Error::config(
                stage,
                "runtime promotion source scope or commitment differs",
            ));
        }
        let accepted = ledger
            .applied_owner_bindings
            .iter()
            .find_map(|binding| match binding {
                ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                    owner_revision,
                    content_digest,
                } if &owner_revision.owner_ref == experience_owner_ref => {
                    Some((owner_revision, content_digest))
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "runtime promotion source did not accept its experience owner",
                )
            })?;
        for applied in &ledger.applied_owner_bindings {
            if let ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding } = applied {
                if binding.owner_ref == owner.owner_ref && binding.owner_revision == 1 {
                    if owner.owner_revision == 1
                        && *binding != RuntimeSkillOwnerBinding::from_record(owner)?
                    {
                        return Err(Error::config(
                            stage,
                            "initial runtime owner differs from its exact application proof",
                        ));
                    }
                    creation_proved = true;
                }
            }
        }
        if !needs_live_source {
            continue;
        }
        let source = TranscriptLearningSource::procedural(job)?;
        let value = read(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &source.storage_key(),
        )?
        .ok_or_else(|| {
            Error::config(
                stage,
                "active runtime promotion source transcript is missing",
            )
        })?;
        source.validate_record(&value)?;
        let turn: TranscriptTurnHeader = decode(&value, stage)?;
        let evidence = turn
            .learning_evidence
            .as_deref()
            .ok_or_else(|| Error::config(stage, "runtime source evidence is missing"))?;
        if !evidence.validate_contract()
            || evidence.authority.is_model_inferred()
            || turn.external_content_used
        {
            return Err(Error::config(
                stage,
                "runtime promotion source authority is denied",
            ));
        }
        let scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: mounted_subject_id.clone(),
        };
        let material_key = agent_tool_experience_material_key(
            &owner.memory_space_id,
            &scope,
            experience_owner_ref,
            accepted.0.owner_revision,
        )?;
        let material: AgentToolExperienceRevisionMaterialV4 = decode(
            &read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &material_key)?.ok_or_else(|| {
                Error::config(stage, "active runtime promotion source material is missing")
            })?,
            stage,
        )?;
        if material.content_digest != *accepted.1 || material.owner_ref != *experience_owner_ref {
            return Err(Error::config(
                stage,
                "runtime promotion accepted source material differs",
            ));
        }
        let adopted = read_method_adopted_materials_for_header_with(&turn, |ns, key| {
            read(ns, key)?.ok_or_else(|| Error::config(stage, "adopted source material is missing"))
        })?;
        let tasks =
            agent_tool_method_task_contributions_from_header(&material, job, &turn, &adopted)
                .map_err(|_| Error::config(stage, "runtime promotion task witness is invalid"))?;
        if tasks.is_empty()
            || (owner.owner_revision == 1
                && !matches!(
                    &material.body,
                    AgentToolExperienceBodyV1::Method { procedure, .. }
                        if procedure == &owner.procedural_content.procedure
                ))
        {
            return Err(Error::config(
                stage,
                "runtime promotion has no canonical adopted task proof",
            ));
        }
        task_proofs.extend(tasks);
        execution_proofs.extend(evidence.execution_contributions_for_job(job)?);
        if final_material
            .as_ref()
            .is_none_or(|previous| previous.owner_revision < material.owner_revision)
        {
            final_material = Some(material);
        }
    }
    if !creation_proved {
        return Err(Error::config(
            stage,
            "runtime promotion lacks immutable creation proof",
        ));
    }
    if needs_live_source {
        validate_promotable_task_state(
            &final_material.ok_or_else(|| Error::config(stage, "promotion material missing"))?,
            &task_proofs,
            &execution_proofs,
        )?;
    }
    Ok(())
}

pub(super) fn verify_jobs_and_ledgers(
    snap: &dyn StorageSnapshot,
    image: &LearningGraphImage,
    referenced: &BTreeSet<String>,
    stage: &'static str,
) -> Result<()> {
    let mut rotated_reconcile_epochs = BTreeSet::<(String, u64)>::new();
    for job in image.jobs.values() {
        if referenced.contains(&job.job_id) {
            continue;
        }
        match &job.work {
            ProceduralLearningWorkV1::Feedback { source } => {
                let index = image.indexes.get(&job.discovery_root_key).ok_or_else(|| {
                    Error::config(stage, "procedural feedback store contains an orphan job")
                })?;
                if !job.status.is_terminal()
                    || source.identity.memory_space_id != index.memory_space_id
                    || source.identity.mounted_subject_id != index.mounted_subject_id
                    || source.identity.channel_id != index.channel_id
                    || source.identity.chat_id != index.chat_id
                    || !outside_recent_procedural_terminal_window(job, index)
                {
                    return Err(Error::config(
                        stage,
                        "procedural feedback store contains an orphan job",
                    ));
                }
            }
            ProceduralLearningWorkV1::Reconcile { source } => {
                let root = image
                    .subject_roots
                    .get(&job.discovery_root_key)
                    .ok_or_else(|| {
                        Error::config(stage, "procedural feedback store contains an orphan job")
                    })?;
                if !job.status.is_terminal()
                    || source.scope != root.scope
                    || !root.is_rotated_reconciliation_epoch(source.target_epoch)
                    || !rotated_reconcile_epochs
                        .insert((root.physical_key.clone(), source.target_epoch))
                {
                    return Err(Error::config(
                        stage,
                        "procedural feedback store contains an orphan job",
                    ));
                }
            }
        }
    }

    for job in image.jobs.values() {
        verify_reconciliation_checkpoint_in_snapshot(snap, job)?;
        let ledger = image.ledgers.get(&job.job_id);
        if matches!(job.work, ProceduralLearningWorkV1::Reconcile { .. }) {
            if ledger.is_some() {
                return Err(Error::config(
                    stage,
                    "reconciliation cannot fabricate a feedback application ledger",
                ));
            }
            if job.status == ProceduralFeedbackJobStatusV1::Succeeded {
                let key = job
                    .receipt
                    .as_ref()
                    .ok_or_else(|| Error::config(stage, "completion receipt is missing"))?
                    .mutation_receipt_key();
                let receipt = read_verified_receipt(
                    snap,
                    key,
                    stage,
                    "reconciliation mutation receipt is missing",
                )?;
                validate_reconciliation_completion_single_receipt(job, &receipt)?;
            }
            continue;
        }
        match (job.status, ledger) {
            (ProceduralFeedbackJobStatusV1::Succeeded, Some(ledger))
                if ledger.identity == job.feedback_source()?.identity
                    && ledger.learning_evidence_digest
                        == job.feedback_source()?.learning_evidence_digest => {}
            (ProceduralFeedbackJobStatusV1::Succeeded, _) => {
                return Err(Error::config(
                    stage,
                    "succeeded procedural job is missing its exact application ledger",
                ));
            }
            (_, None) => {}
            (_, Some(_)) => {
                return Err(Error::config(
                    stage,
                    "non-succeeded procedural job cannot own an application ledger",
                ));
            }
        }
    }

    let expected_ledgers = image
        .jobs
        .values()
        .filter(|job| {
            job.status == ProceduralFeedbackJobStatusV1::Succeeded
                && matches!(job.work, ProceduralLearningWorkV1::Feedback { .. })
        })
        .count();
    if image.ledgers.len() != expected_ledgers {
        return Err(Error::config(
            stage,
            "procedural feedback store contains an orphan application ledger",
        ));
    }

    for ledger in image.ledgers.values() {
        verify_ledger_entry(snap, image, ledger, stage)?;
    }
    Ok(())
}

fn verify_ledger_entry(
    snap: &dyn StorageSnapshot,
    image: &LearningGraphImage,
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    stage: &'static str,
) -> Result<()> {
    let job = image
        .jobs
        .get(&ledger.job_id)
        .ok_or_else(|| Error::config(stage, "application ledger references a missing job"))?;
    let procedural_receipt = job
        .receipt
        .as_ref()
        .ok_or_else(|| Error::config(stage, "succeeded job receipt is missing"))?
        .feedback()?;
    let unique_owners: BTreeSet<_> = ledger
        .applied_owner_bindings
        .iter()
        .map(|binding| binding.owner_revision_ref().owner_ref)
        .collect();
    if usize::try_from(procedural_receipt.changed_count).ok()
        != Some(ledger.applied_owner_bindings.len())
        || unique_owners.len() != ledger.applied_owner_bindings.len()
    {
        return Err(Error::config(
            stage,
            "procedural changed owner count differs from exact application ledger",
        ));
    }
    let mutation_receipt = read_verified_receipt(
        snap,
        &procedural_receipt.mutation_receipt_key,
        stage,
        "procedural feedback completion lacks one exact mutation receipt",
    )?;
    validate_feedback_application_completion_single_receipt(job, ledger, &mutation_receipt)?;
    if let Some(reconcile_job_id) = &ledger.validity_reconciliation_job_id {
        let expected_scope = ProceduralSubjectScopeV1 {
            memory_space_id: ledger.identity.memory_space_id.clone(),
            mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
        };
        let reconcile_job = image.jobs.get(reconcile_job_id).ok_or_else(|| {
            Error::config(
                stage,
                "procedural feedback ledger references a missing reconciliation job",
            )
        })?;
        let ProceduralLearningWorkV1::Reconcile { source } = &reconcile_job.work else {
            return Err(Error::config(
                stage,
                "procedural feedback ledger reconciliation job has incompatible work",
            ));
        };
        if reconcile_job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || source.scope != expected_scope
            || source.target_epoch != ledger.validity_epoch
            || reconcile_job.discovery_root_key != expected_scope.root_key()?
        {
            return Err(Error::config(
                stage,
                "procedural feedback ledger reconciliation proof diverged",
            ));
        }
    }
    for applied_binding in &ledger.applied_owner_bindings {
        let ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision: applied,
            content_digest,
        } = applied_binding
        else {
            continue;
        };
        let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
        };
        let head_key = agent_tool_experience_head_key(
            &ledger.identity.memory_space_id,
            &owning_scope,
            &applied.owner_ref,
        )?;
        let head = image.experience_heads.get(&head_key).ok_or_else(|| {
            Error::config(
                stage,
                "procedural feedback ledger references a missing experience head",
            )
        })?;
        let retained = head
            .retained_revisions
            .iter()
            .find(|retained| retained.owner_revision == applied.owner_revision)
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "procedural feedback ledger revision is not retained by its owner head",
                )
            })?;
        if &retained.content_digest != content_digest {
            return Err(Error::config(
                stage,
                "applied experience digest differs from retained revision",
            ));
        }
        if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
            if image.experience_materials.values().any(|material| {
                material.memory_space_id == head.memory_space_id
                    && material.owning_scope == head.owning_scope
                    && material.owner_ref == head.owner_ref
            }) {
                return Err(Error::config(
                    stage,
                    "tombstoned ledger owner retains raw material",
                ));
            }
            continue;
        }
        let material = image
            .experience_materials
            .get(&retained.material_key)
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "procedural feedback ledger references a missing experience material",
                )
            })?;
        if material.physical_key != retained.material_key
            || material.content_digest != retained.content_digest
        {
            return Err(Error::config(
                stage,
                "procedural feedback ledger material differs from retained owner authority",
            ));
        }
        validate_method_application_state(material, ledger, job, |ns, key| {
            snap.get_json(ns, key)?.ok_or_else(|| {
                Error::config(
                    stage,
                    format!("method application dependency missing: {ns}/{key}"),
                )
            })
        })?;
    }
    Ok(())
}
