//! Binding snapshot management, scope index maintenance, canonical SHA-256 IDs,
//! and single-`MemoryMutationReceipt` commit helpers for `governance_store`.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    monotonic_job_ts, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, PostTurnGovernanceBindingRevisionIndexV1,
    PostTurnGovernanceBindingRevisionRefV1, PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceJob, PostTurnGovernanceJobRefV2,
    PostTurnGovernanceReceiptV4, PostTurnGovernanceScopeIndexV4,
    MAX_POST_TURN_GOVERNANCE_BINDING_REVISIONS, MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS,
    POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};
use bm_core::{Error, Result};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{
    IdempotencySpec, MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition,
    StoreEventScope, WriteBatch,
};
use crate::storage::MemoryStorage;

use super::read_json_value;

pub(crate) fn completed_job_if_same_receipt(
    job: PostTurnGovernanceJob,
    expected: &PostTurnGovernanceReceiptV4,
) -> Result<PostTurnGovernanceJob> {
    if job.status != bm_core::memory::PostTurnGovernanceJobStatusV2::Succeeded {
        return Err(Error::conflict(
            "post_turn_governance_complete",
            "governance job is not in succeeded status",
        ));
    }
    let Some(actual) = job.receipt.as_ref() else {
        return Err(Error::config(
            "post_turn_governance_complete",
            "succeeded governance job is missing its receipt",
        ));
    };
    if actual.semantic_transaction_id == expected.semantic_transaction_id
        && actual.mutation_plan_digest == expected.mutation_plan_digest
        && actual.memory_post_image_digest == expected.memory_post_image_digest
        && actual.decision_summary == expected.decision_summary
        && actual.method_application == expected.method_application
    {
        return Ok(job);
    }
    Err(Error::conflict(
        "post_turn_governance_complete",
        "governance job already completed with a different semantic result",
    ))
}

pub(super) fn is_governance_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE | POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE
    )
}

pub(super) fn governance_sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

pub(crate) fn governance_completion_transaction_id(
    job_id: &str,
    lease_epoch: u64,
) -> Result<String> {
    if job_id.trim().is_empty() || lease_epoch == 0 {
        return Err(Error::invalid_input(
            "post_turn_governance_complete",
            "job id and lease epoch are required for transaction identity",
        ));
    }
    let encoded = bm_core::compact_runtime::json::to_vec(&(job_id, lease_epoch))
        .map_err(|e| Error::config("post_turn_governance_complete", e.to_string()))?;
    Ok(governance_sha256(&encoded))
}

pub(crate) fn governance_recovery_intent_digest(
    job_id: &str,
    operation_kind: MemoryMutationOperationKind,
    recovery_authority_key: &str,
    new_generation: u64,
) -> Result<String> {
    let operation_label = match operation_kind {
        MemoryMutationOperationKind::GovernanceCredentialRecovery => "credential",
        MemoryMutationOperationKind::GovernanceProviderPermissionRecovery => "permission",
        _ => {
            return Err(Error::config(
                "post_turn_governance_recovery_operation",
                "recovery intent requires an exact governance recovery operation kind",
            ));
        }
    };
    if job_id.trim().is_empty()
        || recovery_authority_key.trim().is_empty()
        || recovery_authority_key.trim() != recovery_authority_key
        || new_generation == 0
    {
        return Err(Error::invalid_input(
            "post_turn_governance_recovery_operation",
            "canonical recovery job, authority key, and generation are required",
        ));
    }
    let mut hasher = Sha256::new();
    hasher.update(b"post-turn-governance-recovery-intent-v1\0");
    hasher.update(operation_label.as_bytes());
    hasher.update(b"\0");
    hasher.update(job_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(recovery_authority_key.as_bytes());
    hasher.update(b"\0");
    hasher.update(new_generation.to_be_bytes());
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

pub(crate) fn governance_recovery_operation_identity(
    job: &PostTurnGovernanceJob,
    caller_operation_id: &str,
    actor_subject_id: &str,
    operation_kind: MemoryMutationOperationKind,
) -> Result<MemoryMutationOperationIdentity> {
    let mut hasher = Sha256::new();
    hasher.update(b"post-turn-governance-recovery-operation-v1\0");
    hasher.update(caller_operation_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(job.job_id.as_bytes());
    let effective_operation_id = format!("sha256:{:x}", hasher.finalize());
    MemoryMutationOperationIdentity::new(
        effective_operation_id,
        &job.identity.memory_space_id,
        &job.identity.mounted_subject_id,
        actor_subject_id,
        operation_kind,
    )
}

pub(super) use super::digest::merge_preconditions;

pub(crate) fn read_binding_revision_index_in_snapshot(
    snap: &dyn StorageSnapshot,
    binding_id: &str,
) -> Result<Option<PostTurnGovernanceBindingRevisionIndexV1>> {
    if binding_id.trim().is_empty() || binding_id.trim() != binding_id {
        return Err(Error::invalid_input(
            "post_turn_governance_binding_revision_index",
            "canonical binding identity is required",
        ));
    }
    let Some(index) = read_json_value::<PostTurnGovernanceBindingRevisionIndexV1>(
        snap,
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        binding_id,
        "post_turn_governance_binding_revision_index",
    )?
    else {
        return Ok(None);
    };
    index.validate()?;
    Ok(Some(index))
}

pub(crate) fn read_binding_snapshot_in_snapshot(
    snap: &dyn StorageSnapshot,
    binding_id: &str,
    binding_revision: u64,
) -> Result<Option<PostTurnGovernanceBindingSnapshotV1>> {
    if binding_id.trim().is_empty() || binding_revision == 0 {
        return Err(Error::invalid_input(
            "post_turn_governance_binding_snapshot",
            "binding identity and revision are required",
        ));
    }
    let key = format!("{binding_id}:{binding_revision}");
    let Some(snapshot) = read_json_value::<PostTurnGovernanceBindingSnapshotV1>(
        snap,
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        &key,
        "post_turn_governance_binding_snapshot",
    )?
    else {
        return Ok(None);
    };
    snapshot.validate()?;
    Ok(Some(snapshot))
}

pub(crate) fn read_job_in_snapshot(
    snap: &dyn StorageSnapshot,
    job_id: &str,
) -> Result<Option<PostTurnGovernanceJob>> {
    read_json_value(
        snap,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        job_id,
        "post_turn_governance_read",
    )
}

pub(crate) fn read_scope_index_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope_index_key: &str,
) -> Result<Option<PostTurnGovernanceScopeIndexV4>> {
    read_json_value(
        snap,
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        scope_index_key,
        "post_turn_governance_read",
    )
}

fn binding_snapshots_share_canonical_identity(
    existing: &PostTurnGovernanceBindingSnapshotV1,
    requested: &PostTurnGovernanceBindingSnapshotV1,
) -> bool {
    existing.binding_id == requested.binding_id
        && existing.binding_revision == requested.binding_revision
        && existing.canonical_digest == requested.canonical_digest
}

fn binding_snapshot_has_exact_revision_ref(
    snapshot: &PostTurnGovernanceBindingSnapshotV1,
    index: &PostTurnGovernanceBindingRevisionIndexV1,
) -> bool {
    index.binding_id == snapshot.binding_id
        && index.source_owner_id == snapshot.spec.source_owner_id
        && index.source_config_id == snapshot.spec.source_config_id
        && index.revisions.iter().any(|rev| {
            rev.binding_revision == snapshot.binding_revision
                && rev.canonical_digest == snapshot.canonical_digest
                && rev.created_at == snapshot.created_at
        })
}

pub(crate) fn ensure_binding_snapshot(
    storage: &MemoryStorage,
    runtime_budget: &RuntimeBudgetReport,
    snapshot: &PostTurnGovernanceBindingSnapshotV1,
    now_secs: u64,
) -> Result<PostTurnGovernanceBindingSnapshotV1> {
    runtime_budget
        .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
    snapshot.validate()?;
    let key = snapshot.storage_key();

    enum Plan {
        Existing(PostTurnGovernanceBindingSnapshotV1),
        Commit(WriteBatch),
    }

    let plan = storage.with_snapshot(|snap| {
        if let Some(existing) = read_binding_snapshot_in_snapshot(
            snap,
            &snapshot.binding_id,
            snapshot.binding_revision,
        )? {
            if binding_snapshots_share_canonical_identity(&existing, snapshot) {
                let index = read_binding_revision_index_in_snapshot(snap, &snapshot.binding_id)?;
                if index
                    .as_ref()
                    .is_some_and(|idx| binding_snapshot_has_exact_revision_ref(&existing, idx))
                {
                    return Ok(Plan::Existing(existing));
                }
                return Err(Error::config(
                    "post_turn_governance_binding_revision_index",
                    "binding snapshot lacks its exact revision index reference",
                ));
            }
            return Err(Error::conflict(
                "post_turn_governance_binding_snapshot",
                "immutable binding identity already has a different canonical snapshot",
            ));
        }
        let before_index = read_binding_revision_index_in_snapshot(snap, &snapshot.binding_id)?;
        let mut after_index = before_index
            .clone()
            .unwrap_or_else(|| PostTurnGovernanceBindingRevisionIndexV1::empty(snapshot));
        if after_index.binding_id != snapshot.binding_id
            || after_index.source_owner_id != snapshot.spec.source_owner_id
            || after_index.source_config_id != snapshot.spec.source_config_id
        {
            return Err(Error::config(
                "post_turn_governance_binding_revision_index",
                "binding revision index owner differs from the immutable snapshot",
            ));
        }
        let mut pruned = None;
        if after_index.revisions.len() >= MAX_POST_TURN_GOVERNANCE_BINDING_REVISIONS {
            let pos = after_index
                .revisions
                .iter()
                .position(|rev| !rev.referenced)
                .ok_or_else(|| {
                    Error::config(
                        "post_turn_governance_binding_retention_exhausted",
                        "all retained binding revisions are referenced by durable governance jobs",
                    )
                })?;
            pruned = Some(after_index.revisions.remove(pos));
        }
        after_index
            .revisions
            .push(PostTurnGovernanceBindingRevisionRefV1::from_snapshot(
                snapshot,
            ));
        after_index
            .revisions
            .compact_sort_by_key(|rev| rev.binding_revision);
        if before_index.is_some() {
            after_index.index_revision =
                after_index.index_revision.checked_add(1).ok_or_else(|| {
                    Error::config(
                        "post_turn_governance_binding_revision_index",
                        "binding revision index revision overflow",
                    )
                })?;
        }
        after_index.updated_at = monotonic_job_ts(now_secs, after_index.updated_at);
        after_index.validate()?;

        let mut preconditions = vec![
            Precondition::JsonAbsent {
                namespace: POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
                key: key.clone(),
            },
            json_precondition(
                POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
                &snapshot.binding_id,
                before_index.as_ref(),
            )?,
        ];
        let mut mutations = Vec::with_capacity(3);
        if let Some(pruned) = pruned {
            let pruned_key = format!("{}:{}", snapshot.binding_id, pruned.binding_revision);
            let before_snapshot = read_binding_snapshot_in_snapshot(
                snap,
                &snapshot.binding_id,
                pruned.binding_revision,
            )?
            .ok_or_else(|| {
                Error::config(
                    "post_turn_governance_binding_revision_index",
                    "binding revision index references a missing snapshot",
                )
            })?;
            if before_snapshot.canonical_digest != pruned.canonical_digest {
                return Err(Error::config(
                    "post_turn_governance_binding_revision_index",
                    "binding revision index digest differs from its snapshot",
                ));
            }
            preconditions.push(json_precondition(
                POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
                &pruned_key,
                Some(&before_snapshot),
            )?);
            mutations.push(Mutation::DeleteJson {
                namespace: POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
                key: pruned_key,
            });
        }
        mutations.push(put_json(
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            &key,
            to_value(snapshot, "post_turn_governance_binding_snapshot")?,
        ));
        mutations.push(put_json(
            POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
            &snapshot.binding_id,
            to_value(&after_index, "post_turn_governance_binding_revision_index")?,
        ));
        let mut batch = WriteBatch::new(format!(
            "post_turn_governance_binding_{}",
            snapshot.canonical_digest
        ));
        batch.preconditions = preconditions;
        batch.mutations = mutations;
        Ok(Plan::Commit(batch))
    })?;

    match plan {
        Plan::Existing(existing) => Ok(existing),
        Plan::Commit(batch) => match storage.commit(batch) {
            Ok(_) => Ok(snapshot.clone()),
            Err(Error::Conflict { .. }) => storage.with_snapshot(|snap| {
                let existing = read_binding_snapshot_in_snapshot(
                    snap,
                    &snapshot.binding_id,
                    snapshot.binding_revision,
                )?;
                let index = read_binding_revision_index_in_snapshot(snap, &snapshot.binding_id)?;
                if let Some(existing) = existing {
                    if binding_snapshots_share_canonical_identity(&existing, snapshot)
                        && index.as_ref().is_some_and(|idx| {
                            binding_snapshot_has_exact_revision_ref(&existing, idx)
                        })
                    {
                        return Ok(existing);
                    }
                    return Err(Error::conflict(
                        "post_turn_governance_binding_snapshot",
                        "immutable binding identity already has a different canonical snapshot",
                    ));
                }
                Err(Error::conflict(
                    "post_turn_governance_binding_snapshot",
                    "concurrent binding revision index update conflicted",
                ))
            }),
            Err(err) => Err(err),
        },
    }
}

pub(crate) fn append_binding_reference_mutation(
    snap: &dyn StorageSnapshot,
    execution_binding: &PostTurnGovernanceExecutionBindingV1,
    now_secs: u64,
    mutations: &mut Vec<Mutation>,
    preconditions: &mut Vec<Precondition>,
) -> Result<()> {
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = execution_binding
    else {
        return Ok(());
    };
    let snapshot = read_binding_snapshot_in_snapshot(snap, binding_id, *binding_revision)?
        .ok_or_else(|| {
            Error::config(
                "post_turn_governance_binding_reference",
                "bound governance job is missing its immutable binding snapshot",
            )
        })?;
    let before = read_binding_revision_index_in_snapshot(snap, binding_id)?.ok_or_else(|| {
        Error::config(
            "post_turn_governance_binding_reference",
            "bound governance job is missing its binding revision index",
        )
    })?;
    let mut after = before.clone();
    let revision = after
        .revisions
        .iter_mut()
        .find(|rev| rev.binding_revision == *binding_revision)
        .ok_or_else(|| {
            Error::config(
                "post_turn_governance_binding_reference",
                "binding revision index is missing the bound revision",
            )
        })?;
    if revision.canonical_digest != snapshot.canonical_digest {
        return Err(Error::config(
            "post_turn_governance_binding_reference",
            "binding revision index digest differs from the immutable snapshot",
        ));
    }
    merge_preconditions(
        preconditions,
        [
            json_precondition(
                POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
                &snapshot.storage_key(),
                Some(&snapshot),
            )?,
            json_precondition(
                POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
                binding_id,
                Some(&before),
            )?,
        ],
    )?;
    if revision.referenced {
        return Ok(());
    }
    revision.referenced = true;
    after.index_revision = after.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_binding_reference",
            "binding revision index revision overflow",
        )
    })?;
    after.updated_at = monotonic_job_ts(now_secs, after.updated_at);
    after.validate()?;
    mutations.push(put_json(
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        binding_id,
        to_value(&after, "post_turn_governance_binding_reference")?,
    ));
    Ok(())
}

pub(super) fn replace_scope_index_ref(
    index: &mut PostTurnGovernanceScopeIndexV4,
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    stage: &'static str,
) -> Result<()> {
    let reference = index
        .active_jobs
        .iter_mut()
        .find(|r| r.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the governance job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    *reference = PostTurnGovernanceJobRefV2::from_job(after_job);
    Ok(())
}

fn terminal_order(
    left: &PostTurnGovernanceJobRefV2,
    right: &PostTurnGovernanceJobRefV2,
) -> std::cmp::Ordering {
    right
        .updated_at
        .cmp(&left.updated_at)
        .then_with(|| left.job_id.cmp(&right.job_id))
}

pub(crate) fn outside_recent_terminal_window<'a>(
    candidate: &PostTurnGovernanceJobRefV2,
    retained: impl Iterator<Item = &'a PostTurnGovernanceJobRefV2>,
) -> bool {
    candidate.status.is_terminal()
        && retained
            .filter(|e| e.status.is_terminal() && terminal_order(e, candidate).is_lt())
            .take(MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS)
            .count()
            == MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS
}

pub(crate) fn append_terminal_ref(
    index: &mut PostTurnGovernanceScopeIndexV4,
    job: &PostTurnGovernanceJob,
    stage: &'static str,
) -> Result<()> {
    if !job.status.is_terminal() {
        return Err(Error::config(
            stage,
            "terminal index ref requires terminal job",
        ));
    }
    if index
        .recent_terminal_jobs
        .iter()
        .any(|r| r.job_id == job.job_id)
    {
        return Err(Error::conflict(
            stage,
            "scope index already contains the terminal governance job ref",
        ));
    }
    index
        .recent_terminal_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(job));
    index.recent_terminal_jobs.compact_sort_by(terminal_order);
    index
        .recent_terminal_jobs
        .truncate(MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS);
    Ok(())
}

pub(super) fn build_job_and_index_batch(
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    before_index: &PostTurnGovernanceScopeIndexV4,
    after_index: &PostTurnGovernanceScopeIndexV4,
    mut extra_mutations: Vec<Mutation>,
    mut extra_preconditions: Vec<Precondition>,
) -> Result<WriteBatch> {
    let stage = "post_turn_governance_transaction";
    let mut mutations = vec![
        put_json(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &after_job.job_id,
            to_value(after_job, stage)?,
        ),
        put_json(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &after_job.scope_index_key,
            to_value(after_index, stage)?,
        ),
    ];
    mutations.append(&mut extra_mutations);
    let mut preconditions = vec![
        json_precondition(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &before_job.job_id,
            Some(before_job),
        )?,
        json_precondition(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &before_job.scope_index_key,
            Some(before_index),
        )?,
    ];
    merge_preconditions(&mut preconditions, extra_preconditions.drain(..))?;
    let mut batch = WriteBatch::new(format!(
        "post_turn_governance_{}_{}",
        after_job.job_id, after_job.state_revision
    ));
    batch.preconditions = preconditions;
    batch.mutations = mutations;
    Ok(batch)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_recovery_batch(
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    before_index: &PostTurnGovernanceScopeIndexV4,
    after_index: &PostTurnGovernanceScopeIndexV4,
    caller_operation_id: &str,
    actor_subject_id: &str,
    operation_kind: MemoryMutationOperationKind,
    recovery_authority_key: &str,
    new_generation: u64,
    now_secs: u64,
) -> Result<WriteBatch> {
    let stage = "post_turn_governance_recovery_operation";
    let identity = governance_recovery_operation_identity(
        before_job,
        caller_operation_id,
        actor_subject_id,
        operation_kind,
    )?;
    let intent_digest = governance_recovery_intent_digest(
        &before_job.job_id,
        operation_kind,
        recovery_authority_key,
        new_generation,
    )?;
    let receipt_key = identity.storage_key();
    let tx_id = governance_sha256(format!("mor_{receipt_key}").as_bytes());
    let effect_digest = governance_sha256(
        &bm_core::compact_runtime::json::to_vec(&(
            "post_turn_governance_recovery_v1",
            &receipt_key,
            &after_job.job_id,
            after_job.state_revision,
        ))
        .map_err(|e| Error::config(stage, e.to_string()))?,
    );
    let receipt = MemoryMutationReceipt::new(
        identity,
        intent_digest.clone(),
        effect_digest,
        tx_id.clone(),
        MemoryMutationEffect::Changed,
        2,
        now_secs.max(1),
    )?;
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    let quota = runtime_budget
        .retention_quota_report()
        .mutation_operation_receipts;
    let event = MemoryStoreEvent::new(
        format!("post-turn-governance-recovery:{receipt_key}"),
        MemoryStoreEventKind::MemoryControl,
        scope,
        now_secs,
    )
    .with_plane(POST_TURN_GOVERNANCE_JOB_NAMESPACE)
    .with_record_key(&after_job.job_id);
    let mut batch = WriteBatch::new(tx_id).with_idempotency(IdempotencySpec {
        receipt_storage_key: receipt_key,
        intent_digest,
        receipt,
        quota: Some(quota),
        max_receipts: None,
    });
    batch.preconditions = vec![
        json_precondition(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &before_job.job_id,
            Some(before_job),
        )?,
        json_precondition(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &before_job.scope_index_key,
            Some(before_index),
        )?,
    ];
    batch.mutations = vec![
        put_json(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &after_job.job_id,
            to_value(after_job, stage)?,
        ),
        put_json(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &after_job.scope_index_key,
            to_value(after_index, stage)?,
        ),
        Mutation::AppendEvent(event),
    ];
    Ok(batch)
}

pub(super) fn to_value<T: Serialize>(value: &T, stage: &'static str) -> Result<Value> {
    bm_core::compact_runtime::json::to_value(value).map_err(|e| Error::config(stage, e.to_string()))
}

pub(super) fn json_precondition<T: Serialize>(
    namespace: &str,
    key: &str,
    value: Option<&T>,
) -> Result<Precondition> {
    match value {
        Some(v) => Ok(Precondition::JsonExact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            expected: to_value(v, "post_turn_governance_transaction")?,
        }),
        None => Ok(Precondition::JsonAbsent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        }),
    }
}

pub(super) fn put_json(namespace: &str, key: &str, value: Value) -> Mutation {
    Mutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value,
    }
}
