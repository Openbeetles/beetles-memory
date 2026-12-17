//! Exact semantic application proof shared by locked Store validation and
//! immutable reads. Readers supply one bounded snapshot, never a live fallback.
use super::*;
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    GovernanceMethodExtractionSourceV1, PostTurnGovernanceMethodApplicationV1,
    ProceduralAppliedOwnerBindingV1, ProceduralProducerScopeV1, TranscriptTurnRecord,
};
use bm_core::skills::{agent_tool_experience_material_key, AgentToolExperienceRevisionMaterialV4};

fn application_binding(
    job: &PostTurnGovernanceJob,
    read: &mut impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<PostTurnGovernanceBindingSnapshotV1> {
    let invalid = || {
        Error::config(
            "semantic_method_source_repair_required",
            "semantic application binding differs",
        )
    };
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = &job.execution_binding
    else {
        return Err(invalid());
    };
    let binding: PostTurnGovernanceBindingSnapshotV1 =
        bm_core::compact_runtime::json::from_value(read(
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            &format!("{binding_id}:{binding_revision}"),
        )?)
        .map_err(|_| invalid())?;
    binding.validate().map_err(|_| invalid())?;
    if binding.binding_id != *binding_id || binding.binding_revision != *binding_revision {
        return Err(invalid());
    }
    Ok(binding)
}

/// Historical application authority, independent of today's read permission.
/// The exact immutable receipt must resolve every producing revision, or its
/// exact retained deletion tombstone. This never grants model access to raw.
pub(crate) fn verify_semantic_method_application(
    job: &PostTurnGovernanceJob,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<Vec<ProceduralAppliedOwnerBindingV1>> {
    let invalid = || {
        Error::config(
            "semantic_method_source_repair_required",
            "semantic application lacks exact producing closure",
        )
    };
    job.validate().map_err(|_| invalid())?;
    if job.status != PostTurnGovernanceJobStatusV2::Succeeded {
        return Err(invalid());
    }
    let receipt = job.receipt.as_ref().ok_or_else(invalid)?;
    let PostTurnGovernanceMethodApplicationV1::Applied {
        owner_bindings,
        source_commitment_digest,
        ..
    } = &receipt.method_application
    else {
        return Err(invalid());
    };
    let binding = application_binding(job, &mut read)?;
    if job
        .method_source_commitment_digest(&binding)
        .map_err(|_| invalid())?
        != *source_commitment_digest
    {
        return Err(invalid());
    }
    let scope = bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: job.identity.mounted_subject_id.clone(),
    };
    for owner_binding in owner_bindings {
        let ProceduralAppliedOwnerBindingV1::AgentToolExperience {
            owner_revision,
            content_digest,
        } = owner_binding
        else {
            return Err(invalid());
        };
        let key = agent_tool_experience_material_key(
            &job.identity.memory_space_id,
            &scope,
            &owner_revision.owner_ref,
            owner_revision.owner_revision,
        )?;
        let head_key = bm_core::skills::agent_tool_experience_head_key(
            &job.identity.memory_space_id,
            &scope,
            &owner_revision.owner_ref,
        )?;
        let head: bm_core::skills::AgentToolExperienceOwnerHeadV3 =
            bm_core::compact_runtime::json::from_value(read(
                super::super::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                &head_key,
            )?)
            .map_err(|_| invalid())?;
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
            return Err(invalid());
        }
        let raw = read(
            super::super::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            &key,
        )?;
        if raw.is_null() {
            if head.state != bm_core::skills::AgentToolExperienceHeadStateV3::Tombstoned {
                return Err(invalid());
            }
            continue;
        }
        let material: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value(raw).map_err(|_| invalid())?;
        if !material.validate_contract().accepted
            || material.physical_key != key
            || material.owner_revision_ref() != *owner_revision
            || material.content_digest != *content_digest
            || material.memory_space_id != job.identity.memory_space_id
            || material.owning_scope != scope
            || head.state == bm_core::skills::AgentToolExperienceHeadStateV3::Tombstoned
        {
            return Err(invalid());
        }
        let sources = material
            .body
            .method_sources()
            .iter()
            .filter_map(|source| source.governance_extraction())
            .filter(|source| source.source_job_id == job.job_id)
            .collect::<Vec<_>>();
        if sources.is_empty() {
            return Err(invalid());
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
                return Err(invalid());
            }
        }
    }
    Ok(owner_bindings.clone())
}

pub(crate) fn verify_semantic_method_source(
    source: &GovernanceMethodExtractionSourceV1,
    consumer: &AgentToolExperienceRevisionMaterialV4,
    mut read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<bool> {
    let stage = "semantic_method_source_repair_required";
    let invalid = || Error::config(stage, "semantic method source has no exact durable closure");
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
        return Err(invalid());
    }
    let job: PostTurnGovernanceJob = bm_core::compact_runtime::json::from_value(read(
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        &source.source_job_id,
    )?)
    .map_err(|_| invalid())?;
    job.validate().map_err(|_| invalid())?;
    // Durable producing commitments remain auditable after lawful raw-source
    // withdrawal. Check them before the current read-permission short circuit;
    // a denied source must not hide corruption in the retained provenance.
    if job.job_id != source.source_job_id
        || job.identity != source.identity
        || job.status != PostTurnGovernanceJobStatusV2::Succeeded
        || source.source_transcript_sequence != job.transcript_sequence
        || source.source_transcript_digest != job.transcript_digest
        || source.runtime_binding_digest != job.runtime_binding_digest
        || source.governance_contract_version != job.governance_contract_version
    {
        return Err(invalid());
    }
    let owner_bindings = verify_semantic_method_application(&job, &mut read)?;
    let mut matched = false;
    for binding in owner_bindings {
        let ProceduralAppliedOwnerBindingV1::AgentToolExperience { owner_revision, .. } = binding
        else {
            return Err(invalid());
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
        let raw = read(
            super::super::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
            &key,
        )?;
        if raw.is_null() {
            continue;
        }
        let material: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value(raw).map_err(|_| invalid())?;
        matched |= material
            .body
            .method_sources()
            .iter()
            .filter_map(|value| value.governance_extraction())
            .any(|value| value == source);
    }
    if !matched {
        return Err(invalid());
    }
    let binding = application_binding(&job, &mut read)?;
    if source.execution_binding_digest != binding.canonical_digest
        || source.execution_binding != job.execution_binding
    {
        return Err(invalid());
    }
    let key = bm_core::memory::ConversationKey::new(
        &job.identity.memory_space_id,
        &job.identity.channel_id,
        &job.identity.conversation_id,
    )?;
    let transcript: bm_core::memory::TranscriptTurnHeader =
        bm_core::compact_runtime::json::from_value(read(
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &key,
                &job.identity.mounted_subject_id,
                &job.identity.turn_id,
            ),
        )?)
        .map_err(|_| invalid())?;
    if !transcript.turn_phase.is_settled()
        || transcript.key != key
        || transcript.mounted_subject_id != job.identity.mounted_subject_id
        || transcript.turn_id != job.identity.turn_id
        || transcript.turn_seq != source.source_transcript_sequence
    {
        return Err(invalid());
    }
    // A legitimate lifecycle denial is not corruption and never reopens raw
    // content. Missing roots and forged commitments above remain repair errors.
    if !transcript.permits_post_turn_learning() {
        return Ok(false);
    }
    source
        .validate_against_header(&job, &binding, &transcript)
        .map_err(|_| invalid())?;
    let evidence = transcript
        .learning_evidence
        .as_deref()
        .ok_or_else(invalid)?;
    let reference = evidence.authority.producer_revision().ok_or_else(invalid)?;
    let producer =
        super::super::super::procedural_feedback::read_verified_procedural_producer_with(
            reference, &mut read,
        )?;
    let scope = ProceduralProducerScopeV1 {
        memory_space_id: job.identity.memory_space_id,
        mounted_subject_id: job.identity.mounted_subject_id,
        channel_id: job.identity.channel_id,
        chat_id: job.identity.chat_id,
    };
    let sources_permitted = super::verify_governed_method_material_sources(
        &scope.memory_space_id,
        &scope.mounted_subject_id,
        &scope.chat_id,
        &source.materials,
        &mut read,
    )?;
    let producer_permitted = super::verify_governed_producer_sources(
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

/// Exact known-key edges consumed by the existing bounded transaction closure.
pub(crate) fn dependencies(
    namespace: &str,
    value: &serde_json::Value,
) -> Result<Vec<(String, String)>> {
    use super::super::schema::*;
    let invalid = || {
        Error::config(
            "semantic_method_source_repair_required",
            "invalid semantic dependency document",
        )
    };
    let mut addresses = Vec::new();
    match namespace {
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
            let material: AgentToolExperienceRevisionMaterialV4 =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            for source in material
                .body
                .method_sources()
                .iter()
                .filter_map(|source| source.governance_extraction())
            {
                addresses.push((
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE.into(),
                    source.source_job_id.clone(),
                ));
                for material_ref in &source.materials {
                    if let bm_core::memory::MethodLearningMaterialSourceV1::GovernedRevision {
                        revision,
                        ..
                    } = &material_ref.source
                    {
                        addresses.push((
                            PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.into(),
                            bm_core::memory::ProceduralSourceDependentsRootV1::key(
                                &source.identity.memory_space_id,
                                &revision.owner_ref,
                            )?,
                        ));
                    }
                }
            }
        }
        POST_TURN_GOVERNANCE_JOB_NAMESPACE => {
            let job: PostTurnGovernanceJob =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            job.validate()?;
            let key = bm_core::memory::ConversationKey::new(
                &job.identity.memory_space_id,
                &job.identity.channel_id,
                &job.identity.conversation_id,
            )?;
            addresses.push((
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    .into(),
                bm_core::memory::TranscriptTurnHeader::storage_key_for(
                    &key,
                    &job.identity.mounted_subject_id,
                    &job.identity.turn_id,
                ),
            ));
            if let PostTurnGovernanceExecutionBindingV1::Bound {
                binding_id,
                binding_revision,
            } = &job.execution_binding
            {
                addresses.push((
                    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.into(),
                    format!("{binding_id}:{binding_revision}"),
                ));
            }
            if let Some(PostTurnGovernanceMethodApplicationV1::Applied { owner_bindings, .. }) =
                job.receipt.as_ref().map(|value| &value.method_application)
            {
                let scope = bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: job.identity.mounted_subject_id.clone(),
                };
                for binding in owner_bindings {
                    let ProceduralAppliedOwnerBindingV1::AgentToolExperience {
                        owner_revision, ..
                    } = binding
                    else {
                        return Err(invalid());
                    };
                    addresses.push((
                        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                        agent_tool_experience_material_key(
                            &job.identity.memory_space_id,
                            &scope,
                            &owner_revision.owner_ref,
                            owner_revision.owner_revision,
                        )?,
                    ));
                    addresses.push((
                        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                        bm_core::skills::agent_tool_experience_head_key(
                            &job.identity.memory_space_id,
                            &scope,
                            &owner_revision.owner_ref,
                        )?,
                    ));
                }
            }
        }
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
            let turn: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            if turn.turn_phase.is_open() {
                return Ok(addresses);
            }
            if let Some(producer) = turn
                .learning_evidence
                .as_deref()
                .and_then(|value| value.authority.producer_revision())
            {
                addresses.push((
                    PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                    producer.binding_key.clone(),
                ));
            }
            if let Some(evidence) = turn.learning_evidence.as_deref() {
                for adoption in &evidence.method_adoptions {
                    let reference = &adoption.method;
                    let scope = bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                        mounted_subject_id: reference.mounted_subject_id.clone(),
                    };
                    addresses.push((
                        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(),
                        agent_tool_experience_material_key(
                            &reference.memory_space_id,
                            &scope,
                            &reference.owner_revision.owner_ref,
                            reference.owner_revision.owner_revision,
                        )?,
                    ));
                }
            }
        }
        LONG_TERM_HEAD_MANIFEST_NAMESPACE => {
            let head: bm_core::memory::LongTermMemoryHeadManifest =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            if !head.validate_contract().accepted {
                return Err(invalid());
            }
            addresses.push((
                LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
                bm_core::memory::long_term_version_scope_manifest_key(
                    &head.memory_space_id,
                    &head.factual_owner_id,
                )?,
            ));
            for retained in &head.retained_revision_digests {
                addresses.push((
                    LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    bm_core::memory::long_term_version_material_key(
                        &head.memory_space_id,
                        &head.factual_owner_id,
                        &head.owner_ref,
                        retained.owner_revision,
                    )?,
                ));
            }
        }
        bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE => {
            let control: bm_core::memory::LongTermMemoryControlRevision =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            control.validate_contract()?;
            if let Some(successor) = &control.transition.successor {
                addresses.push((
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    bm_core::memory::long_term_version_head_key(
                        &control.memory_space_id,
                        &control.factual_owner_id,
                        &successor.owner_ref,
                    )?,
                ));
                addresses.push((
                    LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    bm_core::memory::long_term_version_material_key(
                        &control.memory_space_id,
                        &control.factual_owner_id,
                        &successor.owner_ref,
                        successor.owner_revision,
                    )?,
                ));
            }
        }
        super::super::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
            let document: bm_core::memory::GovernedEvidenceDocument =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            bm_core::memory::validate_governed_evidence_document(&document)
                .map_err(|_| invalid())?;
            let claim = bm_core::memory::governed_evidence_source_ref_from_document(&document)?;
            use crate::store_internal::platform::subject_authority;
            addresses.push((
                subject_authority::NAMESPACE.into(),
                subject_authority::key(&document.memory_space_id)?,
            ));
            addresses.push((
                super::super::GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
                claim.physical_key,
            ));
            addresses.push((
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
                governed_evidence_source_claim_manifest_key(
                    &document.memory_space_id,
                    &document.mounted_subject_id,
                )?,
            ));
        }
        _ => {}
    }
    addresses.compact_sort();
    addresses.dedup();
    Ok(addresses)
}

pub(crate) fn derive_method_application(
    platform: &StorePlatform,
    job: &PostTurnGovernanceJob,
    mutations: &[StoreMutation],
    conditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<bm_core::memory::PostTurnGovernanceMethodApplicationV1> {
    use super::super::schema::{
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    };
    use bm_core::memory::{
        PostTurnGovernanceMethodApplicationV1 as Application,
        ProceduralAppliedOwnerBindingV1 as Binding,
    };
    use bm_core::skills::{AgentToolExperienceRevisionMaterialV4, AgentToolExperienceStatus};
    let invalid = || {
        Error::conflict(
            "post_turn_method_application",
            "method post-image differs from exact semantic source authority",
        )
    };
    let materials = mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => Some(value),
            _ => None,
        })
        .map(|value| {
            bm_core::compact_runtime::json::from_value::<AgentToolExperienceRevisionMaterialV4>(
                value.clone(),
            )
            .map_err(|_| invalid())
        })
        .collect::<Result<Vec<_>>>()?;
    if materials.is_empty() {
        return Ok(Application::None);
    }
    let mut read_exact = |namespace: &str, key: String| -> Result<serde_json::Value> {
        let document = platform
            .read_json_docs_by_keys(namespace, &[key])?
            .pop()
            .ok_or_else(invalid)?;
        merge_completion_preconditions(
            conditions,
            [StoreJsonPrecondition::Exact {
                namespace: document.namespace,
                key: document.key,
                value: document.value.clone(),
            }],
        )?;
        Ok(document.value)
    };
    let scope = bm_core::memory::ProceduralSubjectScopeV1 {
        memory_space_id: job.identity.memory_space_id.clone(),
        mounted_subject_id: job.identity.mounted_subject_id.clone(),
    };
    let root: bm_core::memory::ProceduralSubjectValidityRootV1 =
        bm_core::compact_runtime::json::from_value(read_exact(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            scope.root_key()?,
        )?)
        .map_err(|_| invalid())?;
    if root.scope != scope
        || !root.permits_learning_reads(bm_core::memory::MAX_PROCEDURAL_SUBJECT_SCOPES)?
    {
        return Err(invalid());
    }
    let key = bm_core::memory::ConversationKey::new(
        &job.identity.memory_space_id,
        &job.identity.channel_id,
        &job.identity.conversation_id,
    )?;
    let transcript: bm_core::memory::TranscriptTurnHeader =
        bm_core::compact_runtime::json::from_value(read_exact(
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &key,
                &job.identity.mounted_subject_id,
                &job.identity.turn_id,
            ),
        )?)
        .map_err(|_| invalid())?;
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = &job.execution_binding
    else {
        return Err(invalid());
    };
    let binding: PostTurnGovernanceBindingSnapshotV1 =
        bm_core::compact_runtime::json::from_value(read_exact(
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            format!("{binding_id}:{binding_revision}"),
        )?)
        .map_err(|_| invalid())?;
    let evidence = transcript
        .learning_evidence
        .as_deref()
        .ok_or_else(invalid)?;
    let producer = super::super::procedural_feedback::read_verified_procedural_producer_with(
        evidence.authority.producer_revision().ok_or_else(invalid)?,
        |namespace, key| read_exact(namespace, key.into()),
    )?;
    producer
        .historical
        .authorize_evidence_with_current(
            &producer.current,
            &bm_core::memory::ProceduralProducerScopeV1 {
                memory_space_id: scope.memory_space_id.clone(),
                mounted_subject_id: scope.mounted_subject_id.clone(),
                channel_id: job.identity.channel_id.clone(),
                chat_id: job.identity.chat_id.clone(),
            },
            evidence,
        )
        .map_err(|_| invalid())?;
    merge_completion_preconditions(
        conditions,
        [StoreJsonPrecondition::Exact {
            namespace: super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
            key: producer.head.binding_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&producer.head)
                .map_err(|_| invalid())?,
        }],
    )?;
    if !verify_governed_producer_sources(
        &scope.memory_space_id,
        &scope.mounted_subject_id,
        &job.identity.chat_id,
        &producer.historical.spec.source_authority,
        &producer.current.spec.source_authority,
        |namespace, key| {
            let value = platform
                .read_json_docs_by_keys(namespace, &[key.into()])?
                .pop()
                .map(|doc| doc.value);
            merge_completion_preconditions(
                conditions,
                [match value.clone() {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: namespace.into(),
                        key: key.into(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: namespace.into(),
                        key: key.into(),
                    },
                }],
            )?;
            Ok(value.unwrap_or(serde_json::Value::Null))
        },
    )? {
        return Err(invalid());
    }
    let mut owner_bindings = Vec::new();
    for material in materials {
        if !material.validate_contract().accepted
            || material.memory_space_id != scope.memory_space_id
            || material.owning_scope.mounted_subject_id() != scope.mounted_subject_id
            || material.status != AgentToolExperienceStatus::Candidate
        {
            return Err(invalid());
        }
        let producing_sources = material
            .body
            .method_sources()
            .iter()
            .filter_map(|source| source.governance_extraction())
            .filter(|source| source.source_job_id == job.job_id)
            .collect::<Vec<_>>();
        if producing_sources.is_empty() {
            return Err(invalid());
        }
        for source in producing_sources {
            source.validate_against_header(job, &binding, &transcript)?;
            if !verify_governed_method_material_sources(
                &job.identity.memory_space_id,
                &job.identity.mounted_subject_id,
                &job.identity.chat_id,
                &source.materials,
                |namespace, key| {
                    let document = platform
                        .read_json_docs_by_keys(namespace, &[key.into()])?
                        .pop();
                    let value = document.as_ref().map(|value| value.value.clone());
                    merge_completion_preconditions(
                        conditions,
                        [match value.clone() {
                            Some(value) => StoreJsonPrecondition::Exact {
                                namespace: namespace.into(),
                                key: key.into(),
                                value,
                            },
                            None => StoreJsonPrecondition::Absent {
                                namespace: namespace.into(),
                                key: key.into(),
                            },
                        }],
                    )?;
                    Ok(value.unwrap_or(serde_json::Value::Null))
                },
            )? {
                return Err(invalid());
            }
        }
        for source in material
            .body
            .method_sources()
            .iter()
            .filter_map(|value| value.governance_extraction())
            .filter(|source| source.source_job_id != job.job_id)
        {
            if !verify_semantic_method_source(source, &material, |namespace, key| {
                let document = platform
                    .read_json_docs_by_keys(namespace, &[key.into()])?
                    .pop();
                let value = document.as_ref().map(|value| value.value.clone());
                merge_completion_preconditions(
                    conditions,
                    [match value.clone() {
                        Some(value) => StoreJsonPrecondition::Exact {
                            namespace: namespace.into(),
                            key: key.into(),
                            value,
                        },
                        None => StoreJsonPrecondition::Absent {
                            namespace: namespace.into(),
                            key: key.into(),
                        },
                    }],
                )?;
                Ok(value.unwrap_or(serde_json::Value::Null))
            })? {
                return Err(invalid());
            }
        }
        owner_bindings.push(Binding::AgentToolExperience {
            owner_revision: material.owner_revision_ref(),
            content_digest: material.content_digest,
        });
    }
    owner_bindings.sort_by_cached_key(|binding| {
        bm_core::compact_runtime::json::to_vec(binding).unwrap_or_default()
    });
    let application = Application::Applied {
        validity_epoch: root.validity_epoch,
        source_commitment_digest: job.method_source_commitment_digest(&binding)?,
        owner_bindings,
    };
    application.validate()?;
    Ok(application)
}

/// The transaction fence authenticates a semantic application from the exact
/// leased pre-image and its completed post-image. An operation name or a
/// deserialized receipt alone is never admission authority.
pub(crate) fn validate_semantic_method_completion(
    batch: &StoreMutationBatch,
    before: &super::super::transaction::BackendTransactionState,
    after: &super::super::transaction::BackendTransactionState,
) -> Result<bool> {
    use super::super::schema::{
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
    };
    use bm_core::memory::{
        PostTurnGovernanceMethodApplicationV1 as Application,
        ProceduralAppliedOwnerBindingV1 as Binding,
    };
    use bm_core::skills::{AgentToolExperienceRevisionMaterialV4, AgentToolExperienceStatus};
    let invalid = || {
        Error::conflict(
            "semantic_method_completion",
            "semantic method application has no exact leased transaction authority",
        )
    };
    let jobs = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::PutJson {
                namespace, value, ..
            } if namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE => Some(value),
            _ => None,
        })
        .map(|value| {
            let job: PostTurnGovernanceJob =
                bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
            job.validate()?;
            Ok(job)
        })
        .collect::<Result<Vec<_>>>()?;
    // A lifecycle transaction may cancel several queued semantic jobs while
    // withdrawing procedural material. Such cancellation is not a semantic
    // application; its independent typed lifecycle authority is checked by
    // the caller. Only an actual Applied completion can supply this authority.
    let jobs = jobs
        .into_iter()
        .filter(|job| {
            job.status == PostTurnGovernanceJobStatusV2::Succeeded
                && job.receipt.as_ref().is_some_and(|receipt| {
                    matches!(receipt.method_application, Application::Applied { .. })
                })
        })
        .collect::<Vec<_>>();
    if jobs.is_empty() {
        return Ok(false);
    }
    if jobs.len() != 1 {
        return Err(invalid());
    }
    let job = &jobs[0];
    let previous: PostTurnGovernanceJob = before
        .json
        .get(&(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE.into(),
            job.job_id.clone(),
        ))
        .cloned()
        .ok_or_else(invalid)
        .and_then(|value| {
            bm_core::compact_runtime::json::from_value(value).map_err(|_| invalid())
        })?;
    previous.validate()?;
    let receipt = job.receipt.as_ref().ok_or_else(invalid)?;
    let Application::Applied {
        validity_epoch,
        source_commitment_digest,
        owner_bindings,
    } = &receipt.method_application
    else {
        return Err(invalid());
    };
    if previous.status != PostTurnGovernanceJobStatusV2::Leased
        || previous.lease_owner.is_none()
        || previous
            .lease_until
            .is_none_or(|until| until <= receipt.completed_at)
        || job.status != PostTurnGovernanceJobStatusV2::Succeeded
        || job.lease_epoch != previous.lease_epoch
        || Some(job.state_revision) != previous.state_revision.checked_add(1)
        || job.identity != previous.identity
        || job.execution_binding != previous.execution_binding
        || job.transcript_digest != previous.transcript_digest
        || job.transcript_sequence != previous.transcript_sequence
        || job.runtime_binding_digest != previous.runtime_binding_digest
        || job.identity.memory_space_id != batch.scope.memory_space_id
        || job.identity.mounted_subject_id != batch.scope.subject_id
        || receipt.semantic_transaction_id != batch.transaction_id
        || governance_completion_transaction_id(&job.job_id, job.lease_epoch)?
            != batch.transaction_id
    {
        return Err(invalid());
    }
    let scope = bm_core::memory::ProceduralSubjectScopeV1 {
        memory_space_id: job.identity.memory_space_id.clone(),
        mounted_subject_id: job.identity.mounted_subject_id.clone(),
    };
    let root_key = (
        PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
        scope.root_key()?,
    );
    let root: bm_core::memory::ProceduralSubjectValidityRootV1 =
        bm_core::compact_runtime::json::from_value(
            after.json.get(&root_key).cloned().ok_or_else(invalid)?,
        )
        .map_err(|_| invalid())?;
    if before.json.get(&root_key) != after.json.get(&root_key)
        || root.scope != scope
        || root.validity_epoch != *validity_epoch
        || !root.permits_learning_reads(bm_core::memory::MAX_PROCEDURAL_SUBJECT_SCOPES)?
    {
        return Err(invalid());
    }
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = &job.execution_binding
    else {
        return Err(invalid());
    };
    let binding: PostTurnGovernanceBindingSnapshotV1 = bm_core::compact_runtime::json::from_value(
        after
            .json
            .get(&(
                POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.into(),
                format!("{binding_id}:{binding_revision}"),
            ))
            .cloned()
            .ok_or_else(invalid)?,
    )
    .map_err(|_| invalid())?;
    let binding_address = (
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.into(),
        binding.storage_key(),
    );
    if before.json.get(&binding_address) != after.json.get(&binding_address)
        || previous.method_source_commitment_digest(&binding)? != *source_commitment_digest
        || job.method_source_commitment_digest(&binding)? != *source_commitment_digest
    {
        return Err(invalid());
    }
    let key = bm_core::memory::ConversationKey::new(
        &job.identity.memory_space_id,
        &job.identity.channel_id,
        &job.identity.conversation_id,
    )?;
    let transcript: bm_core::memory::TranscriptTurnHeader =
        bm_core::compact_runtime::json::from_value(
            after
                .json
                .get(&(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        .into(),
                    bm_core::memory::TranscriptTurnHeader::storage_key_for(
                        &key,
                        &job.identity.mounted_subject_id,
                        &job.identity.turn_id,
                    ),
                ))
                .cloned()
                .ok_or_else(invalid)?,
        )
        .map_err(|_| invalid())?;
    let mut actual = Vec::new();
    for mutation in &batch.mutations {
        let StoreMutation::PutJson {
            namespace,
            key,
            value,
            ..
        } = mutation
        else {
            continue;
        };
        if namespace != AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE {
            continue;
        }
        let material: AgentToolExperienceRevisionMaterialV4 =
            bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| invalid())?;
        if !material.validate_contract().accepted
            || material.status != AgentToolExperienceStatus::Candidate
            || before.json.contains_key(&(namespace.clone(), key.clone()))
        {
            return Err(invalid());
        }
        let sources = material
            .body
            .method_sources()
            .iter()
            .filter_map(|source| source.governance_extraction())
            .filter(|source| source.source_job_id == job.job_id)
            .collect::<Vec<_>>();
        if sources.is_empty() {
            return Err(invalid());
        }
        for source in sources {
            source.validate_against_header(job, &binding, &transcript)?;
            if !verify_governed_method_material_sources(
                &job.identity.memory_space_id,
                &job.identity.mounted_subject_id,
                &job.identity.chat_id,
                &source.materials,
                |namespace, key| {
                    Ok(after
                        .json
                        .get(&(namespace.into(), key.into()))
                        .cloned()
                        .unwrap_or(serde_json::Value::Null))
                },
            )? {
                return Err(invalid());
            }
        }
        for source in material
            .body
            .method_sources()
            .iter()
            .filter_map(|value| value.governance_extraction())
        {
            if !verify_semantic_method_source(source, &material, |namespace, key| {
                Ok(after
                    .json
                    .get(&(namespace.into(), key.into()))
                    .cloned()
                    .unwrap_or(serde_json::Value::Null))
            })? {
                return Err(invalid());
            }
        }
        actual.push(Binding::AgentToolExperience {
            owner_revision: material.owner_revision_ref(),
            content_digest: material.content_digest,
        });
    }
    actual.sort_by_cached_key(|binding| {
        bm_core::compact_runtime::json::to_vec(binding).unwrap_or_default()
    });
    if actual != *owner_bindings {
        return Err(invalid());
    }
    Ok(true)
}
