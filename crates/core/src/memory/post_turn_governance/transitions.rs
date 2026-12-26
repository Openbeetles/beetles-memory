//! Single-source in-place FSM transitions for `PostTurnGovernanceJob`.
//!
//! All transitions mutate `&mut self` in place (with `#[inline(never)]` on
//! heavy transitions) so constrained ESP runtimes mutate their heap-boxed job
//! without duplicating the ~450 B struct on an Xtensa 2048 B stack frame.

use super::{
    is_sha256_digest, PostTurnGovernanceAttemptAuthorityV3, PostTurnGovernanceErrorClassV2,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceExecutionBlockAuthorityV1,
    PostTurnGovernanceExecutionBlockReasonV1, PostTurnGovernanceFailureCode,
    PostTurnGovernanceFailureStage, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
    PostTurnGovernanceReceiptV4, MAX_POST_TURN_GOVERNANCE_ERROR_CHARS,
};
use crate::{Error, Result};

const GOVERNANCE_RETRY_BASE_SECS: u64 = 5;
const GOVERNANCE_RETRY_MAX_SECS: u64 = 300;
const MAX_COOPERATIVE_YIELD_DEFER_SECS: u64 = 300;

/// Monotonically clamps a wall-clock timestamp against the prior persisted
/// `updated_at` and guarantees a non-zero timestamp (`>= 1`).
#[inline]
pub fn monotonic_job_ts(now_secs: u64, previous_updated_at: u64) -> u64 {
    now_secs.max(previous_updated_at).max(1)
}

/// Shared exponential retry backoff: 5s, 10s, 20s, ..., capped at 300s.
#[inline]
pub fn retry_backoff_secs(attempt_count: u32) -> u64 {
    let exponent = attempt_count.saturating_sub(1).min(31);
    GOVERNANCE_RETRY_BASE_SECS
        .saturating_mul(1_u64 << exponent)
        .min(GOVERNANCE_RETRY_MAX_SECS)
}

fn same_block_authority_semantics(
    left: Option<&PostTurnGovernanceExecutionBlockAuthorityV1>,
    right: Option<&PostTurnGovernanceExecutionBlockAuthorityV1>,
) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.binding_id == b.binding_id
                && a.binding_revision == b.binding_revision
                && a.credential_ref_safe_id == b.credential_ref_safe_id
                && a.typed_block_reason == b.typed_block_reason
                && a.credential_generation == b.credential_generation
                && a.provider_permission_generation == b.provider_permission_generation
        }
        _ => false,
    }
}

fn validate_block_transition_inputs(
    status: PostTurnGovernanceJobStatusV2,
    reason: &str,
    execution_block_authority: Option<&PostTurnGovernanceExecutionBlockAuthorityV1>,
    stage: &'static str,
) -> Result<()> {
    if !matches!(
        status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
            | PostTurnGovernanceJobStatusV2::BlockedCapability
            | PostTurnGovernanceJobStatusV2::BlockedPolicy
    ) || reason.trim().is_empty()
        || reason.chars().count() > MAX_POST_TURN_GOVERNANCE_ERROR_CHARS
    {
        return Err(Error::invalid_input(
            stage,
            "typed blocked status and bounded reason are required",
        ));
    }
    if let Some(authority) = execution_block_authority {
        authority.validate()?;
        if status != authority.typed_block_reason.blocked_status()
            || reason != authority.typed_block_reason.as_str()
        {
            return Err(Error::invalid_input(
                stage,
                "execution block authority differs from blocked job state",
            ));
        }
    } else if matches!(
        status,
        PostTurnGovernanceJobStatusV2::BlockedConfiguration
            | PostTurnGovernanceJobStatusV2::BlockedPolicy
    ) {
        return Err(Error::invalid_input(
            stage,
            "configuration or policy block requires execution block authority",
        ));
    }
    Ok(())
}

impl PostTurnGovernanceJob {
    fn ensure_active_unexpired_lease(
        &self,
        lease_owner: &str,
        lease_epoch: u64,
        now_secs: u64,
        stage: &'static str,
        message: &'static str,
    ) -> Result<()> {
        if self.status != PostTurnGovernanceJobStatusV2::Leased
            || self.lease_owner.as_deref() != Some(lease_owner)
            || self.lease_epoch != lease_epoch
            || self.lease_until.is_none_or(|until| until <= now_secs)
        {
            return Err(Error::conflict(stage, message));
        }
        Ok(())
    }

    fn bump_state_revision(&mut self, stage: &'static str) -> Result<()> {
        self.state_revision = self
            .state_revision
            .checked_add(1)
            .ok_or_else(|| Error::config(stage, "job state revision overflow"))?;
        Ok(())
    }

    #[inline(never)]
    pub fn apply_claim(
        &mut self,
        lease_owner: &str,
        lease_until: u64,
        authority: PostTurnGovernanceAttemptAuthorityV3,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_claim";
        authority.validate()?;
        if lease_owner.trim().is_empty() || lease_until <= now_secs {
            return Err(Error::invalid_input(
                STAGE,
                "lease owner and future lease deadline are required",
            ));
        }
        if self.status == PostTurnGovernanceJobStatusV2::Leased
            && self.lease_until.is_some_and(|until| until > now_secs)
        {
            return Err(Error::conflict(
                STAGE,
                "governance job already has an active lease",
            ));
        }
        if self.status.is_terminal() || self.attempt_count >= self.max_attempts {
            return Err(Error::conflict(STAGE, "governance job is not claimable"));
        }
        let unbound_adoption = self.status == PostTurnGovernanceJobStatusV2::BlockedConfiguration
            && self.execution_binding == PostTurnGovernanceExecutionBindingV1::Unbound
            && self.attempt_authority.is_none()
            && self
                .execution_block_authority
                .as_ref()
                .is_some_and(|block| {
                    block.typed_block_reason
                        == PostTurnGovernanceExecutionBlockReasonV1::BindingUnavailable
                });
        if (matches!(
            self.status,
            PostTurnGovernanceJobStatusV2::BlockedConfiguration
                | PostTurnGovernanceJobStatusV2::BlockedCapability
                | PostTurnGovernanceJobStatusV2::BlockedPolicy
        ) && !unbound_adoption)
            || self
                .next_attempt_at
                .is_some_and(|eligible_at| eligible_at > now_secs)
        {
            return Err(Error::conflict(
                STAGE,
                "governance job is not yet eligible for claim",
            ));
        }
        if let Some(pinned) = self.attempt_authority.as_ref() {
            if pinned != &authority {
                return Err(Error::conflict(
                    STAGE,
                    "retry attempt authority differs from the first claim",
                ));
            }
        }
        match &self.execution_binding {
            PostTurnGovernanceExecutionBindingV1::Unbound => {}
            PostTurnGovernanceExecutionBindingV1::Bound {
                binding_id,
                binding_revision,
            } if binding_id == &authority.binding_id
                && *binding_revision == authority.binding_revision => {}
            _ => {
                return Err(Error::conflict(
                    STAGE,
                    "execution binding differs from the durable job authority",
                ));
            }
        }
        if authority.privacy_authority != self.privacy_authority {
            return Err(Error::invalid_input(
                STAGE,
                "attempt privacy authority differs from the pinned policy",
            ));
        }
        let next_attempt_count = self
            .attempt_count
            .checked_add(1)
            .ok_or_else(|| Error::config(STAGE, "job attempt count overflow"))?;
        let next_lease_epoch = self
            .lease_epoch
            .checked_add(1)
            .ok_or_else(|| Error::config(STAGE, "job lease epoch overflow"))?;
        self.bump_state_revision(STAGE)?;
        self.status = PostTurnGovernanceJobStatusV2::Leased;
        self.attempt_count = next_attempt_count;
        self.lease_epoch = next_lease_epoch;
        self.lease_owner = Some(lease_owner.to_string());
        self.lease_until = Some(lease_until);
        self.next_attempt_at = None;
        self.execution_binding = PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id: authority.binding_id.clone(),
            binding_revision: authority.binding_revision,
        };
        self.attempt_authority = Some(authority);
        self.execution_block_authority = None;
        self.blocking_reason = None;
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()
    }

    #[inline(never)]
    pub fn apply_renew_lease(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        lease_until: u64,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_renew";
        self.ensure_active_unexpired_lease(
            lease_owner,
            lease_epoch,
            now_secs,
            STAGE,
            "renew authority differs from the active unexpired lease",
        )?;
        if lease_until <= self.lease_until.unwrap_or(0) {
            return Err(Error::invalid_input(
                STAGE,
                "renewed lease deadline must strictly extend the current lease",
            ));
        }
        self.bump_state_revision(STAGE)?;
        self.lease_until = Some(lease_until);
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()
    }

    /// Transitions a leased job into `RetryWaiting` or `DeadLetter` (when
    /// `attempt_count >= max_attempts`). Returns `Ok(true)` if exhausted into
    /// `DeadLetter`, `Ok(false)` if scheduled for retry.
    #[inline(never)]
    pub fn apply_retry(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        error_class: PostTurnGovernanceErrorClassV2,
        failure_stage: PostTurnGovernanceFailureStage,
        failure_code: PostTurnGovernanceFailureCode,
        now_secs: u64,
    ) -> Result<bool> {
        const STAGE: &str = "post_turn_governance_retry";
        if !error_class.is_retryable() {
            return Err(Error::invalid_input(
                STAGE,
                "non-retryable errors must use a terminal transition",
            ));
        }
        self.ensure_active_unexpired_lease(
            lease_owner,
            lease_epoch,
            now_secs,
            STAGE,
            "retry authority differs from the active lease",
        )?;
        self.bump_state_revision(STAGE)?;
        let ts = monotonic_job_ts(now_secs, self.updated_at);
        self.lease_owner = None;
        self.lease_until = None;
        self.execution_block_authority = None;
        self.last_error_class = Some(error_class);
        self.last_failure_stage = Some(failure_stage);
        self.last_failure_code = Some(failure_code);
        self.updated_at = ts;
        let exhausted = self.attempt_count >= self.max_attempts;
        if exhausted {
            self.status = PostTurnGovernanceJobStatusV2::DeadLetter;
            self.next_attempt_at = None;
            self.blocking_reason = Some("retry_attempts_exhausted".to_string());
            self.terminal_at = Some(ts);
        } else {
            let delay = retry_backoff_secs(self.attempt_count);
            self.status = PostTurnGovernanceJobStatusV2::RetryWaiting;
            self.next_attempt_at = Some(now_secs.saturating_add(delay));
            self.blocking_reason = Some("retry_backoff".to_string());
            self.terminal_at = None;
        }
        self.validate()?;
        Ok(exhausted)
    }

    /// Transitions a non-leased, non-terminal job to a typed blocked state.
    /// Returns `Ok(false)` on idempotent no-op (same status, reason, and
    /// semantic block authority ignoring `blocked_at`), `Ok(true)` if mutated.
    #[inline(never)]
    pub fn apply_block(
        &mut self,
        status: PostTurnGovernanceJobStatusV2,
        reason: &str,
        execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
        now_secs: u64,
    ) -> Result<bool> {
        const STAGE: &str = "post_turn_governance_block";
        validate_block_transition_inputs(
            status,
            reason,
            execution_block_authority.as_ref(),
            STAGE,
        )?;
        if self.status == status
            && self.blocking_reason.as_deref() == Some(reason)
            && same_block_authority_semantics(
                self.execution_block_authority.as_ref(),
                execution_block_authority.as_ref(),
            )
        {
            return Ok(false);
        }
        if self.status.is_terminal() || self.status == PostTurnGovernanceJobStatusV2::Leased {
            return Err(Error::conflict(
                STAGE,
                "leased or terminal governance job cannot be blocked",
            ));
        }
        self.bump_state_revision(STAGE)?;
        self.status = status;
        self.next_attempt_at = None;
        self.lease_owner = None;
        self.lease_until = None;
        self.execution_block_authority = execution_block_authority;
        self.blocking_reason = Some(reason.to_string());
        self.last_error_class = None;
        self.last_failure_stage = None;
        self.last_failure_code = None;
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()?;
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    pub fn apply_block_claimed(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        status: PostTurnGovernanceJobStatusV2,
        reason: &str,
        execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_block_claimed";
        validate_block_transition_inputs(
            status,
            reason,
            execution_block_authority.as_ref(),
            STAGE,
        )?;
        self.ensure_active_unexpired_lease(
            lease_owner,
            lease_epoch,
            now_secs,
            STAGE,
            "blocked authority differs from the active lease",
        )?;
        self.bump_state_revision(STAGE)?;
        self.status = status;
        self.next_attempt_at = None;
        self.lease_owner = None;
        self.lease_until = None;
        self.execution_block_authority = execution_block_authority;
        self.blocking_reason = Some(reason.to_string());
        self.last_error_class = None;
        self.last_failure_stage = None;
        self.last_failure_code = None;
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()
    }

    #[inline(never)]
    pub fn apply_resume(&mut self, now_secs: u64) -> Result<()> {
        const STAGE: &str = "post_turn_governance_resume";
        if !matches!(
            self.status,
            PostTurnGovernanceJobStatusV2::BlockedConfiguration
                | PostTurnGovernanceJobStatusV2::BlockedCapability
                | PostTurnGovernanceJobStatusV2::BlockedPolicy
        ) {
            return Err(Error::conflict(
                STAGE,
                "only a blocked governance job can be resumed",
            ));
        }
        self.bump_state_revision(STAGE)?;
        self.status = PostTurnGovernanceJobStatusV2::Pending;
        self.next_attempt_at = Some(now_secs);
        self.execution_block_authority = None;
        self.blocking_reason = None;
        self.last_error_class = None;
        self.last_failure_stage = None;
        self.last_failure_code = None;
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()
    }

    #[inline(never)]
    pub fn apply_resume_for_credential(
        &mut self,
        credential_ref_safe_id: &str,
        new_generation: u64,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_credential_resume";
        if credential_ref_safe_id.trim().is_empty() || new_generation == 0 {
            return Err(Error::invalid_input(
                STAGE,
                "safe credential identity and positive generation are required",
            ));
        }
        let block = self.execution_block_authority.as_ref().ok_or_else(|| {
            Error::conflict(
                STAGE,
                "governance job has no durable execution block authority",
            )
        })?;
        if self.status != PostTurnGovernanceJobStatusV2::BlockedConfiguration
            || !block.typed_block_reason.is_credential_scoped()
            || block.credential_ref_safe_id.as_deref() != Some(credential_ref_safe_id)
            || block
                .credential_generation
                .is_some_and(|generation| new_generation <= generation)
        {
            return Err(Error::conflict(
                STAGE,
                "credential recovery authority does not advance the exact blocked generation",
            ));
        }
        self.bump_state_revision(STAGE)?;
        self.status = PostTurnGovernanceJobStatusV2::Pending;
        self.next_attempt_at = Some(now_secs);
        self.execution_block_authority = None;
        self.blocking_reason = None;
        self.last_error_class = None;
        self.last_failure_stage = None;
        self.last_failure_code = None;
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()
    }

    #[inline(never)]
    pub fn apply_resume_for_provider_permission(
        &mut self,
        binding_id: &str,
        binding_revision: u64,
        new_generation: u64,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_permission_resume";
        if binding_id.trim().is_empty()
            || binding_id.trim() != binding_id
            || binding_revision == 0
            || new_generation == 0
        {
            return Err(Error::invalid_input(
                STAGE,
                "exact binding and advanced permission generation are required",
            ));
        }
        let block = self.execution_block_authority.as_ref().ok_or_else(|| {
            Error::conflict(
                STAGE,
                "governance job has no durable execution block authority",
            )
        })?;
        if self.status != PostTurnGovernanceJobStatusV2::BlockedPolicy
            || block.typed_block_reason
                != PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied
            || block.binding_id.as_deref() != Some(binding_id)
            || block.binding_revision != Some(binding_revision)
            || block
                .provider_permission_generation
                .is_none_or(|generation| new_generation <= generation)
            || self
                .last_provider_permission_recovery_generation
                .is_some_and(|generation| new_generation <= generation)
        {
            return Err(Error::conflict(
                STAGE,
                "permission recovery authority does not advance the exact blocked binding generation",
            ));
        }
        self.bump_state_revision(STAGE)?;
        self.status = PostTurnGovernanceJobStatusV2::Pending;
        self.next_attempt_at = Some(now_secs);
        self.execution_block_authority = None;
        self.last_provider_permission_recovery_generation = Some(new_generation);
        self.blocking_reason = None;
        self.last_error_class = None;
        self.last_failure_stage = None;
        self.last_failure_code = None;
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()
    }

    #[inline(never)]
    pub fn apply_yield(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        retry_after_secs: u64,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_yield";
        self.ensure_active_unexpired_lease(
            lease_owner,
            lease_epoch,
            now_secs,
            STAGE,
            "yield authority differs from the active unexpired lease",
        )?;
        let defer_secs = retry_after_secs.clamp(1, MAX_COOPERATIVE_YIELD_DEFER_SECS);
        self.bump_state_revision(STAGE)?;
        self.status = PostTurnGovernanceJobStatusV2::Pending;
        self.attempt_count = self.attempt_count.saturating_sub(1);
        self.lease_owner = None;
        self.lease_until = None;
        self.attempt_authority = None;
        self.next_attempt_at = Some(now_secs.saturating_add(defer_secs));
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()
    }

    /// Releases a claimed lease during graceful shutdown. Returns `Ok(false)`
    /// without mutation when the job is no longer leased by this owner/epoch.
    #[inline(never)]
    pub fn apply_shutdown_release(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        now_secs: u64,
    ) -> Result<bool> {
        const STAGE: &str = "post_turn_governance_shutdown_release";
        if self.status != PostTurnGovernanceJobStatusV2::Leased
            || self.lease_owner.as_deref() != Some(lease_owner)
            || self.lease_epoch != lease_epoch
            || self.lease_until.is_none_or(|until| until <= now_secs)
        {
            return Ok(false);
        }
        self.bump_state_revision(STAGE)?;
        self.status = PostTurnGovernanceJobStatusV2::Pending;
        self.attempt_count = self.attempt_count.saturating_sub(1);
        self.lease_owner = None;
        self.lease_until = None;
        self.attempt_authority = None;
        self.next_attempt_at = Some(now_secs);
        self.updated_at = monotonic_job_ts(now_secs, self.updated_at);
        self.validate()?;
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    pub fn apply_dead_letter(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        error_class: PostTurnGovernanceErrorClassV2,
        failure_stage: PostTurnGovernanceFailureStage,
        failure_code: PostTurnGovernanceFailureCode,
        reason: &str,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_fail";
        if error_class.is_retryable()
            || reason.trim().is_empty()
            || reason.chars().count() > MAX_POST_TURN_GOVERNANCE_ERROR_CHARS
        {
            return Err(Error::invalid_input(
                STAGE,
                "non-retryable error class and bounded reason are required",
            ));
        }
        self.ensure_active_unexpired_lease(
            lease_owner,
            lease_epoch,
            now_secs,
            STAGE,
            "failure authority differs from the active lease",
        )?;
        self.bump_state_revision(STAGE)?;
        let ts = monotonic_job_ts(now_secs, self.updated_at);
        self.status = PostTurnGovernanceJobStatusV2::DeadLetter;
        self.next_attempt_at = None;
        self.lease_owner = None;
        self.lease_until = None;
        self.execution_block_authority = None;
        self.last_error_class = Some(error_class);
        self.last_failure_stage = Some(failure_stage);
        self.last_failure_code = Some(failure_code);
        self.blocking_reason = Some(reason.to_string());
        self.updated_at = ts;
        self.terminal_at = Some(ts);
        self.validate()
    }

    #[inline(never)]
    pub fn apply_complete(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        receipt: PostTurnGovernanceReceiptV4,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "post_turn_governance_complete";
        self.ensure_active_unexpired_lease(
            lease_owner,
            lease_epoch,
            now_secs,
            STAGE,
            "completion authority differs from the active lease",
        )?;
        if !is_sha256_digest(&receipt.receipt_id)
            || receipt.semantic_transaction_id.trim().is_empty()
            || !is_sha256_digest(&receipt.mutation_plan_digest)
            || !is_sha256_digest(&receipt.memory_post_image_digest)
            || receipt.completed_at == 0
        {
            return Err(Error::invalid_input(STAGE, "completion receipt is invalid"));
        }
        receipt.decision_summary.validate()?;
        if receipt.receipt_id != receipt.canonical_receipt_id(&self.job_id)? {
            return Err(Error::invalid_input(
                STAGE,
                "completion receipt identity differs from its canonical payload",
            ));
        }
        self.bump_state_revision(STAGE)?;
        let ts = monotonic_job_ts(now_secs, self.updated_at);
        self.status = PostTurnGovernanceJobStatusV2::Succeeded;
        self.next_attempt_at = None;
        self.lease_owner = None;
        self.lease_until = None;
        self.execution_block_authority = None;
        self.blocking_reason = None;
        self.last_error_class = None;
        self.last_failure_stage = None;
        self.last_failure_code = None;
        self.receipt = Some(receipt);
        self.updated_at = ts;
        self.terminal_at = Some(ts);
        self.validate()
    }

    /// Transitions an active job into `Cancelled` in place. Returns `Ok(false)`
    /// if the job is already terminal (after validating it).
    #[inline(never)]
    pub fn apply_cancel(&mut self, reason: &str, now_secs: u64) -> Result<bool> {
        const STAGE: &str = "post_turn_governance_cancel";
        if reason.trim().is_empty() || reason.chars().count() > MAX_POST_TURN_GOVERNANCE_ERROR_CHARS
        {
            return Err(Error::invalid_input(
                STAGE,
                "cancellation reason is required and must fit within contract bounds",
            ));
        }
        if self.status.is_terminal() {
            self.validate()?;
            return Ok(false);
        }
        self.bump_state_revision(STAGE)?;
        let ts = monotonic_job_ts(now_secs, self.updated_at);
        self.status = PostTurnGovernanceJobStatusV2::Cancelled;
        self.next_attempt_at = None;
        self.lease_owner = None;
        self.lease_until = None;
        self.attempt_authority = None;
        self.execution_block_authority = None;
        self.blocking_reason = Some(reason.to_string());
        self.last_error_class = None;
        self.last_failure_stage = None;
        self.last_failure_code = None;
        self.terminal_at = Some(ts);
        self.updated_at = ts;
        self.validate()?;
        Ok(true)
    }
}
