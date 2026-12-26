//! Single-source in-place FSM transitions for non-receipt `ProceduralFeedbackJobV2`
//! operations (`apply_cancel`, `apply_retry`, `apply_terminate`).
//!
//! Receipt- and checkpoint-bearing transitions (`claim`, `continue_reconciliation`,
//! `restart_reconciliation_snapshot`, `resume_reconciliation_capacity`, and
//! `complete`) intentionally keep exact timestamp coupling with their durable
//! receipt / checkpoint commitments and are not silently clamped here.

use super::{
    ProceduralFeedbackErrorClassV1, ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2,
    ProceduralLearningWorkV1,
};
use crate::memory::{monotonic_job_ts, retry_backoff_secs};
use crate::{Error, Result};

impl ProceduralFeedbackJobV2 {
    fn ensure_active_unexpired_lease(
        &self,
        lease_owner: &str,
        lease_epoch: u64,
        now_secs: u64,
        stage: &'static str,
    ) -> Result<()> {
        if self.status != ProceduralFeedbackJobStatusV1::Leased
            || self.lease_owner.as_deref() != Some(lease_owner)
            || self.lease_epoch != lease_epoch
            || self.lease_until.is_none_or(|deadline| deadline <= now_secs)
        {
            return Err(Error::conflict(
                stage,
                "operation authority differs from the active unexpired procedural lease",
            ));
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

    /// Cancels a non-terminal procedural job in place using a monotonically
    /// clamped timestamp (`now_secs.max(self.updated_at).max(1)`), guaranteeing
    /// `updated_at >= created_at` and `checkpoint.updated_at <= updated_at`
    /// even across clock rollbacks. Returns `Ok(false)` when already terminal.
    #[inline(never)]
    pub fn apply_cancel(&mut self, now_secs: u64, stage: &'static str) -> Result<bool> {
        if self.status.is_terminal() {
            self.validate()?;
            return Ok(false);
        }
        self.bump_state_revision(stage)?;
        let ts = monotonic_job_ts(now_secs, self.updated_at);
        self.status = ProceduralFeedbackJobStatusV1::Cancelled;
        self.next_attempt_at = None;
        self.lease_owner = None;
        self.lease_until = None;
        self.last_error_class = None;
        self.updated_at = ts;
        self.terminal_at = Some(ts);
        self.validate()?;
        Ok(true)
    }

    /// Transitions a leased procedural job into `BlockedCapacity` (reconcile
    /// budget overrun), `DeadLetter` (attempts exhausted), or `RetryWaiting`
    /// with exponential backoff.
    #[inline(never)]
    pub fn apply_retry(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        error_class: ProceduralFeedbackErrorClassV1,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "procedural_feedback_retry";
        if !error_class.retryable() {
            return Err(Error::invalid_input(
                STAGE,
                "non-retryable error must use repair-required transition",
            ));
        }
        self.ensure_active_unexpired_lease(lease_owner, lease_epoch, now_secs, STAGE)?;
        self.bump_state_revision(STAGE)?;
        let ts = monotonic_job_ts(now_secs, self.updated_at);
        self.lease_owner = None;
        self.lease_until = None;
        self.last_error_class = Some(error_class);
        self.updated_at = ts;
        let exhausted = self.attempt_count >= self.max_attempts;
        if error_class == ProceduralFeedbackErrorClassV1::BudgetExceeded
            && matches!(self.work, ProceduralLearningWorkV1::Reconcile { .. })
        {
            self.status = ProceduralFeedbackJobStatusV1::BlockedCapacity;
            self.next_attempt_at = None;
            self.terminal_at = None;
        } else if exhausted {
            self.status = ProceduralFeedbackJobStatusV1::DeadLetter;
            self.next_attempt_at = None;
            self.terminal_at = Some(ts);
        } else {
            let delay = retry_backoff_secs(self.attempt_count);
            self.status = ProceduralFeedbackJobStatusV1::RetryWaiting;
            self.next_attempt_at = Some(now_secs.saturating_add(delay));
            self.terminal_at = None;
        }
        self.validate()
    }

    /// Terminates a leased procedural job into `Cancelled` (for
    /// `AuthorityDenied` on `Feedback` work) or `RepairRequired`.
    #[inline(never)]
    pub fn apply_terminate(
        &mut self,
        lease_owner: &str,
        lease_epoch: u64,
        error_class: ProceduralFeedbackErrorClassV1,
        now_secs: u64,
    ) -> Result<()> {
        const STAGE: &str = "procedural_feedback_repair_required";
        self.ensure_active_unexpired_lease(lease_owner, lease_epoch, now_secs, STAGE)?;
        self.bump_state_revision(STAGE)?;
        let ts = monotonic_job_ts(now_secs, self.updated_at);
        self.status = if error_class == ProceduralFeedbackErrorClassV1::AuthorityDenied
            && matches!(self.work, ProceduralLearningWorkV1::Feedback { .. })
        {
            ProceduralFeedbackJobStatusV1::Cancelled
        } else {
            ProceduralFeedbackJobStatusV1::RepairRequired
        };
        self.next_attempt_at = None;
        self.lease_owner = None;
        self.lease_until = None;
        self.last_error_class = Some(error_class);
        self.updated_at = ts;
        self.terminal_at = Some(ts);
        self.validate()
    }
}
