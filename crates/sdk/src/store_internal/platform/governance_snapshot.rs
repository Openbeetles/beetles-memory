//! Verify a stored governance row against its exact authorities, in either a
//! replay image or a pinned SQLite read transaction. Every edge is checked in
//! both directions as the caller visits the corresponding rows.
use super::*;

pub(crate) const STAGE: &str = "post_turn_governance_closure";

pub(crate) fn owns(namespace: &str) -> bool {
    matches!(
        namespace,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE
            | POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE
            | POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE
            | POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE
    )
}

fn decode<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value(v).map_err(|e| Error::config(STAGE, e.to_string()))
}
fn issue(s: &'static str) -> Error {
    Error::config_code(STAGE, s)
}

pub(crate) fn verify(
    namespace: &str,
    key: &str,
    value: serde_json::Value,
    mut read: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    let mut required =
        |ns: &str, key: &str| read(ns, key)?.ok_or_else(|| issue("missing_governance_authority"));
    match namespace {
        POST_TURN_GOVERNANCE_JOB_NAMESPACE => {
            let job: PostTurnGovernanceJob = decode(value)?;
            job.validate()?;
            if job.job_id != key {
                return Err(issue("invalid_governance_job_key"));
            }
            let index: PostTurnGovernanceScopeIndexV4 = decode(required(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &job.scope_index_key,
            )?)?;
            let expected = PostTurnGovernanceJobRefV2::from_job(&job);
            let mut references = index
                .active_jobs
                .iter()
                .chain(&index.recent_terminal_jobs)
                .filter(|r| r.job_id == job.job_id);
            let first = references.next();
            let evicted = first.is_none()
                && super::super::post_turn_governance::outside_recent_terminal_window(
                    &expected,
                    index.recent_terminal_jobs.iter(),
                );
            if !evicted && (first != Some(&expected) || references.next().is_some()) {
                return Err(issue("governance_job_scope_reference_mismatch"));
            }
            if let PostTurnGovernanceExecutionBindingV1::Bound {
                binding_id,
                binding_revision,
            } = &job.execution_binding
            {
                let snapshot: PostTurnGovernanceBindingSnapshotV1 = decode(required(
                    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
                    &format!("{binding_id}:{binding_revision}"),
                )?)?;
                let index: PostTurnGovernanceBindingRevisionIndexV1 = decode(required(
                    POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
                    binding_id,
                )?)?;
                if !index.revisions.iter().any(|r| {
                    r.binding_revision == *binding_revision
                        && r.canonical_digest == snapshot.canonical_digest
                        && r.referenced
                }) {
                    return Err(issue("governance_binding_reference_mismatch"));
                }
            }
        }
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE => {
            let index: PostTurnGovernanceScopeIndexV4 = decode(value)?;
            index.validate()?;
            if index.scope_index_key != key {
                return Err(issue("invalid_governance_scope_key"));
            }
            for r in index.active_jobs.iter().chain(&index.recent_terminal_jobs) {
                let job: PostTurnGovernanceJob =
                    decode(required(POST_TURN_GOVERNANCE_JOB_NAMESPACE, &r.job_id)?)?;
                if job.scope_index_key != key || r != &PostTurnGovernanceJobRefV2::from_job(&job) {
                    return Err(issue("governance_scope_job_reference_mismatch"));
                }
            }
        }
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE => {
            let snapshot: PostTurnGovernanceBindingSnapshotV1 = decode(value)?;
            snapshot.validate()?;
            if snapshot.storage_key() != key {
                return Err(issue("invalid_binding_snapshot_key"));
            }
            let index: PostTurnGovernanceBindingRevisionIndexV1 = decode(required(
                POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
                &snapshot.binding_id,
            )?)?;
            if !index.revisions.iter().any(|r| {
                r.binding_revision == snapshot.binding_revision
                    && r.canonical_digest == snapshot.canonical_digest
            }) {
                return Err(issue("governance_binding_index_mismatch"));
            }
        }
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE => {
            let index: PostTurnGovernanceBindingRevisionIndexV1 = decode(value)?;
            index.validate()?;
            if index.binding_id != key {
                return Err(issue("invalid_binding_index_key"));
            }
            for revision in index.revisions {
                required(
                    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
                    &format!("{key}:{}", revision.binding_revision),
                )?;
            }
        }
        _ => return Err(issue("unsupported_governance_lane")),
    }
    Ok(())
}
