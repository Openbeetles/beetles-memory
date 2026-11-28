use std::collections::{BTreeMap, BTreeSet};

use bm_core::{Error, Result};
use serde_json::Value;

use super::super::schema::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
    PROCEDURAL_PRODUCER_HEAD_NAMESPACE, PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};
use super::{BackendTransactionState, StoreEngineMutation, StoreTransactionRequest};
use crate::store_internal::StoreScopedProjection;
use crate::{StoreJsonPrecondition, StoreScopedProjectionScope};

fn is_forbidden_ns(ns: &str) -> bool {
    matches!(
        ns,
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE
            | PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE
            | PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE
            | PROCEDURAL_PRODUCER_BINDING_NAMESPACE
            | PROCEDURAL_PRODUCER_HEAD_NAMESPACE
            | PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE
            | PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE
            | AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
            | AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
            | AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
    )
}

pub(super) fn validate_procedural_feedback_mutations(
    mutations: &[StoreEngineMutation],
    _preconditions: &[StoreJsonPrecondition],
    _current: &BackendTransactionState,
    _next: &BackendTransactionState,
    _authority: Option<&super::super::procedural_feedback::ProceduralMutationAuthorization>,
    _source_fences: &BTreeSet<String>,
) -> Result<()> {
    for mutation in mutations {
        if let StoreEngineMutation::PutJson { namespace, .. }
        | StoreEngineMutation::DeleteJson { namespace, .. } = mutation
        {
            if is_forbidden_ns(namespace) {
                return Err(Error::config_code(
                    "procedural_feedback_authority",
                    "unsupported_plane_on_esp",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn validate_procedural_application_ledgers(
    _request: &StoreTransactionRequest,
    current: &BackendTransactionState,
    next: &BackendTransactionState,
) -> Result<()> {
    if current
        .json
        .keys()
        .chain(next.json.keys())
        .any(|(ns, _)| ns == PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
    {
        return Err(Error::config_code(
            "procedural_feedback_application_ledger",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(())
}

pub(super) fn scoped_procedural_dependency_addresses(
    scoped_json: &BTreeMap<(String, String), Value>,
    _namespaces: &BTreeSet<&str>,
    _scope: &StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    if scoped_json.keys().any(|(ns, _)| is_forbidden_ns(ns)) {
        return Err(Error::config_code(
            "store_scoped_projection",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(Vec::new())
}

pub(crate) fn retained_feedback_transcript_keys(
    observed: &StoreScopedProjection,
    stage: &'static str,
) -> Result<BTreeSet<String>> {
    if observed
        .json_docs
        .iter()
        .any(|d| d.namespace == PROCEDURAL_FEEDBACK_JOB_NAMESPACE)
    {
        return Err(Error::config_code(stage, "unsupported_plane_on_esp"));
    }
    Ok(BTreeSet::new())
}
