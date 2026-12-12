use std::sync::atomic::Ordering;

use bm_core::llm::{LlmClient as CoreLlmClient, LlmHttpClient};
use bm_core::memory::{
    compile_autonomy_cadence_readout, idle_resource_pressure_blocks_run, AutonomyCadenceReadoutV1,
    AutonomyIdleDisposition, SubjectSoulLifecycleStateV1,
};
use bm_core::{Error, Result};

use super::MemoryRuntime;
use crate::{
    MemoryIdleSelfRuntimeReport, MemoryIdleSelfRuntimeRequest, PressureLevel,
    SubjectSoulSdkOperation,
};

impl MemoryRuntime {
    fn record_idle_disposition(
        &self,
        disposition: AutonomyIdleDisposition,
    ) -> AutonomyIdleDisposition {
        self.last_idle_cycle_disposition
            .store(disposition.to_u8(), Ordering::Relaxed);
        disposition
    }

    fn idle_report(
        &self,
        disposition: AutonomyIdleDisposition,
        next_eligible_idle_at: Option<u64>,
        reason: impl Into<String>,
    ) -> MemoryIdleSelfRuntimeReport {
        self.record_idle_disposition(disposition);
        MemoryIdleSelfRuntimeReport {
            disposition,
            next_eligible_idle_at,
            soul_mutated: false,
            non_soul_mutated: false,
            world_sense_updated: false,
            reason: reason.into(),
        }
    }

    /// Returns a sanitized, operator-safe readout of autonomous idle cadence.
    /// Never exposes private `AutonomyStrategy` prose.
    #[inline(never)]
    pub fn read_autonomy_cadence(&self) -> Result<AutonomyCadenceReadoutV1> {
        self.shared_runtime_budget();
        if !self.config.privacy_policy.operator_inspection_allowed {
            return Ok(AutonomyCadenceReadoutV1::inspection_denied());
        }
        if !(self.capabilities.maintenance.profile_allowed
            && self.capabilities.maintenance.compiled
            && self.capabilities.maintenance.config_enabled)
        {
            return Ok(AutonomyCadenceReadoutV1::profile_disabled());
        }
        let owner = self
            .mounted_soul_owner(SubjectSoulSdkOperation::Read)
            .map_err(|error| Error::config("read_autonomy_cadence", error.to_string()))?;
        let state = self.load_soul_const(&owner)?;
        let (strategy, continuity) = match state {
            Some(st) if st.state == SubjectSoulLifecycleStateV1::Active => {
                let inward = self.load_soul_inward()?;
                (
                    st.root.autonomy_strategy.as_deref().cloned(),
                    inward.self_continuity.as_deref().cloned(),
                )
            }
            _ => (None, None),
        };
        let disposition = AutonomyIdleDisposition::from_u8(
            self.last_idle_cycle_disposition.load(Ordering::Relaxed),
        );
        let mut readout =
            compile_autonomy_cadence_readout(strategy.as_ref(), continuity.as_ref(), disposition);
        readout.idle_enabled = false;
        readout.idle_interval_secs = None;
        readout.next_eligible_idle_at = None;
        Ok(readout)
    }

    /// Runs a single synchronous, budget-gated autonomous `IdleTick` check on ESP compact runtime.
    #[inline(never)]
    pub fn run_idle_self_runtime_tick(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn CoreLlmClient + Send + Sync),
        request: MemoryIdleSelfRuntimeRequest,
    ) -> Result<MemoryIdleSelfRuntimeReport> {
        self.run_idle_self_runtime_tick_with_authority(http, llm, request, None)
    }

    pub fn run_idle_self_runtime_tick_with_authority(
        &self,
        _http: &mut dyn LlmHttpClient,
        _llm: &(dyn CoreLlmClient + Send + Sync),
        request: MemoryIdleSelfRuntimeRequest,
        _authority: Option<&dyn crate::GovernanceCommitAuthority>,
    ) -> Result<MemoryIdleSelfRuntimeReport> {
        self.shared_runtime_budget();
        if let Some(reason) = self
            .subject_registry()
            .learning_controls(self.subject_id())
            .idle_growth_block()
        {
            return Ok(self.idle_report(AutonomyIdleDisposition::SkippedDisabled, None, reason));
        }
        if !(self.capabilities.maintenance.profile_allowed
            && self.capabilities.maintenance.compiled
            && self.capabilities.maintenance.config_enabled)
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "maintenance_capability_disabled",
            ));
        }
        if !self
            .config
            .privacy_policy
            .governance_model_disclosure_allowed
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "governance_model_disclosure_denied",
            ));
        }
        let now_secs = self.config.clock.now_secs();
        let resource_snapshot = self.runtime_resource_snapshot();
        let host_environment = crate::host_environment::resolve(
            self.config.host_environment_provider.as_ref(),
            now_secs,
        )?;
        if request.pressure == PressureLevel::Critical
            || idle_resource_pressure_blocks_run(
                Some(&resource_snapshot),
                host_environment.as_ref(),
            )
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::YieldedPressure,
                Some(now_secs.saturating_add(60)),
                "resource_pressure_or_host_busy",
            ));
        }
        let owner = self
            .mounted_soul_owner(SubjectSoulSdkOperation::Read)
            .map_err(|error| Error::config("idle_self_runtime", error.to_string()))?;
        let Some(st) = self.load_soul_const(&owner)? else {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "subject_soul_not_active",
            ));
        };
        if st.state != SubjectSoulLifecycleStateV1::Active {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "subject_soul_not_active",
            ));
        }
        if st
            .root
            .autonomy_strategy
            .as_deref()
            .filter(|s| s.idle_enabled && s.idle_interval_secs > 0)
            .is_none()
        {
            return Ok(self.idle_report(
                AutonomyIdleDisposition::SkippedDisabled,
                None,
                "autonomy_idle_disabled",
            ));
        }
        Ok(self.idle_report(
            AutonomyIdleDisposition::SkippedDisabled,
            None,
            "idle_self_runtime_unsupported_on_esp",
        ))
    }
}
