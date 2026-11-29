//! Compact Post-Turn Governance (`SoulPulseV1` + `PrivateGarden`), Maintenance,
//! Recovery & Operator Inspection for `target-esp` (`SPEH1` Option A).

use std::sync::Arc;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::llm::{LlmClient as CoreLlmClient, LlmHttpClient, Message, ToolChoicePolicy};
use bm_core::memory::{
    append_core_revision_record, assess_soul_pulse_signals, build_deferred_governance_queue_report,
    should_fire_soul_pulse_l1, should_fire_soul_pulse_l2_constitutional,
    system_governor_subject_id, ContinuityCapsuleMaintenanceOutcome, CoreRevisionOutcome,
    CoreRevisionRecord, DeferredGovernanceQueueReport, ExecutionStateRefreshOutcome, InnerLife,
    LongTermMemoryConfidence, LongTermMemoryDraft, LongTermMemoryFreshness, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemoryRefreshRequestOutcome, LongTermMemorySourceScope,
    LongTermMemorySourceType, LongTermMemoryStaleHint, MemoryEvidenceAuthority,
    MemoryHygieneInspection, MemoryHygieneOutcome, MemoryPrivacyClass,
    MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy, MemorySystemKind, OuterVoice,
    PostReplyMemoryMaintenanceOutcome, PostTurnGovernanceAttemptAuthorityV3,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceDecisionSummaryV1,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
    PostTurnGovernanceMethodApplicationV1, PostTurnGovernanceReceiptV4,
    PostTurnPrivateGardenReport, PostTurnSemanticGovernanceReport, SelfRuntimeJobPayload,
    SelfRuntimeTrigger, SessionSummaryRefreshOutcome, SoulPulseL1InlinePatchV1,
    TranscriptTurnRecord,
};
use bm_core::platform::MemoryOperatorSurfaceSummary;
use bm_core::runtime::{
    build_runtime_lifecycle_diagnosis, RuntimeLifecycleEffect, RuntimeLifecycleModeInput,
    RuntimeLifecycleOperation, RuntimeLifecycleReport, RuntimeLifecycleTrigger,
    SoulKernelRecoveryAction, SoulKernelRecoveryReport, SoulKernelStatus,
};
use bm_core::task_execution::TaskLearningMaintenanceOutcome;
use bm_core::{Error, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::learning::{
    MemoryLearningAttachmentIdentity, MemoryLearningAttachmentStatusAuthority,
    MemoryLearningServiceControlAuthorities, MemoryLearningServiceControlAuthority,
    MemoryLearningServiceControlOperation, MemoryLearningServiceStatusAuthority,
    MemoryLearningWakeSink,
};
use crate::ops::{
    MemoryCloseReport, MemoryCloseRequest, MemoryGovernanceActiveJobsReport,
    MemoryGovernanceActiveJobsRequest, MemoryGovernanceAttemptAuthorityRequest,
    MemoryGovernanceBindingInstallReport, MemoryGovernanceBindingInstallRequest,
    MemoryGovernanceBlockKind, MemoryGovernanceClaimedJobBlockRequest,
    MemoryGovernanceClaimedJobYieldReport, MemoryGovernanceClaimedJobYieldRequest,
    MemoryGovernanceCredentialChangedReport, MemoryGovernanceCredentialChangedRequest,
    MemoryGovernanceJobBlockRequest, MemoryGovernanceJobClaimRequest,
    MemoryGovernanceJobFailRequest, MemoryGovernanceJobResumeRequest,
    MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunReport, MemoryGovernanceJobRunRequest,
    MemoryGovernanceJobStatusReport, MemoryGovernanceJobStatusRequest,
    MemoryGovernanceProviderPermissionChangedReport,
    MemoryGovernanceProviderPermissionChangedRequest, MemoryGovernanceReconcileReport,
    MemoryGovernanceReconcileRequest, MemoryInspectionReport, MemoryInspectionRequest,
    MemoryMaintenanceReport, MemoryMaintenanceRequest, MemoryRecoverReport, MemoryRecoverRequest,
    MemoryReplayReport, MemoryReplayRequest, MemoryRetentionCompactionReport,
    MemoryRetentionCompactionRequest, MemorySpaceExportReport, MemorySpaceExportRequest,
    MemorySpaceImportReport, MemorySpaceImportRequest, RuntimeOperatorAction,
    RuntimeOperatorActionReport,
};
use crate::store_internal::event::MemoryStoreEventKind;

use super::long_term_skill_ops::{NS_LTM, NS_RSKILL};
use super::soul_ops::{bare_hex_sha256, NS_SOUL_CONST, NS_SOUL_INWARD, NS_SOUL_REL};
use super::store::CompactEspStore;
use super::turn_transcript_ops::NS_SESS_SUM;
use super::MemoryRuntime;

pub(super) const NS_GOV_BIND: &str = "gov_bind";
pub(super) const NS_GOV_JOB: &str = "gov_job";

#[derive(Default, Deserialize)]
struct CompactPrivateGardenPatch {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Default, Deserialize)]
struct CompactFactualItem {
    #[serde(default)]
    topic: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Default, Deserialize)]
struct EspConsolidatedPostTurnPulseV1 {
    #[serde(default)]
    long_term: Vec<CompactFactualItem>,
    #[serde(default)]
    soul_pulse: Option<SoulPulseL1InlinePatchV1>,
    #[serde(default)]
    private_garden: Option<CompactPrivateGardenPatch>,
}

const CONSOLIDATED_ESP_PULSE_PROMPT: &str = "You are the consolidated post-turn pulse runtime for Beetle Memory. Return single JSON {\"long_term\":[{\"topic\":\"...\",\"content\":\"...\"}],\"soul_pulse\":{\"inner_mood\":...,\"continuity_bridge\":...,\"outer_voice_tone\":...},\"private_garden\":{\"path\":\"notes/inner.md\",\"content\":\"...\"}} or {}.";

#[inline(never)]
fn parse_consolidated_esp_pulse(raw: &str) -> Result<Box<EspConsolidatedPostTurnPulseV1>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "{}" {
        return Ok(Box::default());
    }
    if trimmed.starts_with('[') {
        let items: Vec<CompactFactualItem> = bm_core::compact_runtime::json::from_str(trimmed)
            .map_err(|_| {
                Error::malformed_model_output(
                    "long_term_memory_extraction_output",
                    "expected_json_array",
                )
            })?;
        return Ok(Box::new(EspConsolidatedPostTurnPulseV1 {
            long_term: items,
            soul_pulse: None,
            private_garden: None,
        }));
    }
    bm_core::compact_runtime::json::from_str(trimmed)
        .map(Box::new)
        .map_err(|_| {
            Error::malformed_model_output(
                "consolidated_esp_governance_output",
                "expected_consolidated_pulse_json",
            )
        })
}

impl MemoryRuntime {
    pub(crate) fn notify_wake_sinks(&self) {
        let mut sinks = self
            .learning_wake_sinks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sinks.retain(|weak| {
            if let Some(sink) = weak.upgrade() {
                sink.wake();
                true
            } else {
                false
            }
        });
    }

    pub fn register_learning_wake_sink(&self, sink: Arc<dyn MemoryLearningWakeSink>) {
        self.learning_wake_sinks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::downgrade(&sink));
    }

    #[inline(never)]
    pub fn install_governance_binding(
        &self,
        request: MemoryGovernanceBindingInstallRequest,
    ) -> Result<MemoryGovernanceBindingInstallReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let now = self.config.clock.now_secs().max(1);
        let snapshot = PostTurnGovernanceBindingSnapshotV1::new(
            request.source_owner_id,
            request.source_config_id,
            request.source_revision,
            request.protocol,
            request.endpoint,
            request.model_id,
            request.credential_reference,
            request.request_timeout_ms,
            request.max_input_tokens,
            request.max_output_tokens,
            request.provider_permission_generation,
            now,
        )?;
        let bkey = snapshot.storage_key();
        let rec = CompactEspStore::put_json_serialized(NS_GOV_BIND, &bkey, &snapshot)?;
        self.config
            .store
            .commit_records(&format!("tx-bind-{bkey}"), vec![rec], Vec::new())?;
        *self
            .governance_current_binding
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Some(PostTurnGovernanceExecutionBindingV1::Bound {
                binding_id: snapshot.binding_id.clone(),
                binding_revision: snapshot.binding_revision,
            });
        self.notify_wake_sinks();
        Ok(MemoryGovernanceBindingInstallReport { binding: snapshot })
    }

    #[inline(never)]
    pub fn deferred_governance_report(&self) -> Result<DeferredGovernanceQueueReport> {
        let raws = self.config.store.list_raw_prefix(NS_GOV_JOB, "", 128);
        let mut jobs: Vec<PostTurnGovernanceJob> = Vec::new();
        for (_, raw) in raws {
            let job =
                bm_core::compact_runtime::json::from_slice::<Box<PostTurnGovernanceJob>>(&raw)
                    .map_err(|e| Error::config("compact_esp_store_decode", e.to_string()))?;
            if job.identity.memory_space_id == self.config.memory_space_id
                && job.identity.mounted_subject_id == self.config.subject_id
            {
                jobs.push(*job);
            }
        }
        Ok(build_deferred_governance_queue_report(&jobs, 16))
    }

    pub(crate) fn governance_now_secs(&self) -> u64 {
        self.config.clock.now_secs().max(1)
    }

    pub(crate) fn governance_attachment_identity(
        &self,
    ) -> Result<MemoryLearningAttachmentIdentity> {
        let reg_bytes = bm_core::compact_runtime::json::to_vec(&self.config.subject_registry)
            .unwrap_or_default();
        let reg_digest = format!("sha256:{:x}", Sha256::digest(&reg_bytes));
        Ok(MemoryLearningAttachmentIdentity::new(
            self.config.store.store_authority_digest().to_owned(),
            reg_digest,
            self.config.memory_space_id.clone(),
            self.config.subject_id.clone(),
            self.config.scope.channel.clone(),
            self.config.scope.chat_id.clone(),
        ))
    }

    pub fn learning_service_status_authority(
        &self,
    ) -> Result<MemoryLearningServiceStatusAuthority> {
        Ok(MemoryLearningServiceStatusAuthority::new(
            self.governance_attachment_identity()?,
        ))
    }

    pub fn learning_service_control_authorities(
        &self,
    ) -> Result<MemoryLearningServiceControlAuthorities> {
        let id = self.governance_attachment_identity()?;
        let gov = system_governor_subject_id(&self.config.identity.owner_id);
        Ok(MemoryLearningServiceControlAuthorities::new(
            MemoryLearningServiceControlAuthority::new(
                id.clone(),
                MemoryLearningServiceControlOperation::CredentialRecovery,
                gov.clone(),
            ),
            MemoryLearningServiceControlAuthority::new(
                id,
                MemoryLearningServiceControlOperation::ProviderPermissionRecovery,
                gov,
            ),
        ))
    }

    pub fn learning_attachment_status_authority(
        &self,
    ) -> Result<MemoryLearningAttachmentStatusAuthority> {
        Ok(MemoryLearningAttachmentStatusAuthority::new(
            self.governance_attachment_identity()?,
        ))
    }

    pub(crate) fn active_governance_jobs(
        &self,
        request: MemoryGovernanceActiveJobsRequest,
    ) -> Result<MemoryGovernanceActiveJobsReport> {
        let now = self.governance_now_secs();
        let rows: Vec<(String, PostTurnGovernanceJob)> =
            self.config.store.list_json_prefix(NS_GOV_JOB, "", 128)?;
        let mut jobs: Vec<PostTurnGovernanceJob> = rows
            .into_iter()
            .map(|(_, j)| j)
            .filter(|j| {
                j.status.is_active()
                    && j.identity.memory_space_id == self.config.memory_space_id
                    && j.identity.mounted_subject_id == self.config.subject_id
            })
            .collect();
        jobs.compact_sort_by(|a, b| {
            let prio = |j: &PostTurnGovernanceJob| match j.status {
                PostTurnGovernanceJobStatusV2::Pending
                | PostTurnGovernanceJobStatusV2::RetryWaiting => {
                    if j.next_attempt_at.is_none_or(|t| t <= now) {
                        0u8
                    } else {
                        4u8
                    }
                }
                PostTurnGovernanceJobStatusV2::Leased => {
                    if j.lease_until.is_none_or(|t| t <= now) {
                        0u8
                    } else {
                        4u8
                    }
                }
                _ => 2u8,
            };
            prio(a)
                .cmp(&prio(b))
                .then_with(|| {
                    a.next_attempt_at
                        .unwrap_or(a.created_at)
                        .cmp(&b.next_attempt_at.unwrap_or(b.created_at))
                })
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.job_id.cmp(&b.job_id))
        });
        let limit = request.limit.clamp(1, 64);
        let has_more = jobs.len() > limit;
        jobs.truncate(limit);
        Ok(MemoryGovernanceActiveJobsReport { jobs, has_more })
    }

    pub(crate) fn active_subject_governance_jobs(
        &self,
        limit: usize,
    ) -> Result<MemoryGovernanceActiveJobsReport> {
        self.active_governance_jobs(MemoryGovernanceActiveJobsRequest { limit })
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
        Ok(Arc::clone(self))
    }

    #[inline(never)]
    pub(crate) fn governance_job_status_boxed(
        &self,
        job_id: &str,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        self.config
            .store
            .get_json_boxed(NS_GOV_JOB, job_id)?
            .ok_or_else(|| Error::not_found("governance_job", "job not found"))
    }

    #[inline(never)]
    pub fn governance_job_status(
        &self,
        request: MemoryGovernanceJobStatusRequest,
    ) -> Result<MemoryGovernanceJobStatusReport> {
        let job = *self.governance_job_status_boxed(&request.job_id)?;
        Ok(MemoryGovernanceJobStatusReport { job })
    }

    pub(crate) fn governance_binding_snapshot_for_job(
        &self,
        job: &PostTurnGovernanceJob,
    ) -> Result<PostTurnGovernanceBindingSnapshotV1> {
        let binding = match &job.execution_binding {
            PostTurnGovernanceExecutionBindingV1::Bound {
                binding_id,
                binding_revision,
            } => (binding_id.clone(), *binding_revision),
            PostTurnGovernanceExecutionBindingV1::Unbound => {
                let cur = self
                    .governance_current_binding
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                match cur {
                    Some(PostTurnGovernanceExecutionBindingV1::Bound {
                        binding_id,
                        binding_revision,
                    }) => (binding_id, binding_revision),
                    _ => {
                        return Err(Error::not_found(
                            "governance_binding",
                            "no governance execution binding installed",
                        ));
                    }
                }
            }
        };
        let bkey = format!("{}:{}", binding.0, binding.1);
        self.config
            .store
            .get_json(NS_GOV_BIND, &bkey)?
            .ok_or_else(|| Error::not_found("governance_binding", "binding snapshot missing"))
    }

    #[inline(never)]
    pub(crate) fn prepare_governance_attempt_authority_boxed(
        &self,
        request: MemoryGovernanceAttemptAuthorityRequest,
    ) -> Result<Box<PostTurnGovernanceAttemptAuthorityV3>> {
        if !self
            .config
            .privacy_policy
            .governance_model_disclosure_allowed
        {
            return Err(Error::config_code(
                "governance_disclosure_authority",
                "disclosure_forbidden_by_privacy_policy",
            ));
        }
        let job = self.governance_job_status_boxed(&request.job_id)?;
        let disc_digest = format!(
            "sha256:{}",
            bare_hex_sha256(
                "esp_gov_disclosure_v1",
                &[
                    job.job_id.as_bytes(),
                    request.binding_id.as_bytes(),
                    &request.binding_revision.to_be_bytes()
                ]
            )
        );
        let authority = Box::new(PostTurnGovernanceAttemptAuthorityV3 {
            binding_id: request.binding_id,
            binding_revision: request.binding_revision,
            model_id: request.model_id,
            privacy_authority: job.privacy_authority,
            transcript_lifecycle_revision: job.transcript_sequence.max(1),
            disclosure_authority_digest: disc_digest,
        });
        authority.validate()?;
        Ok(authority)
    }

    fn save_gov_job(&self, job: &PostTurnGovernanceJob) -> Result<()> {
        let rec = CompactEspStore::put_json_serialized(NS_GOV_JOB, &job.job_id, job)?;
        self.config.store.commit_records(
            &format!("tx-job-{}", job.state_revision),
            vec![rec],
            Vec::new(),
        )
    }

    #[inline(never)]
    pub(crate) fn claim_governance_job_boxed(
        &self,
        request: Box<MemoryGovernanceJobClaimRequest>,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        if job.status == PostTurnGovernanceJobStatusV2::Leased
            && job.lease_until.is_some_and(|u| u > now)
        {
            return Err(Error::conflict(
                "governance_job_claim",
                "job already leased",
            ));
        }
        job.status = PostTurnGovernanceJobStatusV2::Leased;
        job.lease_owner = Some(request.lease_owner);
        job.lease_until = Some(request.lease_until);
        job.lease_epoch = job.lease_epoch.saturating_add(1);
        job.attempt_count = job.attempt_count.saturating_add(1);
        job.attempt_authority = Some(request.authority);
        job.execution_block_authority = None;
        job.blocking_reason = None;
        job.state_revision = job.state_revision.saturating_add(1);
        job.updated_at = now.max(job.updated_at);
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn block_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        job.status = match request.kind {
            MemoryGovernanceBlockKind::Configuration => {
                PostTurnGovernanceJobStatusV2::BlockedConfiguration
            }
            MemoryGovernanceBlockKind::Capability => {
                PostTurnGovernanceJobStatusV2::BlockedCapability
            }
            MemoryGovernanceBlockKind::Policy => PostTurnGovernanceJobStatusV2::BlockedPolicy,
        };
        job.blocking_reason = Some(request.reason);
        job.execution_block_authority = request.execution_block_authority;
        job.lease_owner = None;
        job.lease_until = None;
        job.state_revision = job.state_revision.saturating_add(1);
        job.updated_at = self.governance_now_secs().max(job.updated_at);
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn block_claimed_governance_job_boxed(
        &self,
        request: MemoryGovernanceClaimedJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        self.block_governance_job_boxed(MemoryGovernanceJobBlockRequest {
            job_id: request.job_id,
            kind: request.kind,
            reason: request.reason,
            execution_block_authority: request.execution_block_authority,
        })
    }

    #[inline(never)]
    pub(crate) fn yield_claimed_governance_job_boxed(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        if job.status != PostTurnGovernanceJobStatusV2::Leased
            || job.lease_owner.as_deref() != Some(request.lease_owner.as_str())
            || job.lease_epoch != request.lease_epoch
            || job.lease_until.is_none_or(|until| until <= now)
        {
            return Err(Error::conflict(
                "post_turn_governance_yield",
                "yield authority differs from the active unexpired lease",
            ));
        }
        let defer = request.retry_after_secs.clamp(1, 300);
        job.status = PostTurnGovernanceJobStatusV2::Pending;
        job.attempt_count = job.attempt_count.saturating_sub(1);
        job.lease_owner = None;
        job.lease_until = None;
        job.attempt_authority = None;
        job.next_attempt_at = Some(now.saturating_add(defer));
        job.state_revision = job.state_revision.saturating_add(1);
        job.updated_at = now.max(job.updated_at);
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub fn yield_claimed_governance_job(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<MemoryGovernanceClaimedJobYieldReport> {
        let job = *self.yield_claimed_governance_job_boxed(request)?;
        Ok(MemoryGovernanceClaimedJobYieldReport { job })
    }

    #[inline(never)]
    pub(crate) fn resume_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobResumeRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.status = PostTurnGovernanceJobStatusV2::Pending;
        job.next_attempt_at = Some(now);
        job.blocking_reason = None;
        job.execution_block_authority = None;
        job.state_revision = job.state_revision.saturating_add(1);
        job.updated_at = now.max(job.updated_at);
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn retry_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobRetryRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.lease_owner = None;
        job.lease_until = None;
        job.last_error_class = Some(request.error_class);
        job.last_failure_stage = Some(request.failure_stage);
        job.last_failure_code = Some(request.failure_code);
        if job.attempt_count >= job.max_attempts {
            job.status = PostTurnGovernanceJobStatusV2::DeadLetter;
            job.terminal_at = Some(now);
        } else {
            job.status = PostTurnGovernanceJobStatusV2::RetryWaiting;
            job.next_attempt_at = Some(now.saturating_add(5));
        }
        job.state_revision = job.state_revision.saturating_add(1);
        job.updated_at = now.max(job.updated_at);
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn fail_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobFailRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.status = PostTurnGovernanceJobStatusV2::DeadLetter;
        job.lease_owner = None;
        job.lease_until = None;
        job.blocking_reason = Some(request.reason);
        job.last_error_class = Some(request.error_class);
        job.last_failure_stage = Some(request.failure_stage);
        job.last_failure_code = Some(request.failure_code);
        job.terminal_at = Some(now);
        job.state_revision = job.state_revision.saturating_add(1);
        job.updated_at = now.max(job.updated_at);
        self.save_gov_job(&job)?;
        Ok(job)
    }

    pub(crate) fn revalidate_governance_egress_authority(
        &self,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
    ) -> Result<()> {
        let job = self.governance_job_status_boxed(job_id)?;
        if job.status != PostTurnGovernanceJobStatusV2::Leased
            || job.lease_owner.as_deref() != Some(lease_owner)
            || job.lease_epoch != lease_epoch
        {
            return Err(Error::conflict(
                "governance_egress_authority",
                "job lease or authority is no longer active",
            ));
        }
        Ok(())
    }

    pub fn governance_credential_changed(
        &self,
        request: MemoryGovernanceCredentialChangedRequest,
    ) -> Result<MemoryGovernanceCredentialChangedReport> {
        if !request.authority.authorizes(
            &self.governance_attachment_identity()?,
            MemoryLearningServiceControlOperation::CredentialRecovery,
        ) {
            return Err(Error::config_code("governance_control", "authority_denied"));
        }
        Ok(MemoryGovernanceCredentialChangedReport {
            resumed_jobs: 0,
            already_applied_jobs: 0,
        })
    }

    pub fn governance_provider_permission_changed(
        &self,
        request: MemoryGovernanceProviderPermissionChangedRequest,
    ) -> Result<MemoryGovernanceProviderPermissionChangedReport> {
        if !request.authority.authorizes(
            &self.governance_attachment_identity()?,
            MemoryLearningServiceControlOperation::ProviderPermissionRecovery,
        ) {
            return Err(Error::config_code("governance_control", "authority_denied"));
        }
        Ok(MemoryGovernanceProviderPermissionChangedReport {
            resumed_jobs: 0,
            already_applied_jobs: 0,
        })
    }

    pub fn reconcile_governance_intents(
        &self,
        _request: MemoryGovernanceReconcileRequest,
    ) -> Result<MemoryGovernanceReconcileReport> {
        Ok(MemoryGovernanceReconcileReport {
            inspected: 0,
            created: 0,
            cursor_sequence: 0,
            has_more: false,
            procedural_created: 0,
            procedural_cursor_sequence: 0,
            procedural_has_more: false,
        })
    }

    #[inline(never)]
    pub(crate) fn run_claimed_governance(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: Option<&(dyn CoreLlmClient + Send + Sync)>,
        request: MemoryGovernanceJobRunRequest,
    ) -> Result<MemoryGovernanceJobRunReport> {
        self.revalidate_governance_egress_authority(
            &request.job_id,
            &request.lease_owner,
            request.lease_epoch,
        )?;
        let llm = llm.ok_or_else(|| Error::config_code("governance_execution", "missing_llm"))?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let tkey = format!(
            "trn:{}:{}:{}:{}",
            job.identity.memory_space_id,
            job.identity.channel_id,
            job.identity.conversation_id,
            job.identity.turn_id
        );
        let turn: Box<TranscriptTurnRecord> = self
            .load_stored_turn_boxed(&tkey)?
            .ok_or_else(|| Error::not_found("governance_transcript", "turn missing"))?;
        if !turn.permits_post_turn_learning() {
            job.status = PostTurnGovernanceJobStatusV2::Cancelled;
            job.terminal_at = Some(self.governance_now_secs());
            job.state_revision += 1;
            self.save_gov_job(&job)?;
            return Ok(MemoryGovernanceJobRunReport {
                job: *job,
                private_garden_self_work: PostTurnPrivateGardenReport::skipped("turn_withdrawn"),
                semantic_governance: PostTurnSemanticGovernanceReport::skipped("turn_withdrawn"),
            });
        }
        let now = self.governance_now_secs();
        let mut redo_records = Vec::new();
        let (user_text, reply_text, turn_msgs, soul_admitted) = Self::build_turn_gov_inputs(&turn);
        let resp = llm.chat(
            http,
            CONSOLIDATED_ESP_PULSE_PROMPT,
            &turn_msgs,
            None,
            ToolChoicePolicy::Auto,
        )?;
        let mut pulse = parse_consolidated_esp_pulse(&resp.content)?;
        let pg_report = self.apply_pg_patch(
            pulse.private_garden.take(),
            soul_admitted,
            now,
            &mut redo_records,
        )?;
        if soul_admitted {
            self.apply_soul_pulse_patch(
                pulse.soul_pulse.take(),
                &job,
                &turn,
                &user_text,
                &reply_text,
                now,
                &mut redo_records,
            )?;
        }
        let sem_report = self.apply_ltm_items(
            &pulse.long_term,
            &job.identity.chat_id,
            &turn.turn_id,
            now,
            &mut redo_records,
        )?;
        self.finalize_claimed_gov_job(job, pg_report, sem_report, redo_records, now)
    }

    #[inline(never)]
    fn build_turn_gov_inputs(turn: &TranscriptTurnRecord) -> (String, String, [Message; 1], bool) {
        let user_text: String = turn
            .input_messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let reply_text: String = turn
            .assistant_messages
            .iter()
            .map(|a| a.message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let turn_msgs = [Message {
            role: std::borrow::Cow::Borrowed("user"),
            content: format!("User:\n{user_text}\nAssistant:\n{reply_text}"),
        }];
        let soul_admitted = turn
            .learning_evidence
            .as_ref()
            .and_then(|e| e.selection_receipt.as_ref())
            .and_then(|r| r.soul_source_admission.as_ref())
            .is_some();
        (user_text, reply_text, turn_msgs, soul_admitted)
    }

    #[inline(never)]
    fn apply_pg_patch(
        &self,
        patch: Option<CompactPrivateGardenPatch>,
        soul_admitted: bool,
        now: u64,
        redo_records: &mut Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
    ) -> Result<PostTurnPrivateGardenReport> {
        if !soul_admitted {
            return Ok(PostTurnPrivateGardenReport::skipped(
                "soul_source_not_current",
            ));
        }
        let Some(patch) = patch else {
            return Ok(PostTurnPrivateGardenReport::no_change(
                "no_private_garden_update",
            ));
        };
        if let (Some(path), Some(content)) = (patch.path, patch.content) {
            if !path.trim().is_empty() && !content.trim().is_empty() {
                let (rec, _) = self.upsert_private_garden_record(&path, &content, now)?;
                redo_records.push(rec);
                return Ok(PostTurnPrivateGardenReport::applied(1, 0, 0));
            }
        }
        Ok(PostTurnPrivateGardenReport::no_change(
            "no_private_garden_update",
        ))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn apply_soul_pulse_patch(
        &self,
        patch: Option<SoulPulseL1InlinePatchV1>,
        job: &PostTurnGovernanceJob,
        turn: &TranscriptTurnRecord,
        user_text: &str,
        reply_text: &str,
        now: u64,
        redo_records: &mut Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
    ) -> Result<()> {
        let mut inward = self.load_soul_inward()?;
        let mut rel = self.load_soul_rel()?;
        let payload = SelfRuntimeJobPayload {
            trigger: SelfRuntimeTrigger::PostReply,
            user_content: user_text.to_owned(),
            reply_content: reply_text.to_owned(),
            source_channel: job.identity.channel_id.clone(),
            tool_calls: job.tool_call_count,
            external_content_used: turn.external_content_used,
            now_secs: now,
            user_local_time: None,
        };
        let signal = assess_soul_pulse_signals(&payload, false, None, None, None);
        if !should_fire_soul_pulse_l1(
            MemorySystemKind::EspCompact,
            SelfRuntimeTrigger::PostReply,
            &inward.pulse_state,
            signal,
            inward.self_model.is_some(),
        ) {
            return Ok(());
        }
        let patch = patch.unwrap_or_default();
        if let Some(mood) = patch.inner_mood {
            let mut il = inward.inner_life.take().unwrap_or_else(|| {
                Box::new(InnerLife {
                    internal_monologue: String::new(),
                    private_journal: String::new(),
                    emotional_drift: String::new(),
                    attention_drift: String::new(),
                    updated_at: now,
                })
            });
            il.emotional_drift = mood;
            il.updated_at = now;
            inward.inner_life = Some(il);
        }
        if let Some(bridge) = patch.continuity_bridge {
            let mut sc = inward.self_continuity.take().unwrap_or_default();
            sc.continuity_bridge = bridge.clone();
            sc.updated_at = now;
            inward.self_continuity = Some(sc);
            let mut sm = inward.self_model.take().unwrap_or_default();
            if sm.self_narrative.is_empty() {
                sm.self_narrative = bridge;
            }
            inward.self_model = Some(sm);
        } else if inward.self_model.is_none() {
            inward.self_model = Some(Box::default());
        }
        if let Some(tone) = patch.outer_voice_tone {
            let mut ov = rel.outer_voice.take().unwrap_or_else(|| {
                Box::new(OuterVoice {
                    expression_mode: String::new(),
                    tone: String::new(),
                    pacing: String::new(),
                    initiative: String::new(),
                    boundary_style: String::new(),
                    relational_response_style: String::new(),
                    updated_at: now,
                })
            });
            ov.tone = tone;
            ov.updated_at = now;
            rel.outer_voice = Some(ov);
            redo_records.push(CompactEspStore::put_json_serialized(
                NS_SOUL_REL,
                &self.soul_rel_key(),
                &*rel,
            )?);
        }
        inward.pulse_state.last_l1_pulse_at = now;
        inward.pulse_state.substantive_turns_since_l1 = 0;
        if should_fire_soul_pulse_l2_constitutional(
            MemorySystemKind::EspCompact,
            SelfRuntimeTrigger::PostReply,
            signal,
        ) {
            inward.pulse_state.last_l2_review_at = now;
            self.record_l2_constitutional_review(now, redo_records)?;
        }
        redo_records.push(CompactEspStore::put_json_serialized(
            NS_SOUL_INWARD,
            &self.soul_inward_key(),
            &*inward,
        )?);
        Ok(())
    }

    #[inline(never)]
    fn record_l2_constitutional_review(
        &self,
        now: u64,
        redo_records: &mut Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
    ) -> Result<()> {
        let Ok(owner) =
            self.mounted_soul_owner(crate::SubjectSoulSdkOperation::SelfGovernedRevision)
        else {
            return Ok(());
        };
        if let Some(mut cst) = self.load_soul_const(&owner)? {
            let ledger = cst.root.core_revision_ledger.take().unwrap_or_default();
            let rec = CoreRevisionRecord {
                outcome: CoreRevisionOutcome::Rejected,
                reviewed_at: now,
                ..CoreRevisionRecord::default()
            };
            cst.root.core_revision_ledger =
                Some(Box::new(append_core_revision_record(*ledger, rec)));
            redo_records.push(CompactEspStore::put_json_serialized(
                NS_SOUL_CONST,
                &Self::soul_const_key(&owner),
                &*cst,
            )?);
        }
        Ok(())
    }

    #[inline(never)]
    fn apply_ltm_items(
        &self,
        items: &[CompactFactualItem],
        chat_id: &str,
        turn_id: &str,
        now: u64,
        redo_records: &mut Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
    ) -> Result<PostTurnSemanticGovernanceReport> {
        let mut accepted_count = 0usize;
        for item in items {
            if item.topic.trim().is_empty() || item.content.trim().is_empty() {
                continue;
            }
            let entry = self.build_extracted_ltm_entry(item, chat_id, turn_id, now);
            redo_records.push(CompactEspStore::put_json_serialized(
                NS_LTM,
                &self.ltm_key(&entry.id),
                &*entry,
            )?);
            accepted_count += 1;
        }
        Ok(PostTurnSemanticGovernanceReport {
            attempted: true,
            executed: true,
            skipped_reason: None,
            proposal_count: items.len(),
            accepted_count,
            accepted_candidate_ids: Vec::new(),
            rejected_count: items.len().saturating_sub(accepted_count),
            deferred_count: 0,
            plane_reports: Vec::new(),
            soul_candidate_handoffs: Vec::new(),
        })
    }

    #[inline(never)]
    fn build_extracted_ltm_entry(
        &self,
        item: &CompactFactualItem,
        chat_id: &str,
        turn_id: &str,
        now: u64,
    ) -> Box<bm_core::memory::LongTermMemoryEntry> {
        let draft = LongTermMemoryDraft {
            kind: LongTermMemoryKind::Fact,
            topic: item.topic.clone(),
            content: item.content.clone(),
            keywords: item.keywords.clone(),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some(chat_id.to_owned()),
            source_type: Some(LongTermMemorySourceType::Conversation),
            source_scope: Some(LongTermMemorySourceScope::User),
            subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: LongTermMemoryProvenance {
                source_authority: MemoryEvidenceAuthority::ModelInferred,
                semantic_judgment_source: Some(MemorySemanticJudgmentSource::LlmGovernance),
            },
            confidence: Some(LongTermMemoryConfidence::Medium),
            freshness: Some(LongTermMemoryFreshness::Stable),
            stale_hint: Some(LongTermMemoryStaleHint::None),
            supporting_citations: vec![format!("turn:{turn_id}")],
            canonical_entities: Vec::new(),
            evidence_count: Some(1),
            observed_at: Some(now),
            source_revision: Some(1),
        };
        Box::new(self.draft_to_entry(&draft, now))
    }

    #[inline(never)]
    fn finalize_claimed_gov_job(
        &self,
        mut job: Box<PostTurnGovernanceJob>,
        pg_report: PostTurnPrivateGardenReport,
        sem_report: PostTurnSemanticGovernanceReport,
        mut redo_records: Vec<crate::store_internal::embedded_wal::EmbeddedRedoRecord>,
        now: u64,
    ) -> Result<MemoryGovernanceJobRunReport> {
        let summary = PostTurnGovernanceDecisionSummaryV1::from_semantic_report(&sem_report)?;
        let tx_id = format!(
            "sha256:{}",
            bare_hex_sha256(
                "esp_gov_run_tx",
                &[job.job_id.as_bytes(), &now.to_be_bytes()]
            )
        );
        let post_digest = format!("sha256:{}", self.config.store.state_digest());
        let receipt = PostTurnGovernanceReceiptV4::new(
            &job.job_id,
            &tx_id,
            &tx_id,
            post_digest,
            now,
            summary,
            PostTurnGovernanceMethodApplicationV1::None,
        )?;
        job.status = PostTurnGovernanceJobStatusV2::Succeeded;
        job.lease_owner = None;
        job.lease_until = None;
        job.receipt = Some(receipt);
        job.terminal_at = Some(now);
        job.state_revision = job.state_revision.saturating_add(1);
        job.updated_at = now.max(job.updated_at);
        redo_records.push(CompactEspStore::put_json_serialized(
            NS_GOV_JOB,
            &job.job_id,
            &*job,
        )?);
        let ev = self.make_store_event(
            "gov-done",
            MemoryStoreEventKind::MemoryWrite,
            NS_GOV_JOB,
            &job.job_id,
        );
        self.config
            .store
            .commit_records(&tx_id, redo_records, vec![ev])?;
        Ok(MemoryGovernanceJobRunReport {
            job: *job,
            private_garden_self_work: pg_report,
            semantic_governance: sem_report,
        })
    }

    #[inline(never)]
    pub fn maintain(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn CoreLlmClient + Send + Sync),
        request: MemoryMaintenanceRequest,
    ) -> Result<MemoryMaintenanceReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("maintain", self.capabilities.maintenance)?;
        self.ensure_visible(
            "maintain.lightweight",
            self.capabilities.lifecycle.maintain_lightweight,
        )?;
        let now = self.config.clock.now_secs().max(1);
        let sum_key = format!(
            "sum:{}:{}",
            self.config.memory_space_id, self.config.scope.chat_id
        );
        let msgs = [Message {
            role: std::borrow::Cow::Borrowed("user"),
            content: format!(
                "Summarize session concisely or return null:\nUser: {}\nReply: {}",
                request.user_content, request.reply_content
            ),
        }];
        let resp = llm.chat(
            http,
            "You maintain compact session summaries on ESP32.",
            &msgs,
            None,
            ToolChoicePolicy::Auto,
        )?;
        let trimmed = resp.content.trim();
        let mut summary_updated = false;
        if !trimmed.is_empty() && trimmed != "null" {
            let rec =
                CompactEspStore::put_json_serialized(NS_SESS_SUM, &sum_key, &trimmed.to_owned())?;
            let ev = self.make_store_event(
                "maint-sum",
                MemoryStoreEventKind::MemoryWrite,
                NS_SESS_SUM,
                &sum_key,
            );
            self.config
                .store
                .commit_records(&format!("tx-maint-{now}"), vec![rec], vec![ev])?;
            summary_updated = true;
        }
        let max_keep = self
            .config
            .store
            .capacity()
            .event_log_max_items
            .saturating_mul(3)
            / 4;
        let _ = self.config.store.trim_ordinary_events(max_keep.max(16))?;
        let checkpointed = self.config.store.checkpoint_wal_if_needed(false)?;

        let outcome = PostReplyMemoryMaintenanceOutcome {
            after_count: 1,
            summary_result: Ok(if summary_updated {
                SessionSummaryRefreshOutcome::Updated {
                    used_fallback: false,
                }
            } else {
                SessionSummaryRefreshOutcome::Skipped
            }),
            execution_state_result: Ok(ExecutionStateRefreshOutcome::Skipped),
            factual_coordination_summary: None,
            factual_refresh_suggested: false,
            extraction_request_outcome: LongTermMemoryRefreshRequestOutcome::NotRequested,
            hygiene_outcome: MemoryHygieneOutcome::default(),
            task_learning_outcome: Ok(TaskLearningMaintenanceOutcome::default()),
            continuity_capsule_outcome: Ok(ContinuityCapsuleMaintenanceOutcome::default()),
        };
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            request.mode_input,
            if summary_updated || checkpointed {
                RuntimeLifecycleEffect::RunMaintenance
            } else {
                RuntimeLifecycleEffect::Noop
            },
            summary_updated || checkpointed,
            "lightweight_maintenance_completed",
        );
        Ok(MemoryMaintenanceReport {
            report: Some(outcome),
            long_term_refresh_enqueued: false,
            transaction: None,
            lifecycle_report,
        })
    }

    pub fn run_retention_compaction(
        &self,
        request: MemoryRetentionCompactionRequest,
    ) -> Result<MemoryRetentionCompactionReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("retention_compaction", self.capabilities.maintenance)?;
        let prefix = format!("ltm:{}:", self.config.memory_space_id);
        let ltm_count = self.config.store.count_namespace(NS_LTM, &prefix);
        let max_keep = self
            .config
            .store
            .capacity()
            .event_log_max_items
            .saturating_mul(3)
            / 4;
        let trimmed = self.config.store.trim_ordinary_events(max_keep.max(16))?;
        let checkpointed = self.config.store.checkpoint_wal_if_needed(false)?;
        let changed = trimmed > 0 || checkpointed;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            request.mode_input,
            if changed {
                RuntimeLifecycleEffect::RunMaintenance
            } else {
                RuntimeLifecycleEffect::Noop
            },
            changed,
            "retention_compaction_completed",
        );
        Ok(MemoryRetentionCompactionReport {
            owner: "compact_esp_retention".to_owned(),
            executed: true,
            retention_quota: self.retention_quota_report(),
            hygiene: MemoryHygieneOutcome::default(),
            long_term_records_before: ltm_count,
            long_term_records_after: ltm_count,
            destructive_deletes_performed: false,
            host_direct_deletion_allowed: Some(false),
            fail_closed_repair: false,
            transaction: None,
            lifecycle_report,
        })
    }

    #[inline(never)]
    pub fn inspect(&self, request: MemoryInspectionRequest) -> Result<MemoryInspectionReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("inspect", self.capabilities.inspection)?;
        let working = Box::new(self.build_working_inspection(&request.query)?);
        let deferred = Box::new(self.deferred_governance_report()?);
        let tools = Box::new(self.agent_tool_registry_report()?);
        self.run_inspect_body(request.mode_input, working, deferred, tools)
    }

    #[inline(never)]
    fn run_inspect_body(
        &self,
        mode_input: RuntimeLifecycleModeInput,
        working: Box<crate::WorkingRecallInspection>,
        deferred_governance: Box<DeferredGovernanceQueueReport>,
        agent_tool_registry: Box<bm_core::skills::AgentToolRegistryReport>,
    ) -> Result<MemoryInspectionReport> {
        Ok(MemoryInspectionReport {
            working: *working,
            hygiene: self.build_hygiene_for_inspect(),
            deferred_governance: *deferred_governance,
            agent_skill_directory: self.build_agent_skill_dir_report(),
            agent_tool_registry: *agent_tool_registry,
            capabilities: self.clone_capabilities_for_inspect(),
            operator_action_report: self.build_operator_action_for_inspect(mode_input),
            lifecycle_report: self.build_inspect_lifecycle_report(mode_input),
        })
    }

    #[inline(never)]
    fn build_agent_skill_dir_report(&self) -> bm_core::skills::AgentSkillDirectoryReport {
        self.config.agent_skill_registry.report()
    }

    #[inline(never)]
    fn clone_capabilities_for_inspect(&self) -> crate::MemoryCapabilityCatalog {
        (*self.capabilities).clone()
    }

    #[inline(never)]
    fn build_hygiene_for_inspect(&self) -> MemoryHygieneInspection {
        let rskill_count = self
            .config
            .store
            .count_namespace(NS_RSKILL, &format!("rsk:{}:", self.config.memory_space_id));
        MemoryHygieneInspection {
            profile: self.config.profile.as_str().to_owned(),
            cadence: "esp_lightweight".to_owned(),
            current_chat_id: self.config.scope.chat_id.clone(),
            daily_aggregate_candidates: Vec::new(),
            transcript_rollup_candidates: Vec::new(),
            factual_reconcile_candidates: Vec::new(),
            factual_compaction_candidates: Vec::new(),
            report_only_repair_candidates: Vec::new(),
            runtime_skill_records: rskill_count,
            summary: format!("compact_esp_healthy runtime_skills={rskill_count}"),
        }
    }

    #[inline(never)]
    fn build_inspect_lifecycle_report(
        &self,
        mode_input: RuntimeLifecycleModeInput,
    ) -> RuntimeLifecycleReport {
        self.make_lifecycle_report(
            RuntimeLifecycleOperation::Inspect,
            RuntimeLifecycleTrigger::SdkCall,
            mode_input,
            RuntimeLifecycleEffect::Noop,
            false,
            "inspection_completed",
        )
    }

    #[inline(never)]
    fn build_operator_action_for_inspect(
        &self,
        mode_input: RuntimeLifecycleModeInput,
    ) -> RuntimeOperatorActionReport {
        let surface = MemoryOperatorSurfaceSummary::default();
        let diagnosis = build_runtime_lifecycle_diagnosis(&surface);
        let safe_actions_available = diagnosis.safe_actions_available.clone();
        RuntimeOperatorActionReport {
            action: RuntimeOperatorAction::InspectMemoryStatus,
            accepted: true,
            lifecycle: self.build_inspect_lifecycle_report(mode_input),
            surface,
            diagnosis,
            safe_actions_available,
        }
    }

    pub fn replay(&self, _request: MemoryReplayRequest) -> Result<MemoryReplayReport> {
        self.ensure_visible("replay", self.capabilities.replay)?;
        Err(Error::config_code("replay", "forbidden_by_profile"))
    }

    pub fn export_memory_space(
        &self,
        _request: MemorySpaceExportRequest,
    ) -> Result<MemorySpaceExportReport> {
        self.ensure_visible("export_memory_space", self.capabilities.export)?;
        Err(Error::config_code(
            "export_memory_space",
            "forbidden_by_profile",
        ))
    }

    pub fn export_memory_space_with_visual_media(
        &self,
        _request: MemorySpaceExportRequest,
    ) -> Result<MemorySpaceExportReport> {
        self.ensure_visible("export_memory_space", self.capabilities.export)?;
        Err(Error::config_code(
            "export_memory_space",
            "forbidden_by_profile",
        ))
    }

    pub fn import_memory_space(
        &self,
        _request: MemorySpaceImportRequest,
    ) -> Result<MemorySpaceImportReport> {
        self.ensure_visible("import_memory_space", self.capabilities.import)?;
        Err(Error::config_code(
            "import_memory_space",
            "forbidden_by_profile",
        ))
    }

    #[inline(never)]
    pub fn recover(&self, request: MemoryRecoverRequest) -> Result<MemoryRecoverReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("recover", self.capabilities.lifecycle.recover)?;
        let open_repair = &self.config.store.open_report().repair;
        let status = SoulKernelStatus::default();
        let report = SoulKernelRecoveryReport {
            action: if open_repair.repaired {
                SoulKernelRecoveryAction::RestoredFromRuntimeBundle
            } else {
                SoulKernelRecoveryAction::NotNeeded
            },
            restore_attempted: open_repair.repaired,
            restored_snapshots: usize::from(open_repair.repaired),
            restored_layers: open_repair.findings.clone(),
            errors: Vec::new(),
            status_before: status.clone(),
            status_after: status,
        };
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Recover,
            request.trigger,
            request.mode_input,
            if open_repair.repaired {
                RuntimeLifecycleEffect::RecoverSoulKernel
            } else {
                RuntimeLifecycleEffect::Noop
            },
            open_repair.repaired,
            "boot_recovery_verified",
        );
        Ok(MemoryRecoverReport {
            report,
            transaction: None,
            lifecycle_report,
        })
    }

    pub fn close(&self, _request: MemoryCloseRequest) -> Result<MemoryCloseReport> {
        let _ = self.config.store.checkpoint_wal_if_needed(true)?;
        let lifecycle_report = self.make_lifecycle_report(
            RuntimeLifecycleOperation::Close,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
            RuntimeLifecycleEffect::Noop,
            false,
            "runtime_closed",
        );
        Ok(MemoryCloseReport { lifecycle_report })
    }
}
