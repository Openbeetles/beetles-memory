#![allow(unused_imports)]
#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

#[cfg(not(feature = "target-esp"))]
mod governed_method_source;

#[cfg_attr(
    feature = "target-esp",
    path = "post_turn_governance/method_source_esp.rs"
)]
mod method_source;

#[cfg(not(feature = "target-esp"))]
pub(crate) use governed_method_source::{
    verify_governed_method_material_sources, verify_governed_producer_sources,
};

#[cfg(feature = "target-esp")]
pub(crate) use method_source::{
    verify_governed_method_material_sources, verify_governed_producer_sources,
};

pub(crate) use method_source::{
    dependencies as method_source_dependencies, derive_method_application,
    validate_semantic_method_completion, verify_semantic_method_application,
    verify_semantic_method_source,
};

use bm_core::memory::{
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, PostTurnGovernanceAttemptAuthorityV3,
    PostTurnGovernanceBindingRevisionIndexV1, PostTurnGovernanceBindingRevisionRefV1,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceDecisionSummaryV1,
    PostTurnGovernanceErrorClassV2, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceExecutionBlockAuthorityV1, PostTurnGovernanceFailureCode,
    PostTurnGovernanceFailureStage, PostTurnGovernanceJob, PostTurnGovernanceJobRefV2,
    PostTurnGovernanceJobStatusV2, PostTurnGovernanceReceiptV4,
    PostTurnGovernanceReconciliationCursorV1, PostTurnGovernanceScopeIndexV4,
    MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS, MAX_POST_TURN_GOVERNANCE_BINDING_REVISIONS,
    MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};

use bm_core::{Error, Result};

use sha2::{Digest, Sha256};

use std::collections::BTreeSet;

use crate::{
    MemoryStoreEventKind, RuntimeBudgetReport, StoreBlobPrecondition, StoreEventScope,
    StoreJsonPrecondition, StoreMutation, StoreMutationBatch,
};

use super::schema::{
    is_relationship_source_protected_json_namespace, is_subject_soul_protected_json_namespace,
};

use super::subject_soul::{
    SubjectSoulStoreFailure, SubjectSoulStoreMutationOutcome, SubjectSoulStoreMutationPlan,
};

use super::{StoreMutationOperationOutcome, StoreMutationOperationPlan, StorePlatform};

const GOVERNANCE_RETRY_BASE_SECS: u64 = 5;

const GOVERNANCE_RETRY_MAX_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GovernanceIntentEnsureOutcome {
    Created,
    AlreadyPresent,
}

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
fn ensure_governance_intent(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job: &PostTurnGovernanceJob,
    now_secs: u64,
) -> Result<GovernanceIntentEnsureOutcome> {
    let (outcome, _) = super::procedural_feedback::ensure_post_turn_learning_intents(
        platform,
        scope,
        runtime_budget,
        job,
        None,
        now_secs,
        &[],
    )?;
    Ok(outcome)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GovernanceRecoveryOutcome {
    pub(crate) job: PostTurnGovernanceJob,
    pub(crate) replayed: bool,
}

pub(crate) fn governance_recovery_operation_was_committed(
    platform: &StorePlatform,
    job: &PostTurnGovernanceJob,
    caller_operation_id: &str,
    actor_subject_id: &str,
    operation_kind: MemoryMutationOperationKind,
    recovery_authority_key: &str,
    new_generation: u64,
) -> Result<bool> {
    let identity = governance_recovery_operation_identity(
        job,
        caller_operation_id,
        actor_subject_id,
        operation_kind,
    )?;
    let mut docs = platform
        .read_json_docs_by_keys(MEMORY_MUTATION_RECEIPT_NAMESPACE, &[identity.storage_key()])?;
    let Some(doc) = docs.pop() else {
        return Ok(false);
    };
    let receipt = bm_core::compact_runtime::json::from_value::<MemoryMutationReceipt>(doc.value)
        .map_err(|error| {
            Error::config("post_turn_governance_recovery_operation", error.to_string())
        })?;
    receipt.classify_replay(
        &identity,
        &governance_recovery_intent_digest(
            &job.job_id,
            operation_kind,
            recovery_authority_key,
            new_generation,
        )?,
    )?;
    Ok(true)
}

pub(crate) fn reconcile_governance_intents(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    jobs: &[PostTurnGovernanceJob],
    cursor_source: &bm_core::memory::TranscriptTurnRecord,
    now_secs: u64,
) -> Result<usize> {
    let identity = &bm_core::memory::PostTurnGovernanceIdentityV2::new(
        &scope.memory_space_id,
        &scope.subject_id,
        &scope.channel,
        &scope.chat_id,
        &cursor_source.key.conversation_id,
        &cursor_source.turn_id,
    )?;
    if cursor_source.key.memory_space_id != scope.memory_space_id
        || cursor_source.subject != scope.subject_id
        || cursor_source.key.channel_id != scope.channel
    {
        return Err(Error::config(
            "post_turn_governance_reconcile",
            "cursor source crosses exact scope",
        ));
    }
    let cursor_sequence = cursor_source.sequence;
    let cursor_turn_id = &cursor_source.turn_id;
    let scope_index_key = identity.scope_id();
    let before_index = read_scope_index(platform, &scope_index_key)?;
    let mut after_index = before_index
        .clone()
        .unwrap_or_else(|| PostTurnGovernanceScopeIndexV4::empty(identity, now_secs));
    if after_index.recent_terminal_jobs.len() >= MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS {
        return Err(Error::config(
            "post_turn_governance_reconcile",
            "exact governance scope terminal-receipt retention is exhausted",
        ));
    }
    if after_index
        .reconciliation_cursor(&identity.conversation_id)
        .is_some_and(|cursor| cursor_sequence <= cursor.sequence)
    {
        return Err(Error::conflict(
            "post_turn_governance_reconcile",
            "reconciliation cursor must advance monotonically",
        ));
    }

    let mut preconditions = vec![json_precondition(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        &scope_index_key,
        before_index.as_ref(),
    )?];
    let mut mutations = Vec::new();
    preconditions.push(StoreJsonPrecondition::Exact {
        namespace: "conversation_transcript".to_string(),
        key: super::transcript_turn_storage_key(
            &cursor_source.key,
            &cursor_source.subject,
            &cursor_source.turn_id,
        ),
        value: bm_core::compact_runtime::json::to_value(cursor_source).map_err(|_| {
            Error::config(
                "post_turn_governance_reconcile",
                "cursor source cannot be encoded",
            )
        })?,
    });
    let mut referenced_bindings = BTreeSet::new();
    let mut created = 0usize;
    for job in jobs {
        job.validate()?;
        if job.scope_index_key != scope_index_key
            || job.identity.memory_space_id != identity.memory_space_id
            || job.identity.mounted_subject_id != identity.mounted_subject_id
            || job.identity.channel_id != identity.channel_id
            || job.identity.chat_id != identity.chat_id
            || job.identity.conversation_id != identity.conversation_id
        {
            return Err(Error::invalid_input(
                "post_turn_governance_reconcile",
                "reconciliation page crosses its exact governance scope",
            ));
        }
        let existing = read_job(platform, &job.job_id)?;
        match existing.as_ref() {
            Some(existing)
                if existing.identity == job.identity
                    && existing.transcript_sequence == job.transcript_sequence
                    && existing.transcript_digest == job.transcript_digest =>
            {
                preconditions.push(json_precondition(
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                    &job.job_id,
                    Some(existing),
                )?);
                if existing.status.is_active() {
                    match after_index
                        .active_jobs
                        .iter()
                        .find(|reference| reference.job_id == existing.job_id)
                    {
                        Some(reference)
                            if reference.state_revision == existing.state_revision
                                && reference.status == existing.status => {}
                        Some(_) => {
                            return Err(Error::conflict(
                                "post_turn_governance_reconcile",
                                "scope index ref differs from governance job authority",
                            ));
                        }
                        None => after_index
                            .active_jobs
                            .push(PostTurnGovernanceJobRefV2::from_job(existing)),
                    }
                }
            }
            Some(_) => {
                return Err(Error::conflict(
                    "post_turn_governance_reconcile",
                    "deterministic job identity has divergent transcript authority",
                ));
            }
            None => {
                merge_completion_preconditions(
                    &mut preconditions,
                    vec![
                        super::procedural_feedback::semantic_learning_transcript_precondition(
                            platform, job,
                        )?,
                    ],
                )?;
                preconditions.push(StoreJsonPrecondition::Absent {
                    namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                    key: job.job_id.clone(),
                });
                mutations.push(put_json(
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                    &job.job_id,
                    bm_core::compact_runtime::json::to_value(job).map_err(|error| {
                        Error::config("post_turn_governance_reconcile", error.to_string())
                    })?,
                ));
                after_index
                    .active_jobs
                    .push(PostTurnGovernanceJobRefV2::from_job(job));
                if let PostTurnGovernanceExecutionBindingV1::Bound {
                    binding_id,
                    binding_revision,
                } = &job.execution_binding
                {
                    referenced_bindings.insert((binding_id.clone(), *binding_revision));
                }
                created = created.saturating_add(1);
            }
        }
        if after_index.active_jobs.len() > MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS {
            return Err(Error::config(
                "post_turn_governance_reconcile",
                "exact governance scope active-job budget is exhausted",
            ));
        }
    }

    after_index.active_jobs.compact_sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.job_id.cmp(&right.job_id))
    });
    after_index.set_reconciliation_cursor(PostTurnGovernanceReconciliationCursorV1 {
        conversation_id: identity.conversation_id.clone(),
        sequence: cursor_sequence,
        turn_id: cursor_turn_id.clone(),
    })?;
    if before_index.is_some() {
        after_index.index_revision =
            after_index.index_revision.checked_add(1).ok_or_else(|| {
                Error::config(
                    "post_turn_governance_reconcile",
                    "governance scope index revision overflow",
                )
            })?;
    }
    after_index.updated_at = now_secs;
    after_index.validate()?;
    for (binding_id, binding_revision) in referenced_bindings {
        let binding = PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id,
            binding_revision,
        };
        append_binding_reference_mutation(
            platform,
            &binding,
            now_secs,
            &mut mutations,
            &mut preconditions,
        )?;
    }
    mutations.push(put_json(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        &scope_index_key,
        bm_core::compact_runtime::json::to_value(&after_index)
            .map_err(|error| Error::config("post_turn_governance_reconcile", error.to_string()))?,
    ));
    platform.commit_governed_memory_transaction_with_runtime_budget_at(
        StoreMutationBatch {
            transaction_id: format!(
                "post_turn_governance_reconcile_{}_{}",
                scope_index_key, cursor_sequence
            ),
            operation: "post_turn.governance.reconcile".to_string(),
            scope,
            mutations,
        },
        &preconditions,
        runtime_budget,
        now_secs,
    )?;
    Ok(created)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn claim_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_until: u64,
    authority: PostTurnGovernanceAttemptAuthorityV3,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    authority.validate()?;
    if lease_owner.trim().is_empty() || lease_until <= now_secs {
        return Err(Error::invalid_input(
            "post_turn_governance_claim",
            "lease owner and future lease deadline are required",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_claim", "governance job not found")
    })?;
    if before_job.status == PostTurnGovernanceJobStatusV2::Leased
        && before_job.lease_until.is_some_and(|until| until > now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_claim",
            "governance job already has an active lease",
        ));
    }
    if before_job.status.is_terminal() || before_job.attempt_count >= before_job.max_attempts {
        return Err(Error::conflict(
            "post_turn_governance_claim",
            "governance job is not claimable",
        ));
    }
    let unbound_adoption = before_job.status == PostTurnGovernanceJobStatusV2::BlockedConfiguration
        && before_job.execution_binding == PostTurnGovernanceExecutionBindingV1::Unbound
        && before_job.attempt_authority.is_none()
        && before_job
            .execution_block_authority
            .as_ref()
            .is_some_and(|block| {
                block.typed_block_reason
                    == bm_core::memory::PostTurnGovernanceExecutionBlockReasonV1::BindingUnavailable
            });
    if (matches!(
        before_job.status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
            | PostTurnGovernanceJobStatusV2::BlockedCapability
            | PostTurnGovernanceJobStatusV2::BlockedPolicy
    ) && !unbound_adoption)
        || before_job
            .next_attempt_at
            .is_some_and(|eligible_at| eligible_at > now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_claim",
            "governance job is not yet eligible for claim",
        ));
    }
    if let Some(pinned) = before_job.attempt_authority.as_ref() {
        if pinned != &authority {
            return Err(Error::conflict(
                "post_turn_governance_claim",
                "retry attempt authority differs from the first claim",
            ));
        }
    }
    match &before_job.execution_binding {
        PostTurnGovernanceExecutionBindingV1::Unbound => {}
        PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id,
            binding_revision,
        } if binding_id == &authority.binding_id
            && *binding_revision == authority.binding_revision => {}
        _ => {
            return Err(Error::conflict(
                "post_turn_governance_claim",
                "execution binding differs from the durable job authority",
            ));
        }
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_claim",
                "governance job is missing its exact scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::Leased;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config("post_turn_governance_claim", "job state revision overflow")
    })?;
    after_job.attempt_count = after_job
        .attempt_count
        .checked_add(1)
        .ok_or_else(|| Error::config("post_turn_governance_claim", "job attempt count overflow"))?;
    after_job.lease_epoch = after_job
        .lease_epoch
        .checked_add(1)
        .ok_or_else(|| Error::config("post_turn_governance_claim", "job lease epoch overflow"))?;
    after_job.lease_owner = Some(lease_owner.to_string());
    after_job.lease_until = Some(lease_until);
    after_job.next_attempt_at = None;
    after_job.execution_binding = PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id: authority.binding_id.clone(),
        binding_revision: authority.binding_revision,
    };
    after_job.attempt_authority = Some(authority);
    after_job.execution_block_authority = None;
    after_job.blocking_reason = None;
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_claim",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_claim",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;

    let mut extra_mutations = Vec::new();
    let mut extra_preconditions = Vec::new();
    if before_job.execution_binding == PostTurnGovernanceExecutionBindingV1::Unbound {
        append_binding_reference_mutation(
            platform,
            &after_job.execution_binding,
            now_secs,
            &mut extra_mutations,
            &mut extra_preconditions,
        )?;
    }
    commit_job_and_index_with_extra(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.claim",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        extra_mutations,
        extra_preconditions,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn renew_governance_job_lease(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    lease_until: u64,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_renew", "governance job not found")
    })?;
    if before_job.status != PostTurnGovernanceJobStatusV2::Leased
        || before_job.lease_owner.as_deref() != Some(lease_owner)
        || before_job.lease_epoch != lease_epoch
        || before_job.lease_until.is_none_or(|until| until <= now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_renew",
            "renew authority differs from the active unexpired lease",
        ));
    }
    if lease_until <= before_job.lease_until.unwrap_or(0) {
        return Err(Error::invalid_input(
            "post_turn_governance_renew",
            "renewed lease deadline must strictly extend the current lease",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_renew",
                "governance job is missing its exact scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config("post_turn_governance_renew", "job state revision overflow")
    })?;
    after_job.lease_until = Some(lease_until);
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_renew",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_renew",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.renew",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn retry_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    error_class: PostTurnGovernanceErrorClassV2,
    failure_stage: PostTurnGovernanceFailureStage,
    failure_code: PostTurnGovernanceFailureCode,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    if !error_class.is_retryable() {
        return Err(Error::invalid_input(
            "post_turn_governance_retry",
            "non-retryable errors must use a terminal transition",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_retry", "governance job not found")
    })?;
    if before_job.status != PostTurnGovernanceJobStatusV2::Leased
        || before_job.lease_owner.as_deref() != Some(lease_owner)
        || before_job.lease_epoch != lease_epoch
        || before_job.lease_until.is_none_or(|until| until <= now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_retry",
            "retry authority differs from the active lease",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_retry",
                "governance job is missing its exact scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config("post_turn_governance_retry", "job state revision overflow")
    })?;
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.execution_block_authority = None;
    after_job.last_error_class = Some(error_class);
    after_job.last_failure_stage = Some(failure_stage);
    after_job.last_failure_code = Some(failure_code);
    after_job.updated_at = now_secs;
    let exhausted = after_job.attempt_count >= after_job.max_attempts;
    if exhausted {
        after_job.status = PostTurnGovernanceJobStatusV2::DeadLetter;
        after_job.next_attempt_at = None;
        after_job.blocking_reason = Some("retry_attempts_exhausted".to_string());
        after_job.terminal_at = Some(now_secs);
    } else {
        let exponent = after_job.attempt_count.saturating_sub(1).min(31);
        let delay = GOVERNANCE_RETRY_BASE_SECS
            .saturating_mul(1_u64 << exponent)
            .min(GOVERNANCE_RETRY_MAX_SECS);
        after_job.status = PostTurnGovernanceJobStatusV2::RetryWaiting;
        after_job.next_attempt_at = Some(now_secs.saturating_add(delay));
        after_job.blocking_reason = Some("retry_backoff".to_string());
        after_job.terminal_at = None;
    }
    after_job.validate()?;

    let mut after_index = before_index.clone();
    if exhausted {
        let reference = after_index
            .active_jobs
            .iter()
            .find(|reference| reference.job_id == before_job.job_id)
            .ok_or_else(|| {
                Error::config(
                    "post_turn_governance_retry",
                    "scope index is missing the governance job ref",
                )
            })?;
        if reference.state_revision != before_job.state_revision {
            return Err(Error::conflict(
                "post_turn_governance_retry",
                "scope index job revision differs from job authority",
            ));
        }
        after_index
            .active_jobs
            .retain(|reference| reference.job_id != before_job.job_id);
        append_terminal_ref(&mut after_index, &after_job, "post_turn_governance_retry")?;
    } else {
        replace_scope_index_ref(
            &mut after_index,
            &before_job,
            &after_job,
            "post_turn_governance_retry",
        )?;
    }
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_retry",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.retry",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn block_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    status: PostTurnGovernanceJobStatusV2,
    reason: &str,
    execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    if !matches!(
        status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
            | PostTurnGovernanceJobStatusV2::BlockedCapability
            | PostTurnGovernanceJobStatusV2::BlockedPolicy
    ) || reason.trim().is_empty()
    {
        return Err(Error::invalid_input(
            "post_turn_governance_block",
            "typed blocked status and reason are required",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_block", "governance job not found")
    })?;
    if before_job.status == status && before_job.blocking_reason.as_deref() == Some(reason) {
        return Ok(before_job);
    }
    if before_job.status.is_terminal() || before_job.status == PostTurnGovernanceJobStatusV2::Leased
    {
        return Err(Error::conflict(
            "post_turn_governance_block",
            "leased or terminal governance job cannot be blocked",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_block",
                "governance job is missing its runtime scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = status;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config("post_turn_governance_block", "job state revision overflow")
    })?;
    after_job.next_attempt_at = None;
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.execution_block_authority = execution_block_authority;
    after_job.blocking_reason = Some(reason.to_string());
    after_job.last_error_class = None;
    after_job.last_failure_stage = None;
    after_job.last_failure_code = None;
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_block",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_block",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.block",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn block_claimed_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    status: PostTurnGovernanceJobStatusV2,
    reason: &str,
    execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    if !matches!(
        status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
            | PostTurnGovernanceJobStatusV2::BlockedCapability
            | PostTurnGovernanceJobStatusV2::BlockedPolicy
    ) || reason.trim().is_empty()
    {
        return Err(Error::invalid_input(
            "post_turn_governance_block_claimed",
            "typed blocked status and reason are required",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found(
            "post_turn_governance_block_claimed",
            "governance job not found",
        )
    })?;
    if before_job.status != PostTurnGovernanceJobStatusV2::Leased
        || before_job.lease_owner.as_deref() != Some(lease_owner)
        || before_job.lease_epoch != lease_epoch
        || before_job.lease_until.is_none_or(|until| until <= now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_block_claimed",
            "blocked authority differs from the active lease",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_block_claimed",
                "governance job is missing its runtime scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = status;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_block_claimed",
            "job state revision overflow",
        )
    })?;
    after_job.next_attempt_at = None;
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.execution_block_authority = execution_block_authority;
    after_job.blocking_reason = Some(reason.to_string());
    after_job.last_error_class = None;
    after_job.last_failure_stage = None;
    after_job.last_failure_code = None;
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_block_claimed",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_block_claimed",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.block_claimed",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

pub(crate) fn resume_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_resume", "governance job not found")
    })?;
    if !matches!(
        before_job.status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
            | PostTurnGovernanceJobStatusV2::BlockedCapability
            | PostTurnGovernanceJobStatusV2::BlockedPolicy
    ) {
        return Err(Error::conflict(
            "post_turn_governance_resume",
            "only a blocked governance job can be resumed",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_resume",
                "governance job is missing its runtime scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::Pending;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config("post_turn_governance_resume", "job state revision overflow")
    })?;
    after_job.next_attempt_at = Some(now_secs);
    after_job.execution_block_authority = None;
    after_job.blocking_reason = None;
    after_job.last_error_class = None;
    after_job.last_failure_stage = None;
    after_job.last_failure_code = None;
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_resume",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_resume",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.resume",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resume_governance_job_for_credential(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    credential_ref_safe_id: &str,
    new_generation: u64,
    operation_id: &str,
    actor_subject_id: &str,
    now_secs: u64,
) -> Result<GovernanceRecoveryOutcome> {
    if credential_ref_safe_id.trim().is_empty()
        || new_generation == 0
        || operation_id.trim().is_empty()
        || operation_id.trim() != operation_id
    {
        return Err(Error::invalid_input(
            "post_turn_governance_credential_resume",
            "safe credential identity, generation, and operation id are required",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found(
            "post_turn_governance_credential_resume",
            "governance job not found",
        )
    })?;
    let block = before_job
        .execution_block_authority
        .as_ref()
        .ok_or_else(|| {
            Error::conflict(
                "post_turn_governance_credential_resume",
                "governance job has no durable execution block authority",
            )
        })?;
    if before_job.status != PostTurnGovernanceJobStatusV2::BlockedConfiguration
        || !block.typed_block_reason.is_credential_scoped()
        || block.credential_ref_safe_id.as_deref() != Some(credential_ref_safe_id)
        || block
            .credential_generation
            .is_some_and(|generation| new_generation <= generation)
    {
        return Err(Error::conflict(
            "post_turn_governance_credential_resume",
            "credential recovery authority does not advance the exact blocked generation",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_credential_resume",
                "governance job is missing its exact scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::Pending;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_credential_resume",
            "job state revision overflow",
        )
    })?;
    after_job.next_attempt_at = Some(now_secs);
    after_job.execution_block_authority = None;
    after_job.blocking_reason = None;
    after_job.last_error_class = None;
    after_job.last_failure_stage = None;
    after_job.last_failure_code = None;
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_credential_resume",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_credential_resume",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    let replayed = commit_recovery_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.credential_resume",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        operation_id,
        actor_subject_id,
        MemoryMutationOperationKind::GovernanceCredentialRecovery,
        credential_ref_safe_id,
        new_generation,
        now_secs,
    )?;
    Ok(GovernanceRecoveryOutcome {
        job: read_job(platform, &after_job.job_id)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_credential_resume",
                "recovered governance job disappeared after operation commit",
            )
        })?,
        replayed,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resume_governance_job_for_provider_permission(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    binding_id: &str,
    binding_revision: u64,
    new_generation: u64,
    operation_id: &str,
    actor_subject_id: &str,
    now_secs: u64,
) -> Result<GovernanceRecoveryOutcome> {
    if binding_id.trim().is_empty()
        || binding_id.trim() != binding_id
        || binding_revision == 0
        || new_generation == 0
        || operation_id.trim().is_empty()
        || operation_id.trim() != operation_id
    {
        return Err(Error::invalid_input(
            "post_turn_governance_permission_resume",
            "exact binding, advanced permission generation, and operation id are required",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found(
            "post_turn_governance_permission_resume",
            "governance job not found",
        )
    })?;
    let block = before_job
        .execution_block_authority
        .as_ref()
        .ok_or_else(|| {
            Error::conflict(
                "post_turn_governance_permission_resume",
                "governance job has no durable execution block authority",
            )
        })?;
    if before_job.status != PostTurnGovernanceJobStatusV2::BlockedPolicy
        || block.typed_block_reason
            != bm_core::memory::PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied
        || block.binding_id.as_deref() != Some(binding_id)
        || block.binding_revision != Some(binding_revision)
        || block
            .provider_permission_generation
            .is_none_or(|generation| new_generation <= generation)
        || before_job
            .last_provider_permission_recovery_generation
            .is_some_and(|generation| new_generation <= generation)
    {
        return Err(Error::conflict(
            "post_turn_governance_permission_resume",
            "permission recovery authority does not advance the exact blocked binding generation",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_permission_resume",
                "governance job is missing its exact scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::Pending;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_permission_resume",
            "job state revision overflow",
        )
    })?;
    after_job.next_attempt_at = Some(now_secs);
    after_job.execution_block_authority = None;
    after_job.last_provider_permission_recovery_generation = Some(new_generation);
    after_job.blocking_reason = None;
    after_job.last_error_class = None;
    after_job.last_failure_stage = None;
    after_job.last_failure_code = None;
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_permission_resume",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_permission_resume",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    let replayed = commit_recovery_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.permission_resume",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        operation_id,
        actor_subject_id,
        MemoryMutationOperationKind::GovernanceProviderPermissionRecovery,
        binding_id,
        new_generation,
        now_secs,
    )?;
    Ok(GovernanceRecoveryOutcome {
        job: read_job(platform, &after_job.job_id)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_permission_resume",
                "recovered governance job disappeared after operation commit",
            )
        })?,
        replayed,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dead_letter_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    error_class: PostTurnGovernanceErrorClassV2,
    failure_stage: PostTurnGovernanceFailureStage,
    failure_code: PostTurnGovernanceFailureCode,
    reason: &str,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    if error_class.is_retryable() || reason.trim().is_empty() {
        return Err(Error::invalid_input(
            "post_turn_governance_fail",
            "non-retryable error class and reason are required",
        ));
    }
    let before_job = read_job(platform, job_id)?
        .ok_or_else(|| Error::not_found("post_turn_governance_fail", "governance job not found"))?;
    if before_job.status != PostTurnGovernanceJobStatusV2::Leased
        || before_job.lease_owner.as_deref() != Some(lease_owner)
        || before_job.lease_epoch != lease_epoch
        || before_job.lease_until.is_none_or(|until| until <= now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_fail",
            "failure authority differs from the active lease",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_fail",
                "governance job is missing its runtime scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::DeadLetter;
    after_job.state_revision = after_job
        .state_revision
        .checked_add(1)
        .ok_or_else(|| Error::config("post_turn_governance_fail", "job state revision overflow"))?;
    after_job.next_attempt_at = None;
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.execution_block_authority = None;
    after_job.last_error_class = Some(error_class);
    after_job.last_failure_stage = Some(failure_stage);
    after_job.last_failure_code = Some(failure_code);
    after_job.blocking_reason = Some(reason.to_string());
    after_job.updated_at = now_secs;
    after_job.terminal_at = Some(now_secs);
    after_job.validate()?;

    let mut after_index = before_index.clone();
    let reference = after_index
        .active_jobs
        .iter()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| {
            Error::config(
                "post_turn_governance_fail",
                "runtime scope index is missing the governance job ref",
            )
        })?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            "post_turn_governance_fail",
            "runtime scope index job revision differs from job authority",
        ));
    }
    after_index
        .active_jobs
        .retain(|reference| reference.job_id != before_job.job_id);
    append_terminal_ref(&mut after_index, &after_job, "post_turn_governance_fail")?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_fail",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;
    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.fail",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

pub(crate) fn cancel_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    reason: &str,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    if reason.trim().is_empty() {
        return Err(Error::invalid_input(
            "post_turn_governance_cancel",
            "cancellation reason is required",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_cancel", "governance job not found")
    })?;
    if before_job.status.is_terminal() {
        return Ok(before_job);
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_cancel",
                "governance job is missing its exact scope index",
            )
        })?;
    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::Cancelled;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config("post_turn_governance_cancel", "job state revision overflow")
    })?;
    after_job.next_attempt_at = None;
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.execution_block_authority = None;
    after_job.blocking_reason = Some(reason.to_string());
    after_job.last_error_class = None;
    after_job.last_failure_stage = None;
    after_job.last_failure_code = None;
    after_job.terminal_at = Some(now_secs);
    after_job.updated_at = now_secs;
    after_job.validate()?;

    let mut after_index = before_index.clone();
    let reference = after_index
        .active_jobs
        .iter()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| {
            Error::config(
                "post_turn_governance_cancel",
                "scope index is missing the governance job ref",
            )
        })?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            "post_turn_governance_cancel",
            "scope index job revision differs from job authority",
        ));
    }
    after_index
        .active_jobs
        .retain(|reference| reference.job_id != before_job.job_id);
    append_terminal_ref(&mut after_index, &after_job, "post_turn_governance_cancel")?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_cancel",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;

    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.cancel",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
fn plan_governance_job_completion(
    platform: &StorePlatform,
    scope: StoreEventScope,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    decision_summary: PostTurnGovernanceDecisionSummaryV1,
    mut memory_mutations: Vec<StoreMutation>,
    mut memory_preconditions: Vec<StoreJsonPrecondition>,
    now_secs: u64,
) -> Result<GovernanceCompletionPlan> {
    if job_id.trim().is_empty() || lease_owner.trim().is_empty() || lease_epoch == 0 {
        return Err(Error::invalid_input(
            "post_turn_governance_complete",
            "job id and active lease authority are required",
        ));
    }
    if memory_mutations.iter().any(|mutation| match mutation {
        StoreMutation::PutJson { namespace, .. } | StoreMutation::DeleteJson { namespace, .. } => {
            is_governance_namespace(namespace)
        }
        StoreMutation::PutBlob { .. }
        | StoreMutation::DeleteBlob { .. }
        | StoreMutation::AppendEvent { .. } => false,
    }) || memory_preconditions.iter().any(|precondition| {
        let namespace = match precondition {
            StoreJsonPrecondition::Absent { namespace, .. }
            | StoreJsonPrecondition::Exact { namespace, .. } => namespace,
        };
        is_governance_namespace(namespace)
    }) {
        return Err(Error::invalid_input(
            "post_turn_governance_complete",
            "memory plan must not mutate governance job ownership",
        ));
    }

    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_complete", "governance job not found")
    })?;
    let method_application = derive_method_application(
        platform,
        &before_job,
        &memory_mutations,
        &mut memory_preconditions,
    )?;
    let mutation_plan_digest = governance_sha256(
        &bm_core::compact_runtime::json::to_vec(&(&memory_mutations, &memory_preconditions))
            .map_err(|error| Error::config("post_turn_governance_complete", error.to_string()))?,
    );
    let memory_post_image_digest = governance_sha256(
        &bm_core::compact_runtime::json::to_vec(&memory_mutations)
            .map_err(|error| Error::config("post_turn_governance_complete", error.to_string()))?,
    );
    let transaction_id = governance_completion_transaction_id(job_id, lease_epoch)?;
    let expected_receipt = PostTurnGovernanceReceiptV4::new(
        job_id,
        transaction_id.clone(),
        mutation_plan_digest,
        memory_post_image_digest,
        now_secs,
        decision_summary,
        method_application,
    )?;

    if before_job.status == PostTurnGovernanceJobStatusV2::Succeeded {
        let job = completed_job_if_same_receipt(before_job, &expected_receipt)?;
        return Ok(GovernanceCompletionPlan::AlreadyCompleted {
            job: Box::new(job),
            transaction_id,
        });
    }
    if before_job.status != PostTurnGovernanceJobStatusV2::Leased
        || before_job.lease_owner.as_deref() != Some(lease_owner)
        || before_job.lease_epoch != lease_epoch
        || before_job.lease_until.is_none_or(|until| until <= now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_complete",
            "completion authority differs from the active lease",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_complete",
                "governance job is missing its exact scope index",
            )
        })?;
    let reference = before_index
        .active_jobs
        .iter()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| {
            Error::config(
                "post_turn_governance_complete",
                "scope index is missing the governance job ref",
            )
        })?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            "post_turn_governance_complete",
            "scope index job revision differs from job authority",
        ));
    }

    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::Succeeded;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_complete",
            "job state revision overflow",
        )
    })?;
    after_job.next_attempt_at = None;
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.execution_block_authority = None;
    after_job.blocking_reason = None;
    after_job.last_error_class = None;
    after_job.last_failure_stage = None;
    after_job.last_failure_code = None;
    after_job.receipt = Some(expected_receipt.clone());
    after_job.updated_at = now_secs;
    after_job.terminal_at = Some(now_secs);
    after_job.validate()?;

    let mut after_index = before_index.clone();
    after_index
        .active_jobs
        .retain(|reference| reference.job_id != before_job.job_id);
    append_terminal_ref(
        &mut after_index,
        &after_job,
        "post_turn_governance_complete",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_complete",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs;
    after_index.validate()?;

    let before_job_value = bm_core::compact_runtime::json::to_value(&before_job)
        .map_err(|error| Error::config("post_turn_governance_complete", error.to_string()))?;
    let before_index_value = bm_core::compact_runtime::json::to_value(&before_index)
        .map_err(|error| Error::config("post_turn_governance_complete", error.to_string()))?;
    merge_completion_preconditions(
        &mut memory_preconditions,
        [
            StoreJsonPrecondition::Exact {
                namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                key: before_job.job_id.clone(),
                value: before_job_value,
            },
            StoreJsonPrecondition::Exact {
                namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
                key: before_job.scope_index_key.clone(),
                value: before_index_value,
            },
        ],
    )?;
    memory_mutations.push(put_json(
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        &after_job.job_id,
        bm_core::compact_runtime::json::to_value(&after_job)
            .map_err(|error| Error::config("post_turn_governance_complete", error.to_string()))?,
    ));
    memory_mutations.push(put_json(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        &after_job.scope_index_key,
        bm_core::compact_runtime::json::to_value(&after_index)
            .map_err(|error| Error::config("post_turn_governance_complete", error.to_string()))?,
    ));

    Ok(GovernanceCompletionPlan::Pending(Box::new(
        GovernanceCompletionPending {
            expected_receipt,
            after_job,
            batch: StoreMutationBatch {
                transaction_id,
                operation: "post_turn.governance.complete".to_string(),
                scope,
                mutations: memory_mutations,
            },
            preconditions: memory_preconditions,
        },
    )))
}

enum GovernanceCompletionPlan {
    AlreadyCompleted {
        job: Box<PostTurnGovernanceJob>,
        transaction_id: String,
    },
    Pending(Box<GovernanceCompletionPending>),
}

struct GovernanceCompletionPending {
    expected_receipt: PostTurnGovernanceReceiptV4,
    after_job: PostTurnGovernanceJob,
    batch: StoreMutationBatch,
    preconditions: Vec<StoreJsonPrecondition>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn complete_governance_job_with_memory_plan(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    decision_summary: PostTurnGovernanceDecisionSummaryV1,
    memory_mutations: Vec<StoreMutation>,
    memory_preconditions: Vec<StoreJsonPrecondition>,
    memory_blob_preconditions: Vec<StoreBlobPrecondition>,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    let plan = plan_governance_job_completion(
        platform,
        scope,
        job_id,
        lease_owner,
        lease_epoch,
        decision_summary,
        memory_mutations,
        memory_preconditions,
        now_secs,
    )?;
    let (expected_receipt, after_job, batch, preconditions) = match plan {
        GovernanceCompletionPlan::AlreadyCompleted { job, .. } => return Ok(*job),
        GovernanceCompletionPlan::Pending(pending) => {
            let GovernanceCompletionPending {
                expected_receipt,
                after_job,
                batch,
                preconditions,
            } = *pending;
            (expected_receipt, after_job, batch, preconditions)
        }
    };
    let commit = platform
        .commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget_at(
            batch,
            &preconditions,
            &memory_blob_preconditions,
            runtime_budget,
            now_secs,
        );
    match commit {
        Ok(_) => Ok(after_job),
        Err(error) => {
            if let Some(current) = read_job(platform, job_id)? {
                if current.status == PostTurnGovernanceJobStatusV2::Succeeded {
                    return completed_job_if_same_receipt(current, &expected_receipt);
                }
            }
            Err(error)
        }
    }
}

#[derive(Debug)]
pub(crate) struct SubjectSoulGovernanceCompletionOutcome {
    pub(crate) job: PostTurnGovernanceJob,
    pub(crate) soul: SubjectSoulStoreMutationOutcome,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn complete_governance_job_with_subject_soul_plan(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    decision_summary: PostTurnGovernanceDecisionSummaryV1,
    soul_plan: SubjectSoulStoreMutationPlan,
    additional_mutations: Vec<StoreMutation>,
    additional_preconditions: Vec<StoreJsonPrecondition>,
    additional_blob_preconditions: Vec<StoreBlobPrecondition>,
    now_secs: u64,
) -> Result<SubjectSoulGovernanceCompletionOutcome> {
    let additional_touches_protected = additional_mutations.iter().any(|mutation| {
        matches!(mutation,
            StoreMutation::PutJson { namespace, .. }
                | StoreMutation::DeleteJson { namespace, .. }
                if is_subject_soul_protected_json_namespace(namespace)
                    || is_relationship_source_protected_json_namespace(namespace))
    }) || additional_preconditions.iter().any(|precondition| {
        let namespace = match precondition {
            StoreJsonPrecondition::Absent { namespace, .. }
            | StoreJsonPrecondition::Exact { namespace, .. } => namespace,
        };
        is_subject_soul_protected_json_namespace(namespace)
            || is_relationship_source_protected_json_namespace(namespace)
    });
    if additional_touches_protected {
        return Err(Error::invalid_input(
            "post_turn_governance_subject_soul_complete",
            "additional governance memory plan must not contain protected Soul/Relationship addresses",
        ));
    }
    if soul_plan.batch().scope != scope {
        return Err(Error::invalid_input(
            "post_turn_governance_subject_soul_complete",
            "governance completion scope differs from the typed Subject Soul owner",
        ));
    }

    let transaction_id = governance_completion_transaction_id(job_id, lease_epoch)?;
    let mut rebound_batch = soul_plan.batch().clone();
    rebound_batch.transaction_id = transaction_id;
    rebound_batch.operation = "post_turn.governance.complete.subject_soul".to_string();
    let soul_preconditions = soul_plan.preconditions().to_vec();
    let soul_plan = soul_plan
        .bind_governance_completion(rebound_batch, soul_preconditions)
        .map_err(SubjectSoulStoreFailure::into_store_error)?;
    let mut combined_mutations = soul_plan.batch().mutations.clone();
    combined_mutations.extend(additional_mutations);
    let mut combined_preconditions = soul_plan.preconditions().to_vec();
    merge_completion_preconditions(&mut combined_preconditions, additional_preconditions)?;
    let replay_batch = StoreMutationBatch {
        transaction_id: soul_plan.batch().transaction_id.clone(),
        operation: "post_turn.governance.complete.subject_soul".to_string(),
        scope: scope.clone(),
        mutations: combined_mutations.clone(),
    };
    let replay_preconditions = combined_preconditions.clone();
    let completion = plan_governance_job_completion(
        platform,
        scope,
        job_id,
        lease_owner,
        lease_epoch,
        decision_summary,
        combined_mutations,
        combined_preconditions,
        now_secs,
    )?;
    let (expected_receipt, expected_job, final_batch, final_preconditions) = match completion {
        GovernanceCompletionPlan::AlreadyCompleted {
            job,
            transaction_id,
        } => {
            if transaction_id != replay_batch.transaction_id {
                return Err(Error::conflict(
                    "post_turn_governance_subject_soul_complete",
                    "completed governance transaction differs from the typed replay",
                ));
            }
            (
                job.receipt.clone(),
                *job,
                replay_batch,
                replay_preconditions,
            )
        }
        GovernanceCompletionPlan::Pending(pending) => {
            let GovernanceCompletionPending {
                expected_receipt,
                after_job,
                mut batch,
                preconditions,
            } = *pending;
            batch.operation = "post_turn.governance.complete.subject_soul".to_string();
            (Some(expected_receipt), after_job, batch, preconditions)
        }
    };
    let soul_plan = soul_plan
        .bind_governance_completion(final_batch, final_preconditions)
        .map_err(SubjectSoulStoreFailure::into_store_error)?;
    let soul_plan = soul_plan
        .append_governance_blob_preconditions(additional_blob_preconditions)
        .map_err(SubjectSoulStoreFailure::into_store_error)?;
    let soul = platform
        .commit_subject_soul_mutation_with_runtime_budget(soul_plan, runtime_budget)
        .map_err(SubjectSoulStoreFailure::into_store_error)?;
    let job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::config(
            "post_turn_governance_subject_soul_complete",
            "atomic Subject Soul commit is missing its governance job post-image",
        )
    })?;
    let expected_receipt = expected_receipt.ok_or_else(|| {
        Error::config(
            "post_turn_governance_subject_soul_complete",
            "completed governance job is missing its receipt",
        )
    })?;
    let job = completed_job_if_same_receipt(job, &expected_receipt)?;
    if job != expected_job {
        return Err(Error::conflict(
            "post_turn_governance_subject_soul_complete",
            "persisted governance post-image differs from the planned atomic completion",
        ));
    }
    Ok(SubjectSoulGovernanceCompletionOutcome { job, soul })
}

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod tests;

mod reconcile_and_audit;
#[cfg(not(feature = "target-esp"))]
mod yield_and_discovery;
#[allow(unused_imports)]
pub(crate) use self::reconcile_and_audit::append_binding_reference_mutation;
#[allow(unused_imports)]
use self::reconcile_and_audit::append_terminal_ref;
#[allow(unused_imports)]
use self::reconcile_and_audit::binding_snapshot_has_exact_revision_ref;
#[allow(unused_imports)]
use self::reconcile_and_audit::binding_snapshots_share_canonical_identity;
#[allow(unused_imports)]
use self::reconcile_and_audit::commit_job_and_index;
#[allow(unused_imports)]
use self::reconcile_and_audit::commit_job_and_index_with_extra;
#[allow(unused_imports)]
use self::reconcile_and_audit::commit_recovery_job_and_index;
#[allow(unused_imports)]
use self::reconcile_and_audit::completed_job_if_same_receipt;
#[allow(unused_imports)]
pub(crate) use self::reconcile_and_audit::ensure_binding_snapshot;
#[allow(unused_imports)]
pub(crate) use self::reconcile_and_audit::governance_completion_transaction_id;
#[allow(unused_imports)]
use self::reconcile_and_audit::governance_recovery_intent_digest;
#[allow(unused_imports)]
use self::reconcile_and_audit::governance_recovery_operation_identity;
#[allow(unused_imports)]
use self::reconcile_and_audit::governance_sha256;
#[allow(unused_imports)]
use self::reconcile_and_audit::is_governance_namespace;
#[allow(unused_imports)]
use self::reconcile_and_audit::json_precondition;
#[allow(unused_imports)]
pub(super) use self::reconcile_and_audit::merge_completion_preconditions;
#[allow(unused_imports)]
use self::reconcile_and_audit::put_json;
#[allow(unused_imports)]
pub(crate) use self::reconcile_and_audit::read_binding_revision_index;
#[allow(unused_imports)]
pub(crate) use self::reconcile_and_audit::read_binding_snapshot;
#[allow(unused_imports)]
pub(crate) use self::reconcile_and_audit::read_job;
#[allow(unused_imports)]
pub(crate) use self::reconcile_and_audit::read_scope_index;
#[allow(unused_imports)]
use self::reconcile_and_audit::replace_scope_index_ref;
#[cfg(not(feature = "target-esp"))]
pub(crate) use self::yield_and_discovery::{
    list_subject_active_governance_jobs, yield_claimed_governance_job,
};

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
#[path = "post_turn_governance/method_source_tests.rs"]
mod method_source_tests;
