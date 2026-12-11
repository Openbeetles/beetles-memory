use super::*;

use bm_core::memory::relationship_scope;

use crate::store_internal::post_turn_governance::yield_claimed_governance_job as store_yield_claimed_job;
use crate::{MemoryGovernanceClaimedJobYieldReport, MemoryGovernanceClaimedJobYieldRequest};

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

    pub(crate) fn fail_governance_job_boxed(
        &self,
        request: crate::MemoryGovernanceJobFailRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        Ok(Box::new(self.fail_governance_job(request)?.job))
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
        let job = *self.yield_claimed_governance_job_boxed(request)?;
        self.notify_learning_wake_sinks();
        Ok(MemoryGovernanceClaimedJobYieldReport { job })
    }

    pub(crate) fn yield_claimed_governance_job_boxed(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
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
        Ok(Box::new(job))
    }

    pub(crate) fn discover_semantic_governance_job(
        &self,
        subject_wide: bool,
        now_secs: u64,
        execution_available: bool,
    ) -> Result<crate::learning::SemanticLearningDiscovery> {
        use crate::semantic_discovery::{
            configuration_block, ConfigurationProbe, SemanticJobSchedule,
        };
        use bm_core::memory::POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE;

        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "post_turn_governance_job_discovery",
                "governance discovery requires StorePlatform",
            )
        })?;
        let read = |id: &str| -> Result<Box<PostTurnGovernanceJob>> {
            read_governance_job(store, id)?
                .map(Box::new)
                .ok_or_else(|| {
                    Error::conflict(
                        "post_turn_governance_job_discovery",
                        "scheduling reference points to a missing governance job",
                    )
                })
        };
        let mut schedule = SemanticJobSchedule::default();
        let mut observe = |key: &str| -> Result<()> {
            let Some(mut index) = read_governance_scope_index(store, key)? else {
                return Ok(());
            };
            if index.memory_space_id != self.config.memory_space_id
                || index.mounted_subject_id != self.config.subject_id
            {
                return Ok(());
            }
            // Inspect readily schedulable refs before any job whose external
            // configuration must be resolved from the authoritative document.
            index.active_jobs.sort_unstable_by_key(|reference| {
                reference.status == PostTurnGovernanceJobStatusV2::BlockedConfiguration
            });
            for reference in index.active_jobs {
                schedule.observe(
                    &index.scope_index_key,
                    reference,
                    now_secs,
                    execution_available,
                    |reference| {
                        let job = read(&reference.job_id)?;
                        let reason = configuration_block(
                            job.execution_block_authority
                                .as_ref()
                                .map(|authority| authority.typed_block_reason),
                            || Ok(self.find_governance_binding_snapshot(&job)?.is_some()),
                        )?;
                        Ok(ConfigurationProbe {
                            reason,
                            loaded: Some(job),
                        })
                    },
                )?;
            }
            Ok(())
        };
        if subject_wide {
            for key in store.list_json_keys(POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE)? {
                observe(&key)?;
            }
        } else {
            let identity = PostTurnGovernanceIdentityV2::new(
                &self.config.memory_space_id,
                &self.config.subject_id,
                &self.config.scope.channel,
                &self.config.scope.chat_id,
                "runtime-scope-job-query",
                "runtime-scope-job-query",
            )?;
            observe(&identity.scope_id())?;
        }
        schedule.resolve(read)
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let tool_regs = self
            .agent_tool_registries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let wake_sinks = self
            .learning_wake_sinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        Ok(Arc::new(MemoryRuntime {
            config: MemoryRuntimeConfig {
                scoped_runtime: next_scoped_rt,
                scope: next_scope,
                ..self.config.clone()
            },
            capabilities: self.capabilities.clone(),
            runtime_skill_materializer_resolver: self.runtime_skill_materializer_resolver.clone(),
            lifecycle: RuntimeLifecycleEngine,
            agent_tool_registries: Mutex::new(tool_regs),
            last_conversation_id: Mutex::new(Some(job.identity.conversation_id.clone())),
            governance_current_binding: Mutex::new(cur_binding),
            learning_wake_sinks: Mutex::new(wake_sinks),
            last_idle_cycle_disposition: AtomicU8::new(
                self.last_idle_cycle_disposition.load(Ordering::Relaxed),
            ),
            perception: Default::default(),
        }))
    }
}
