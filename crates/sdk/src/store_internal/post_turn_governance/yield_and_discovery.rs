use bm_core::memory::{PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2};
use bm_core::{Error, Result};

use crate::{RuntimeBudgetReport, StoreEventScope};

use super::reconcile_and_audit::{
    commit_job_and_index, read_job, read_scope_index, replace_scope_index_ref,
};
use super::StorePlatform;

const MAX_COOPERATIVE_YIELD_DEFER_SECS: u64 = 300;

#[allow(clippy::too_many_arguments)]
pub(crate) fn yield_claimed_governance_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    retry_after_secs: u64,
    now_secs: u64,
) -> Result<PostTurnGovernanceJob> {
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found("post_turn_governance_yield", "governance job not found")
    })?;
    if before_job.status != PostTurnGovernanceJobStatusV2::Leased
        || before_job.lease_owner.as_deref() != Some(lease_owner)
        || before_job.lease_epoch != lease_epoch
        || before_job.lease_until.is_none_or(|until| until <= now_secs)
    {
        return Err(Error::conflict(
            "post_turn_governance_yield",
            "yield authority differs from the active unexpired lease",
        ));
    }
    let before_index =
        read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_yield",
                "governance job is missing its exact scope index",
            )
        })?;
    let defer_secs = retry_after_secs.clamp(1, MAX_COOPERATIVE_YIELD_DEFER_SECS);
    let mut after_job = before_job.clone();
    after_job.status = PostTurnGovernanceJobStatusV2::Pending;
    after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
        Error::config("post_turn_governance_yield", "job state revision overflow")
    })?;
    // Cooperative yield does NOT consume retry budget or record failure metadata.
    after_job.attempt_count = after_job.attempt_count.saturating_sub(1);
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.attempt_authority = None;
    after_job.next_attempt_at = Some(now_secs.saturating_add(defer_secs));
    after_job.updated_at = now_secs.max(after_job.updated_at);
    after_job.validate()?;

    let mut after_index = before_index.clone();
    replace_scope_index_ref(
        &mut after_index,
        &before_job,
        &after_job,
        "post_turn_governance_yield",
    )?;
    after_index.index_revision = after_index.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_yield",
            "governance scope index revision overflow",
        )
    })?;
    after_index.updated_at = now_secs.max(after_index.updated_at);
    after_index.validate()?;

    commit_job_and_index(
        platform,
        scope,
        runtime_budget,
        "post_turn.governance.yield",
        &before_job,
        &after_job,
        &before_index,
        &after_index,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn release_claimed_governance_job_for_shutdown(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    now_secs: u64,
) -> Result<bool> {
    const MAX_CAS_ATTEMPTS: usize = 4;
    for _attempt in 0..MAX_CAS_ATTEMPTS {
        let Some(before_job) = read_job(platform, job_id)? else {
            return Ok(false);
        };
        if before_job.status != PostTurnGovernanceJobStatusV2::Leased
            || before_job.lease_owner.as_deref() != Some(lease_owner)
            || before_job.lease_epoch != lease_epoch
            || before_job.lease_until.is_none_or(|until| until <= now_secs)
        {
            return Ok(false);
        }
        let before_index =
            read_scope_index(platform, &before_job.scope_index_key)?.ok_or_else(|| {
                Error::config(
                    "post_turn_governance_shutdown_release",
                    "governance job is missing its exact scope index",
                )
            })?;
        let mut after_job = before_job.clone();
        after_job.status = PostTurnGovernanceJobStatusV2::Pending;
        after_job.state_revision = after_job.state_revision.checked_add(1).ok_or_else(|| {
            Error::config(
                "post_turn_governance_shutdown_release",
                "job state revision overflow",
            )
        })?;
        after_job.attempt_count = after_job.attempt_count.saturating_sub(1);
        after_job.lease_owner = None;
        after_job.lease_until = None;
        after_job.attempt_authority = None;
        after_job.next_attempt_at = Some(now_secs);
        after_job.updated_at = now_secs.max(after_job.updated_at);
        after_job.validate()?;

        let mut after_index = before_index.clone();
        replace_scope_index_ref(
            &mut after_index,
            &before_job,
            &after_job,
            "post_turn_governance_shutdown_release",
        )?;
        after_index.index_revision =
            after_index.index_revision.checked_add(1).ok_or_else(|| {
                Error::config(
                    "post_turn_governance_shutdown_release",
                    "governance scope index revision overflow",
                )
            })?;
        after_index.updated_at = now_secs.max(after_index.updated_at);
        after_index.validate()?;

        match commit_job_and_index(
            platform,
            scope.clone(),
            runtime_budget,
            "post_turn.governance.shutdown_release",
            &before_job,
            &after_job,
            &before_index,
            &after_index,
            now_secs,
        ) {
            Ok(()) => return Ok(true),
            Err(Error::Conflict { .. }) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}
