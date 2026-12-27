//! Verification of method facts and task witnesses at procedural reconciliation checkpoints
//! over single `MemoryMutationReceipt` proofs and `MemoryStorage`.

use std::collections::BTreeMap;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    procedural_turn_header_state_digest, reduce_agent_tool_method_task_contributions,
    ConversationKey, MemoryMutationReceipt, MethodTaskContributionRefV1, MethodTaskContributionV1,
    MethodTaskOutcomeV1, ProceduralAppliedOwnerBindingV1, ProceduralFeedbackApplicationLedgerV3,
    ProceduralFeedbackJobV2, ProceduralProducerErrorV1, ProceduralProducerSourceAuthorityV1,
    ProceduralProducerToolV1, ProceduralReconciliationCheckpointV1 as Checkpoint,
    ProceduralReconciliationDependencyPinV1 as Pin,
    ProceduralReconciliationReadDispositionV1 as Disposition, ProceduralSourceDependentsRootV1,
    ProceduralSourcePostImageV1, ProceduralSubjectScopeV1, TranscriptTurnHeader,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_material_key,
    AgentToolExperienceBodyV1 as Body, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRetainedRevisionDigestV3, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceStatus as Status,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::procedural_receipts::validate_feedback_application_completion_single_receipt;
use crate::runtime::recall_store::procedural_semantic::read_verified_procedural_producer_in_snapshot;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{Mutation, Precondition};

use super::control_cascades::BoundedSnapshotReader;
use super::feedback_common::TranscriptLearningSource;
use super::method_state::validate_method_ledger_witnesses;
use super::{
    build_json_overlay, decode, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_PRODUCER_BINDING_NAMESPACE, PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
    PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
};

const STAGE: &str = "method_reconciliation_proof";

fn invalid(message: &str) -> Error {
    Error::conflict(STAGE, message)
}

pub(crate) fn validate_method_reconciliation_checkpoint(
    scope: &ProceduralSubjectScopeV1,
    checkpoint: &Checkpoint,
    mut read: impl FnMut(&str, &str) -> Result<Value>,
) -> Result<()> {
    for proof in &checkpoint.verified_owners {
        let ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision,
            content_digest,
        } = &proof.binding
        else {
            continue;
        };
        if proof.disposition != Disposition::Visible && proof.withdrawn_task_refs.is_empty() {
            continue;
        }
        let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: scope.mounted_subject_id.clone(),
        };
        let key = agent_tool_experience_material_key(
            &scope.memory_space_id,
            &owning_scope,
            &owner_revision.owner_ref,
            owner_revision.owner_revision,
        )?;
        let material: AgentToolExperienceRevisionMaterialV4 = decode(
            &read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?,
            STAGE,
        )?;
        if !material.validate_contract().accepted
            || material.physical_key != key
            || material.memory_space_id != scope.memory_space_id
            || material.owning_scope != owning_scope
            || material.owner_revision_ref() != *owner_revision
            || material.content_digest != *content_digest
        {
            return Err(invalid("checkpoint does not own its exact method material"));
        }
        if !matches!(material.body, Body::Method { .. }) {
            if !proof.withdrawn_task_refs.is_empty() {
                return Err(invalid("task withdrawals require an exact method material"));
            }
            continue;
        }
        if !proof.withdrawn_task_refs.is_empty() {
            let actual = withdrawn_task_refs(scope, &material, checkpoint, &mut read)?;
            if proof
                .withdrawn_task_refs
                .iter()
                .any(|reference| !actual.contains(reference))
            {
                return Err(invalid(
                    "checkpoint erases a task whose factual source remains valid",
                ));
            }
        }
        if proof.disposition != Disposition::Visible {
            continue;
        }
        if matches!(material.status, Status::Stale | Status::Rejected) {
            continue;
        }
        if material.status == Status::Active
            && material.body.method_usage_contributions().is_empty()
        {
            return Err(invalid("Active requires real task application witnesses"));
        }
        let head_key = agent_tool_experience_head_key(
            &scope.memory_space_id,
            &owning_scope,
            &material.owner_ref,
        )?;
        let head: AgentToolExperienceOwnerHeadV3 = decode(
            &read(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &head_key)?,
            STAGE,
        )?;
        if !head.validate_contract().accepted
            || head.owner_ref != material.owner_ref
            || head.memory_space_id != scope.memory_space_id
            || head.owning_scope != owning_scope
            || head.state != AgentToolExperienceHeadStateV3::Active
        {
            return Err(invalid("visible method lacks an active exact owner head"));
        }
        let mut refs = BTreeMap::new();
        let digest = material
            .body
            .method_content_digest()?
            .ok_or_else(|| invalid("method identity missing"))?;
        let mut previous_status = None;
        for retained in &head.retained_revisions {
            if retained.owner_revision > material.owner_revision {
                continue;
            }
            let historic: AgentToolExperienceRevisionMaterialV4 =
                if retained.material_key == material.physical_key {
                    material.clone()
                } else {
                    decode(
                        &read(
                            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                            &retained.material_key,
                        )?,
                        STAGE,
                    )?
                };
            if AgentToolExperienceRetainedRevisionDigestV3::from_material(&historic)? != *retained
                || historic.owner_ref != material.owner_ref
                || historic.memory_space_id != material.memory_space_id
                || historic.owning_scope != material.owning_scope
            {
                return Err(invalid("method history differs from retained commitment"));
            }
            if retained.owner_revision.checked_add(1) == Some(material.owner_revision) {
                previous_status = Some(historic.status);
            }
            if (head.current_revision == material.owner_revision
                || historic.owner_revision == material.owner_revision)
                && historic.body.method_content_digest()?.as_deref() == Some(digest.as_str())
            {
                for reference in historic.body.method_usage_contributions() {
                    if refs
                        .insert(reference.contribution_id.clone(), reference.clone())
                        .is_some_and(|old| old != *reference)
                    {
                        return Err(invalid("retained task identity conflicts"));
                    }
                }
            }
        }
        let mut retained_refs = Vec::new();
        let mut tasks = Vec::new();
        let mut executions = BTreeMap::new();
        for reference in refs.values() {
            let (ledger, job, task) = read_task_witness(scope, &material, reference, &mut read)?;
            if !task_is_retained(&task, &ledger, &job, &checkpoint.dependencies, &mut read)? {
                continue;
            }
            retained_refs.push(reference.clone());
            tasks.push(task.clone());
            for execution_ref in &task.execution_refs {
                let execution = ledger
                    .execution_contributions
                    .iter()
                    .find(|fact| fact.contribution_id == execution_ref.contribution_id)
                    .ok_or_else(|| invalid("execution witness missing"))?;
                if execution
                    .reference()
                    .map_err(|_| invalid("execution witness invalid"))?
                    != *execution_ref
                {
                    return Err(invalid("execution witness differs"));
                }
                executions.insert(execution.contribution_id.clone(), execution.clone());
            }
        }
        let mut expected_body = material.body.clone();
        if let Body::Method {
            usage_contributions,
            ..
        } = &mut expected_body
        {
            *usage_contributions = retained_refs;
        }
        let expected_status = if let Some(first) = tasks.first() {
            let tool = ProceduralProducerToolV1 {
                registry_ref: first.adoption.method.registry_ref.clone(),
                tool_id: material.tool_id.clone(),
                schema_fingerprint: material.schema_fingerprint.clone(),
            };
            let executions = executions.into_values().collect::<Vec<_>>();
            let (body, status) = reduce_agent_tool_method_task_contributions(
                scope,
                &tool,
                &expected_body,
                &tasks,
                &executions,
                previous_status,
                expected_body
                    .contribution_count()
                    .max(tasks.len())
                    .max(executions.len()),
            )
            .map_err(|_| invalid("actual task reduction failed"))?;
            expected_body = body;
            status
        } else {
            match previous_status {
                Some(status @ (Status::Stale | Status::Rejected)) => status,
                _ => Status::Candidate,
            }
        };
        if expected_body != material.body || expected_status != material.status {
            return Err(invalid(
                "checkpoint discarded valid evidence or overstated method status",
            ));
        }
    }
    Ok(())
}

fn read_task_witness(
    scope: &ProceduralSubjectScopeV1,
    material: &AgentToolExperienceRevisionMaterialV4,
    reference: &MethodTaskContributionRefV1,
    read: &mut impl FnMut(&str, &str) -> Result<Value>,
) -> Result<(
    ProceduralFeedbackApplicationLedgerV3,
    ProceduralFeedbackJobV2,
    MethodTaskContributionV1,
)> {
    let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(
        &read(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &reference.source_job_id,
        )?,
        STAGE,
    )?;
    let job: ProceduralFeedbackJobV2 = decode(
        &read(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &reference.source_job_id)?,
        STAGE,
    )?;
    let receipt_key = job
        .receipt
        .as_ref()
        .ok_or_else(|| invalid("task source receipt missing"))?
        .mutation_receipt_key();
    let receipt: MemoryMutationReceipt = decode(
        &read(MEMORY_MUTATION_RECEIPT_NAMESPACE, receipt_key)?,
        STAGE,
    )?;
    validate_feedback_application_completion_single_receipt(&job, &ledger, &receipt)?;
    if ledger.identity.memory_space_id != scope.memory_space_id
        || ledger.identity.mounted_subject_id != scope.mounted_subject_id
    {
        return Err(invalid("task source crosses subject scope"));
    }
    let task = ledger
        .method_task_contributions
        .iter()
        .find(|task| task.contribution_id == reference.contribution_id)
        .ok_or_else(|| invalid("retained task witness missing"))?
        .clone();
    if task.reference()? != *reference
        || task.adoption.method.owner_revision.owner_ref != material.owner_ref
        || Some(task.method_content_digest.as_str())
            != material.body.method_content_digest()?.as_deref()
    {
        return Err(invalid("task witness differs from method"));
    }
    validate_method_ledger_witnesses(material, &ledger, &job, read)?;
    Ok((ledger, job, task))
}

fn withdrawn_task_refs(
    scope: &ProceduralSubjectScopeV1,
    material: &AgentToolExperienceRevisionMaterialV4,
    checkpoint: &Checkpoint,
    read: &mut impl FnMut(&str, &str) -> Result<Value>,
) -> Result<Vec<MethodTaskContributionRefV1>> {
    if material.memory_space_id != scope.memory_space_id
        || material.owning_scope.mounted_subject_id() != scope.mounted_subject_id
        || !material.validate_contract().accepted
    {
        return Err(invalid(
            "withdrawal material crosses scope or is noncanonical",
        ));
    }
    let retained = retained_task_refs(
        scope,
        material,
        material.body.method_usage_contributions(),
        &checkpoint.dependencies,
        read,
    )?;
    Ok(material
        .body
        .method_usage_contributions()
        .iter()
        .filter(|reference| !retained.contains(reference))
        .cloned()
        .collect())
}

#[allow(dead_code)]
pub(crate) fn reconciliation_withdrawn_task_refs_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &ProceduralSubjectScopeV1,
    material: &AgentToolExperienceRevisionMaterialV4,
    checkpoint: &Checkpoint,
    existing: &[Precondition],
    capacity: StoreCapacityBudget,
) -> Result<(Vec<MethodTaskContributionRefV1>, Vec<Precondition>)> {
    let mut reader = BoundedSnapshotReader::new(snap, existing, capacity, || {
        invalid("withdrawal dependency read failed")
    });
    let original = reader.before(
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        &material.physical_key,
    )?;
    if original
        != Some(
            bm_core::compact_runtime::json::to_value(material)
                .map_err(|_| invalid("withdrawal material encoding failed"))?,
        )
    {
        return Err(invalid(
            "withdrawal material differs from the exact read set",
        ));
    }
    let references = withdrawn_task_refs(scope, material, checkpoint, &mut |namespace, key| {
        reader
            .before(namespace, key)?
            .ok_or_else(|| invalid(&format!("withdrawal dependency missing: {namespace}/{key}")))
    })?;
    Ok((references, reader.observed_preconditions()))
}

fn retained_task_refs(
    scope: &ProceduralSubjectScopeV1,
    material: &AgentToolExperienceRevisionMaterialV4,
    references: &[MethodTaskContributionRefV1],
    dependencies: &[Pin],
    read: &mut impl FnMut(&str, &str) -> Result<Value>,
) -> Result<Vec<MethodTaskContributionRefV1>> {
    let mut retained = Vec::new();
    for reference in references {
        let (ledger, job, task) = read_task_witness(scope, material, reference, read)?;
        if task_is_retained(&task, &ledger, &job, dependencies, read)? {
            retained.push(reference.clone());
        }
    }
    Ok(retained)
}

#[allow(dead_code)]
pub(crate) fn reconciliation_retained_task_refs_in_snapshot(
    snap: &dyn StorageSnapshot,
    material: &AgentToolExperienceRevisionMaterialV4,
    applied_body: &Body,
    dependencies: &[Pin],
    existing: &[Precondition],
    capacity: StoreCapacityBudget,
) -> Result<(Vec<MethodTaskContributionRefV1>, Vec<Precondition>)> {
    if applied_body.method_usage_contributions().is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    if !material.validate_contract().accepted
        || material.body.method_content_digest()? != applied_body.method_content_digest()?
    {
        return Err(invalid("retained task basis differs from its method"));
    }
    let scope = ProceduralSubjectScopeV1 {
        memory_space_id: material.memory_space_id.clone(),
        mounted_subject_id: material.owning_scope.mounted_subject_id().into(),
    };
    let mut reader = BoundedSnapshotReader::new(snap, existing, capacity, || {
        invalid("retained task dependency read failed")
    });
    let mut read = |namespace: &str, key: &str| {
        reader.before(namespace, key)?.ok_or_else(|| {
            invalid(&format!(
                "retained task dependency missing: {namespace}/{key}"
            ))
        })
    };
    let actual: AgentToolExperienceRevisionMaterialV4 = decode(
        &read(
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            &material.physical_key,
        )?,
        STAGE,
    )?;
    if actual != *material {
        return Err(invalid("retained task material differs from exact source"));
    }
    let head: AgentToolExperienceOwnerHeadV3 = decode(
        &read(
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            &agent_tool_experience_head_key(
                &scope.memory_space_id,
                &material.owning_scope,
                &material.owner_ref,
            )?,
        )?,
        STAGE,
    )?;
    if !head.validate_contract().accepted
        || head.memory_space_id != material.memory_space_id
        || head.owning_scope != material.owning_scope
        || head.owner_ref != material.owner_ref
    {
        return Err(invalid("retained task head differs from exact source"));
    }
    let mut known = BTreeMap::new();
    for retained in &head.retained_revisions {
        if retained.owner_revision > material.owner_revision {
            continue;
        }
        let historical: AgentToolExperienceRevisionMaterialV4 = decode(
            &read(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                &retained.material_key,
            )?,
            STAGE,
        )?;
        if AgentToolExperienceRetainedRevisionDigestV3::from_material(&historical)? != *retained
            || historical.owner_ref != material.owner_ref
            || historical.memory_space_id != material.memory_space_id
            || historical.owning_scope != material.owning_scope
        {
            return Err(invalid(
                "retained task history differs from immutable commitment",
            ));
        }
        if historical.body.method_content_digest()? != material.body.method_content_digest()? {
            continue;
        }
        for reference in historical.body.method_usage_contributions() {
            if known
                .insert(reference.contribution_id.clone(), reference.clone())
                .is_some_and(|old| old != *reference)
            {
                return Err(invalid("historical task identity conflicts"));
            }
        }
    }
    if applied_body
        .method_usage_contributions()
        .iter()
        .any(|reference| known.get(&reference.contribution_id) != Some(reference))
    {
        return Err(invalid(
            "task basis invents an unapplied historical contribution",
        ));
    }
    let retained = retained_task_refs(
        &scope,
        material,
        applied_body.method_usage_contributions(),
        dependencies,
        &mut read,
    )?;
    Ok((retained, reader.observed_preconditions()))
}

fn task_is_retained(
    task: &MethodTaskContributionV1,
    ledger: &ProceduralFeedbackApplicationLedgerV3,
    job: &ProceduralFeedbackJobV2,
    dependencies: &[Pin],
    read: &mut impl FnMut(&str, &str) -> Result<Value>,
) -> Result<bool> {
    let fence = TranscriptLearningSource::procedural(job)?;
    let value = read(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &fence.storage_key())?;
    let turn: TranscriptTurnHeader = decode(&value, STAGE)?;
    let transcript_pin = dependencies
        .iter()
        .find(|pin| matches!(pin, Pin::Transcript { identity, .. } if identity == &ledger.identity))
        .ok_or_else(|| invalid("task source has no exact transcript pin"))?;
    if !matches!(
        transcript_pin,
        Pin::Transcript {
            sequence,
            content_digest,
            lifecycle,
            ..
        } if *sequence == turn.turn_seq
            && *lifecycle == turn.lifecycle_state
            && *content_digest == procedural_turn_header_state_digest(&turn)?
    ) {
        return Err(invalid("task transcript pin changed"));
    }
    if !turn.permits_post_turn_learning() {
        return Ok(false);
    }
    fence.validate_record(&value)?;
    let evidence = turn
        .learning_evidence
        .as_deref()
        .ok_or_else(|| invalid("task source evidence missing"))?;
    let producer = read_verified_procedural_producer_in_snapshot(&task.producer, &mut *read)?;
    let producer_pin = dependencies
        .iter()
        .find(|pin| {
            matches!(pin, Pin::Producer { original_revision, .. } if original_revision == &task.producer)
        })
        .ok_or_else(|| invalid("task source has no exact producer pin"))?;
    let permitted = match producer_pin {
        Pin::Producer {
            current_revision,
            permitted,
            ..
        } if *current_revision == producer.head.current => *permitted,
        _ => return Err(invalid("task producer pin changed")),
    };
    match producer
        .historical
        .authorize_task_with_current(&producer.current, evidence, task, job)
    {
        Ok(()) => {}
        Err(
            ProceduralProducerErrorV1::ClaimForbidden
            | ProceduralProducerErrorV1::ToolForbidden
            | ProceduralProducerErrorV1::SourceClassificationForbidden
            | ProceduralProducerErrorV1::Revoked,
        ) => return Ok(false),
        Err(_) => {
            return Err(invalid(
                "task authority proof is invalid, not a lawful withdrawal",
            ));
        }
    }
    if let ProceduralProducerSourceAuthorityV1::GovernedSource { source_revision } =
        &producer.historical.spec.source_authority
    {
        let root: ProceduralSourceDependentsRootV1 = decode(
            &read(
                PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
                &ProceduralSourceDependentsRootV1::key(
                    &ledger.identity.memory_space_id,
                    &source_revision.owner_ref,
                )?,
            )?,
            STAGE,
        )?;
        root.validate()?;
        if !dependencies.iter().any(|pin| {
            matches!(
                pin,
                Pin::Source {
                    owner_ref,
                    post_image,
                    owner_state_digest,
                } if *owner_ref == root.owner_ref
                    && *post_image == root.current
                    && *owner_state_digest == root.content_digest
            )
        }) {
            return Err(invalid("governed task source has no exact current pin"));
        }
        if !matches!(root.current, ProceduralSourcePostImageV1::Present { .. }) {
            return Ok(false);
        }
    }
    Ok(permitted
        || matches!(
            task.evaluation.outcome,
            MethodTaskOutcomeV1::Failed | MethodTaskOutcomeV1::Partial
        ))
}

pub(crate) fn reconciliation_method_preconditions_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &ProceduralSubjectScopeV1,
    checkpoint: &Checkpoint,
    mutations: &[Mutation],
    existing: &[Precondition],
    capacity: StoreCapacityBudget,
) -> Result<Vec<Precondition>> {
    let overlay = build_json_overlay(mutations);
    let mut reader = BoundedSnapshotReader::new(snap, existing, capacity, || {
        invalid("checkpoint dependency read failed")
    });
    validate_method_reconciliation_checkpoint(scope, checkpoint, |namespace, key| {
        if let Some(entry) = overlay.get(&(namespace.to_owned(), key.to_owned())) {
            return entry.clone().ok_or_else(|| {
                invalid(&format!("checkpoint dependency deleted: {namespace}/{key}"))
            });
        }
        reader
            .before(namespace, key)?
            .ok_or_else(|| invalid(&format!("checkpoint dependency missing: {namespace}/{key}")))
    })?;
    Ok(reader.observed_preconditions())
}

#[allow(dead_code)]
pub(crate) fn reconciliation_checkpoint_dependency_addresses(
    job: &ProceduralFeedbackJobV2,
) -> Result<Vec<(String, String)>> {
    let Some(checkpoint) = &job.checkpoint else {
        return Ok(Vec::new());
    };
    let scope = job.work.subject_scope();
    let owning = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: scope.mounted_subject_id.clone(),
    };
    let mut addresses = Vec::new();
    for proof in &checkpoint.verified_owners {
        if let ProceduralAppliedOwnerBindingV1::AgentToolExperience { owner_revision, .. } =
            &proof.binding
        {
            addresses.push((
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                agent_tool_experience_head_key(
                    &scope.memory_space_id,
                    &owning,
                    &owner_revision.owner_ref,
                )?,
            ));
            if proof.disposition == Disposition::Visible || !proof.withdrawn_task_refs.is_empty() {
                addresses.push((
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                    agent_tool_experience_material_key(
                        &scope.memory_space_id,
                        &owning,
                        &owner_revision.owner_ref,
                        owner_revision.owner_revision,
                    )?,
                ));
            }
        }
    }
    for pin in &checkpoint.dependencies {
        match pin {
            Pin::Producer {
                original_revision, ..
            } => {
                addresses.push((
                    PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                    original_revision.binding_key.clone(),
                ));
                addresses.push((
                    PROCEDURAL_PRODUCER_BINDING_NAMESPACE.into(),
                    original_revision.material_key(),
                ));
            }
            Pin::Source { owner_ref, .. } => addresses.push((
                PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.into(),
                ProceduralSourceDependentsRootV1::key(&scope.memory_space_id, owner_ref)?,
            )),
            Pin::Transcript { identity, .. } => {
                let key = ConversationKey::new(
                    &identity.memory_space_id,
                    &identity.channel_id,
                    &identity.conversation_id,
                )?;
                addresses.push((
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    TranscriptTurnHeader::storage_key_for(
                        &key,
                        &identity.mounted_subject_id,
                        &identity.turn_id,
                    ),
                ));
            }
            Pin::SemanticTranscript { identity, .. } => {
                let key = ConversationKey::new(
                    &identity.memory_space_id,
                    &identity.channel_id,
                    &identity.conversation_id,
                )?;
                addresses.push((
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    TranscriptTurnHeader::storage_key_for(
                        &key,
                        &identity.mounted_subject_id,
                        &identity.turn_id,
                    ),
                ));
            }
        }
    }
    addresses.compact_sort();
    addresses.dedup();
    Ok(addresses)
}
