#![cfg_attr(feature = "target-esp", allow(dead_code))]
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use bm_core::llm::{LlmClient, LlmHttpClient};
use bm_core::memory::{
    PostTurnGovernanceErrorClassV2, PostTurnGovernanceFailureCode, PostTurnGovernanceFailureStage,
    PostTurnGovernanceJobStatusV2, ProceduralFeedbackJobV2, ProceduralFeedbackReceiptV2,
};
#[cfg(not(feature = "target-esp"))]
use bm_core::memory::{ProceduralFeedbackErrorClassV1, ProceduralFeedbackJobStatusV1};
use bm_core::{Error, Result};

#[cfg(not(feature = "target-esp"))]
use crate::store_internal::procedural_feedback::ProceduralFeedbackCompletionOutcome;
#[cfg_attr(feature = "target-esp", path = "learning/procedural_lane_esp.rs")]
mod procedural_lane;
mod scheduling;
use crate::{
    MemoryGovernanceAttemptAuthorityRequest, MemoryGovernanceBlockKind,
    MemoryGovernanceClaimedJobBlockRequest, MemoryGovernanceClaimedJobYieldRequest,
    MemoryGovernanceJobBlockRequest, MemoryGovernanceJobClaimRequest,
    MemoryGovernanceJobFailRequest, MemoryGovernanceJobResumeRequest,
    MemoryGovernanceJobRetryRequest, MemoryGovernanceJobRunReport, MemoryGovernanceJobRunRequest,
    MemoryRuntime, PostTurnGovernanceJob,
};
pub(crate) use scheduling::{LearningQueueDiscovery, SemanticLearningDiscovery};
pub use scheduling::{MemoryLearningCycleReport, MemoryLearningWake};

const MAX_LEARNING_LEASE_SECS: u64 = 15 * 60;

/// Explicit opt-in to trying an unvalidated method; ordinary recall never
/// presents these candidates as established experience.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryMethodTrialRequest {
    pub tool: bm_core::memory::ProceduralProducerToolV1,
    pub max_candidates: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct MemoryMethodTrialCandidate {
    pub method: bm_core::memory::MethodContentRefV1,
    pub status: bm_core::skills::AgentToolExperienceStatus,
    pub task_signature: String,
    pub procedure: String,
    pub constraints: Vec<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct MemoryMethodTrialReport {
    pub read_availability: crate::ProceduralLearningReadAvailabilityV1,
    pub candidates: Vec<MemoryMethodTrialCandidate>,
}

/// Management intent, accepted only from the mounted runtime's active governing
/// SystemGovernor. It never grants reporting authority merely by deserialization.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryProceduralProducerControlRequest {
    pub operation_id: String,
    pub spec: bm_core::memory::ProceduralProducerSpecV1,
    pub state: bm_core::memory::ProceduralProducerStateV1,
    pub expected_revision: Option<bm_core::memory::ProceduralProducerRevisionRefV1>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct MemoryProceduralProducerControlReport {
    pub binding: bm_core::memory::ProceduralProducerBindingV1,
    pub receipt: bm_core::memory::MemoryMutationReceipt,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryProceduralProducerReadReport {
    pub head: bm_core::memory::ProceduralProducerHeadV1,
    pub binding: bm_core::memory::ProceduralProducerBindingV1,
}

/// Explicit capacity recovery, accepted only from the governing SystemGovernor.
/// Wake or runtime reopen never imply permission to remove a durable block.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryProceduralReconciliationResumeRequest {
    pub operation_id: String,
    pub job_id: String,
    pub expected_state_revision: u64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct MemoryProceduralReconciliationResumeReport {
    pub job: ProceduralFeedbackJobV2,
    pub receipt: bm_core::memory::MemoryMutationReceipt,
    pub replayed: bool,
}

/// Read-only discovery for the exact mounted subject; not recovery authority.
#[derive(Clone, Debug)]
pub struct MemoryProceduralReconciliationStatusRequest {
    pub authority: MemoryLearningAttachmentStatusAuthority,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MemoryProceduralReconciliationRecoveryTarget {
    pub job_id: String,
    pub expected_state_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MemoryProceduralReconciliationStatusReport {
    pub read_availability: bm_core::memory::ProceduralLearningReadAvailabilityV1,
    pub block_reason: Option<bm_core::memory::ProceduralReconciliationBlockV1>,
    pub recovery: Option<MemoryProceduralReconciliationRecoveryTarget>,
}

/// An in-process reporting capability minted by the active governing runtime.
/// It is deliberately neither serializable nor caller-constructible. Persistent
/// producer metadata alone cannot be converted into submission authority.
#[derive(Clone)]
#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub struct MemoryProceduralSubmissionCapability {
    pub(crate) identity: MemoryLearningAttachmentIdentity,
    pub(crate) store_incarnation: String,
    pub(crate) binding: bm_core::memory::ProceduralProducerBindingV1,
}

impl MemoryProceduralSubmissionCapability {
    /// Identity metadata for trusted ingress matching, not a constructor or a
    /// substitute for the SDK's current Store/registry/revision checks.
    pub fn principal(&self) -> &bm_core::memory::ProceduralProducerPrincipalV1 {
        &self.binding.spec.principal
    }
}

/// Non-wire proof for exactly one admitted canonical turn. Kept out of the
/// persistent record and out of every public Store mutation constructor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProceduralIntakeAuthorization {
    pub(crate) store_authority_digest: String,
    pub(crate) store_incarnation: String,
    pub(crate) current_head: bm_core::memory::ProceduralProducerHeadV1,
    pub(crate) evidence: bm_core::memory::PostTurnLearningEvidenceV3,
    pub(crate) source_preconditions: Vec<crate::StoreJsonPrecondition>,
}

impl ProceduralIntakeAuthorization {
    pub(crate) fn authorizes(&self, record: &bm_core::memory::TranscriptTurnRecord) -> bool {
        record.learning_evidence.as_ref() == Some(&self.evidence)
            && record.canonical_turn_digest == self.evidence.canonical_turn_digest
            && record.key.memory_space_id == self.evidence.memory_space_id
            && record.subject == self.evidence.mounted_subject_id
            && record.key.conversation_id == self.evidence.conversation_id
            && record.turn_id == self.evidence.turn_id
            && record.key.channel_id == self.current_head.scope.channel_id
    }

    pub(crate) fn authorizes_header(&self, header: &bm_core::memory::TranscriptTurnHeader) -> bool {
        header.turn_phase.is_settled()
            && header.learning_evidence.as_deref() == Some(&self.evidence)
            && header.canonical_turn_digest.as_deref()
                == Some(self.evidence.canonical_turn_digest.as_str())
            && header.key.memory_space_id == self.evidence.memory_space_id
            && header.mounted_subject_id == self.evidence.mounted_subject_id
            && header.key.conversation_id == self.evidence.conversation_id
            && header.turn_id == self.evidence.turn_id
            && header.key.channel_id == self.current_head.scope.channel_id
    }
}

pub trait MemoryLearningWakeSink: Send + Sync {
    fn wake(&self);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningAttachmentIdentity {
    store_authority_digest: String,
    registry_digest: String,
    memory_space_id: String,
    mounted_subject_id: String,
    channel_id: String,
    chat_id: String,
}

impl MemoryLearningAttachmentIdentity {
    pub(crate) fn new(
        store_authority_digest: String,
        registry_digest: String,
        memory_space_id: String,
        mounted_subject_id: String,
        channel_id: String,
        chat_id: String,
    ) -> Self {
        Self {
            store_authority_digest,
            registry_digest,
            memory_space_id,
            mounted_subject_id,
            channel_id,
            chat_id,
        }
    }

    pub fn shares_store_and_registry_with(&self, other: &Self) -> bool {
        self.store_authority_digest == other.store_authority_digest
            && self.registry_digest == other.registry_digest
            && self.memory_space_id == other.memory_space_id
    }

    pub fn mounted_subject_id(&self) -> &str {
        &self.mounted_subject_id
    }

    pub fn shares_subject_with(&self, other: &Self) -> bool {
        self.shares_store_and_registry_with(other)
            && self.mounted_subject_id == other.mounted_subject_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningServiceStatusAuthority {
    identity: MemoryLearningAttachmentIdentity,
}

impl MemoryLearningServiceStatusAuthority {
    pub(crate) fn new(identity: MemoryLearningAttachmentIdentity) -> Self {
        Self { identity }
    }

    pub fn authorizes(&self, identity: &MemoryLearningAttachmentIdentity) -> bool {
        self.identity.shares_store_and_registry_with(identity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryLearningServiceControlOperation {
    CredentialRecovery,
    ProviderPermissionRecovery,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningServiceControlAuthority {
    identity: MemoryLearningAttachmentIdentity,
    operation: MemoryLearningServiceControlOperation,
    system_governor_subject_id: String,
}

impl MemoryLearningServiceControlAuthority {
    pub(crate) fn new(
        identity: MemoryLearningAttachmentIdentity,
        operation: MemoryLearningServiceControlOperation,
        system_governor_subject_id: String,
    ) -> Self {
        Self {
            identity,
            operation,
            system_governor_subject_id,
        }
    }

    pub fn authorizes(
        &self,
        identity: &MemoryLearningAttachmentIdentity,
        operation: MemoryLearningServiceControlOperation,
    ) -> bool {
        self.identity == *identity && self.operation == operation
    }

    pub(crate) fn system_governor_subject_id(&self) -> &str {
        &self.system_governor_subject_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningServiceControlAuthorities {
    credential_recovery: MemoryLearningServiceControlAuthority,
    provider_permission_recovery: MemoryLearningServiceControlAuthority,
}

impl MemoryLearningServiceControlAuthorities {
    pub(crate) fn new(
        credential_recovery: MemoryLearningServiceControlAuthority,
        provider_permission_recovery: MemoryLearningServiceControlAuthority,
    ) -> Self {
        Self {
            credential_recovery,
            provider_permission_recovery,
        }
    }

    pub fn credential_recovery(&self) -> MemoryLearningServiceControlAuthority {
        self.credential_recovery.clone()
    }

    pub fn provider_permission_recovery(&self) -> MemoryLearningServiceControlAuthority {
        self.provider_permission_recovery.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningAttachmentStatusAuthority {
    identity: MemoryLearningAttachmentIdentity,
}

impl MemoryLearningAttachmentStatusAuthority {
    pub(crate) fn new(identity: MemoryLearningAttachmentIdentity) -> Self {
        Self { identity }
    }

    pub fn authorizes(&self, identity: &MemoryLearningAttachmentIdentity) -> bool {
        self.identity == *identity
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmutableGovernanceExecutionBinding {
    pub binding_id: String,
    pub binding_revision: u64,
    pub source_owner_id: String,
    pub source_config_id: String,
    pub protocol: crate::PostTurnGovernanceProviderProtocolV1,
    pub endpoint: String,
    pub model_id: String,
    pub credential_reference: Option<String>,
    pub request_timeout_ms: u64,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub provider_permission_generation: u64,
    pub canonical_digest: String,
}

impl ImmutableGovernanceExecutionBinding {
    fn validate(&self) -> Result<()> {
        if self.binding_id.trim().is_empty()
            || self.binding_id.trim() != self.binding_id
            || self.binding_revision == 0
            || self.endpoint.trim().is_empty()
            || self.endpoint.trim() != self.endpoint
            || self.model_id.trim().is_empty()
            || self.model_id.trim() != self.model_id
            || self
                .credential_reference
                .as_deref()
                .is_some_and(|value| value.trim().is_empty() || value.trim() != value)
            || self.request_timeout_ms == 0
            || self.max_input_tokens == 0
            || self.max_output_tokens == 0
            || self.provider_permission_generation == 0
            || self.canonical_digest.len() != 71
            || !self.canonical_digest.starts_with("sha256:")
            || !self.canonical_digest[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Error::invalid_input(
                "memory_learning_binding",
                "immutable execution binding is incomplete",
            ));
        }
        Ok(())
    }

    fn from_snapshot(snapshot: crate::PostTurnGovernanceBindingSnapshotV1) -> Self {
        Self {
            binding_id: snapshot.binding_id,
            binding_revision: snapshot.binding_revision,
            source_owner_id: snapshot.source_owner_id,
            source_config_id: snapshot.source_config_id,
            protocol: snapshot.protocol,
            endpoint: snapshot.endpoint,
            model_id: snapshot.model_id,
            credential_reference: snapshot.credential_reference,
            request_timeout_ms: snapshot.request_timeout_ms,
            max_input_tokens: snapshot.max_input_tokens,
            max_output_tokens: snapshot.max_output_tokens,
            provider_permission_generation: snapshot.provider_permission_generation,
            canonical_digest: snapshot.canonical_digest,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningCycleRequest {
    pub lease_owner: String,
    pub lease_duration_secs: u64,
}

impl MemoryLearningCycleRequest {
    fn validate(&self) -> Result<()> {
        if self.lease_owner.trim().is_empty()
            || self.lease_owner.trim() != self.lease_owner
            || self.lease_duration_secs == 0
            || self.lease_duration_secs > MAX_LEARNING_LEASE_SECS
        {
            return Err(Error::invalid_input(
                "memory_learning_cycle",
                "lease owner and bounded lease duration must be exact",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizedGovernanceEnvelope {
    pub job_id: String,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub conversation_id: String,
    pub transcript_digest: String,
    pub transcript_lifecycle_revision: u64,
    pub privacy_authority_digest: String,
    pub binding_id: String,
    pub binding_revision: u64,
    pub model_id: String,
    pub candidate_count: usize,
    pub tool_call_count: u32,
}

impl AuthorizedGovernanceEnvelope {
    fn from_claimed(job: &PostTurnGovernanceJob) -> Result<Self> {
        let authority = job.attempt_authority.as_ref().ok_or_else(|| {
            Error::config(
                "memory_learning_envelope",
                "claimed job is missing immutable attempt authority",
            )
        })?;
        Ok(Self {
            job_id: job.job_id.clone(),
            memory_space_id: job.identity.memory_space_id.clone(),
            mounted_subject_id: job.identity.mounted_subject_id.clone(),
            conversation_id: job.identity.conversation_id.clone(),
            transcript_digest: job.transcript_digest.clone(),
            transcript_lifecycle_revision: authority.transcript_lifecycle_revision,
            privacy_authority_digest: authority.privacy_authority.exact_policy_digest.clone(),
            binding_id: authority.binding_id.clone(),
            binding_revision: authority.binding_revision,
            model_id: authority.model_id.clone(),
            candidate_count: job.candidate_ids.len(),
            tool_call_count: job.tool_call_count,
        })
    }
}

#[derive(Clone)]
pub struct GovernanceLeaseHandle {
    runtime: Arc<MemoryRuntime>,
    job_id: String,
    lease_owner: String,
    lease_epoch: u64,
}

impl GovernanceLeaseHandle {
    pub fn release_for_shutdown(&self) -> Result<bool> {
        self.runtime.release_claimed_governance_job_for_shutdown(
            &self.job_id,
            &self.lease_owner,
            self.lease_epoch,
        )
    }
}

pub struct GovernanceEgressAuthority {
    runtime: Arc<MemoryRuntime>,
    job_id: String,
    lease_owner: String,
    lease_epoch: u64,
}

impl GovernanceEgressAuthority {
    pub fn lease_handle(&self) -> GovernanceLeaseHandle {
        GovernanceLeaseHandle {
            runtime: Arc::clone(&self.runtime),
            job_id: self.job_id.clone(),
            lease_owner: self.lease_owner.clone(),
            lease_epoch: self.lease_epoch,
        }
    }

    pub fn revalidate_before_egress(&self) -> Result<()> {
        self.runtime.ensure_subject_authority()?;
        self.runtime.revalidate_governance_egress_authority(
            &self.job_id,
            &self.lease_owner,
            self.lease_epoch,
        )
    }
}

pub trait GovernanceExecutionOperation {
    fn run(
        &mut self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn LlmClient + Send + Sync),
    ) -> Result<()> {
        self.run_with_commit_authority(http, llm, None)
    }

    fn run_with_commit_authority(
        &mut self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn LlmClient + Send + Sync),
        authority: Option<&dyn GovernanceCommitAuthority>,
    ) -> Result<()>;
}

/// Serializes the final memory commit with changes to the host's provider authorization.
/// The callback runs synchronously once while the authorization remains current.
pub trait GovernanceCommitAuthority {
    fn commit(&self, operation: &mut dyn FnMut() -> Result<()>) -> Result<()>;
}

pub(crate) fn commit_under_governance_authority<T>(
    authority: Option<&dyn GovernanceCommitAuthority>,
    commit: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let Some(authority) = authority else {
        return commit();
    };
    let mut commit = Some(commit);
    let mut output = None;
    let authorization_result = authority.commit(&mut || {
        let commit = commit.take().ok_or_else(|| {
            Error::conflict("memory_learning_execution", "commit was already attempted")
        })?;
        output = Some(commit()?);
        Ok(())
    });
    if let Some(output) = output {
        return Ok(output);
    }
    authorization_result?;
    Err(Error::conflict(
        "memory_learning_execution",
        "commit was not attempted",
    ))
}

pub trait GovernanceExecutionPort {
    /// Whether this port can resume work previously blocked on execution capability.
    fn execution_available(&self) -> bool {
        true
    }

    fn execute(
        &mut self,
        envelope: &AuthorizedGovernanceEnvelope,
        binding: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        operation: &mut dyn GovernanceExecutionOperation,
    ) -> std::result::Result<(), GovernanceExecutionPortFailure>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooperativeYieldReason {
    ForegroundTurnActive,
    ResourcePressure,
    HostRequestedDeferral,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningYieldReport {
    pub job: PostTurnGovernanceJob,
    pub reason: CooperativeYieldReason,
    pub retry_after_secs: u64,
    pub checkpoint_preserved: bool,
}

pub enum GovernanceExecutionPortFailure {
    CapabilityUnavailable,
    ProviderAuthorizationRevoked,
    Yielded {
        reason: CooperativeYieldReason,
        retry_after_secs: u64,
    },
    CredentialMissing {
        credential_ref_safe_id: String,
    },
    CredentialLocked {
        credential_ref_safe_id: String,
    },
    CredentialRejected {
        credential_ref_safe_id: String,
        credential_generation: u64,
    },
    ProviderPermissionDenied {
        provider_permission_generation: u64,
    },
    Other(Error),
}

impl From<Error> for GovernanceExecutionPortFailure {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLearningStateReport {
    pub job: PostTurnGovernanceJob,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProceduralLearningStateReport {
    pub job: ProceduralFeedbackJobV2,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProceduralLearningRunReport {
    pub job: ProceduralFeedbackJobV2,
    pub receipt: ProceduralFeedbackReceiptV2,
    pub replayed: bool,
}

/// A durable page in the same procedural lane. Progress is not a retry or a
/// completed feedback application, and has no invented turn/count receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProceduralReconciliationRunReport {
    pub job: ProceduralFeedbackJobV2,
    pub receipt: bm_core::memory::MemoryMutationReceipt,
    pub completed: bool,
    pub replayed: bool,
}

#[derive(Debug)]
pub enum MemoryLearningCycleOutcome {
    Idle { reason: String },
    Completed(MemoryGovernanceJobRunReport),
    Yielded(MemoryLearningYieldReport),
    Retrying(MemoryLearningStateReport),
    Blocked(MemoryLearningStateReport),
    Cancelled(MemoryLearningStateReport),
    Failed(MemoryLearningStateReport),
    ProceduralCompleted(MemoryProceduralLearningRunReport),
    ProceduralReconciliation(MemoryProceduralReconciliationRunReport),
    ProceduralRetrying(MemoryProceduralLearningStateReport),
    ProceduralBlocked(MemoryProceduralLearningStateReport),
    ProceduralFailed(MemoryProceduralLearningStateReport),
}

enum ClaimSemanticOutcome {
    Claimed(
        Box<PostTurnGovernanceJob>,
        Box<ImmutableGovernanceExecutionBinding>,
    ),
    Blocked(Box<PostTurnGovernanceJob>, &'static str),
    Idle(&'static str),
}

#[derive(Clone)]
pub struct MemoryLearningEngine {
    runtime: Arc<MemoryRuntime>,
    next_lane: Arc<AtomicU8>,
    subject_wide: bool,
    #[cfg(not(feature = "target-esp"))]
    subject_scan: Option<Arc<crate::semantic_discovery::SubjectGovernanceScanState>>,
}

impl MemoryLearningEngine {
    pub fn attach(runtime: Arc<MemoryRuntime>) -> Result<Self> {
        Self::attach_for_scope(runtime, false)
    }

    /// Attaches a subject-wide learning engine that fairly discovers and runs due
    /// semantic governance jobs across all conversations of the mounted subject.
    pub fn attach_subject_wide(runtime: Arc<MemoryRuntime>) -> Result<Self> {
        Self::attach_for_scope(runtime, true)
    }

    fn attach_for_scope(runtime: Arc<MemoryRuntime>, subject_wide: bool) -> Result<Self> {
        runtime.ensure_subject_authority()?;
        let engine = Self {
            runtime,
            next_lane: Arc::new(AtomicU8::new(0)),
            subject_wide,
            #[cfg(not(feature = "target-esp"))]
            subject_scan: subject_wide.then(Arc::default),
        };
        #[cfg(not(feature = "target-esp"))]
        if let Some(scan) = &engine.subject_scan {
            engine
                .runtime
                .register_subject_learning_wake_sink(scan.clone())?;
        }
        Self::probe_semantic_lane(&engine.runtime)?;
        Self::probe_procedural_lane(&engine.runtime)?;
        Ok(engine)
    }

    fn with_runtime(&self, runtime: Arc<MemoryRuntime>) -> Self {
        Self {
            runtime,
            next_lane: Arc::clone(&self.next_lane),
            subject_wide: self.subject_wide,
            #[cfg(not(feature = "target-esp"))]
            subject_scan: self.subject_scan.clone(),
        }
    }

    pub fn runtime(&self) -> &Arc<MemoryRuntime> {
        &self.runtime
    }

    pub fn attachment_identity(&self) -> Result<MemoryLearningAttachmentIdentity> {
        self.runtime.governance_attachment_identity()
    }

    #[inline(never)]
    fn claim_due_semantic_governance_job(
        &self,
        mut job: Box<PostTurnGovernanceJob>,
        request: &MemoryLearningCycleRequest,
        now_secs: u64,
    ) -> Result<ClaimSemanticOutcome> {
        if job.status == PostTurnGovernanceJobStatusV2::BlockedCapability {
            job = match self.call_resume_gov_job(job.job_id.clone()) {
                Ok(resumed) => resumed,
                Err(Error::Conflict { .. }) => {
                    return Ok(ClaimSemanticOutcome::Idle("governance_claim_lost"));
                }
                Err(error) => return Err(error),
            };
        }
        let binding = match self.runtime.governance_binding_snapshot_for_job(&job) {
            Ok(snapshot) => Box::new(ImmutableGovernanceExecutionBinding::from_snapshot(snapshot)),
            Err(_) => {
                return self.block_unavailable_governance_binding(
                    job,
                    now_secs,
                    "governance_execution_binding_unavailable",
                );
            }
        };
        self.finish_claim_with_resolved_binding(job, binding, request, now_secs)
    }

    #[inline(never)]
    fn finish_claim_with_resolved_binding(
        &self,
        job: Box<PostTurnGovernanceJob>,
        binding: Box<ImmutableGovernanceExecutionBinding>,
        request: &MemoryLearningCycleRequest,
        now_secs: u64,
    ) -> Result<ClaimSemanticOutcome> {
        binding.validate()?;
        if matches!(
            &job.execution_binding,
            crate::PostTurnGovernanceExecutionBindingV1::Bound {
                binding_id,
                binding_revision,
            } if binding_id != &binding.binding_id || binding_revision != &binding.binding_revision
        ) {
            return self.block_unavailable_governance_binding(
                job,
                now_secs,
                "governance_execution_binding_revision_unavailable",
            );
        }
        let authority = match self.runtime.prepare_governance_attempt_authority_boxed(
            MemoryGovernanceAttemptAuthorityRequest {
                job_id: job.job_id.clone(),
                binding_id: binding.binding_id.clone(),
                binding_revision: binding.binding_revision,
                model_id: binding.model_id.clone(),
            },
        ) {
            Ok(authority) => authority,
            Err(_) => {
                if let Ok(current) = self.runtime.governance_job_status_boxed(&job.job_id) {
                    if current.status == PostTurnGovernanceJobStatusV2::Cancelled {
                        return Ok(ClaimSemanticOutcome::Idle(
                            "governance_source_authority_revoked",
                        ));
                    }
                }
                let reason =
                    crate::PostTurnGovernanceExecutionBlockReasonV1::DisclosureAuthorityUnavailable;
                let auth = crate::PostTurnGovernanceExecutionBlockAuthorityV1::exact_binding_block(
                    &job.execution_binding,
                    None,
                    reason,
                    None,
                    None,
                    now_secs.max(1),
                )?;
                return match self.call_block_gov_job(
                    job.job_id,
                    MemoryGovernanceBlockKind::Policy,
                    reason.as_str(),
                    Some(auth),
                ) {
                    Ok(blocked) => Ok(ClaimSemanticOutcome::Blocked(blocked, reason.as_str())),
                    Err(Error::Conflict { .. }) => {
                        Ok(ClaimSemanticOutcome::Idle("governance_claim_lost"))
                    }
                    Err(error) => Err(error),
                };
            }
        };
        let lease_until = now_secs
            .checked_add(request.lease_duration_secs)
            .ok_or_else(|| Error::config("memory_learning_cycle", "lease deadline overflow"))?;
        match self.call_claim_gov_job(
            job.job_id,
            request.lease_owner.clone(),
            lease_until,
            authority,
        ) {
            Ok(claimed) => Ok(ClaimSemanticOutcome::Claimed(claimed, binding)),
            Err(Error::Conflict { .. }) => Ok(ClaimSemanticOutcome::Idle("governance_claim_lost")),
            Err(error) => Err(error),
        }
    }

    #[inline(never)]
    fn block_unavailable_governance_binding(
        &self,
        job: Box<PostTurnGovernanceJob>,
        now_secs: u64,
        reason: &'static str,
    ) -> Result<ClaimSemanticOutcome> {
        if job.status == PostTurnGovernanceJobStatusV2::BlockedConfiguration
            && reason == "governance_execution_binding_unavailable"
        {
            return Ok(ClaimSemanticOutcome::Blocked(job, reason));
        }
        let auth = crate::PostTurnGovernanceExecutionBlockAuthorityV1::exact_binding_block(
            &job.execution_binding,
            None,
            crate::PostTurnGovernanceExecutionBlockReasonV1::BindingUnavailable,
            None,
            None,
            now_secs,
        )?;
        let blocked = self.call_block_gov_job(
            job.job_id,
            MemoryGovernanceBlockKind::Configuration,
            reason,
            Some(auth),
        )?;
        Ok(ClaimSemanticOutcome::Blocked(blocked, reason))
    }

    #[inline(never)]
    fn call_resume_gov_job(&self, job_id: String) -> Result<Box<PostTurnGovernanceJob>> {
        self.runtime
            .resume_governance_job_boxed(MemoryGovernanceJobResumeRequest { job_id })
    }

    #[inline(never)]
    fn call_block_gov_job(
        &self,
        job_id: String,
        kind: MemoryGovernanceBlockKind,
        reason: &str,
        execution_block_authority: Option<crate::PostTurnGovernanceExecutionBlockAuthorityV1>,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        self.runtime
            .block_governance_job_boxed(MemoryGovernanceJobBlockRequest {
                job_id,
                kind,
                reason: reason.to_string(),
                execution_block_authority,
            })
    }

    #[inline(never)]
    fn call_claim_gov_job(
        &self,
        job_id: String,
        lease_owner: String,
        lease_until: u64,
        authority: Box<bm_core::memory::PostTurnGovernanceAttemptAuthorityV3>,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        self.runtime
            .claim_governance_job_boxed(Box::new(MemoryGovernanceJobClaimRequest {
                job_id,
                lease_owner,
                lease_until,
                authority: *authority,
            }))
    }

    #[inline(never)]
    fn execute_claimed_semantic_governance_job_boxed(
        &self,
        claimed: Box<PostTurnGovernanceJob>,
        binding: Box<ImmutableGovernanceExecutionBinding>,
        request: &MemoryLearningCycleRequest,
        port: &mut dyn GovernanceExecutionPort,
    ) -> Result<Box<MemoryLearningCycleOutcome>> {
        let egress = GovernanceEgressAuthority {
            runtime: Arc::clone(&self.runtime),
            job_id: claimed.job_id.clone(),
            lease_owner: request.lease_owner.clone(),
            lease_epoch: claimed.lease_epoch,
        };
        match self.invoke_port_for_claimed(&claimed, &binding, &egress, request, port)? {
            PortInvokeResult::Completed(report) => Ok(boxed_completed_outcome(report)),
            PortInvokeResult::SkippedOperation => self.transition_classified_failure_boxed(
                claimed,
                request,
                ClassifiedGovernanceFailure {
                    class: PostTurnGovernanceErrorClassV2::SchemaViolation,
                    stage: PostTurnGovernanceFailureStage::ExecutionContract,
                    code: PostTurnGovernanceFailureCode::PortSkippedOperation,
                },
            ),
            PortInvokeResult::PortFailed(failure) => {
                self.transition_execution_failure_boxed(claimed, request, &egress, failure)
            }
        }
    }

    #[inline(never)]
    fn invoke_port_for_claimed(
        &self,
        claimed: &PostTurnGovernanceJob,
        binding: &ImmutableGovernanceExecutionBinding,
        egress: &GovernanceEgressAuthority,
        request: &MemoryLearningCycleRequest,
        port: &mut dyn GovernanceExecutionPort,
    ) -> Result<PortInvokeResult> {
        let envelope = Box::new(AuthorizedGovernanceEnvelope::from_claimed(claimed)?);
        let mut operation = RuntimeGovernanceExecutionOperation {
            runtime: Arc::clone(&self.runtime),
            request: Some(MemoryGovernanceJobRunRequest {
                job_id: claimed.job_id.clone(),
                lease_owner: request.lease_owner.clone(),
                lease_epoch: claimed.lease_epoch,
            }),
            report: None,
        };
        let execution_result = port.execute(&envelope, binding, egress, &mut operation);
        if let Some(report) = operation.report.take() {
            return Ok(PortInvokeResult::Completed(Box::new(report)));
        }
        Ok(match execution_result {
            Ok(()) => PortInvokeResult::SkippedOperation,
            Err(failure) => PortInvokeResult::PortFailed(failure),
        })
    }

    #[inline(never)]
    fn transition_execution_failure_boxed(
        &self,
        claimed: Box<PostTurnGovernanceJob>,
        request: &MemoryLearningCycleRequest,
        egress: &GovernanceEgressAuthority,
        failure: GovernanceExecutionPortFailure,
    ) -> Result<Box<MemoryLearningCycleOutcome>> {
        if egress.revalidate_before_egress().is_err() {
            let current = self.runtime.governance_job_status_boxed(&claimed.job_id)?;
            if current.status == PostTurnGovernanceJobStatusV2::Cancelled {
                return Ok(boxed_cancelled_outcome(
                    current,
                    "governance_source_authority_revoked",
                ));
            }
            let reason =
                crate::PostTurnGovernanceExecutionBlockReasonV1::DisclosureAuthorizationRevoked;
            let blocked = self.block_claimed_execution_boxed(
                claimed,
                request,
                MemoryGovernanceBlockKind::Policy,
                reason,
                None,
                None,
                None,
            )?;
            return Ok(boxed_blocked_outcome(blocked, reason.as_str()));
        }
        let error = match failure {
            GovernanceExecutionPortFailure::ProviderAuthorizationRevoked => {
                let reason =
                    crate::PostTurnGovernanceExecutionBlockReasonV1::ProviderAuthorizationRevoked;
                let blocked = self.block_claimed_execution_boxed(
                    claimed,
                    request,
                    MemoryGovernanceBlockKind::Policy,
                    reason,
                    None,
                    None,
                    None,
                )?;
                return Ok(boxed_blocked_outcome(blocked, reason.as_str()));
            }
            GovernanceExecutionPortFailure::Yielded {
                reason,
                retry_after_secs,
            } => {
                let effective_defer = retry_after_secs.clamp(1, 300);
                let yielded = self.runtime.yield_claimed_governance_job_boxed(
                    MemoryGovernanceClaimedJobYieldRequest {
                        job_id: claimed.job_id,
                        lease_owner: request.lease_owner.clone(),
                        lease_epoch: claimed.lease_epoch,
                        retry_after_secs: effective_defer,
                    },
                )?;
                return Ok(boxed_yielded_outcome(yielded, reason, effective_defer));
            }
            GovernanceExecutionPortFailure::CapabilityUnavailable => {
                let blocked = self.runtime.block_claimed_governance_job_boxed(
                    MemoryGovernanceClaimedJobBlockRequest {
                        job_id: claimed.job_id,
                        lease_owner: request.lease_owner.clone(),
                        lease_epoch: claimed.lease_epoch,
                        kind: MemoryGovernanceBlockKind::Capability,
                        reason: "governance_execution_capability_unavailable".to_string(),
                        execution_block_authority: None,
                    },
                )?;
                return Ok(boxed_blocked_outcome(
                    blocked,
                    "governance_execution_capability_unavailable",
                ));
            }
            GovernanceExecutionPortFailure::CredentialMissing {
                credential_ref_safe_id,
            } => {
                let reason = crate::PostTurnGovernanceExecutionBlockReasonV1::CredentialMissing;
                let blocked = self.block_claimed_execution_boxed(
                    claimed,
                    request,
                    MemoryGovernanceBlockKind::Configuration,
                    reason,
                    Some(credential_ref_safe_id),
                    None,
                    None,
                )?;
                return Ok(boxed_blocked_outcome(blocked, reason.as_str()));
            }
            GovernanceExecutionPortFailure::CredentialLocked {
                credential_ref_safe_id,
            } => {
                let reason = crate::PostTurnGovernanceExecutionBlockReasonV1::CredentialLocked;
                let blocked = self.block_claimed_execution_boxed(
                    claimed,
                    request,
                    MemoryGovernanceBlockKind::Configuration,
                    reason,
                    Some(credential_ref_safe_id),
                    None,
                    None,
                )?;
                return Ok(boxed_blocked_outcome(blocked, reason.as_str()));
            }
            GovernanceExecutionPortFailure::CredentialRejected {
                credential_ref_safe_id,
                credential_generation,
            } => {
                let reason = crate::PostTurnGovernanceExecutionBlockReasonV1::CredentialRejected;
                let blocked = self.block_claimed_execution_boxed(
                    claimed,
                    request,
                    MemoryGovernanceBlockKind::Configuration,
                    reason,
                    Some(credential_ref_safe_id),
                    Some(credential_generation),
                    None,
                )?;
                return Ok(boxed_blocked_outcome(blocked, reason.as_str()));
            }
            GovernanceExecutionPortFailure::ProviderPermissionDenied {
                provider_permission_generation,
            } => {
                let reason =
                    crate::PostTurnGovernanceExecutionBlockReasonV1::ProviderPermissionDenied;
                let effective_generation = claimed
                    .last_provider_permission_recovery_generation
                    .unwrap_or(provider_permission_generation)
                    .max(provider_permission_generation);
                let blocked = self.block_claimed_execution_boxed(
                    claimed,
                    request,
                    MemoryGovernanceBlockKind::Policy,
                    reason,
                    None,
                    None,
                    Some(effective_generation),
                )?;
                return Ok(boxed_blocked_outcome(blocked, reason.as_str()));
            }
            GovernanceExecutionPortFailure::Other(error) => error,
        };
        if error.class() == Some(bm_core::ErrorClass::Conflict)
            && matches!(
                error.stage(),
                "memory_write_transaction_precondition_failed"
                    | "subject_soul_store_expected_state"
            )
        {
            return Err(error);
        }
        self.transition_classified_failure_boxed(claimed, request, classify_execution_error(&error))
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn block_claimed_execution_boxed(
        &self,
        claimed: Box<PostTurnGovernanceJob>,
        request: &MemoryLearningCycleRequest,
        kind: MemoryGovernanceBlockKind,
        reason: crate::PostTurnGovernanceExecutionBlockReasonV1,
        credential_ref_safe_id: Option<String>,
        credential_generation: Option<u64>,
        provider_permission_generation: Option<u64>,
    ) -> Result<Box<PostTurnGovernanceJob>> {
        let execution_block_authority =
            crate::PostTurnGovernanceExecutionBlockAuthorityV1::exact_binding_block(
                &claimed.execution_binding,
                credential_ref_safe_id,
                reason,
                credential_generation,
                provider_permission_generation,
                self.runtime.governance_now_secs(),
            )?;
        self.runtime
            .block_claimed_governance_job_boxed(MemoryGovernanceClaimedJobBlockRequest {
                job_id: claimed.job_id,
                lease_owner: request.lease_owner.clone(),
                lease_epoch: claimed.lease_epoch,
                kind,
                reason: reason.as_str().to_string(),
                execution_block_authority: Some(execution_block_authority),
            })
    }

    #[inline(never)]
    fn transition_classified_failure_boxed(
        &self,
        claimed: Box<PostTurnGovernanceJob>,
        request: &MemoryLearningCycleRequest,
        failure: ClassifiedGovernanceFailure,
    ) -> Result<Box<MemoryLearningCycleOutcome>> {
        let job_id = claimed.job_id.clone();
        let lease_epoch = claimed.lease_epoch;
        drop(claimed);
        if failure.class.is_retryable() {
            return self.retry_classified_governance_failure_boxed(
                job_id,
                &request.lease_owner,
                lease_epoch,
                failure,
            );
        }
        self.fail_classified_governance_failure_boxed(
            job_id,
            &request.lease_owner,
            lease_epoch,
            failure,
        )
    }

    #[inline(never)]
    fn retry_classified_governance_failure_boxed(
        &self,
        job_id: String,
        lease_owner: &str,
        lease_epoch: u64,
        failure: ClassifiedGovernanceFailure,
    ) -> Result<Box<MemoryLearningCycleOutcome>> {
        let error_class = failure.class;
        let job = self
            .runtime
            .retry_governance_job_boxed(MemoryGovernanceJobRetryRequest {
                job_id,
                lease_owner: lease_owner.to_string(),
                lease_epoch,
                error_class: failure.class,
                failure_stage: failure.stage,
                failure_code: failure.code,
            })?;
        if job.status == PostTurnGovernanceJobStatusV2::DeadLetter {
            return Ok(boxed_failed_outcome(
                job,
                "governance_retry_attempts_exhausted",
            ));
        }
        Ok(boxed_retrying_outcome(job, error_class.as_str()))
    }

    #[inline(never)]
    fn fail_classified_governance_failure_boxed(
        &self,
        job_id: String,
        lease_owner: &str,
        lease_epoch: u64,
        failure: ClassifiedGovernanceFailure,
    ) -> Result<Box<MemoryLearningCycleOutcome>> {
        let error_class = failure.class;
        let job = self
            .runtime
            .fail_governance_job_boxed(MemoryGovernanceJobFailRequest {
                job_id,
                lease_owner: lease_owner.to_string(),
                lease_epoch,
                error_class: failure.class,
                failure_stage: failure.stage,
                failure_code: failure.code,
                reason: failure.class.as_str().to_string(),
            })?;
        Ok(boxed_failed_outcome(job, error_class.as_str()))
    }
}

#[inline(never)]
fn boxed_idle_outcome(reason: &'static str) -> Box<MemoryLearningCycleOutcome> {
    Box::new(MemoryLearningCycleOutcome::Idle {
        reason: reason.to_string(),
    })
}

#[inline(never)]
fn boxed_completed_outcome(
    report: Box<MemoryGovernanceJobRunReport>,
) -> Box<MemoryLearningCycleOutcome> {
    Box::new(MemoryLearningCycleOutcome::Completed(*report))
}

#[inline(never)]
fn boxed_blocked_outcome(
    job: Box<PostTurnGovernanceJob>,
    reason: &'static str,
) -> Box<MemoryLearningCycleOutcome> {
    Box::new(MemoryLearningCycleOutcome::Blocked(
        MemoryLearningStateReport {
            job: *job,
            reason: reason.to_string(),
        },
    ))
}

#[inline(never)]
fn boxed_cancelled_outcome(
    job: Box<PostTurnGovernanceJob>,
    reason: &'static str,
) -> Box<MemoryLearningCycleOutcome> {
    Box::new(MemoryLearningCycleOutcome::Cancelled(
        MemoryLearningStateReport {
            job: *job,
            reason: reason.to_string(),
        },
    ))
}

#[inline(never)]
fn boxed_retrying_outcome(
    job: Box<PostTurnGovernanceJob>,
    reason: &'static str,
) -> Box<MemoryLearningCycleOutcome> {
    Box::new(MemoryLearningCycleOutcome::Retrying(
        MemoryLearningStateReport {
            job: *job,
            reason: reason.to_string(),
        },
    ))
}

#[inline(never)]
fn boxed_failed_outcome(
    job: Box<PostTurnGovernanceJob>,
    reason: &'static str,
) -> Box<MemoryLearningCycleOutcome> {
    Box::new(MemoryLearningCycleOutcome::Failed(
        MemoryLearningStateReport {
            job: *job,
            reason: reason.to_string(),
        },
    ))
}

#[inline(never)]
fn boxed_yielded_outcome(
    job: Box<PostTurnGovernanceJob>,
    reason: CooperativeYieldReason,
    retry_after_secs: u64,
) -> Box<MemoryLearningCycleOutcome> {
    Box::new(MemoryLearningCycleOutcome::Yielded(
        MemoryLearningYieldReport {
            job: *job,
            reason,
            retry_after_secs,
            checkpoint_preserved: true,
        },
    ))
}

enum PortInvokeResult {
    Completed(Box<MemoryGovernanceJobRunReport>),
    SkippedOperation,
    PortFailed(GovernanceExecutionPortFailure),
}

struct RuntimeGovernanceExecutionOperation {
    runtime: Arc<MemoryRuntime>,
    request: Option<MemoryGovernanceJobRunRequest>,
    report: Option<MemoryGovernanceJobRunReport>,
}

impl GovernanceExecutionOperation for RuntimeGovernanceExecutionOperation {
    fn run_with_commit_authority(
        &mut self,
        http: &mut dyn LlmHttpClient,
        llm: &(dyn LlmClient + Send + Sync),
        authority: Option<&dyn GovernanceCommitAuthority>,
    ) -> Result<()> {
        let request = self.request.take().ok_or_else(|| {
            Error::conflict(
                "memory_learning_execution",
                "one governance operation cannot execute twice",
            )
        })?;
        let report = self.runtime.run_claimed_governance_with_authority(
            http,
            Some(llm),
            request,
            authority,
        )?;
        self.report = Some(report);
        Ok(())
    }
}

fn classify_http_status(status_code: u16) -> PostTurnGovernanceErrorClassV2 {
    match status_code {
        429 => PostTurnGovernanceErrorClassV2::RateLimited,
        408 | 504 => PostTurnGovernanceErrorClassV2::Timeout,
        _ => PostTurnGovernanceErrorClassV2::ServiceUnavailable,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClassifiedGovernanceFailure {
    class: PostTurnGovernanceErrorClassV2,
    stage: PostTurnGovernanceFailureStage,
    code: PostTurnGovernanceFailureCode,
}

fn classify_execution_error(error: &Error) -> ClassifiedGovernanceFailure {
    use PostTurnGovernanceErrorClassV2 as C;
    use PostTurnGovernanceFailureCode as R;
    use PostTurnGovernanceFailureStage as S;
    match error {
        Error::Http { status_code, .. } => ClassifiedGovernanceFailure {
            class: classify_http_status(*status_code),
            stage: S::HttpStatus,
            code: R::ProviderHttpStatus,
        },
        Error::Io {
            stage: "governance_model_http_read",
            ..
        } => ClassifiedGovernanceFailure {
            class: C::ServiceUnavailable,
            stage: S::ResponseBodyRead,
            code: R::ResponseBodyReadFailed,
        },
        Error::Io { .. } => ClassifiedGovernanceFailure {
            class: C::ServiceUnavailable,
            stage: S::Unknown,
            code: R::IoFailure,
        },
        Error::Other {
            stage: "governance_model_http",
            ..
        } => ClassifiedGovernanceFailure {
            class: C::ServiceUnavailable,
            stage: S::RequestSend,
            code: R::RequestSendFailed,
        },
        Error::Other { .. } | Error::Nvs { .. } | Error::Storage { .. } | Error::Esp { .. } => {
            ClassifiedGovernanceFailure {
                class: C::ServiceUnavailable,
                stage: S::Unknown,
                code: R::ServiceFailure,
            }
        }
        Error::MalformedModelOutput { stage, reason_code } => ClassifiedGovernanceFailure {
            class: C::MalformedModelOutput,
            stage: match *stage {
                "governance_model_response" => S::ModelResponseDecode,
                "turn_persona_interpretation_output" => S::PersonaInterpretation,
                "private_garden_governance_output" => S::PrivateGardenOutput,
                "long_term_memory_extraction_output" => S::LongTermExtractionOutput,
                _ => S::Unknown,
            },
            code: classify_model_output_code(reason_code),
        },
        Error::Config {
            stage: "governance_model_credential",
            ..
        } => ClassifiedGovernanceFailure {
            class: C::SchemaViolation,
            stage: S::CredentialBinding,
            code: R::CredentialUnavailable,
        },
        Error::Config {
            stage: "governance_model_request",
            ..
        } => ClassifiedGovernanceFailure {
            class: C::SchemaViolation,
            stage: S::RequestEncode,
            code: R::RequestEncodingFailed,
        },
        Error::Config {
            stage: "governance_model_http_budget",
            ..
        } => ClassifiedGovernanceFailure {
            class: C::SchemaViolation,
            stage: S::ResponseBodyRead,
            code: R::ResponseBudgetExceeded,
        },
        Error::Config { .. } | Error::CapabilityUnavailable { .. } => ClassifiedGovernanceFailure {
            class: C::SchemaViolation,
            stage: S::ExecutionContract,
            code: R::ConfigurationInvalid,
        },
        Error::InvalidInput { .. } => ClassifiedGovernanceFailure {
            class: C::SchemaViolation,
            stage: S::ExecutionContract,
            code: R::InputContractRejected,
        },
        Error::Conflict { .. } | Error::NotFound { .. } => ClassifiedGovernanceFailure {
            class: C::IdentityMismatch,
            stage: S::ExecutionContract,
            code: R::IdentityMismatch,
        },
    }
}

fn classify_model_output_code(reason_code: &str) -> PostTurnGovernanceFailureCode {
    use PostTurnGovernanceFailureCode as R;
    match reason_code {
        "response_json_invalid" => R::ResponseJsonInvalid,
        "openai_choices_missing" => R::OpenaiChoicesMissing,
        "openai_content_missing" | "openai_responses_content_missing" => R::OpenaiContentMissing,
        "ollama_content_missing" => R::OllamaContentMissing,
        "anthropic_content_missing" => R::AnthropicContentMissing,
        "output_too_large" => R::OutputTooLarge,
        "invalid_json_or_shape" => R::InvalidJsonOrShape,
        "invalid_semantic_shape" => R::InvalidSemanticShape,
        "invalid_observation_quote" => R::InvalidObservationQuote,
        "unknown_visual_source" => R::UnknownVisualSource,
        "insufficient_visual_support" => R::InsufficientVisualSupport,
        "incomplete_visual_source_partition" => R::IncompleteVisualSourcePartition,
        "invalid_json" => R::InvalidJson,
        "invalid_governance_object" => R::InvalidGovernanceObject,
        "invalid_governance_schema" => R::InvalidGovernanceSchema,
        "actions_exceed_policy" => R::ActionsExceedPolicy,
        "expected_json_array" => R::ExpectedJsonArray,
        "batch_limit_exceeded" => R::BatchLimitExceeded,
        "item_not_object" => R::ItemNotObject,
        "unknown_field" => R::UnknownField,
        "invalid_item_schema" => R::InvalidItemSchema,
        "empty_topic" => R::EmptyTopic,
        "incomplete_factual_item" => R::IncompleteFactualItem,
        "unsupported_plane" => R::UnsupportedPlane,
        "normalization_failed" => R::NormalizationFailed,
        "incomplete_or_tool_call_response" => R::IncompleteOrToolCallResponse,
        _ => R::UnknownModelOutputCode,
    }
}

#[cfg(test)]
mod governance_error_tests {
    use super::*;

    #[test]
    fn response_body_io_retries_and_preserves_a_safe_phase() {
        let error = Error::io(
            "governance_model_http_read",
            std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "private response bytes"),
        );
        assert_eq!(
            classify_execution_error(&error),
            ClassifiedGovernanceFailure {
                class: PostTurnGovernanceErrorClassV2::ServiceUnavailable,
                stage: PostTurnGovernanceFailureStage::ResponseBodyRead,
                code: PostTurnGovernanceFailureCode::ResponseBodyReadFailed,
            }
        );
    }

    #[test]
    fn complete_malformed_model_output_retries_without_raw_text() {
        let error = Error::malformed_model_output(
            "turn_persona_interpretation_output",
            "invalid_json_or_shape",
        );
        assert_eq!(
            classify_execution_error(&error),
            ClassifiedGovernanceFailure {
                class: PostTurnGovernanceErrorClassV2::MalformedModelOutput,
                stage: PostTurnGovernanceFailureStage::PersonaInterpretation,
                code: PostTurnGovernanceFailureCode::InvalidJsonOrShape,
            }
        );
        // A reused stage label alone cannot convert a configuration failure
        // into retryable model output.
        let config = Error::config("turn_persona_interpretation_output", "private config");
        assert_eq!(
            classify_execution_error(&config).class,
            PostTurnGovernanceErrorClassV2::SchemaViolation
        );

        let responses_missing = Error::malformed_model_output(
            "governance_model_response",
            "openai_responses_content_missing",
        );
        assert_eq!(
            classify_execution_error(&responses_missing),
            ClassifiedGovernanceFailure {
                class: PostTurnGovernanceErrorClassV2::MalformedModelOutput,
                stage: PostTurnGovernanceFailureStage::ModelResponseDecode,
                code: PostTurnGovernanceFailureCode::OpenaiContentMissing,
            }
        );
    }

    #[test]
    fn genuine_contract_and_credential_errors_remain_terminal() {
        for (error, stage, code) in [
            (
                Error::invalid_input("turn_persona_learning", "private source"),
                PostTurnGovernanceFailureStage::ExecutionContract,
                PostTurnGovernanceFailureCode::InputContractRejected,
            ),
            (
                Error::config("governance_model_credential", "private credential"),
                PostTurnGovernanceFailureStage::CredentialBinding,
                PostTurnGovernanceFailureCode::CredentialUnavailable,
            ),
            (
                Error::config("governance_model_http_budget", "private body"),
                PostTurnGovernanceFailureStage::ResponseBodyRead,
                PostTurnGovernanceFailureCode::ResponseBudgetExceeded,
            ),
            (
                Error::config("governance_model_http", "private client setup"),
                PostTurnGovernanceFailureStage::ExecutionContract,
                PostTurnGovernanceFailureCode::ConfigurationInvalid,
            ),
        ] {
            assert_eq!(
                classify_execution_error(&error),
                ClassifiedGovernanceFailure {
                    class: PostTurnGovernanceErrorClassV2::SchemaViolation,
                    stage,
                    code,
                }
            );
        }
    }
}
