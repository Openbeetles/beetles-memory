#![cfg_attr(feature = "target-esp", allow(dead_code))]
use super::*;

#[derive(Clone, Debug, Serialize)]
pub struct MemoryMaintenanceRequest {
    pub ingress: IngressKind,
    pub user_content: String,
    pub reply_content: String,
    pub tool_calls: u32,
    pub external_content_used: bool,
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MemoryIdleSelfRuntimeRequest {
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryIdleSelfRuntimeReport {
    pub disposition: bm_core::memory::AutonomyIdleDisposition,
    pub next_eligible_idle_at: Option<u64>,
    pub soul_mutated: bool,
    pub non_soul_mutated: bool,
    pub world_sense_updated: bool,
    pub reason: String,
}

pub struct MemoryMaintenanceReport {
    pub report: Option<PostReplyMemoryMaintenanceOutcome>,
    pub long_term_refresh_enqueued: bool,
    pub transaction: Option<MemoryWriteTransactionReport>,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug)]
pub struct MemoryTurnFinalizeRequest {
    pub turn: CanonicalTurnDelta,
    pub learning: bm_core::memory::PostTurnLearningInputV3,
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
}

pub struct MemoryTurnFinalizeReport {
    pub session_commit: SessionTurnCommitReport,
    pub transcript_commit: Option<TranscriptCommitReport>,
    pub maintenance: Option<MemoryMaintenanceReport>,
    pub private_garden_self_work: PostTurnPrivateGardenReport,
    pub semantic_governance: PostTurnSemanticGovernanceReport,
    pub memory_consolidation: MemoryConsolidationReport,
    pub procedural_learning: MemoryProceduralLearningIntentReport,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Debug)]
pub struct MemoryTurnBatchFinalizeItem {
    pub turn: CanonicalTurnDelta,
    pub learning: bm_core::memory::PostTurnLearningInputV3,
}

#[derive(Clone, Debug)]
pub struct MemoryTurnBatchFinalizeRequest {
    pub items: Vec<MemoryTurnBatchFinalizeItem>,
    pub pressure: crate::PressureLevel,
    pub mode_input: RuntimeLifecycleModeInput,
}

pub struct MemoryTurnBatchFinalizeReport {
    pub committed_count: usize,
    pub replayed_count: usize,
    pub turn_reports: Vec<TranscriptCommitReport>,
    pub working_continuity_pulses_recorded: usize,
    pub memory_consolidation: MemoryConsolidationReport,
    pub procedural_learning: MemoryProceduralLearningIntentReport,
    pub lifecycle_report: RuntimeLifecycleReport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryConsolidationState {
    NotScheduled,
    Queued,
    Succeeded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryConsolidationReport {
    pub state: MemoryConsolidationState,
    pub job_id: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryProceduralLearningIntentReport {
    pub state: MemoryConsolidationState,
    pub job_id: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobStatusRequest {
    pub job_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceJobStatusReport {
    pub job: PostTurnGovernanceJob,
}

#[cfg(any(
    all(test, feature = "sqlite-store"),
    feature = "nonproduction-replay-harness"
))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceActiveJobsRequest {
    pub limit: usize,
}

#[cfg(any(
    all(test, feature = "sqlite-store"),
    feature = "nonproduction-replay-harness"
))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceActiveJobsReport {
    pub jobs: Vec<PostTurnGovernanceJob>,
    pub has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceAttemptAuthorityRequest {
    pub job_id: String,
    pub binding_id: String,
    pub binding_revision: u64,
    pub model_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceAttemptAuthorityReport {
    pub authority: PostTurnGovernanceAttemptAuthorityV3,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceBindingInstallRequest {
    pub source_owner_id: String,
    pub source_config_id: String,
    pub source_revision: u64,
    pub protocol: bm_core::memory::PostTurnGovernanceProviderProtocolV1,
    pub endpoint: String,
    pub model_id: String,
    pub credential_reference: Option<String>,
    pub request_timeout_ms: u64,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub provider_permission_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGovernanceBindingInstallReport {
    pub binding: bm_core::memory::PostTurnGovernanceBindingSnapshotV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemoryGovernanceBlockKind {
    Configuration,
    Capability,
    Policy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryGovernanceJobBlockRequest {
    pub(crate) job_id: String,
    pub(crate) kind: MemoryGovernanceBlockKind,
    pub(crate) reason: String,
    pub(crate) execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryGovernanceJobBlockReport {
    pub(crate) job: PostTurnGovernanceJob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryGovernanceClaimedJobBlockRequest {
    pub(crate) job_id: String,
    pub(crate) lease_owner: String,
    pub(crate) lease_epoch: u64,
    pub(crate) kind: MemoryGovernanceBlockKind,
    pub(crate) reason: String,
    pub(crate) execution_block_authority: Option<PostTurnGovernanceExecutionBlockAuthorityV1>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryGovernanceClaimedJobBlockReport {
    pub(crate) job: PostTurnGovernanceJob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryGovernanceClaimedJobYieldRequest {
    pub(crate) job_id: String,
    pub(crate) lease_owner: String,
    pub(crate) lease_epoch: u64,
    pub(crate) retry_after_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryGovernanceJobResumeRequest {
    pub(crate) job_id: String,
}
