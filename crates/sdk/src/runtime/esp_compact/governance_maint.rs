//! Compact Post-Turn Governance (`SoulPulseV1` + `PrivateGarden`), Maintenance,
//! Recovery & Operator Inspection for `target-esp` (`SPEH1` Option A).

use std::sync::Arc;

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
    MemorySemanticJudgmentSource, MemorySystemKind, OuterVoice, PostReplyMemoryMaintenanceOutcome,
    PostTurnGovernanceAttemptAuthorityV3, PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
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

use crate::learning::{
    MemoryLearningAttachmentIdentity, MemoryLearningAttachmentStatusAuthority,
    MemoryLearningServiceControlAuthorities, MemoryLearningServiceControlAuthority,
    MemoryLearningServiceControlOperation, MemoryLearningServiceStatusAuthority,
    MemoryLearningWakeSink,
};
use crate::ops::{
    MemoryCloseReport, MemoryCloseRequest, MemoryGovernanceAttemptAuthorityRequest,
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

use super::long_term_skill_ops::{NS_LTM, NS_LTM_TOMB};
use super::soul_ops::{bare_hex_sha256, NS_SOUL_CONST, NS_SOUL_INWARD};
use super::store::CompactEspStore;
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

const CONSOLIDATED_ESP_PULSE_PROMPT: &str = "You are the consolidated post-turn pulse runtime for Beetle Memory. Return single JSON {\"long_term\":[{\"topic\":\"...\",\"content\":\"...\",\"keywords\":[\"3-6 short search/synonym tags\"]}],\"soul_pulse\":{\"inner_mood\":...,\"continuity_bridge\":...,\"outer_voice_tone\":...},\"private_garden\":{\"path\":\"notes/inner.md\",\"content\":\"...\"}} or {}.";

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
    pub(super) fn governance_job_prefix(&self) -> String {
        PostTurnGovernanceIdentityV2::subject_scope_prefix(
            &self.config.memory_space_id,
            &self.config.subject_id,
        )
    }

    pub(super) fn governance_job_key(&self, job_id: &str) -> String {
        format!("{}{job_id}", self.governance_job_prefix())
    }

    pub(crate) fn notify_wake_sinks(&self) {
        self.config
            .store
            .learning_wake_registry()
            .notify(|| self.learning_wake_identity());
        let live = {
            let mut sinks = self
                .learning_wake_sinks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let live = sinks
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .collect::<Vec<_>>();
            sinks.retain(|sink| sink.strong_count() > 0);
            live
        };
        for sink in live {
            sink.wake();
        }
    }

    pub fn register_learning_wake_sink(&self, sink: Arc<dyn MemoryLearningWakeSink>) {
        if let Ok(identity) = self.learning_wake_identity() {
            self.config.store.learning_wake_registry().register(
                identity,
                crate::learning_wake::LearningWakeScopeMode::ExactScope,
                sink,
            );
            return;
        }
        let weak = Arc::downgrade(&sink);
        let mut sinks = self
            .learning_wake_sinks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sinks.retain(|registered| registered.strong_count() > 0);
        if !sinks.iter().any(|registered| registered.ptr_eq(&weak)) {
            sinks.push(weak);
        }
    }

    pub fn register_subject_learning_wake_sink(
        &self,
        sink: Arc<dyn MemoryLearningWakeSink>,
    ) -> Result<()> {
        self.config.store.learning_wake_registry().register(
            self.governance_attachment_identity()?,
            crate::learning_wake::LearningWakeScopeMode::SubjectWide,
            sink,
        );
        Ok(())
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
        let gate = self.config.store.authority_guard()?;
        *self
            .governance_current_binding
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Some(PostTurnGovernanceExecutionBindingV1::Bound {
                binding_id: snapshot.binding_id.clone(),
                binding_revision: snapshot.binding_revision,
            });
        drop(gate);
        self.notify_wake_sinks();
        Ok(MemoryGovernanceBindingInstallReport { binding: snapshot })
    }

    pub fn clear_governance_binding(&self) {
        let Ok(_gate) = self.config.store.authority_guard() else {
            return;
        };
        self.governance_current_binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    #[inline(never)]
    pub fn deferred_governance_report(&self) -> Result<DeferredGovernanceQueueReport> {
        self.shared_runtime_budget();
        let raws =
            self.config
                .store
                .list_raw_prefix(NS_GOV_JOB, &self.governance_job_prefix(), 128)?;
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

    pub(crate) fn learning_wake_identity(&self) -> Result<MemoryLearningAttachmentIdentity> {
        let reg_digest = format!("sha256:{}", self.config.store.bound_authority_digest()?);
        Ok(MemoryLearningAttachmentIdentity::new(
            self.config.store.store_authority_digest().to_owned(),
            reg_digest,
            self.config.memory_space_id.clone(),
            self.config.subject_id.clone(),
            self.config.scope.channel.clone(),
            self.config.scope.chat_id.clone(),
        ))
    }

    pub(crate) fn governance_attachment_identity(
        &self,
    ) -> Result<MemoryLearningAttachmentIdentity> {
        self.ensure_subject_authority()?;
        self.learning_wake_identity()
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

    pub(crate) fn runtime_for_subject_governance_job_or_unverified_scope(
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
        self.shared_runtime_budget();
        self.config
            .store
            .get_json_boxed(NS_GOV_JOB, &self.governance_job_key(job_id))?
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
        self.find_governance_binding_snapshot(&job.execution_binding)?
            .ok_or_else(|| Error::not_found("governance_binding", "binding snapshot unavailable"))
    }

    pub(super) fn find_governance_binding_snapshot(
        &self,
        execution_binding: &PostTurnGovernanceExecutionBindingV1,
    ) -> Result<Option<PostTurnGovernanceBindingSnapshotV1>> {
        let binding = match execution_binding {
            bound @ PostTurnGovernanceExecutionBindingV1::Bound { .. } => Some(bound.clone()),
            PostTurnGovernanceExecutionBindingV1::Unbound => self
                .governance_current_binding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        };
        let Some(PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id,
            binding_revision,
        }) = binding
        else {
            return Ok(None);
        };
        let key = format!("{binding_id}:{binding_revision}");
        self.config.store.get_json(NS_GOV_BIND, &key)
    }

    #[inline(never)]
    fn ensure_esp_job_privacy_and_source_active(&self, job: &PostTurnGovernanceJob) -> Result<()> {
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
        if job.privacy_authority.exact_policy_digest != self.esp_privacy_policy_digest() {
            return Err(Error::conflict(
                "governance_disclosure_authority",
                "source runtime privacy policy differs or forbids disclosure",
            ));
        }
        let key = bm_core::memory::ConversationKey::new(
            &job.identity.memory_space_id,
            &job.identity.channel_id,
            &job.identity.conversation_id,
        )?;
        let source_active = (|| -> Result<bool> {
            let Some(receipt) = self.receipt(&key, &job.identity.turn_id)? else {
                return Ok(false);
            };
            if receipt.sequence != job.transcript_sequence
                || receipt.digest != job.transcript_digest
            {
                return Err(Error::conflict(
                    "governance_egress_authority",
                    "source turn digest or sequence mismatch",
                ));
            }
            let head = self.read_learning_head(&key)?;
            if receipt.sequence < head.visible_start() || receipt.sequence > head.last {
                return Ok(false);
            }
            let turn = self.read_sequence(&head, receipt.sequence)?;
            if turn.turn_id != job.identity.turn_id || turn.session_chat_id != job.identity.chat_id
            {
                return Err(Error::conflict(
                    "governance_egress_authority",
                    "source turn identity mismatch",
                ));
            }
            Ok(turn.permits_post_turn_learning())
        })()?;
        if !source_active {
            self.cancel_esp_gov_job_if_active(&job.job_id)?;
            return Err(Error::conflict(
                "governance_egress_authority",
                "source turn was withdrawn or masked",
            ));
        }
        Ok(())
    }

    #[inline(never)]
    pub(crate) fn prepare_governance_attempt_authority_boxed(
        &self,
        request: MemoryGovernanceAttemptAuthorityRequest,
    ) -> Result<Box<PostTurnGovernanceAttemptAuthorityV3>> {
        let job = self.governance_job_status_boxed(&request.job_id)?;
        self.ensure_esp_job_privacy_and_source_active(&job)?;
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
        let rec = CompactEspStore::put_json_serialized(
            NS_GOV_JOB,
            &self.governance_job_key(&job.job_id),
            job,
        )?;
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
        let _guard = self.config.store.transcript_guard()?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.apply_claim(
            &request.lease_owner,
            request.lease_until,
            request.authority,
            now,
        )?;
        self.save_gov_job(&job)?;
        Ok(job)
    }

    fn esp_block_status(kind: MemoryGovernanceBlockKind) -> PostTurnGovernanceJobStatusV2 {
        match kind {
            MemoryGovernanceBlockKind::Configuration => {
                PostTurnGovernanceJobStatusV2::BlockedConfiguration
            }
            MemoryGovernanceBlockKind::Capability => {
                PostTurnGovernanceJobStatusV2::BlockedCapability
            }
            MemoryGovernanceBlockKind::Policy => PostTurnGovernanceJobStatusV2::BlockedPolicy,
        }
    }

    #[inline(never)]
    pub(crate) fn block_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let _guard = self.config.store.transcript_guard()?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        if job.apply_block(
            Self::esp_block_status(request.kind),
            &request.reason,
            request.execution_block_authority,
            now,
        )? {
            self.save_gov_job(&job)?;
        }
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn block_claimed_governance_job_boxed(
        &self,
        request: MemoryGovernanceClaimedJobBlockRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let _guard = self.config.store.transcript_guard()?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.apply_block_claimed(
            &request.lease_owner,
            request.lease_epoch,
            Self::esp_block_status(request.kind),
            &request.reason,
            request.execution_block_authority,
            now,
        )?;
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn yield_claimed_governance_job_boxed(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let _guard = self.config.store.transcript_guard()?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.apply_yield(
            &request.lease_owner,
            request.lease_epoch,
            request.retry_after_secs,
            now,
        )?;
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub fn yield_claimed_governance_job(
        &self,
        request: MemoryGovernanceClaimedJobYieldRequest,
    ) -> Result<MemoryGovernanceClaimedJobYieldReport> {
        let job = *self.yield_claimed_governance_job_boxed(request)?;
        self.notify_wake_sinks();
        Ok(MemoryGovernanceClaimedJobYieldReport { job })
    }

    #[inline(never)]
    pub(crate) fn release_claimed_governance_job_for_shutdown(
        &self,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
    ) -> Result<bool> {
        let _guard = self.config.store.transcript_guard()?;
        let Some(mut job) = self.config.store.get_json_boxed::<PostTurnGovernanceJob>(
            NS_GOV_JOB,
            &self.governance_job_key(job_id),
        )?
        else {
            return Ok(false);
        };
        let now = self.governance_now_secs();
        if !job.apply_shutdown_release(lease_owner, lease_epoch, now)? {
            return Ok(false);
        }
        self.save_gov_job(&job)?;
        drop(_guard);
        self.notify_wake_sinks();
        Ok(true)
    }

    #[inline(never)]
    pub(crate) fn resume_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobResumeRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let _guard = self.config.store.transcript_guard()?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.apply_resume(now)?;
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn retry_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobRetryRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let _guard = self.config.store.transcript_guard()?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.apply_retry(
            &request.lease_owner,
            request.lease_epoch,
            request.error_class,
            request.failure_stage,
            request.failure_code,
            now,
        )?;
        self.save_gov_job(&job)?;
        Ok(job)
    }

    #[inline(never)]
    pub(crate) fn fail_governance_job_boxed(
        &self,
        request: MemoryGovernanceJobFailRequest,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let _guard = self.config.store.transcript_guard()?;
        let mut job = self.governance_job_status_boxed(&request.job_id)?;
        let now = self.governance_now_secs();
        job.apply_dead_letter(
            &request.lease_owner,
            request.lease_epoch,
            request.error_class,
            request.failure_stage,
            request.failure_code,
            &request.reason,
            now,
        )?;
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
        self.ensure_governance_job_lease(&job, lease_owner, lease_epoch)?;
        self.ensure_esp_job_privacy_and_source_active(&job)
    }

    fn ensure_governance_job_lease(
        &self,
        job: &PostTurnGovernanceJob,
        lease_owner: &str,
        lease_epoch: u64,
    ) -> Result<()> {
        if job.status != PostTurnGovernanceJobStatusV2::Leased
            || job.lease_owner.as_deref() != Some(lease_owner)
            || job.lease_epoch != lease_epoch
            || job
                .lease_until
                .is_none_or(|until| until <= self.governance_now_secs())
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
        self.recover_esp_credentials(request, false)
    }

    pub fn governance_credential_changed_subject_wide(
        &self,
        request: MemoryGovernanceCredentialChangedRequest,
    ) -> Result<MemoryGovernanceCredentialChangedReport> {
        self.recover_esp_credentials(request, true)
    }

    fn recover_esp_credentials(
        &self,
        request: MemoryGovernanceCredentialChangedRequest,
        subject_wide: bool,
    ) -> Result<MemoryGovernanceCredentialChangedReport> {
        if !request.authority.authorizes(
            &self.governance_attachment_identity()?,
            MemoryLearningServiceControlOperation::CredentialRecovery,
        ) {
            return Err(Error::config_code("governance_control", "authority_denied"));
        }
        if request.credential_ref_safe_id.trim().is_empty()
            || request.new_generation == 0
            || request.operation_id.trim().is_empty()
            || request.operation_id.trim() != request.operation_id
        {
            return Err(Error::invalid_input(
                "post_turn_governance_credential_resume",
                "safe credential identity, generation, and operation id are required",
            ));
        }
        let _guard = self.config.store.transcript_guard()?;
        let now = self.governance_now_secs();
        let prefix = self.governance_job_prefix();
        let mut after = None;
        let mut resumed_jobs = 0usize;
        while let Some((raw_key, bytes)) = self
            .config
            .store
            .list_after(NS_GOV_JOB, &prefix, after.as_deref(), 1)?
            .pop()
        {
            after = Some(raw_key);
            let mut job: Box<PostTurnGovernanceJob> =
                bm_core::compact_runtime::json::from_slice(&bytes)
                    .map(Box::new)
                    .map_err(|e| Error::config("compact_esp_store_decode", e.to_string()))?;
            drop(bytes);
            if !subject_wide
                && (job.identity.channel_id != self.config.scope.channel
                    || job.identity.chat_id != self.config.scope.chat_id)
            {
                continue;
            }
            if job.status != PostTurnGovernanceJobStatusV2::BlockedConfiguration
                || job.execution_block_authority.as_ref().is_none_or(|b| {
                    !b.typed_block_reason.is_credential_scoped()
                        || b.credential_ref_safe_id.as_deref()
                            != Some(&request.credential_ref_safe_id)
                })
            {
                continue;
            }
            job.apply_resume_for_credential(
                &request.credential_ref_safe_id,
                request.new_generation,
                now,
            )?;
            self.save_gov_job(&job)?;
            resumed_jobs = resumed_jobs.saturating_add(1);
        }
        Ok(MemoryGovernanceCredentialChangedReport {
            resumed_jobs,
            already_applied_jobs: 0,
        })
    }

    pub fn governance_provider_permission_changed(
        &self,
        request: MemoryGovernanceProviderPermissionChangedRequest,
    ) -> Result<MemoryGovernanceProviderPermissionChangedReport> {
        self.recover_esp_provider_permissions(request, false)
    }

    pub fn governance_provider_permission_changed_subject_wide(
        &self,
        request: MemoryGovernanceProviderPermissionChangedRequest,
    ) -> Result<MemoryGovernanceProviderPermissionChangedReport> {
        self.recover_esp_provider_permissions(request, true)
    }

    fn recover_esp_provider_permissions(
        &self,
        request: MemoryGovernanceProviderPermissionChangedRequest,
        subject_wide: bool,
    ) -> Result<MemoryGovernanceProviderPermissionChangedReport> {
        if !request.authority.authorizes(
            &self.governance_attachment_identity()?,
            MemoryLearningServiceControlOperation::ProviderPermissionRecovery,
        ) {
            return Err(Error::config_code("governance_control", "authority_denied"));
        }
        if request.binding_id.trim().is_empty()
            || request.binding_id.trim() != request.binding_id
            || request.binding_revision == 0
            || request.new_generation == 0
            || request.operation_id.trim().is_empty()
            || request.operation_id.trim() != request.operation_id
        {
            return Err(Error::invalid_input(
                "post_turn_governance_permission_resume",
                "exact binding, advanced permission generation, and operation id are required",
            ));
        }
        let _guard = self.config.store.transcript_guard()?;
        let now = self.governance_now_secs();
        let prefix = self.governance_job_prefix();
        let mut after = None;
        let mut resumed_jobs = 0usize;
        while let Some((raw_key, bytes)) = self
            .config
            .store
            .list_after(NS_GOV_JOB, &prefix, after.as_deref(), 1)?
            .pop()
        {
            after = Some(raw_key);
            let mut job: Box<PostTurnGovernanceJob> =
                bm_core::compact_runtime::json::from_slice(&bytes)
                    .map(Box::new)
                    .map_err(|e| Error::config("compact_esp_store_decode", e.to_string()))?;
            drop(bytes);
            if !subject_wide
                && (job.identity.channel_id != self.config.scope.channel
                    || job.identity.chat_id != self.config.scope.chat_id)
            {
                continue;
            }
            if job.status != PostTurnGovernanceJobStatusV2::BlockedPolicy
                || job.execution_block_authority.as_ref().is_none_or(|b| {
                    b.typed_block_reason
                        != crate::PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied
                        || b.binding_id.as_deref() != Some(&request.binding_id)
                        || b.binding_revision != Some(request.binding_revision)
                })
            {
                continue;
            }
            job.apply_resume_for_provider_permission(
                &request.binding_id,
                request.binding_revision,
                request.new_generation,
                now,
            )?;
            self.save_gov_job(&job)?;
            resumed_jobs = resumed_jobs.saturating_add(1);
        }
        Ok(MemoryGovernanceProviderPermissionChangedReport {
            resumed_jobs,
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
    pub(crate) fn run_claimed_governance_with_authority(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: Option<&(dyn CoreLlmClient + Send + Sync)>,
        request: MemoryGovernanceJobRunRequest,
        authority: Option<&dyn crate::GovernanceCommitAuthority>,
    ) -> Result<MemoryGovernanceJobRunReport> {
        Ok(*self.run_claimed_governance_with_authority_boxed(http, llm, request, authority)?)
    }

    #[inline(never)]
    fn run_claimed_governance_with_authority_boxed(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: Option<&(dyn CoreLlmClient + Send + Sync)>,
        request: MemoryGovernanceJobRunRequest,
        authority: Option<&dyn crate::GovernanceCommitAuthority>,
    ) -> Result<Box<MemoryGovernanceJobRunReport>> {
        let llm = llm.ok_or_else(|| Error::config_code("governance_execution", "missing_llm"))?;
        let prep = match self.prepare_claimed_governance_boxed(&request)? {
            PreparedClaimedGovernanceOutcome::Withdrawn(job) => {
                return self.cancel_withdrawn_governance(job);
            }
            PreparedClaimedGovernanceOutcome::Ready(prep) => prep,
        };
        if !prep.controls.learn_facts && !prep.soul_admitted {
            let job = prep.job;
            return crate::learning::commit_under_governance_authority(authority, || {
                self.commit_skipped_claimed_governance_boxed(&request, job)
            });
        }
        let content = self.invoke_claimed_governance_llm(http, llm, &request, &prep.turn_msgs)?;
        crate::learning::commit_under_governance_authority(authority, || {
            self.execute_claimed_governance_commit_boxed(&request, prep, &content)
        })
    }

    #[inline(never)]
    fn prepare_claimed_governance_boxed(
        &self,
        request: &MemoryGovernanceJobRunRequest,
    ) -> Result<PreparedClaimedGovernanceOutcome> {
        self.revalidate_governance_egress_authority(
            &request.job_id,
            &request.lease_owner,
            request.lease_epoch,
        )?;
        let job = self.governance_job_status_boxed(&request.job_id)?;
        let key = bm_core::memory::ConversationKey::new(
            &job.identity.memory_space_id,
            &job.identity.channel_id,
            &job.identity.conversation_id,
        )?;
        let turn: Box<TranscriptTurnRecord> = self
            .governed_turn(
                self.read_learning_head(&key)?.as_ref(),
                &job.identity.turn_id,
            )?
            .ok_or_else(|| Error::not_found("governance_transcript", "turn missing"))?;
        if turn.session_chat_id != job.identity.chat_id || turn.sequence != job.transcript_sequence
        {
            return Err(Error::conflict(
                "governance_transcript",
                "turn scope or sequence differs from the job",
            ));
        }
        if !turn.permits_post_turn_learning() {
            return Ok(PreparedClaimedGovernanceOutcome::Withdrawn(job));
        }
        let now = self.governance_now_secs();
        let (user_text, reply_text, turn_msgs) = Self::build_turn_gov_inputs(&turn);
        let controls = turn
            .learning_ceiling
            .intersect(self.subject_registry().learning_controls(self.subject_id()));
        let soul_admitted = controls.grow_persona && self.soul_turn_current(&turn)?;
        Ok(PreparedClaimedGovernanceOutcome::Ready(Box::new(
            PreparedClaimedGovernance {
                job,
                key,
                turn,
                user_text,
                reply_text,
                turn_msgs,
                controls,
                soul_admitted,
                now,
            },
        )))
    }

    #[inline(never)]
    fn commit_skipped_claimed_governance_boxed(
        &self,
        request: &MemoryGovernanceJobRunRequest,
        job: Box<PostTurnGovernanceJob>,
    ) -> Result<Box<MemoryGovernanceJobRunReport>> {
        let _guard = self.config.store.transcript_guard()?;
        self.revalidate_governance_egress_authority(
            &request.job_id,
            &request.lease_owner,
            request.lease_epoch,
        )?;
        self.finalize_claimed_gov_job_boxed(
            job,
            &request.lease_owner,
            request.lease_epoch,
            PostTurnPrivateGardenReport::skipped("subject_learning_disabled"),
            PostTurnSemanticGovernanceReport::skipped("subject_learning_disabled"),
            Vec::new(),
        )
    }

    #[inline(never)]
    fn invoke_claimed_governance_llm(
        &self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn CoreLlmClient + Send + Sync),
        request: &MemoryGovernanceJobRunRequest,
        turn_msgs: &[Message],
    ) -> Result<String> {
        struct EspEgressFencedHttp<'a> {
            inner: &'a mut dyn LlmHttpClient,
            runtime: &'a MemoryRuntime,
            job_id: &'a str,
            lease_owner: &'a str,
            lease_epoch: u64,
        }
        impl LlmHttpClient for EspEgressFencedHttp<'_> {
            fn do_post(
                &mut self,
                url: &str,
                headers: &[(&str, &str)],
                body: &[u8],
            ) -> Result<(u16, bm_core::platform::ResponseBody)> {
                self.runtime.revalidate_governance_egress_authority(
                    self.job_id,
                    self.lease_owner,
                    self.lease_epoch,
                )?;
                self.inner.do_post(url, headers, body)
            }
            fn do_post_streaming(
                &mut self,
                url: &str,
                headers: &[(&str, &str)],
                body: &[u8],
                max_response_bytes: Option<usize>,
                on_chunk: &mut dyn FnMut(&[u8]) -> Result<()>,
            ) -> Result<u16> {
                self.runtime.revalidate_governance_egress_authority(
                    self.job_id,
                    self.lease_owner,
                    self.lease_epoch,
                )?;
                self.inner
                    .do_post_streaming(url, headers, body, max_response_bytes, on_chunk)
            }
        }
        let mut fenced_http = EspEgressFencedHttp {
            inner: http,
            runtime: self,
            job_id: &request.job_id,
            lease_owner: &request.lease_owner,
            lease_epoch: request.lease_epoch,
        };
        let resp = llm.chat(
            &mut fenced_http,
            CONSOLIDATED_ESP_PULSE_PROMPT,
            turn_msgs,
            None,
            ToolChoicePolicy::Auto,
        )?;
        resp.require_complete_text("esp_governance_output")?;
        Ok(resp.content)
    }

    #[inline(never)]
    fn execute_claimed_governance_commit_boxed(
        &self,
        request: &MemoryGovernanceJobRunRequest,
        prep: Box<PreparedClaimedGovernance>,
        content: &str,
    ) -> Result<Box<MemoryGovernanceJobRunReport>> {
        let _guard = self.config.store.transcript_guard()?;
        match self.stage_claimed_governance_commit_boxed(request, prep, content)? {
            StagedClaimedGovernance::Withdrawn(job) => self.cancel_withdrawn_governance(job),
            StagedClaimedGovernance::Ready(staged) => {
                let (tx_id, redo_records, ev, report) = *staged;
                self.config
                    .store
                    .commit_records(&tx_id, redo_records, vec![ev])?;
                Ok(report)
            }
        }
    }

    #[inline(never)]
    fn stage_claimed_governance_commit_boxed(
        &self,
        request: &MemoryGovernanceJobRunRequest,
        prep: Box<PreparedClaimedGovernance>,
        content: &str,
    ) -> Result<StagedClaimedGovernance> {
        let PreparedClaimedGovernance {
            job,
            key,
            turn,
            user_text,
            reply_text,
            controls,
            soul_admitted,
            now,
            ..
        } = *prep;
        self.revalidate_governance_egress_authority(
            &request.job_id,
            &request.lease_owner,
            request.lease_epoch,
        )?;
        if !self.continuity_source_active(
            self.read_learning_head(&key)?.as_ref(),
            &job.identity.turn_id,
            job.transcript_sequence,
        )? {
            return Ok(StagedClaimedGovernance::Withdrawn(job));
        }
        let mut redo_records = Vec::new();
        let mut pulse = parse_consolidated_esp_pulse(content)?;
        let soul_admitted = soul_admitted && self.soul_turn_current(&turn)?;
        let pg_report = self.apply_pg_patch(
            pulse.private_garden.take(),
            &turn,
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
        let sem_report = if controls.learn_facts {
            self.apply_ltm_items(&pulse.long_term, &turn, now, &mut redo_records)?
        } else {
            PostTurnSemanticGovernanceReport::skipped("subject_factual_learning_disabled")
        };
        Ok(StagedClaimedGovernance::Ready(
            self.prepare_claimed_gov_job_commit_boxed(
                job,
                &request.lease_owner,
                request.lease_epoch,
                pg_report,
                sem_report,
                redo_records,
            )?,
        ))
    }

    fn cancel_esp_gov_job_if_active(&self, job_id: &str) -> Result<()> {
        let _guard = self.config.store.transcript_guard()?;
        let mut job = match self.governance_job_status_boxed(job_id) {
            Ok(job) => job,
            Err(err) if err.class() == Some(bm_core::ErrorClass::NotFound) => return Ok(()),
            Err(err) => return Err(err),
        };
        if matches!(
            job.status,
            PostTurnGovernanceJobStatusV2::Succeeded
                | PostTurnGovernanceJobStatusV2::DeadLetter
                | PostTurnGovernanceJobStatusV2::Cancelled
        ) {
            return Ok(());
        }
        Self::mark_esp_gov_job_cancelled(&mut job, self.governance_now_secs())?;
        self.save_gov_job(&job)
    }

    fn mark_esp_gov_job_cancelled(job: &mut PostTurnGovernanceJob, now: u64) -> Result<()> {
        *job = job.cancel("source_withdrawn", now)?;
        Ok(())
    }

    #[inline(never)]
    fn cancel_withdrawn_governance(
        &self,
        mut job: Box<PostTurnGovernanceJob>,
    ) -> Result<Box<MemoryGovernanceJobRunReport>> {
        Self::mark_esp_gov_job_cancelled(&mut job, self.governance_now_secs())?;
        self.save_gov_job(&job)?;
        Ok(Box::new(MemoryGovernanceJobRunReport {
            job: *job,
            private_garden_self_work: PostTurnPrivateGardenReport::skipped("turn_withdrawn"),
            semantic_governance: PostTurnSemanticGovernanceReport::skipped("turn_withdrawn"),
        }))
    }

    #[inline(never)]
    fn build_turn_gov_inputs(turn: &TranscriptTurnRecord) -> (String, String, [Message; 1]) {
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
        (user_text, reply_text, turn_msgs)
    }

    #[inline(never)]
    fn apply_pg_patch(
        &self,
        patch: Option<CompactPrivateGardenPatch>,
        turn: &TranscriptTurnRecord,
        soul_admitted: bool,
        now: u64,
        redo_records: &mut Vec<super::store::CompactMutation>,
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
                let rec = self.upsert_private_garden_record(turn, &path, &content, now)?;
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
        redo_records: &mut Vec<super::store::CompactMutation>,
    ) -> Result<()> {
        if turn.source.ingress != crate::IngressKind::User
            || turn.source.channel == "cron"
            || turn.key.channel_id == "cron"
        {
            return Ok(());
        }
        let partition =
            super::long_term_skill_ops::FactPartition::new(turn.require_source_scope()?.clone())?;
        let mut row = self.load_inward_for(&partition)?;
        let inward = &mut row.state;
        let source = || {
            Some(Box::new(bm_core::memory::TranscriptEvidenceRef::from_turn(
                turn,
            )))
        };
        let relationship_id = bm_core::memory::resolve_relationship_id(
            &job.identity.mounted_subject_id,
            turn.mounted_relationship_id.as_deref(),
            &job.identity.channel_id,
            &job.identity.chat_id,
        )?;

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
            row.mood = source();
        }
        if let Some(bridge) = patch.continuity_bridge {
            let mut sc = inward.self_continuity.take().unwrap_or_default();
            sc.continuity_bridge = bridge.clone();
            sc.updated_at = now;
            inward.self_continuity = Some(sc);
            row.bridge = source();
            let mut sm = inward.self_model.take().unwrap_or_default();
            if sm.self_narrative.is_empty() {
                sm.self_narrative = bridge;
                row.narrative = source();
            }
            inward.self_model = Some(sm);
        } else if inward.self_model.is_none() {
            inward.self_model = Some(Box::default());
            row.narrative = source();
        }
        if let Some(tone) = patch.outer_voice_tone {
            let rel = bm_core::memory::SubjectRelationshipOverlayV1 {
                outer_voice: Some(Box::new(OuterVoice {
                    expression_mode: String::new(),
                    tone,
                    pacing: String::new(),
                    initiative: String::new(),
                    boundary_style: String::new(),
                    relational_response_style: String::new(),
                    updated_at: now,
                })),
                ..Default::default()
            };
            redo_records.push(Self::voice_record(
                &partition,
                &relationship_id,
                turn,
                &rel,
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
            &super::soul_lineage::inward_key(&partition),
            &*row,
        )?);
        Ok(())
    }

    #[inline(never)]
    fn record_l2_constitutional_review(
        &self,
        now: u64,
        redo_records: &mut Vec<super::store::CompactMutation>,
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
        turn: &TranscriptTurnRecord,
        now: u64,
        redo_records: &mut Vec<super::store::CompactMutation>,
    ) -> Result<PostTurnSemanticGovernanceReport> {
        let partition =
            super::long_term_skill_ops::FactPartition::new(turn.require_source_scope()?.clone())?;
        let mut accepted_count = 0usize;
        let mut batch_revs = std::collections::BTreeMap::new();
        for item in items {
            if item.topic.trim().is_empty() || item.content.trim().is_empty() {
                continue;
            }
            let entry = match self.build_extracted_ltm_entry(
                item,
                &partition,
                turn,
                now,
                &mut batch_revs,
            ) {
                Ok(entry) => entry,
                Err(err) if err.class() == Some(bm_core::ErrorClass::InvalidInput) => continue,
                Err(err) => return Err(err),
            };
            redo_records.push(CompactEspStore::put_json_serialized(
                NS_LTM,
                &partition.key(&entry.id),
                &*entry,
            )?);
            redo_records.push(super::store::CompactMutation::DeleteJson {
                namespace: NS_LTM_TOMB.to_owned(),
                key: partition.tomb_key(&entry.id),
            });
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
        partition: &super::long_term_skill_ops::FactPartition,
        turn: &TranscriptTurnRecord,
        now: u64,
        batch_revs: &mut super::long_term_skill_ops::FactRevisionBatch,
    ) -> Result<Box<bm_core::memory::LongTermMemoryEntry>> {
        let source = bm_core::memory::TranscriptEvidenceRef::from_turn(turn);
        let draft = Box::new(LongTermMemoryDraft {
            kind: LongTermMemoryKind::Fact,
            topic: item.topic.clone(),
            content: item.content.clone(),
            keywords: item.keywords.clone(),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            source_chat_id: Some(turn.session_chat_id.clone()),
            source_type: Some(LongTermMemorySourceType::Conversation),
            source_scope: Some(LongTermMemorySourceScope::User),
            subject_visibility: partition.visibility(),
            provenance: LongTermMemoryProvenance {
                source_authority: MemoryEvidenceAuthority::ModelInferred,
                semantic_judgment_source: Some(MemorySemanticJudgmentSource::LlmGovernance),
            },
            confidence: Some(LongTermMemoryConfidence::Medium),
            freshness: Some(LongTermMemoryFreshness::Stable),
            stale_hint: Some(LongTermMemoryStaleHint::None),
            supporting_citations: vec![source.display_citation()],
            canonical_entities: Vec::new(),
            evidence_count: Some(1),
            observed_at: Some(now),
            source_revision: Some(1),
            governed_evidence_refs: Vec::new(),
        });
        let mut entry = self.draft_to_entry_with_batch(partition, &draft, now, batch_revs)?;
        entry.transcript_sources.push(source);
        Ok(entry)
    }

    #[inline(never)]
    fn finalize_claimed_gov_job_boxed(
        &self,
        job: Box<PostTurnGovernanceJob>,
        lease_owner: &str,
        lease_epoch: u64,
        pg_report: PostTurnPrivateGardenReport,
        sem_report: PostTurnSemanticGovernanceReport,
        redo_records: Vec<super::store::CompactMutation>,
    ) -> Result<Box<MemoryGovernanceJobRunReport>> {
        let staged = self.prepare_claimed_gov_job_commit_boxed(
            job,
            lease_owner,
            lease_epoch,
            pg_report,
            sem_report,
            redo_records,
        )?;
        let (tx_id, redo_records, ev, report) = *staged;
        self.config
            .store
            .commit_records(&tx_id, redo_records, vec![ev])?;
        Ok(report)
    }

    #[allow(clippy::type_complexity)]
    #[inline(never)]
    fn prepare_claimed_gov_job_commit_boxed(
        &self,
        mut job: Box<PostTurnGovernanceJob>,
        lease_owner: &str,
        lease_epoch: u64,
        pg_report: PostTurnPrivateGardenReport,
        sem_report: PostTurnSemanticGovernanceReport,
        mut redo_records: Vec<super::store::CompactMutation>,
    ) -> Result<
        Box<(
            String,
            Vec<super::store::CompactMutation>,
            crate::MemoryStoreEvent,
            Box<MemoryGovernanceJobRunReport>,
        )>,
    > {
        let now = self.governance_now_secs();
        let completed_at = bm_core::memory::monotonic_job_ts(now, job.updated_at);
        let summary = PostTurnGovernanceDecisionSummaryV1::from_semantic_report(&sem_report)?;
        let tx_id = format!(
            "sha256:{}",
            bare_hex_sha256(
                "esp_gov_run_tx",
                &[job.job_id.as_bytes(), &completed_at.to_be_bytes()]
            )
        );
        let post_digest = format!("sha256:{}", self.config.store.state_digest()?);
        let receipt = PostTurnGovernanceReceiptV4::new(
            &job.job_id,
            &tx_id,
            &tx_id,
            post_digest,
            completed_at,
            summary,
            PostTurnGovernanceMethodApplicationV1::None,
        )?;
        job.apply_complete(lease_owner, lease_epoch, receipt, now)?;
        redo_records.push(CompactEspStore::put_json_serialized(
            NS_GOV_JOB,
            &self.governance_job_key(&job.job_id),
            &*job,
        )?);
        let mut scope = self.config.store.event_scope().clone();
        scope.channel = job.identity.channel_id.clone();
        scope.chat_id = job.identity.chat_id.clone();
        let ev = self.make_scoped_store_event(
            "gov-done",
            MemoryStoreEventKind::MemoryWrite,
            NS_GOV_JOB,
            &job.job_id,
            scope.with_conversation(job.identity.conversation_id.clone()),
        );
        let report = Box::new(MemoryGovernanceJobRunReport {
            job: *job,
            private_garden_self_work: pg_report,
            semantic_governance: sem_report,
        });
        Ok(Box::new((tx_id, redo_records, ev, report)))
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
        let summary_updated = self.refresh_authorized_summary(http, llm)?;
        let max_keep = self
            .config
            .store
            .capacity()
            .event_log_max_items
            .saturating_mul(3)
            / 4;
        let _ = self.config.store.trim_ordinary_events(max_keep.max(16))?;
        let checkpointed = self.config.store.checkpoint_wal_if_needed(false)?;
        let after_count = {
            let key = self.projection_conversation_key()?;
            self.read_head(&key)?.effective_settled_last() as usize
        };

        let outcome = PostReplyMemoryMaintenanceOutcome {
            after_count,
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
        let ltm_count = self.visible_ltm_count()?;
        let max_keep = self
            .config
            .store
            .capacity()
            .event_log_max_items
            .saturating_mul(3)
            / 4;
        let trimmed = self.config.store.trim_ordinary_events(max_keep.max(16))?;
        let reclaimed = self.reclaim_transcript_step()?;
        let checkpointed = self.config.store.checkpoint_wal_if_needed(true)?;
        let changed = trimmed > 0 || checkpointed || reclaimed;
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
        let working = self.build_working_inspection(&request.query)?;
        let deferred = Box::new(self.deferred_governance_report()?);
        let tools = Box::new(self.agent_tool_registry_report()?);
        let soul_ts = self.load_inspect_soul_timestamps()?;
        let ltm_count = self
            .config
            .store
            .count_namespace(NS_LTM, &self.ltm_prefix())?;
        let (rskill_count, rskill_excess) = self.visible_runtime_skill_count()?;
        Ok(*self.run_inspect_body(
            request.mode_input,
            working,
            deferred,
            tools,
            soul_ts,
            ltm_count,
            rskill_count,
            rskill_excess,
        )?)
    }

    #[inline(never)]
    fn load_inspect_soul_timestamps(&self) -> Result<(u64, u64, u64, u64, u64)> {
        let mut board_rev = 0u64;
        let mut core_ts = 0u64;
        if let Ok(owner) = self.mounted_soul_owner(crate::SubjectSoulSdkOperation::Read) {
            if let Some(st) = self.load_soul_const(&owner)? {
                if st.state == bm_core::memory::SubjectSoulLifecycleStateV1::Active {
                    if let Some(rev) = st.revision {
                        board_rev = rev;
                        core_ts = st.updated_at;
                    }
                }
            }
        }
        let inward = self.load_soul_inward()?;
        let sm_ts = inward.self_model.as_ref().map_or(0, |m| m.updated_at);
        let sc_ts = inward.self_continuity.as_ref().map_or(0, |c| c.updated_at);
        drop(inward);
        let rel = self.load_soul_rel()?;
        let ov_ts = rel.outer_voice.as_ref().map_or(0, |v| v.updated_at);
        drop(rel);
        Ok((board_rev, core_ts, sm_ts, sc_ts, ov_ts))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn run_inspect_body(
        &self,
        mode_input: RuntimeLifecycleModeInput,
        working: Box<crate::WorkingRecallInspection>,
        deferred_governance: Box<DeferredGovernanceQueueReport>,
        agent_tool_registry: Box<bm_core::skills::AgentToolRegistryReport>,
        soul_ts: (u64, u64, u64, u64, u64),
        ltm_count: usize,
        rskill_count: usize,
        rskill_excess: u64,
    ) -> Result<Box<MemoryInspectionReport>> {
        let hygiene = self.build_hygiene_for_inspect(
            &deferred_governance,
            ltm_count,
            rskill_count,
            rskill_excess,
        );
        let operator_action_report = self.build_operator_action_for_inspect_boxed(
            mode_input,
            &deferred_governance,
            ltm_count,
            rskill_count,
            rskill_excess,
            soul_ts,
        );
        Ok(Box::new(MemoryInspectionReport {
            working: *working,
            hygiene,
            deferred_governance: *deferred_governance,
            agent_skill_directory: self.build_agent_skill_dir_report(),
            agent_tool_registry: *agent_tool_registry,
            capabilities: self.clone_capabilities_for_inspect(),
            operator_action_report: *operator_action_report,
            lifecycle_report: self.build_inspect_lifecycle_report(mode_input),
        }))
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
    fn build_hygiene_for_inspect(
        &self,
        deferred: &DeferredGovernanceQueueReport,
        ltm_count: usize,
        rskill_count: usize,
        rskill_excess: u64,
    ) -> MemoryHygieneInspection {
        let open_report = self.config.store.open_report();
        let mount_label = match open_report.mount_mode {
            crate::StoreMountMode::ReadWrite => "read_write",
            crate::StoreMountMode::ReadOnlyCapacity => "read_only_capacity",
        };
        let mut repair_candidates = open_report.repair.findings.clone();
        if open_report.mount_mode == crate::StoreMountMode::ReadOnlyCapacity {
            repair_candidates.push("store_read_only_capacity".to_owned());
        }
        if deferred.failed > 0 {
            repair_candidates.push("deferred_governance_failed".to_owned());
        }
        if rskill_excess > 0 {
            repair_candidates.push("runtime_skill_scope_retention_exceeded".to_owned());
        }
        let mut summary = format!(
            "cadence=esp_lightweight | mount={mount_label} | runtime_skills={rskill_count} | long_term={ltm_count} | pending_jobs={} | retrying_jobs={} | failed_jobs={}",
            deferred.pending, deferred.retrying, deferred.failed
        );
        if !repair_candidates.is_empty() {
            summary.push_str(&format!(
                " | report_only_repair={}",
                repair_candidates.len()
            ));
        }
        MemoryHygieneInspection {
            profile: self.config.profile.as_str().to_owned(),
            cadence: "esp_lightweight".to_owned(),
            current_chat_id: self.config.scope.chat_id.clone(),
            daily_aggregate_candidates: Vec::new(),
            factual_reconcile_candidates: Vec::new(),
            factual_compaction_candidates: Vec::new(),
            report_only_repair_candidates: repair_candidates,
            runtime_skill_records: rskill_count,
            summary,
        }
    }

    #[inline(never)]
    fn build_esp_operator_surface_boxed(
        &self,
        deferred: &DeferredGovernanceQueueReport,
        ltm_count: usize,
        rskill_count: usize,
        rskill_excess: u64,
        soul_ts: (u64, u64, u64, u64, u64),
    ) -> Box<MemoryOperatorSurfaceSummary> {
        let mut surface = Box::<MemoryOperatorSurfaceSummary>::default();
        let kind = MemorySystemKind::EspCompact.as_str().to_owned();
        let snap_supported = self.capabilities.export.visible || self.capabilities.import.visible;
        surface.program_memory_view.memory_system_kind = kind.clone();
        surface.program_memory_view.runtime_skill_count = rskill_count;
        surface.program_memory_view.long_term_count = ltm_count;
        surface.program_memory_view.continuity_snapshot_supported = snap_supported;
        surface.inspect.subject_id = self.config.scoped_runtime.mounted_subject_id.clone();
        surface.inspect.memory_system_kind = kind;
        surface.inspect.runtime_skill_count = rskill_count;
        surface.inspect.long_term_count = ltm_count;
        surface.inspect.continuity_snapshot_supported = snap_supported;

        let (board_rev, core_ts, sm_ts, sc_ts, ov_ts) = soul_ts;
        surface.soul_governance_view.board_revision = board_rev;
        surface.diff.board_revision = board_rev;
        surface.soul_governance_view.self_authored_core_updated_at = core_ts;
        surface.soul_governance_view.self_model_updated_at = sm_ts;
        surface.soul_governance_view.self_continuity_updated_at = sc_ts;
        surface.diff.self_authored_core_updated_at = core_ts;
        surface.diff.self_model_updated_at = sm_ts;
        surface.diff.self_continuity_updated_at = sc_ts;
        surface.diff.relationship_outer_voice_updated_at = ov_ts;
        surface.inspect.subject_shell_grounded = core_ts > 0 || sm_ts > 0 || sc_ts > 0;

        let open_report = self.config.store.open_report();
        surface.repair.continuity_snapshot_supported = snap_supported;
        if open_report.mount_mode == crate::StoreMountMode::ReadOnlyCapacity {
            surface
                .repair
                .reasons
                .push("store_read_only_capacity".to_owned());
            surface
                .diff
                .outstanding
                .push("store_read_only_capacity".to_owned());
        }
        for finding in &open_report.repair.findings {
            surface.repair.reasons.push(finding.clone());
            surface.diff.outstanding.push(finding.clone());
        }
        if deferred.failed > 0 {
            surface
                .repair
                .reasons
                .push(format!("deferred_governance_failed:{}", deferred.failed));
            surface
                .diff
                .outstanding
                .push("deferred_governance_failed".to_owned());
        }
        if rskill_excess > 0 {
            surface
                .repair
                .reasons
                .push("runtime_skill_scope_retention_exceeded".to_owned());
            surface
                .diff
                .outstanding
                .push("runtime_skill_scope_retention_exceeded".to_owned());
        }
        if !surface.repair.reasons.is_empty() {
            surface.repair.repair_needed = true;
            surface.repair.primary_action = "inspect_store_and_governance_queue".to_owned();
        }
        surface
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
    fn build_operator_action_for_inspect_boxed(
        &self,
        mode_input: RuntimeLifecycleModeInput,
        deferred: &DeferredGovernanceQueueReport,
        ltm_count: usize,
        rskill_count: usize,
        rskill_excess: u64,
        soul_ts: (u64, u64, u64, u64, u64),
    ) -> Box<RuntimeOperatorActionReport> {
        let surface = self.build_esp_operator_surface_boxed(
            deferred,
            ltm_count,
            rskill_count,
            rskill_excess,
            soul_ts,
        );
        let diagnosis = build_runtime_lifecycle_diagnosis(&surface);
        let safe_actions_available = diagnosis.safe_actions_available.clone();
        Box::new(RuntimeOperatorActionReport {
            action: RuntimeOperatorAction::InspectMemoryStatus,
            accepted: true,
            lifecycle: self.build_inspect_lifecycle_report(mode_input),
            surface: *surface,
            diagnosis,
            safe_actions_available,
        })
    }

    pub fn replay(&self, _request: MemoryReplayRequest) -> Result<MemoryReplayReport> {
        self.ensure_visible("replay", self.capabilities.replay)?;
        Err(Error::capability_unavailable(
            "replay",
            "replay",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    pub fn export_memory_space(
        &self,
        _request: MemorySpaceExportRequest,
    ) -> Result<MemorySpaceExportReport> {
        self.ensure_visible("export_memory_space", self.capabilities.export)?;
        Err(Error::capability_unavailable(
            "export_memory_space",
            "export_memory_space",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    pub fn export_memory_space_with_visual_media(
        &self,
        _request: MemorySpaceExportRequest,
    ) -> Result<MemorySpaceExportReport> {
        self.ensure_visible("export_memory_space", self.capabilities.export)?;
        Err(Error::capability_unavailable(
            "export_memory_space",
            "export_memory_space",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    pub fn import_memory_space(
        &self,
        _request: MemorySpaceImportRequest,
    ) -> Result<MemorySpaceImportReport> {
        self.ensure_visible("import_memory_space", self.capabilities.import)?;
        Err(Error::capability_unavailable(
            "import_memory_space",
            "import_memory_space",
            bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
        ))
    }

    #[inline(never)]
    fn build_esp_soul_kernel_status_boxed(&self) -> Result<Box<SoulKernelStatus>> {
        let mut status = Box::<SoulKernelStatus>::default();
        status.subject_id = self.config.scoped_runtime.mounted_subject_id.clone();
        status.key_memory_readable = true;
        status.key_memory_count = self
            .config
            .store
            .count_namespace(NS_LTM, &self.ltm_prefix())?;
        if let Ok(owner) = self.mounted_soul_owner(crate::SubjectSoulSdkOperation::Read) {
            let core = self.load_soul_const(&owner)?;
            status.self_authored_core.readable = true;
            if let Some(st) = core {
                let active_present = st.state
                    == bm_core::memory::SubjectSoulLifecycleStateV1::Active
                    && st.revision.is_some();
                status.self_authored_core.present = active_present;
                status.self_authored_core.updated_at =
                    (active_present && st.updated_at > 0).then_some(st.updated_at);
            }
        }
        let inward = self.load_soul_inward()?;
        status.self_model.readable = true;
        status.self_model.present = inward.self_model.is_some();
        status.self_model.updated_at = inward.self_model.as_ref().map(|m| m.updated_at);
        status.self_continuity.readable = true;
        status.self_continuity.present = inward.self_continuity.is_some();
        status.self_continuity.updated_at = inward.self_continuity.as_ref().map(|c| c.updated_at);
        drop(inward);
        status.minimum_viable = status.self_authored_core.present
            || status.self_model.present
            || status.key_memory_count > 0;
        status.safe_mode_minimum_readable = true;
        let open_report = self.config.store.open_report();
        if open_report.mount_mode == crate::StoreMountMode::ReadOnlyCapacity {
            status.degraded = true;
            status
                .degradation_reasons
                .push("store_read_only_capacity".to_owned());
        }
        if !open_report.repair.findings.is_empty() {
            status.degraded = true;
            status
                .degradation_reasons
                .extend(open_report.repair.findings.iter().cloned());
        }
        Ok(status)
    }

    #[inline(never)]
    pub fn recover(&self, request: MemoryRecoverRequest) -> Result<MemoryRecoverReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        self.ensure_visible("recover", self.capabilities.lifecycle.recover)?;
        let open_repair = &self.config.store.open_report().repair;
        let status = *self.build_esp_soul_kernel_status_boxed()?;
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
        self.shared_runtime_budget();
        if self.config.store.open_report().mount_mode != crate::StoreMountMode::ReadOnlyCapacity {
            match self.config.store.checkpoint_wal_if_needed(false) {
                Ok(_) => {}
                Err(error) if error.stage() == "store_medium_capacity" => {}
                Err(error) => return Err(error),
            }
        }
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

struct PreparedClaimedGovernance {
    job: Box<PostTurnGovernanceJob>,
    key: bm_core::memory::ConversationKey,
    turn: Box<TranscriptTurnRecord>,
    user_text: String,
    reply_text: String,
    turn_msgs: [Message; 1],
    controls: bm_core::memory::authorization::LearningControls,
    soul_admitted: bool,
    now: u64,
}

enum PreparedClaimedGovernanceOutcome {
    Withdrawn(Box<PostTurnGovernanceJob>),
    Ready(Box<PreparedClaimedGovernance>),
}

#[allow(clippy::type_complexity)]
enum StagedClaimedGovernance {
    Withdrawn(Box<PostTurnGovernanceJob>),
    Ready(
        Box<(
            String,
            Vec<super::store::CompactMutation>,
            crate::MemoryStoreEvent,
            Box<MemoryGovernanceJobRunReport>,
        )>,
    ),
}

#[cfg(test)]
mod governance_maint_cancel_tests {
    use super::*;
    use crate::{
        MemoryIdentity, MemoryScope, MemoryStoreHandle, PressureLevel, ProfileId,
        RuntimeResourceObservation, RuntimeResourceProbe, RuntimeResourceUnavailableReason,
        StoreBackendConfig,
    };

    struct CancelProbe;
    impl RuntimeResourceProbe for CancelProbe {
        fn probe(&self, now: u64) -> Result<RuntimeResourceObservation> {
            let mut o = RuntimeResourceObservation::unavailable(
                now,
                RuntimeResourceUnavailableReason::ProbeNotConfigured,
            );
            o.unavailable_reason = None;
            o.pressure = PressureLevel::Normal;
            o.ttl_ms = 120_000;
            o.internal_heap_free_bytes = Some(224 * 1024);
            o.internal_heap_minimum_free_bytes = Some(160 * 1024);
            o.internal_heap_largest_block_bytes = Some(128 * 1024);
            o.storage_total_bytes = Some(16 * 1024 * 1024);
            o.storage_available_bytes = Some(12 * 1024 * 1024);
            Ok(o)
        }
    }

    #[test]
    fn cancel_esp_gov_job_if_active_ignores_not_found_and_propagates_corruption() {
        let profile = if cfg!(feature = "profile-esp-embedded-sdk") {
            ProfileId::EspEmbeddedSdk
        } else {
            ProfileId::EspStandaloneMemory
        };
        let store = MemoryStoreHandle::open_with_firmware_resource_probe(
            StoreBackendConfig::embedded(profile).unwrap(),
            Arc::new(CancelProbe),
        )
        .unwrap();
        let rt = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-c", "owner-c").unwrap())
            .subject_id("subject-c")
            .scope(MemoryScope::new("test", "c").unwrap())
            .store(store)
            .build()
            .unwrap();

        // Missing job -> NotFound is ignored cleanly.
        rt.cancel_esp_gov_job_if_active("missing-job-id").unwrap();

        // Corrupted JSON payload under NS_GOV_JOB must propagate Err, never be swallowed!
        let bad_key = rt.governance_job_key("corrupt-job-id");
        rt.config
            .store
            .commit_records(
                "inject-corrupt-gov-job",
                vec![super::super::store::CompactMutation::PutJson {
                    namespace: NS_GOV_JOB.to_owned(),
                    key: bad_key,
                    raw_json: b"{corrupt-not-json".to_vec(),
                }],
                Vec::new(),
            )
            .unwrap();
        let err = rt
            .cancel_esp_gov_job_if_active("corrupt-job-id")
            .unwrap_err();
        assert_ne!(err.class(), Some(bm_core::ErrorClass::NotFound));
    }

    #[test]
    fn v03_esp_governance_transitions_enforce_validate_backoff_and_clean_stale_fields() {
        use bm_core::memory::{
            PostTurnGovernanceAttemptAuthorityV3, PostTurnGovernanceDecisionDispositionV1,
            PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceErrorClassV2,
            PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceExecutionBlockAuthorityV1,
            PostTurnGovernanceExecutionBlockReasonV1, PostTurnGovernanceFailureCode,
            PostTurnGovernanceFailureStage, PostTurnGovernanceIdentityV2,
            PostTurnGovernancePrivacyAuthorityV1,
        };

        let profile = if cfg!(feature = "profile-esp-embedded-sdk") {
            ProfileId::EspEmbeddedSdk
        } else {
            ProfileId::EspStandaloneMemory
        };
        let store = MemoryStoreHandle::open_with_firmware_resource_probe(
            StoreBackendConfig::embedded(profile).unwrap(),
            Arc::new(CancelProbe),
        )
        .unwrap();
        let rt = MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-v03", "owner-v03").unwrap())
            .subject_id("subject-v03")
            .scope(MemoryScope::new("test", "v03").unwrap())
            .store(store)
            .build()
            .unwrap();

        let now = rt.governance_now_secs();
        let privacy = PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "3".repeat(64)),
        };
        let job = PostTurnGovernanceJob::pending(
            PostTurnGovernanceIdentityV2::new(
                rt.config.store.event_scope().memory_space_id.clone(),
                "subject-v03",
                "test",
                "v03",
                "conv-v03",
                "turn-v03",
            )
            .unwrap(),
            1,
            format!("sha256:{}", "1".repeat(64)),
            format!("sha256:{}", "2".repeat(64)),
            PostTurnGovernanceExecutionBindingV1::Unbound,
            privacy.clone(),
            vec!["cand-1".to_string()],
            0,
            3,
            now,
        )
        .unwrap();
        rt.save_gov_job(&job).unwrap();

        let auth = PostTurnGovernanceAttemptAuthorityV3 {
            binding_id: "bind-esp".to_string(),
            binding_revision: 1,
            model_id: "model-esp".to_string(),
            privacy_authority: privacy,
            transcript_lifecycle_revision: 1,
            disclosure_authority_digest: format!("sha256:{}", "4".repeat(64)),
        };

        // 1. Claim clears next_attempt_at and validates.
        let claimed = rt
            .claim_governance_job_boxed(Box::new(MemoryGovernanceJobClaimRequest {
                job_id: job.job_id.clone(),
                lease_owner: "esp-worker".to_string(),
                lease_until: now + 60,
                authority: auth.clone(),
            }))
            .unwrap();
        assert_eq!(claimed.next_attempt_at, None);
        claimed.validate().unwrap();

        // 2. Unclaimed block MUST reject Leased job.
        assert!(rt
            .block_governance_job_boxed(MemoryGovernanceJobBlockRequest {
                job_id: job.job_id.clone(),
                kind: MemoryGovernanceBlockKind::Capability,
                reason: "cap_missing".to_string(),
                execution_block_authority: None,
            })
            .is_err());

        // 3. Retry rejects non-retryable error class, and on retryable uses backoff & validates.
        assert!(rt
            .retry_governance_job_boxed(MemoryGovernanceJobRetryRequest {
                job_id: job.job_id.clone(),
                lease_owner: "esp-worker".to_string(),
                lease_epoch: claimed.lease_epoch,
                error_class: PostTurnGovernanceErrorClassV2::SchemaViolation,
                failure_stage: PostTurnGovernanceFailureStage::ModelResponseDecode,
                failure_code: PostTurnGovernanceFailureCode::InputContractRejected,
            })
            .is_err());
        let retried = rt
            .retry_governance_job_boxed(MemoryGovernanceJobRetryRequest {
                job_id: job.job_id.clone(),
                lease_owner: "esp-worker".to_string(),
                lease_epoch: claimed.lease_epoch,
                error_class: PostTurnGovernanceErrorClassV2::ServiceUnavailable,
                failure_stage: PostTurnGovernanceFailureStage::ResponseBodyRead,
                failure_code: PostTurnGovernanceFailureCode::ResponseBodyReadFailed,
            })
            .unwrap();
        assert_eq!(retried.status, PostTurnGovernanceJobStatusV2::RetryWaiting);
        assert_eq!(retried.blocking_reason.as_deref(), Some("retry_backoff"));
        retried.validate().unwrap();

        // 4. Block clears stale next_attempt_at and last_error_*, idempotent repeat skips bump.
        let cred_block = PostTurnGovernanceExecutionBlockAuthorityV1 {
            binding_id: Some("bind-esp".to_string()),
            binding_revision: Some(1),
            credential_ref_safe_id: Some(format!("sha256:{}", "9".repeat(64))),
            typed_block_reason: PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing,
            credential_generation: Some(1),
            provider_permission_generation: None,
            blocked_at: now.max(1),
        };
        let blocked = rt
            .block_governance_job_boxed(MemoryGovernanceJobBlockRequest {
                job_id: job.job_id.clone(),
                kind: MemoryGovernanceBlockKind::Configuration,
                reason: cred_block.typed_block_reason.as_str().to_string(),
                execution_block_authority: Some(cred_block.clone()),
            })
            .unwrap();
        assert_eq!(blocked.next_attempt_at, None);
        assert_eq!(blocked.last_error_class, None);
        blocked.validate().unwrap();
        let blocked_again = rt
            .block_governance_job_boxed(MemoryGovernanceJobBlockRequest {
                job_id: job.job_id.clone(),
                kind: MemoryGovernanceBlockKind::Configuration,
                reason: cred_block.typed_block_reason.as_str().to_string(),
                execution_block_authority: Some(PostTurnGovernanceExecutionBlockAuthorityV1 {
                    blocked_at: now.saturating_add(50).max(1),
                    ..cred_block
                }),
            })
            .unwrap();
        assert_eq!(blocked_again.state_revision, blocked.state_revision);

        // 5. Resume -> Claim -> Complete via prepare_claimed_gov_job_commit_boxed clears stale fields.
        let resumed = rt
            .resume_governance_job_boxed(MemoryGovernanceJobResumeRequest {
                job_id: job.job_id.clone(),
            })
            .unwrap();
        assert_eq!(resumed.status, PostTurnGovernanceJobStatusV2::Pending);
        resumed.validate().unwrap();

        let claimed2 = rt
            .claim_governance_job_boxed(Box::new(MemoryGovernanceJobClaimRequest {
                job_id: job.job_id.clone(),
                lease_owner: "esp-worker".to_string(),
                lease_until: rt.governance_now_secs() + 60,
                authority: auth,
            }))
            .unwrap();
        let staged = rt
            .prepare_claimed_gov_job_commit_boxed(
                claimed2.clone(),
                "esp-worker",
                claimed2.lease_epoch,
                PostTurnPrivateGardenReport::skipped("test"),
                PostTurnSemanticGovernanceReport::skipped("test"),
                Vec::new(),
            )
            .unwrap();
        let completed_job = &staged.3.job;
        assert_eq!(
            completed_job.status,
            PostTurnGovernanceJobStatusV2::Succeeded
        );
        assert_eq!(completed_job.next_attempt_at, None);
        assert_eq!(completed_job.last_error_class, None);
        assert_eq!(completed_job.blocking_reason, None);
        completed_job.validate().unwrap();
        let _ = PostTurnGovernanceDecisionDispositionV1::NoCandidates;
        let _ = PostTurnGovernanceDecisionSummaryV1::from_semantic_report;
    }
}
