#![allow(dead_code)]
use bm_core::memory::{
    GovernanceMethodExtractionSourceV1, MethodLearningMaterialRefV1, PostTurnGovernanceJob,
    PostTurnGovernanceMethodApplicationV1, ProceduralAppliedOwnerBindingV1,
    ProceduralProducerSourceAuthorityV1,
};
use bm_core::skills::AgentToolExperienceRevisionMaterialV4;
use bm_core::{Error, Result};

use super::super::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE;
use super::super::transaction::BackendTransactionState;
use crate::{StoreJsonPrecondition, StoreMutation, StoreMutationBatch, StorePlatform};

pub(crate) fn derive_method_application(
    _platform: &StorePlatform,
    _job: &PostTurnGovernanceJob,
    mutations: &[StoreMutation],
    _conditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<PostTurnGovernanceMethodApplicationV1> {
    if mutations.iter().any(|m| {
        matches!(
            m,
            StoreMutation::PutJson { namespace, .. }
            if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
        )
    }) {
        return Err(Error::config_code(
            "post_turn_method_application",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(PostTurnGovernanceMethodApplicationV1::None)
}

pub(crate) fn validate_semantic_method_completion(
    batch: &StoreMutationBatch,
    _before: &BackendTransactionState,
    _after: &BackendTransactionState,
) -> Result<bool> {
    for m in &batch.mutations {
        if let StoreMutation::PutJson {
            namespace, value, ..
        } = m
        {
            if namespace == bm_core::memory::POST_TURN_GOVERNANCE_JOB_NAMESPACE {
                let job: PostTurnGovernanceJob =
                    bm_core::compact_runtime::json::from_value(value.clone()).map_err(|_| {
                        Error::conflict_code("semantic_method_completion", "invalid_governance_job")
                    })?;
                job.validate()?;
                if job.receipt.as_ref().is_some_and(|r| {
                    matches!(
                        r.method_application,
                        PostTurnGovernanceMethodApplicationV1::Applied { .. }
                    )
                }) {
                    return Err(Error::config_code(
                        "semantic_method_completion",
                        "unsupported_plane_on_esp",
                    ));
                }
            }
        }
    }
    Ok(false)
}

#[allow(dead_code)]
pub(crate) fn verify_semantic_method_application(
    job: &PostTurnGovernanceJob,
    _read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<Vec<ProceduralAppliedOwnerBindingV1>> {
    if job.receipt.as_ref().is_some_and(|r| {
        matches!(
            r.method_application,
            PostTurnGovernanceMethodApplicationV1::Applied { .. }
        )
    }) {
        return Err(Error::config_code(
            "semantic_method_source_repair_required",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(Vec::new())
}

#[allow(dead_code)]
pub(crate) fn verify_semantic_method_source(
    _source: &GovernanceMethodExtractionSourceV1,
    _consumer: &AgentToolExperienceRevisionMaterialV4,
    _read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<bool> {
    Ok(false)
}

pub(crate) fn dependencies(
    _namespace: &str,
    _value: &serde_json::Value,
) -> Result<Vec<(String, String)>> {
    Ok(Vec::new())
}

#[allow(dead_code)]
pub(crate) fn verify_governed_method_material_sources(
    _space: &str,
    _subject: &str,
    _chat_id: &str,
    _materials: &[MethodLearningMaterialRefV1],
    _read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<bool> {
    Ok(false)
}

#[allow(dead_code)]
pub(crate) fn verify_governed_producer_sources(
    _space: &str,
    _subject: &str,
    _chat_id: &str,
    _historical: &ProceduralProducerSourceAuthorityV1,
    _current: &ProceduralProducerSourceAuthorityV1,
    _read: impl FnMut(&str, &str) -> Result<serde_json::Value>,
) -> Result<bool> {
    Ok(false)
}
