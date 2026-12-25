use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    ConversationKey, ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobV2,
    ProceduralFeedbackScopeIndexV2, ProceduralLearningWorkV1, ProceduralSubjectScopeV1,
    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_head_key, agent_tool_experience_material_key,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceScopeManifestV1, AgentToolExperienceSourceJobRefV1,
};
use bm_core::{Error, Result};
use serde_json::Value;

use super::super::schema::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
};
use super::{
    json_document_matches_scoped_projection, BackendTransactionState, StoreEngineMutation,
    StoreTransactionRequest,
};
use crate::store_internal::StoreScopedProjection;
use crate::{StoreJsonPrecondition, StoreScopedProjectionScope};

pub(super) fn validate_procedural_feedback_mutations(
    mutations: &[StoreEngineMutation],
    preconditions: &[StoreJsonPrecondition],
    current: &BackendTransactionState,
    next: &BackendTransactionState,
    authority: Option<&super::super::procedural_feedback::ProceduralMutationAuthorization>,
    source_fences: &BTreeSet<String>,
) -> Result<()> {
    for mutation in mutations {
        if let StoreEngineMutation::PutJson {
            namespace,
            key,
            value,
        } = mutation
        {
            if namespace == PROCEDURAL_FEEDBACK_JOB_NAMESPACE {
                let after_job: ProceduralFeedbackJobV2 =
                    bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| {
                        Error::config(
                            "procedural_reconciliation_authority",
                            "invalid durable work",
                        )
                    })?;
                if matches!(after_job.work, ProceduralLearningWorkV1::Reconcile { .. }) {
                    let before_job = current
                        .json
                        .get(&(namespace.clone(), key.clone()))
                        .map(|v| {
                            bm_core::compact_runtime::json::from_value::<ProceduralFeedbackJobV2>(
                                v.clone(),
                            )
                        })
                        .transpose()
                        .map_err(|_| {
                            Error::config(
                                "procedural_reconciliation_authority",
                                "invalid previous durable work",
                            )
                        })?;
                    let publishes_progress =
                        before_job.as_ref().and_then(|j| j.checkpoint.as_ref())
                            != after_job.checkpoint.as_ref()
                            || before_job
                                .as_ref()
                                .and_then(|j| j.checkpoint_authority.as_ref())
                                != after_job.checkpoint_authority.as_ref()
                            || (after_job.status
                                == bm_core::memory::ProceduralFeedbackJobStatusV1::Succeeded
                                && before_job.as_ref() != Some(&after_job));
                    if let Some(before_job) = &before_job {
                        super::super::procedural_feedback::validate_reconciliation_checkpoint_in_state(
                            before_job, current,
                        )?;
                    }
                    super::super::procedural_feedback::validate_reconciliation_checkpoint_in_state(
                        &after_job, next,
                    )?;
                    if publishes_progress
                        && !authority.is_some_and(|a| a.permits_mutation(mutation, &current.json))
                    {
                        return Err(Error::config(
                            "procedural_reconciliation_authority",
                            "checkpoint publication requires its exact governed page transaction",
                        ));
                    }
                }
            }
        }
        if matches!(mutation, StoreEngineMutation::PutJson { namespace, .. } | StoreEngineMutation::DeleteJson { namespace, .. }
            if matches!(namespace.as_str(), super::super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE | super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                | super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE | super::super::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE))
            && !authority.is_some_and(|a| a.permits_mutation(mutation, &current.json))
            && !matches!(mutation, StoreEngineMutation::PutJson { namespace, key, .. }
                if namespace == super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE && source_fences.contains(key))
            && !super::super::procedural_feedback::permits_reconciliation_root_transition(
                mutation,
                current,
                next,
                preconditions,
            )?
        {
            return Err(Error::config(
                "procedural_producer_authority",
                "producer changes require the sealed control transaction",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_procedural_application_ledgers(
    request: &StoreTransactionRequest,
    current: &BackendTransactionState,
    next: &BackendTransactionState,
) -> Result<()> {
    for (address, value) in &current.json {
        if address.0 == PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE
            && next.json.get(address) != Some(value)
        {
            return Err(Error::config(
                "procedural_feedback_application_ledger",
                "committed application ledgers cannot be replaced or deleted",
            ));
        }
    }
    for address in next.json.keys().filter(|address| {
        address.0 == PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE
            && !current.json.contains_key(*address)
    }) {
        if !request.preconditions.iter().any(|condition| matches!(condition, StoreJsonPrecondition::Absent { namespace, key } if namespace == &address.0 && key == &address.1)) {
            return Err(Error::config("procedural_feedback_application_ledger", "application ledger creation requires absent CAS"));
        }
        let ledger: ProceduralFeedbackApplicationLedgerV3 =
            bm_core::compact_runtime::json::from_value(next.json[address].clone()).map_err(
                |_| {
                    Error::config(
                        "procedural_feedback_application_ledger",
                        "invalid application ledger",
                    )
                },
            )?;
        let root_key = bm_core::memory::ProceduralSubjectScopeV1 {
            memory_space_id: ledger.identity.memory_space_id.clone(),
            mounted_subject_id: ledger.identity.mounted_subject_id.clone(),
        }
        .root_key()?;
        let root_address = (
            super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
            root_key,
        );
        let root_value = current.json.get(&root_address).ok_or_else(|| {
            Error::config(
                "procedural_feedback_application_ledger",
                "application validity root is missing",
            )
        })?;
        let root: bm_core::memory::ProceduralSubjectValidityRootV1 =
            bm_core::compact_runtime::json::from_value(root_value.clone()).map_err(|_| {
                Error::config(
                    "procedural_feedback_application_ledger",
                    "invalid application validity root",
                )
            })?;
        if !root.permits_learning_reads(bm_core::memory::MAX_PROCEDURAL_SUBJECT_SCOPES)?
            || ledger.validity_epoch != root.validity_epoch
            || ledger.validity_reconciliation_job_id.as_deref() != root.completion_job_id()
            || next.json.get(&root_address) != Some(root_value)
            || !request.preconditions.iter().any(|condition| {
                matches!(condition, StoreJsonPrecondition::Exact { namespace, key, value }
                if namespace == &root_address.0 && key == &root_address.1 && value == root_value)
            })
        {
            return Err(Error::conflict(
                "procedural_feedback_application_ledger",
                "application requires the exact ready validity epoch",
            ));
        }
    }
    Ok(())
}

pub(super) fn scoped_procedural_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    namespaces: &BTreeSet<&str>,
    scope: &StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let Some(subject) = scope.mounted_subject_id() else {
        return Ok(Vec::new());
    };
    let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: subject.to_string(),
    };
    let invalid = || {
        Error::config(
            "store_scoped_projection",
            "procedural projection owner or address is invalid",
        )
    };
    let mut addresses = BTreeSet::new();
    for ((namespace, key), value) in scoped_json {
        if matches!(
            namespace.as_str(),
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE
                | super::super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE
                | super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                | super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                | super::super::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE
        ) {
            if !json_document_matches_scoped_projection(namespace, key, value, scope) {
                return Err(invalid());
            }
            addresses.extend(
                super::super::procedural_feedback::producer_dependency_addresses(namespace, value)?
                    .into_iter()
                    .filter(|(ns, _)| namespaces.contains(ns.as_str())),
            );
        }
        match namespace.as_str() {
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE => {
                if !json_document_matches_scoped_projection(namespace, key, value, scope) {
                    return Err(invalid());
                }
                let manifest: AgentToolExperienceScopeManifestV1 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|_| invalid())?;
                for binding in manifest.bindings {
                    let expected = agent_tool_experience_head_key(
                        &scope.memory_space_id,
                        &owning_scope,
                        &binding.owner_ref,
                    )?;
                    if expected != binding.head_key
                        || agent_tool_experience_material_key(
                            &scope.memory_space_id,
                            &owning_scope,
                            &binding.owner_ref,
                            binding.current_revision,
                        )? != binding.material_key
                    {
                        return Err(invalid());
                    }
                    if namespaces.contains(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE) {
                        addresses.insert((AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(), expected));
                    }
                }
            }
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE => {
                if !json_document_matches_scoped_projection(namespace, key, value, scope) {
                    return Err(invalid());
                }
                let head: AgentToolExperienceOwnerHeadV3 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|_| invalid())?;
                if head.state == AgentToolExperienceHeadStateV3::Active
                    && namespaces.contains(AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE)
                {
                    for retained in head.retained_revisions {
                        let expected = agent_tool_experience_material_key(
                            &scope.memory_space_id,
                            &owning_scope,
                            &head.owner_ref,
                            retained.owner_revision,
                        )?;
                        if expected != retained.material_key {
                            return Err(invalid());
                        }
                        addresses
                            .insert((AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.into(), expected));
                    }
                } else if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
                    for source_ref in head.tombstone_source_jobs {
                        match source_ref {
                            AgentToolExperienceSourceJobRefV1::Semantic { job_id } => {
                                if namespaces.contains(POST_TURN_GOVERNANCE_JOB_NAMESPACE) {
                                    addresses.insert((
                                        POST_TURN_GOVERNANCE_JOB_NAMESPACE.into(),
                                        job_id,
                                    ));
                                }
                            }
                            AgentToolExperienceSourceJobRefV1::Procedural { job_id } => {
                                if namespaces.contains(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) {
                                    addresses.insert((
                                        PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
                                        job_id.clone(),
                                    ));
                                }
                                if namespaces
                                    .contains(PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
                                {
                                    addresses.insert((
                                        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
                                        job_id,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE => {
                if !json_document_matches_scoped_projection(namespace, key, value, scope) {
                    return Err(invalid());
                }
                let material: AgentToolExperienceRevisionMaterialV4 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|_| invalid())?;
                if namespaces.contains(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE) {
                    addresses.insert((
                        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.into(),
                        agent_tool_experience_head_key(
                            &scope.memory_space_id,
                            &owning_scope,
                            &material.owner_ref,
                        )?,
                    ));
                }
                for source_ref in material.body.source_job_refs() {
                    match source_ref {
                        AgentToolExperienceSourceJobRefV1::Semantic { job_id } => {
                            if namespaces.contains(POST_TURN_GOVERNANCE_JOB_NAMESPACE) {
                                addresses
                                    .insert((POST_TURN_GOVERNANCE_JOB_NAMESPACE.into(), job_id));
                            }
                        }
                        AgentToolExperienceSourceJobRefV1::Procedural { job_id } => {
                            if namespaces.contains(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) {
                                addresses.insert((
                                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
                                    job_id.clone(),
                                ));
                            }
                            if namespaces.contains(PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
                            {
                                addresses.insert((
                                    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
                                    job_id,
                                ));
                            }
                        }
                    }
                }
            }
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE => {
                if !json_document_matches_scoped_projection(namespace, key, value, scope) {
                    return Err(invalid());
                }
                let ledger: ProceduralFeedbackApplicationLedgerV3 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|_| invalid())?;
                if namespaces.contains(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) {
                    addresses.insert((PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), ledger.job_id));
                    if let Some(reconcile_job_id) = ledger.validity_reconciliation_job_id {
                        addresses
                            .insert((PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), reconcile_job_id));
                    }
                }
                if namespaces.contains(super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE)
                {
                    let root_key = ProceduralSubjectScopeV1 {
                        memory_space_id: ledger.identity.memory_space_id,
                        mounted_subject_id: ledger.identity.mounted_subject_id,
                    }
                    .root_key()?;
                    addresses.insert((
                        super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                        root_key,
                    ));
                }
            }
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE => {
                if !json_document_matches_scoped_projection(namespace, key, value, scope) {
                    return Err(invalid());
                }
                let index: ProceduralFeedbackScopeIndexV2 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|_| invalid())?;
                if namespaces.contains(PROCEDURAL_FEEDBACK_JOB_NAMESPACE) {
                    addresses.extend(
                        index
                            .active_jobs
                            .iter()
                            .chain(&index.recent_terminal_jobs)
                            .map(|job| {
                                (PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), job.job_id.clone())
                            }),
                    );
                }
            }
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE => {
                if !json_document_matches_scoped_projection(namespace, key, value, scope) {
                    return Err(invalid());
                }
                let job: ProceduralFeedbackJobV2 =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|_| invalid())?;
                let anchor_namespace = match &job.work {
                    ProceduralLearningWorkV1::Feedback { .. } => {
                        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE
                    }
                    ProceduralLearningWorkV1::Reconcile { .. } => {
                        super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
                    }
                };
                if namespaces.contains(anchor_namespace) {
                    addresses.insert((anchor_namespace.into(), job.discovery_root_key));
                }
                if matches!(job.work, ProceduralLearningWorkV1::Feedback { .. })
                    && job.receipt.is_some()
                    && namespaces.contains(PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
                {
                    addresses.insert((
                        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.into(),
                        job.job_id,
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(addresses.into_iter().collect())
}

pub(crate) fn retained_feedback_transcript_keys(
    observed: &StoreScopedProjection,
    stage: &'static str,
) -> Result<BTreeSet<String>> {
    let mut retained = BTreeSet::new();
    for document in &observed.json_docs {
        if document.namespace != PROCEDURAL_FEEDBACK_JOB_NAMESPACE {
            continue;
        }
        let job: ProceduralFeedbackJobV2 =
            bm_core::compact_runtime::json::from_value(document.value.clone())
                .map_err(|_| Error::config(stage, "invalid retained procedural job"))?;
        job.validate()?;
        if let ProceduralLearningWorkV1::Feedback { source } = &job.work {
            let identity = &source.identity;
            let key = ConversationKey::new(
                &identity.memory_space_id,
                &identity.channel_id,
                &identity.conversation_id,
            )?;
            retained.insert(bm_core::memory::TranscriptTurnHeader::storage_key_for(
                &key,
                &identity.mounted_subject_id,
                &identity.turn_id,
            ));
        }
    }
    Ok(retained)
}
