use super::*;

use bm_core::memory::relationship_scope;

use crate::store_internal::post_turn_governance::{
    list_subject_active_governance_jobs, yield_claimed_governance_job as store_yield_claimed_job,
};
use crate::{
    MemoryGovernanceActiveJobsReport, MemoryGovernanceClaimedJobYieldReport,
    MemoryGovernanceClaimedJobYieldRequest,
};

impl MemoryRuntime {
    pub(crate) fn governance_job_status_boxed(
        &self,
        job_id: &str,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(
            self.governance_job_status(crate::MemoryGovernanceJobStatusRequest {
                job_id: job_id.to_owned(),
            })?
            .job,
        ))
    }

    pub(crate) fn prepare_governance_attempt_authority_boxed(
        &self,
        request: crate::MemoryGovernanceAttemptAuthorityRequest,
    ) -> Result<Box<bm_core::memory::PostTurnGovernanceAttemptAuthorityV3>> {
        Ok(Box::new(
            self.prepare_governance_attempt_authority(request)?
                .authority,
        ))
    }

    pub(crate) fn claim_governance_job_boxed(
        &self,
        request: Box<crate::MemoryGovernanceJobClaimRequest>,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.claim_governance_job(*request)?.job))
    }

    pub(crate) fn resume_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceJobResumeRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.resume_governance_job(request)?.job))
    }

    pub(crate) fn retry_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceJobRetryRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.retry_governance_job(request)?.job))
    }

    pub(crate) fn fail_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceJobFailRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.fail_governance_job(request)?.job))
    }

    pub(crate) fn yield_claimed_governance_job_boxed(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.yield_claimed_governance_job(request)?.job))
    }

    pub(crate) fn block_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.block_governance_job(request)?.job))
    }

    pub(crate) fn block_claimed_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceClaimedJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.block_claimed_governance_job(request)?.job))
    }

    pub fn yield_claimed_governance_job(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<MemoryGovernanceClaimedJobYieldReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_yield",
                "claimed governance yield requires StorePlatform-backed runtime",
            )
        })?;
        let before =
            read_governance_job(store_platform, request.job_id.trim())?.ok_or_else(|| {
                Error::not_found("post_turn_governance_yield", "governance job not found")
            })?;
        self.validate_governance_job_runtime_scope(&before)?;
        let job = store_yield_claimed_job(
            store_platform,
            self.memory_write_transaction_scope()
                .with_conversation(before.identity.conversation_id.clone()),
            &self.runtime_budget(),
            &before.job_id,
            &request.lease_owner,
            request.lease_epoch,
            request.retry_after_secs,
            self.config.clock.now_secs(),
        )?;
        Ok(MemoryGovernanceClaimedJobYieldReport { job })
    }

    pub(crate) fn active_subject_governance_jobs(
        &self,
        limit: usize,
    ) -> Result<MemoryGovernanceActiveJobsReport> {
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let clamped_limit = limit.clamp(1, 32);
        let store_platform = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_subject_active_jobs",
                "subject governance jobs require StorePlatform-backed runtime",
            )
        })?;
        let mut jobs = list_subject_active_governance_jobs(
            store_platform,
            &self.config.memory_space_id,
            &self.config.subject_id,
        )?;
        let now_secs = self.config.clock.now_secs();
        jobs.sort_by_key(|job| {
            let priority = match job.status {
                PostTurnGovernanceJobStatusV2::Pending
                | PostTurnGovernanceJobStatusV2::RetryWaiting => {
                    if job
                        .next_attempt_at
                        .is_none_or(|eligible_at| eligible_at <= now_secs)
                    {
                        0
                    } else {
                        4
                    }
                }
                PostTurnGovernanceJobStatusV2::Leased => {
                    if job.lease_until.is_none_or(|deadline| deadline <= now_secs) {
                        0
                    } else {
                        4
                    }
                }
                PostTurnGovernanceJobStatusV2::BlockedConfiguration => 1,
                PostTurnGovernanceJobStatusV2::BlockedPolicy => 2,
                PostTurnGovernanceJobStatusV2::BlockedCapability => 3,
                PostTurnGovernanceJobStatusV2::Succeeded
                | PostTurnGovernanceJobStatusV2::Cancelled
                | PostTurnGovernanceJobStatusV2::DeadLetter => 5,
            };
            (
                priority,
                job.next_attempt_at.unwrap_or(job.created_at),
                job.created_at,
                job.job_id.clone(),
            )
        });
        let has_more = jobs.len() > clamped_limit;
        jobs.truncate(clamped_limit);
        Ok(MemoryGovernanceActiveJobsReport { jobs, has_more })
    }

    pub(crate) fn runtime_for_subject_governance_job(
        self: &Arc<Self>,
        job: &PostTurnGovernanceJob,
    ) -> Result<Arc<Self>> {
        if job.identity.memory_space_id != self.config.memory_space_id
            || job.identity.mounted_subject_id != self.config.subject_id
        {
            return Err(Error::config(
                "post_turn_governance_scope",
                "governance job subject differs from mounted runtime",
            ));
        }
        if job.identity.channel_id == self.config.scope.channel
            && job.identity.chat_id == self.config.scope.chat_id
        {
            return Ok(Arc::clone(self));
        }
        let next_scope = MemoryScope {
            channel: job.identity.channel_id.clone(),
            chat_id: job.identity.chat_id.clone(),
            conversation_id: Some(job.identity.conversation_id.clone()),
        };
        let mut next_scoped_rt = self.config.scoped_runtime.clone();
        next_scoped_rt.relationship_scope = Some(relationship_scope(
            &self.config.subject_id,
            &next_scope.channel,
            &next_scope.chat_id,
            Some(job.identity.conversation_id.clone()),
        ));
        let cur_binding = self
            .governance_current_binding
            .lock()
            .expect("governance current binding lock")
            .clone();
        let tool_regs = self
            .agent_tool_registries
            .lock()
            .expect("agent tool registries lock")
            .clone();
        let wake_sinks = self
            .learning_wake_sinks
            .lock()
            .expect("learning wake sinks lock")
            .clone();
        Ok(Arc::new(MemoryRuntime {
            config: MemoryRuntimeConfig {
                identity: self.config.identity.clone(),
                memory_space_id: self.config.memory_space_id.clone(),
                subject_id: self.config.subject_id.clone(),
                scoped_runtime: next_scoped_rt,
                subject_registry: self.config.subject_registry.clone(),
                subject_relationship_graph: self.config.subject_relationship_graph.clone(),
                scope: next_scope,
                profile: self.config.profile,
                platform: Arc::clone(&self.config.platform),
                long_term_memory_read_store: Arc::clone(&self.config.long_term_memory_read_store),
                long_term_memory_control_store: Arc::clone(
                    &self.config.long_term_memory_control_store,
                ),
                store_platform: self.config.store_platform.clone(),
                procedural_selection_signer: self.config.procedural_selection_signer.clone(),
                llm: self.config.llm.clone(),
                clock: Arc::clone(&self.config.clock),
                user_local_time_provider: Arc::clone(&self.config.user_local_time_provider),
                capability_policy: self.config.capability_policy.clone(),
                privacy_policy: self.config.privacy_policy.clone(),
                audit_sink: Arc::clone(&self.config.audit_sink),
                runtime_budget_authority: Arc::clone(&self.config.runtime_budget_authority),
                agent_skill_registry: self.config.agent_skill_registry.clone(),
                procedural_applicability_context: self
                    .config
                    .procedural_applicability_context
                    .clone(),
                runtime_skill_applicability_context: self
                    .config
                    .runtime_skill_applicability_context
                    .clone(),
                runtime_skill_premise_observations: self
                    .config
                    .runtime_skill_premise_observations
                    .clone(),
            },
            capabilities: self.capabilities.clone(),
            runtime_skill_materializer_resolver: self.runtime_skill_materializer_resolver.clone(),
            lifecycle: RuntimeLifecycleEngine,
            agent_tool_registries: Mutex::new(tool_regs),
            last_conversation_id: Mutex::new(Some(job.identity.conversation_id.clone())),
            governance_current_binding: Mutex::new(cur_binding),
            learning_wake_sinks: Mutex::new(wake_sinks),
            perception: Mutex::default(),
        }))
    }
}
