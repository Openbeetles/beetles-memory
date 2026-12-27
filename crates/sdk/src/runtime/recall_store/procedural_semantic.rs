//! Standalone semantic method-source & procedural producer proof verifier over a snapshot reader.
//!
//! Zero legacy store imports. Single `MemoryMutationReceipt` proof (retired audit table removed).

use bm_core::memory::{
    ConversationKey, GovernanceMethodExtractionSourceV1, MemoryMutationEffect,
    MemoryMutationReceipt, PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
    PostTurnGovernanceMethodApplicationV1, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackScopeIndexV2, ProceduralProducerBindingV1, ProceduralProducerHeadV1,
    ProceduralProducerRevisionRefV1, ProceduralProducerScopeV1, ProceduralSubjectInitializationV1,
    ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1, TranscriptTurnHeader,
    MAX_PROCEDURAL_SUBJECT_SCOPES, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_material_key,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRevisionMaterialV4,
};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;

use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;

use super::procedural_sources::{
    verify_governed_method_material_sources, verify_governed_producer_sources,
};
use super::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
    PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

const SEMANTIC_STAGE: &str = "semantic_method_source_repair_required";

pub(super) fn semantic_invalid() -> Error {
    Error::config(
        SEMANTIC_STAGE,
        "semantic method source has no exact durable closure",
    )
}

fn decode_json<T: DeserializeOwned>(value: serde_json::Value, stage: &'static str) -> Result<T> {
    bm_core::compact_runtime::json::from_value(value)
        .map_err(|e| Error::config(stage, e.to_string()))
}

pub(crate) struct VerifiedProceduralProducer {
    pub(crate) head: ProceduralProducerHeadV1,
    pub(crate) historical: ProceduralProducerBindingV1,
    pub(crate) current: ProceduralProducerBindingV1,
}

pub(crate) fn validate_producer_operation_proof(
    binding: &ProceduralProducerBindingV1,
    receipt: &MemoryMutationReceipt,
) -> Result<()> {
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    if receipt.identity != binding.operation_identity
        || receipt.intent_digest != binding.control_intent_digest()?
        || receipt.effect != MemoryMutationEffect::Changed
        || receipt.committed_at_unix_secs != binding.updated_at
    {
        return Err(Error::config(
            "procedural_producer_operation",
            "producer revision and authoritative operation proof diverged",
        ));
    }
    Ok(())
}

pub(crate) fn read_verified_procedural_producer_in_snapshot(
    reference: &ProceduralProducerRevisionRefV1,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<VerifiedProceduralProducer> {
    let stage = "procedural_producer_read";
    if !reference.validate_contract() {
        return Err(Error::invalid_input(stage, "invalid producer reference"));
    }
    let head: ProceduralProducerHeadV1 = decode_json(
        read(PROCEDURAL_PRODUCER_HEAD_NAMESPACE, &reference.binding_key)?,
        stage,
    )?;
    if !head.validate_contract() || !head.retained_revisions.contains(reference) {
        return Err(Error::config(
            stage,
            "producer reference is not retained by its current head",
        ));
    }
    let materials = head
        .retained_revisions
        .iter()
        .map(|revision| {
            decode_json::<ProceduralProducerBindingV1>(
                read(
                    PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
                    &revision.material_key(),
                )?,
                stage,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    if !head.validates_materials(&materials) {
        return Err(Error::config(stage, "producer history does not close"));
    }
    let root: ProceduralFeedbackScopeIndexV2 = decode_json(
        read(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &head.scope.scope_index_key()?,
        )?,
        stage,
    )?;
    if root.validate().is_err() || !root.producer_heads.contains(&head.current) {
        return Err(Error::config(
            stage,
            "producer scope root does not bind its current head",
        ));
    }
    let subject_key = ProceduralSubjectScopeV1 {
        memory_space_id: head.scope.memory_space_id.clone(),
        mounted_subject_id: head.scope.mounted_subject_id.clone(),
    }
    .root_key()?;
    let subject_root: ProceduralSubjectValidityRootV1 = decode_json(
        read(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &subject_key)?,
        stage,
    )?;
    subject_root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    if subject_root.physical_key != subject_key
        || !subject_root.producer_scopes.contains(&head.scope)
    {
        return Err(Error::config(
            stage,
            "producer subject root does not bind its exact scope",
        ));
    }
    let initialization: ProceduralSubjectInitializationV1 = decode_json(
        read(
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            &ProceduralSubjectInitializationV1::key(&subject_root.scope)?,
        )?,
        stage,
    )?;
    if initialization.scope != subject_root.scope {
        return Err(Error::config(stage, "subject initialization scope differs"));
    }
    let first: ProceduralProducerBindingV1 = decode_json(
        read(
            PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
            &initialization.first_producer.material_key(),
        )?,
        stage,
    )?;
    initialization.validate_producer(&first)?;
    if !subject_root.producer_scopes.contains(&first.spec.scope) {
        return Err(Error::config(
            stage,
            "subject root lost its initialization scope",
        ));
    }
    let first_receipt_key = first.operation_identity.storage_key();
    let first_receipt: MemoryMutationReceipt = decode_json(
        read(MEMORY_MUTATION_RECEIPT_NAMESPACE, &first_receipt_key)?,
        stage,
    )?;
    validate_producer_operation_proof(&first, &first_receipt)?;
    for binding in &materials {
        let key = binding.operation_identity.storage_key();
        let receipt: MemoryMutationReceipt =
            decode_json(read(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?, stage)?;
        validate_producer_operation_proof(binding, &receipt)?;
    }
    let historical = materials
        .iter()
        .find(|binding| binding.revision == reference.revision)
        .cloned()
        .ok_or_else(|| Error::config(stage, "producer historical material is missing"))?;
    let current = materials
        .last()
        .cloned()
        .ok_or_else(|| Error::config(stage, "producer current material is missing"))?;
    Ok(VerifiedProceduralProducer {
        head,
        historical,
        current,
    })
}

fn application_binding(
    job: &PostTurnGovernanceJob,
    read: &mut impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<PostTurnGovernanceBindingSnapshotV1> {
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = &job.execution_binding
    else {
        return Err(semantic_invalid());
    };
    let binding: PostTurnGovernanceBindingSnapshotV1 =
        bm_core::compact_runtime::json::from_value(read(
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            &format!("{binding_id}:{binding_revision}"),
        )?)
        .map_err(|_| semantic_invalid())?;
    binding.validate().map_err(|_| semantic_invalid())?;
    if binding.binding_id != *binding_id || binding.binding_revision != *binding_revision {
        return Err(semantic_invalid());
    }
    Ok(binding)
}

pub(crate) fn verify_semantic_method_application_in_snapshot(
    job: &PostTurnGovernanceJob,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<Vec<ProceduralAppliedOwnerBindingV1>> {
    job.validate().map_err(|_| semantic_invalid())?;
    if job.status != PostTurnGovernanceJobStatusV2::Succeeded {
        return Err(semantic_invalid());
    }
    let receipt = job.receipt.as_ref().ok_or_else(semantic_invalid)?;
    let PostTurnGovernanceMethodApplicationV1::Applied {
        owner_bindings,
        source_commitment_digest,
        ..
    } = &receipt.method_application
    else {
        return Err(semantic_invalid());
    };
    let binding = application_binding(job, &mut read)?;
    if job
        .method_source_commitment_digest(&binding)
        .map_err(|_| semantic_invalid())?
        != *source_commitment_digest
    {
        return Err(semantic_invalid());
    }
    let scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: job.identity.mounted_subject_id.clone(),
    };
    for owner_binding in owner_bindings {
        let ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision,
            content_digest,
        } = owner_binding
        else {
            return Err(semantic_invalid());
        };
        let key = agent_tool_experience_material_key(
            &job.identity.memory_space_id,
            &scope,
            &owner_revision.owner_ref,
            owner_revision.owner_revision,
        )?;
        let head_key = agent_tool_experience_head_key(
            &job.identity.memory_space_id,
            &scope,
            &owner_revision.owner_ref,
        )?;
        let head: AgentToolExperienceOwnerHeadV3 = bm_core::compact_runtime::json::from_value(
            read(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &head_key)?,
        )
        .map_err(|_| semantic_invalid())?;
        if !head.validate_contract().accepted
            || head.physical_key != head_key
            || head.memory_space_id != job.identity.memory_space_id
            || head.owning_scope != scope
            || head.owner_ref != owner_revision.owner_ref
            || !head.retained_revisions.iter().any(|retained| {
                retained.material_key == key
                    && retained.owner_ref == owner_revision.owner_ref
                    && retained.owner_revision == owner_revision.owner_revision
                    && retained.content_digest == *content_digest
            })
        {
            return Err(semantic_invalid());
        }
        let raw = read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?;
        if raw.is_null() {
            if head.state != AgentToolExperienceHeadStateV3::Tombstoned {
                return Err(semantic_invalid());
            }
            continue;
        }
        let material: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value(raw).map_err(|_| semantic_invalid())?;
        if !material.validate_contract().accepted
            || material.physical_key != key
            || material.owner_revision_ref() != *owner_revision
            || material.content_digest != *content_digest
            || material.memory_space_id != job.identity.memory_space_id
            || material.owning_scope != scope
            || head.state == AgentToolExperienceHeadStateV3::Tombstoned
        {
            return Err(semantic_invalid());
        }
        let sources = material
            .body
            .method_sources()
            .iter()
            .filter_map(|source| source.governance_extraction())
            .filter(|source| source.source_job_id == job.job_id)
            .collect::<Vec<_>>();
        if sources.is_empty() {
            return Err(semantic_invalid());
        }
        for source in sources {
            if !source.validate_contract()
                || source.identity != job.identity
                || source.source_transcript_sequence != job.transcript_sequence
                || source.source_transcript_digest != job.transcript_digest
                || source.runtime_binding_digest != job.runtime_binding_digest
                || source.governance_contract_version != job.governance_contract_version
                || source.execution_binding != job.execution_binding
                || source.execution_binding_digest != binding.canonical_digest
                || source.tool.registry_ref.registry_id != material.registry_id
                || source.tool.registry_ref.scope != material.registry_scope
                || source.tool.tool_id != material.tool_id
                || source.tool.schema_fingerprint != material.schema_fingerprint
                || material.body.method_content_digest()?.as_deref()
                    != Some(source.method_digest.as_str())
            {
                return Err(semantic_invalid());
            }
        }
    }
    Ok(owner_bindings.clone())
}

/// Checks durable producing commitments first (`Err` on corruption), then returns `Ok(false)`
/// on lawful `!transcript.permits_post_turn_learning()` or denied governed sources.
pub(crate) fn verify_semantic_method_source_in_snapshot(
    source: &GovernanceMethodExtractionSourceV1,
    consumer: &AgentToolExperienceRevisionMaterialV4,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<bool> {
    if !source.validate_contract()
        || !consumer.validate_contract().accepted
        || consumer.memory_space_id != source.identity.memory_space_id
        || consumer.owning_scope.mounted_subject_id() != source.identity.mounted_subject_id
        || consumer.registry_id != source.tool.registry_ref.registry_id
        || consumer.registry_scope != source.tool.registry_ref.scope
        || consumer.tool_id != source.tool.tool_id
        || consumer.schema_fingerprint != source.tool.schema_fingerprint
        || consumer.body.method_content_digest()?.as_deref() != Some(source.method_digest.as_str())
    {
        return Err(semantic_invalid());
    }
    let job: PostTurnGovernanceJob = bm_core::compact_runtime::json::from_value(read(
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        &source.source_job_id,
    )?)
    .map_err(|_| semantic_invalid())?;
    job.validate().map_err(|_| semantic_invalid())?;
    if job.job_id != source.source_job_id
        || job.identity != source.identity
        || job.status != PostTurnGovernanceJobStatusV2::Succeeded
        || source.source_transcript_sequence != job.transcript_sequence
        || source.source_transcript_digest != job.transcript_digest
        || source.runtime_binding_digest != job.runtime_binding_digest
        || source.governance_contract_version != job.governance_contract_version
    {
        return Err(semantic_invalid());
    }
    let owner_bindings = verify_semantic_method_application_in_snapshot(&job, &mut read)?;
    let mut matched = false;
    for binding in owner_bindings {
        let ProceduralAppliedOwnerBindingV1::AgentToolExperience { owner_revision, .. } = binding
        else {
            return Err(semantic_invalid());
        };
        if owner_revision.owner_ref != consumer.owner_ref {
            continue;
        }
        let key = agent_tool_experience_material_key(
            &consumer.memory_space_id,
            &consumer.owning_scope,
            &owner_revision.owner_ref,
            owner_revision.owner_revision,
        )?;
        let raw = read(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, &key)?;
        if raw.is_null() {
            continue;
        }
        let material: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value(raw).map_err(|_| semantic_invalid())?;
        matched |= material
            .body
            .method_sources()
            .iter()
            .filter_map(|value| value.governance_extraction())
            .any(|value| value == source);
    }
    if !matched {
        return Err(semantic_invalid());
    }
    let binding = application_binding(&job, &mut read)?;
    if source.execution_binding_digest != binding.canonical_digest
        || source.execution_binding != job.execution_binding
    {
        return Err(semantic_invalid());
    }
    let key = ConversationKey::new(
        &job.identity.memory_space_id,
        &job.identity.channel_id,
        &job.identity.conversation_id,
    )?;
    let transcript: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value(read(
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        &TranscriptTurnHeader::storage_key_for(
            &key,
            &job.identity.mounted_subject_id,
            &job.identity.turn_id,
        ),
    )?)
    .map_err(|_| semantic_invalid())?;
    if !transcript.turn_phase.is_settled()
        || transcript.key != key
        || transcript.mounted_subject_id != job.identity.mounted_subject_id
        || transcript.turn_id != job.identity.turn_id
        || transcript.turn_seq != source.source_transcript_sequence
    {
        return Err(semantic_invalid());
    }
    if !transcript.permits_post_turn_learning() {
        return Ok(false);
    }
    source
        .validate_against_header(&job, &binding, &transcript)
        .map_err(|_| semantic_invalid())?;
    let evidence = transcript
        .learning_evidence
        .as_deref()
        .ok_or_else(semantic_invalid)?;
    let reference = evidence
        .authority
        .producer_revision()
        .ok_or_else(semantic_invalid)?;
    let producer = read_verified_procedural_producer_in_snapshot(reference, &mut read)?;
    let scope = ProceduralProducerScopeV1 {
        memory_space_id: job.identity.memory_space_id,
        mounted_subject_id: job.identity.mounted_subject_id,
        channel_id: job.identity.channel_id,
        chat_id: job.identity.chat_id,
    };
    let sources_permitted = verify_governed_method_material_sources(
        &scope.memory_space_id,
        &scope.mounted_subject_id,
        &scope.chat_id,
        &source.materials,
        &mut read,
    )?;
    let producer_permitted = verify_governed_producer_sources(
        &scope.memory_space_id,
        &scope.mounted_subject_id,
        &scope.chat_id,
        &producer.historical.spec.source_authority,
        &producer.current.spec.source_authority,
        &mut read,
    )?;
    Ok(sources_permitted
        && producer_permitted
        && producer
            .historical
            .authorize_evidence_with_current(&producer.current, &scope, evidence)
            .is_ok())
}
