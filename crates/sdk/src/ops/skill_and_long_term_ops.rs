#![cfg_attr(feature = "target-esp", allow(dead_code))]
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillListRequest {
    pub owning_scope: RuntimeSkillOwningScope,
    pub query: Option<String>,
    pub include_disabled: bool,
    pub include_retired: bool,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillSummary {
    pub locator: RuntimeSkillOwnerLocator,
    pub owner_id: String,
    pub title: String,
    pub topic: String,
    pub status: String,
    pub enabled: bool,
    pub quality_score: Option<u8>,
    pub use_count: u32,
    pub validated_success_count: u32,
    pub mismatch_count: u32,
    pub revision_pending: bool,
    pub updated_at: u64,
    pub last_used_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillListReport {
    pub read_availability: bm_core::memory::ProceduralLearningReadAvailabilityV1,
    pub total: Option<usize>,
    pub active: Option<usize>,
    pub disabled: Option<usize>,
    pub runtime_skills: Option<usize>,
    pub skills: Vec<RuntimeSkillSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillDetailRequest {
    pub locator: RuntimeSkillOwnerLocator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillDetailReport {
    pub summary: RuntimeSkillSummary,
    pub summary_text: String,
    pub procedure_text: String,
    /// JSON for the authorized canonical method content only, never a raw Store record.
    pub raw_content: String,
    pub citations: Vec<String>,
    pub source_chat_id: Option<String>,
    pub lineage: Vec<String>,
    pub strategy_diffs: Vec<String>,
    pub last_outcome_note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillEditRequest {
    pub locator: RuntimeSkillOwnerLocator,
    pub title: String,
    pub topic: String,
    pub summary: String,
    pub procedure: String,
    pub edit_reason: String,
    pub observed_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillMutationReport {
    pub accepted: bool,
    pub changed: bool,
    pub previous_locator: RuntimeSkillOwnerLocator,
    pub current_locator: RuntimeSkillOwnerLocator,
    pub owner_id: String,
    pub operation: &'static str,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillSetEnabledRequest {
    pub locator: RuntimeSkillOwnerLocator,
    pub enabled: bool,
    pub observed_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillRetireRequest {
    pub locator: RuntimeSkillOwnerLocator,
    pub observed_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermListRequest {
    pub query: LongTermMemoryQuery,
    pub cursor: Option<String>,
    pub limit: usize,
    pub view: MemoryLongTermControlView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermDetailRequest {
    pub target: MemoryLongTermTarget,
    pub view: MemoryLongTermControlView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermMutationRequest {
    pub operation: MemoryLongTermMutation,
    pub reason: String,
    pub dry_run: bool,
    pub mode_input: RuntimeLifecycleModeInput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermPolicyRequest {
    pub operation: MemoryGovernancePolicyMutation,
    pub reason: String,
    pub dry_run: bool,
    pub mode_input: RuntimeLifecycleModeInput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryLongTermPolicyListRequest {
    pub cursor: Option<String>,
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryLongTermPolicyDetailRequest {
    pub policy_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermPolicyView {
    pub policy: bm_core::memory::MemoryLongTermGovernancePolicy,
    pub effective: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermPolicyListReport {
    pub policies: Vec<MemoryLongTermPolicyView>,
    pub next_cursor: Option<String>,
    pub total_visible: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLongTermPolicyDetailReport {
    pub policy: Option<MemoryLongTermPolicyView>,
}

pub type MemoryLongTermListReport = CoreMemoryLongTermListReport;

pub type MemoryLongTermDetailReport = CoreMemoryLongTermDetailReport;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLongTermMutationReport {
    pub accepted: bool,
    pub dry_run: bool,
    pub operation: &'static str,
    pub target_report: MemoryLongTermTargetResolutionReport,
    pub affected_records: Vec<MemoryLongTermAffectedRecord>,
    pub affected_facet_docs: Vec<MemoryLongTermAffectedFacetDoc>,
    pub tombstones: Vec<MemoryLongTermTombstoneRef>,
    pub evidence_refs: Vec<DerivedMemoryRef>,
    pub transcript_refs: Vec<TranscriptEvidenceRef>,
    pub policy_decision: MemoryLongTermControlDecision,
    pub projection_impact: MemoryProjectionImpactReport,
    pub deferred_governance_impact: bm_core::memory::MemoryDeferredGovernanceImpactReport,
    pub lifecycle_report: RuntimeLifecycleReport,
    pub audit_event_id: Option<String>,
    pub reason: String,
    pub core_report: CoreMemoryLongTermMutationReport,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryMutationExecution<T> {
    Committed {
        report: T,
        receipt: MemoryMutationReceipt,
    },
    Replayed {
        receipt: MemoryMutationReceipt,
    },
    Rejected {
        report: T,
    },
}
