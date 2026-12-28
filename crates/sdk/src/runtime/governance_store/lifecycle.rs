//! Full `PostTurnGovernanceJob` state-machine transitions over `MemoryStorage`.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    monotonic_job_ts, MemoryMutationOperationKind, PostTurnGovernanceAttemptAuthorityV3,
    PostTurnGovernanceErrorClassV2, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceExecutionBlockAuthorityV1, PostTurnGovernanceFailureCode,
    PostTurnGovernanceFailureStage, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
};
use bm_core::{Error, Result};

use crate::storage::types::StoreEventScope;

use super::binding_and_index::{
    append_binding_reference_mutation, append_terminal_ref, build_job_and_index_batch,
    build_recovery_batch, read_job_in_snapshot, read_scope_index_in_snapshot,
    replace_scope_index_ref,
};
use super::{
    governance_recovery_operation_was_committed_in_snapshot, GovernanceRecoveryOutcome,
    GovernanceStore,
};

fn bump_index(
    index: &mut bm_core::memory::PostTurnGovernanceScopeIndexV4,
    prev_updated_at: u64,
    now_secs: u64,
    stage: &'static str,
) -> Result<()> {
    index.index_revision = index
        .index_revision
        .checked_add(1)
        .ok_or_else(|| Error::config(stage, "governance scope index revision overflow"))?;
    index.updated_at = monotonic_job_ts(now_secs, prev_updated_at);
    index.validate()
}

fn move_to_terminal(
    index: &mut bm_core::memory::PostTurnGovernanceScopeIndexV4,
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    now_secs: u64,
    stage: &'static str,
) -> Result<()> {
    let reference = index
        .active_jobs
        .iter()
        .find(|r| r.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the governance job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    let prev = index.updated_at;
    index.active_jobs.retain(|r| r.job_id != before_job.job_id);
    append_terminal_ref(index, after_job, stage)?;
    bump_index(index, prev, now_secs, stage)
}

impl GovernanceStore {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn claim_governance_job(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_until: u64,
        authority: PostTurnGovernanceAttemptAuthorityV3,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        let stage = "post_turn_governance_claim";
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        authority.validate()?;
        if lease_owner.trim().is_empty() || lease_until <= now_secs {
            return Err(Error::invalid_input(
                stage,
                "lease owner and future lease deadline are required",
            ));
        }
        let (batch, after_job) = self.storage().with_snapshot(|snap| {
            let before_job = read_job_in_snapshot(snap, job_id)?
                .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
            let mut after_job = before_job.clone();
            after_job.apply_claim(lease_owner, lease_until, authority, now_secs)?;
            let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
                .ok_or_else(|| {
                    Error::config(stage, "governance job is missing its exact scope index")
                })?;
            let mut after_index = before_index.clone();
            replace_scope_index_ref(&mut after_index, &before_job, &after_job, stage)?;
            bump_index(&mut after_index, before_index.updated_at, now_secs, stage)?;
            let mut extra_mut = Vec::new();
            let mut extra_pre = Vec::new();
            if before_job.execution_binding == PostTurnGovernanceExecutionBindingV1::Unbound {
                append_binding_reference_mutation(
                    snap,
                    &after_job.execution_binding,
                    now_secs,
                    &mut extra_mut,
                    &mut extra_pre,
                )?;
            }
            let batch = build_job_and_index_batch(
                &before_job,
                &after_job,
                &before_index,
                &after_index,
                extra_mut,
                extra_pre,
            )?;
            Ok((batch, after_job))
        })?;
        self.storage().commit(batch)?;
        Ok(after_job)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn renew_governance_job_lease(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        lease_until: u64,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        self.apply_in_place_transition(
            runtime_budget,
            job_id,
            now_secs,
            "post_turn_governance_renew",
            |job| {
                job.apply_renew_lease(lease_owner, lease_epoch, lease_until, now_secs)?;
                Ok(true)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn yield_claimed_governance_job(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        retry_after_secs: u64,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        self.apply_in_place_transition(
            runtime_budget,
            job_id,
            now_secs,
            "post_turn_governance_yield",
            |job| {
                job.apply_yield(lease_owner, lease_epoch, retry_after_secs, now_secs)?;
                Ok(true)
            },
        )
    }

    pub(crate) fn release_claimed_governance_job_for_shutdown(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        now_secs: u64,
    ) -> Result<bool> {
        const MAX_CAS_ATTEMPTS: usize = 4;
        let stage = "post_turn_governance_shutdown_release";
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        for _ in 0..MAX_CAS_ATTEMPTS {
            let planned = self.storage().with_snapshot(|snap| {
                let Some(before_job) = read_job_in_snapshot(snap, job_id)? else {
                    return Ok(None);
                };
                let mut after_job = before_job.clone();
                if !after_job.apply_shutdown_release(lease_owner, lease_epoch, now_secs)? {
                    return Ok(None);
                }
                let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
                    .ok_or_else(|| {
                        Error::config(stage, "governance job is missing its exact scope index")
                    })?;
                let mut after_index = before_index.clone();
                replace_scope_index_ref(&mut after_index, &before_job, &after_job, stage)?;
                bump_index(&mut after_index, before_index.updated_at, now_secs, stage)?;
                Ok(Some(build_job_and_index_batch(
                    &before_job,
                    &after_job,
                    &before_index,
                    &after_index,
                    Vec::new(),
                    Vec::new(),
                )?))
            })?;
            let Some(batch) = planned else {
                return Ok(false);
            };
            match self.storage().commit(batch) {
                Ok(_) => return Ok(true),
                Err(Error::Conflict { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn retry_governance_job(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        error_class: PostTurnGovernanceErrorClassV2,
        failure_stage: PostTurnGovernanceFailureStage,
        failure_code: PostTurnGovernanceFailureCode,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        let stage = "post_turn_governance_retry";
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        if !error_class.is_retryable() {
            return Err(Error::invalid_input(
                stage,
                "non-retryable errors must use a terminal transition",
            ));
        }
        let (batch, after_job) = self.storage().with_snapshot(|snap| {
            let before_job = read_job_in_snapshot(snap, job_id)?
                .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
            let mut after_job = before_job.clone();
            let exhausted = after_job.apply_retry(
                lease_owner,
                lease_epoch,
                error_class,
                failure_stage,
                failure_code,
                now_secs,
            )?;
            let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
                .ok_or_else(|| {
                    Error::config(stage, "governance job is missing its exact scope index")
                })?;
            let mut after_index = before_index.clone();
            if exhausted {
                move_to_terminal(&mut after_index, &before_job, &after_job, now_secs, stage)?;
            } else {
                replace_scope_index_ref(&mut after_index, &before_job, &after_job, stage)?;
                bump_index(&mut after_index, before_index.updated_at, now_secs, stage)?;
            }
            let batch = build_job_and_index_batch(
                &before_job,
                &after_job,
                &before_index,
                &after_index,
                Vec::new(),
                Vec::new(),
            )?;
            Ok((batch, after_job))
        })?;
        self.storage().commit(batch)?;
        Ok(after_job)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn block_governance_job(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        status: PostTurnGovernanceJobStatusV2,
        reason: &str,
        execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        let stage = "post_turn_governance_block";
        if !matches!(
            status,
            PostTurnGovernanceJobStatusV2::BlockedConfiguration
                | PostTurnGovernanceJobStatusV2::BlockedCapability
                | PostTurnGovernanceJobStatusV2::BlockedPolicy
        ) || reason.trim().is_empty()
        {
            return Err(Error::invalid_input(
                stage,
                "typed blocked status and reason are required",
            ));
        }
        self.apply_in_place_transition(runtime_budget, job_id, now_secs, stage, |job| {
            job.apply_block(status, reason, execution_block_authority, now_secs)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn block_claimed_governance_job(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        status: PostTurnGovernanceJobStatusV2,
        reason: &str,
        execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        let stage = "post_turn_governance_block_claimed";
        if !matches!(
            status,
            PostTurnGovernanceJobStatusV2::BlockedConfiguration
                | PostTurnGovernanceJobStatusV2::BlockedCapability
                | PostTurnGovernanceJobStatusV2::BlockedPolicy
        ) || reason.trim().is_empty()
        {
            return Err(Error::invalid_input(
                stage,
                "typed blocked status and reason are required",
            ));
        }
        self.apply_in_place_transition(runtime_budget, job_id, now_secs, stage, |job| {
            job.apply_block_claimed(
                lease_owner,
                lease_epoch,
                status,
                reason,
                execution_block_authority,
                now_secs,
            )?;
            Ok(true)
        })
    }

    pub(crate) fn resume_governance_job(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        self.apply_in_place_transition(
            runtime_budget,
            job_id,
            now_secs,
            "post_turn_governance_resume",
            |job| {
                job.apply_resume(now_secs)?;
                Ok(true)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resume_governance_job_for_credential(
        &self,
        scope: StoreEventScope,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        credential_ref_safe_id: &str,
        new_generation: u64,
        operation_id: &str,
        actor_subject_id: &str,
        now_secs: u64,
    ) -> Result<GovernanceRecoveryOutcome> {
        let stage = "post_turn_governance_credential_resume";
        if credential_ref_safe_id.trim().is_empty()
            || new_generation == 0
            || operation_id.trim().is_empty()
            || operation_id.trim() != operation_id
        {
            return Err(Error::invalid_input(
                stage,
                "safe credential identity, generation, and operation id are required",
            ));
        }
        self.apply_recovery_transition(
            scope,
            runtime_budget,
            job_id,
            operation_id,
            actor_subject_id,
            MemoryMutationOperationKind::GovernanceCredentialRecovery,
            credential_ref_safe_id,
            new_generation,
            now_secs,
            stage,
            |job| job.apply_resume_for_credential(credential_ref_safe_id, new_generation, now_secs),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resume_governance_job_for_provider_permission(
        &self,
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
        let stage = "post_turn_governance_permission_resume";
        if binding_id.trim().is_empty()
            || binding_id.trim() != binding_id
            || binding_revision == 0
            || new_generation == 0
            || operation_id.trim().is_empty()
            || operation_id.trim() != operation_id
        {
            return Err(Error::invalid_input(
                stage,
                "exact binding, advanced permission generation, and operation id are required",
            ));
        }
        self.apply_recovery_transition(
            scope,
            runtime_budget,
            job_id,
            operation_id,
            actor_subject_id,
            MemoryMutationOperationKind::GovernanceProviderPermissionRecovery,
            binding_id,
            new_generation,
            now_secs,
            stage,
            |job| {
                job.apply_resume_for_provider_permission(
                    binding_id,
                    binding_revision,
                    new_generation,
                    now_secs,
                )
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dead_letter_governance_job(
        &self,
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
        let stage = "post_turn_governance_fail";
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        if error_class.is_retryable() || reason.trim().is_empty() {
            return Err(Error::invalid_input(
                stage,
                "non-retryable error class and reason are required",
            ));
        }
        let (batch, after_job) = self.storage().with_snapshot(|snap| {
            let before_job = read_job_in_snapshot(snap, job_id)?
                .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
            let mut after_job = before_job.clone();
            after_job.apply_dead_letter(
                lease_owner,
                lease_epoch,
                error_class,
                failure_stage,
                failure_code,
                reason,
                now_secs,
            )?;
            let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
                .ok_or_else(|| {
                    Error::config(stage, "governance job is missing its runtime scope index")
                })?;
            let mut after_index = before_index.clone();
            move_to_terminal(&mut after_index, &before_job, &after_job, now_secs, stage)?;
            let batch = build_job_and_index_batch(
                &before_job,
                &after_job,
                &before_index,
                &after_index,
                Vec::new(),
                Vec::new(),
            )?;
            Ok((batch, after_job))
        })?;
        self.storage().commit(batch)?;
        Ok(after_job)
    }

    pub(crate) fn cancel_governance_job(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        reason: &str,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        let stage = "post_turn_governance_cancel";
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        if reason.trim().is_empty() {
            return Err(Error::invalid_input(
                stage,
                "cancellation reason is required",
            ));
        }
        let planned = self.storage().with_snapshot(|snap| {
            let before_job = read_job_in_snapshot(snap, job_id)?
                .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
            if before_job.status.is_terminal() {
                return Ok((None, before_job));
            }
            let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
                .ok_or_else(|| {
                    Error::config(stage, "governance job is missing its exact scope index")
                })?;
            let after_job = before_job.cancel(reason, now_secs)?;
            let mut after_index = before_index.clone();
            move_to_terminal(&mut after_index, &before_job, &after_job, now_secs, stage)?;
            let batch = build_job_and_index_batch(
                &before_job,
                &after_job,
                &before_index,
                &after_index,
                Vec::new(),
                Vec::new(),
            )?;
            Ok((Some(batch), after_job))
        })?;
        if let Some(batch) = planned.0 {
            self.storage().commit(batch)?;
        }
        Ok(planned.1)
    }

    fn apply_in_place_transition(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        now_secs: u64,
        stage: &'static str,
        apply: impl FnOnce(&mut PostTurnGovernanceJob) -> Result<bool>,
    ) -> Result<PostTurnGovernanceJob> {
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        let planned = self.storage().with_snapshot(|snap| {
            let before_job = read_job_in_snapshot(snap, job_id)?
                .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
            let mut after_job = before_job.clone();
            if !apply(&mut after_job)? {
                return Ok((None, before_job));
            }
            let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
                .ok_or_else(|| {
                    Error::config(stage, "governance job is missing its exact scope index")
                })?;
            let mut after_index = before_index.clone();
            replace_scope_index_ref(&mut after_index, &before_job, &after_job, stage)?;
            bump_index(&mut after_index, before_index.updated_at, now_secs, stage)?;
            let batch = build_job_and_index_batch(
                &before_job,
                &after_job,
                &before_index,
                &after_index,
                Vec::new(),
                Vec::new(),
            )?;
            Ok((Some(batch), after_job))
        })?;
        if let Some(batch) = planned.0 {
            self.storage().commit(batch)?;
        }
        Ok(planned.1)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_recovery_transition(
        &self,
        scope: StoreEventScope,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        operation_id: &str,
        actor_subject_id: &str,
        operation_kind: MemoryMutationOperationKind,
        recovery_authority_key: &str,
        new_generation: u64,
        now_secs: u64,
        stage: &'static str,
        apply: impl FnOnce(&mut PostTurnGovernanceJob) -> Result<()>,
    ) -> Result<GovernanceRecoveryOutcome> {
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        let batch = self.storage().with_snapshot(|snap| {
            let before_job = read_job_in_snapshot(snap, job_id)?
                .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
            // Check exact idempotent replay inside the SAME snapshot before mutating state so
            // repeated recovery succeeds without nested snapshot locks or swallowed errors.
            if governance_recovery_operation_was_committed_in_snapshot(
                snap,
                &before_job,
                operation_id,
                actor_subject_id,
                operation_kind,
                recovery_authority_key,
                new_generation,
            )? {
                return Ok((None, before_job));
            }
            let mut after_job = before_job.clone();
            apply(&mut after_job)?;
            let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
                .ok_or_else(|| {
                    Error::config(stage, "governance job is missing its exact scope index")
                })?;
            let mut after_index = before_index.clone();
            replace_scope_index_ref(&mut after_index, &before_job, &after_job, stage)?;
            bump_index(&mut after_index, before_index.updated_at, now_secs, stage)?;
            let batch = build_recovery_batch(
                scope,
                runtime_budget,
                &before_job,
                &after_job,
                &before_index,
                &after_index,
                operation_id,
                actor_subject_id,
                operation_kind,
                recovery_authority_key,
                new_generation,
                now_secs,
            )?;
            Ok((Some(batch), after_job))
        })?;
        let replayed = match batch.0 {
            None => true,
            Some(batch) => {
                let rep = self.storage().commit(batch)?;
                rep.replayed_receipt.is_some()
            }
        };
        let job = self.read_job(job_id)?.ok_or_else(|| {
            Error::config(stage, "recovered governance job disappeared after commit")
        })?;
        Ok(GovernanceRecoveryOutcome { job, replayed })
    }
}
