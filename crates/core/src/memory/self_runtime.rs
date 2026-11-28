//! 自治运行层：由 LLM 决定是否经营自己的内在空间。
#![allow(clippy::too_many_arguments)]

#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
mod governance;
mod llm;
mod scheduler;
mod state;

use crate::bus::{IngressKind, PcMsg, SystemInboundTx};
use crate::error::Result;
use crate::llm::{LlmClient, LlmHttpClient, Message, ToolChoicePolicy};
use crate::orchestrator::PressureLevel;
use crate::platform::SkillStorage;
use crate::task::TaskStore;
use crate::task_execution::{
    active_task_run_for_chat, run_task_learning_maintenance, TaskArtifactRecord, TaskArtifactStore,
    TaskLearningMaintenanceContext, TaskLearningMaintenanceOutcome, TaskLearningRecord,
    TaskLearningStore, TaskRunRecord, TaskRunStore,
};
use crate::util::{current_unix_secs, scrub_credentials, truncate_content_to_max};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt::Write as _;

use self::governance::{
    apply_personality_runtime_governance_gate, detect_boundary_flush_signal,
    normalize_initial_self_runtime_decision, normalize_runtime_distillation_decisions,
    normalize_runtime_source_id, re_finalize_staged_self_runtime_decision,
    SelfRuntimeBoundarySignal,
};
#[cfg(test)]
use self::governance::{
    normalize_self_runtime_decision, PersonaDistillationSnapshot, SelfRuntimeBoundaryReason,
};
use self::llm::decide_self_runtime;
pub use self::scheduler::{
    enqueue_self_runtime_idle_tick, enqueue_self_runtime_operator_request,
    enqueue_self_runtime_post_reply, self_runtime_tick,
};
use self::scheduler::{
    idle_memory_hygiene_budget_allows_run, self_runtime_post_reply_no_trigger_reason,
};
#[cfg(test)]
use self::scheduler::{idle_self_runtime_due, should_enqueue_self_runtime_post_reply_with_state};
use self::state::{
    compile_self_runtime_relationship_constitutional_input, load_self_runtime_state,
    sync_self_runtime_relationship_portfolio, sync_self_runtime_relationship_topology,
};

use super::{
    autonomy_idle_interval_secs, build_archive_evidence_block,
    build_felt_significance_refresh_input, build_inner_conflict_refresh_input, build_self_state,
    build_temperament_continuity_refresh_input, build_world_snapshot_from_commitments,
    compile_relationship_constitutional_runtime_input_v1, compile_subject_shell,
    compile_subject_soul_relationship_runtime_view_v1, compute_core_revision_governance_digest,
    decide_self_runtime_authority, derive_personality_runtime_governance_gate_from_inspection,
    inspect_personality_governance,
    llm_json::{
        get_object_bool, get_object_string_list, get_object_text, parse_llm_json_payload,
        LlmJsonPayload,
    },
    load_recent_persona_evidence, load_world_snapshot_reminders, load_world_snapshot_tasks,
    memory_capability_profile, memory_policy, mental_privacy_safety_baseline,
    plan_self_authored_core_refresh_with_state, relationship_scope_id,
    render_autonomy_strategy_block, render_core_revision_governance_block,
    render_execution_state_block, render_internal_memory_topology_block,
    render_mental_privacy_boundary_block, render_persistent_self_authored_core_block,
    render_private_memory_boundary_block, render_recent_persona_evidence_block,
    render_relationship_constitution_block, render_relationship_portfolio_block,
    render_relationship_topology_block, render_self_authored_core_block, render_self_state_block,
    render_turn_adversarial_arena_ledger_block, render_turn_counterfactual_ledger_block,
    render_world_sense_block, render_world_snapshot_block, resolve_relationship_id,
    run_autonomy_strategy_refresh_with_state, run_boundary_persona_refresh_with_state,
    run_felt_significance_refresh_with_state, run_inner_conflict_refresh_with_state,
    run_inner_life_refresh_with_state, run_memory_governance_kernel, run_memory_hygiene_jobs,
    run_outer_voice_refresh_with_state, run_private_doc_workspace_refresh_with_state,
    run_private_garden_governance_with_state, run_self_continuity_refresh_with_state,
    run_self_model_refresh_with_state, run_temperament_continuity_refresh_with_state,
    run_world_sense_refresh_with_state, select_relationship_portfolio_targets,
    sync_relationship_portfolio, touch_relationship_portfolio_selection,
    touch_self_continuity_runtime, upsert_relationship_topology_entry, whole_record_lease_advanced,
    AutonomyGovernanceTendency, AutonomyStrategyRefreshContext, AutonomyStrategyRefreshInput,
    AutonomyStrategyRefreshOutcome, AutonomyStrategyStore, BoundaryPersonaRefreshContext,
    BoundaryPersonaRefreshInput, BoundaryPersonaRefreshOutcome, ContinuityCapsuleDraft,
    ContinuityCapsuleKind, ContinuityCapsuleScopeKind, ContinuityCapsuleSource,
    ContinuityCapsuleStatus, ContinuityCapsuleStore, ContinuityCapsuleWriteOutcome,
    CoreRevisionGovernanceDigest, CoreRevisionLedgerStore, ExecutionStateStore, FeltSignificance,
    FeltSignificanceRefreshCandidate, FeltSignificanceRefreshOutcome, FeltSignificanceStore,
    InnerConflict, InnerConflictRefreshCandidate, InnerConflictRefreshOutcome, InnerConflictStore,
    InnerLifeRefreshContext, InnerLifeRefreshInput, InnerLifeRefreshOutcome, InnerLifeStore,
    InternalMemoryLayerFocus, LongTermMemoryReadStore, MemoryGovernanceContext,
    MemoryGovernanceInput, MemoryHygieneContext, MemoryProfile, MemoryStore, MemorySystemKind,
    MentalPrivacyState, MentalPrivacyStore, OuterVoiceRefreshContext, OuterVoiceRefreshInput,
    OuterVoiceRefreshOutcome, OuterVoiceStore, PerceptionView,
    PersonalityGovernanceInspectionInput, PrivateDocStore, PrivateDocWorkspaceRefreshContext,
    PrivateDocWorkspaceRefreshInput, PrivateDocWorkspaceRefreshOutcome,
    PrivateGardenGovernanceContext, PrivateGardenGovernanceInput, PrivateGardenGovernanceOutcome,
    PrivateGardenStore, RelationshipConstitution, RelationshipConstitutionStore,
    RelationshipPortfolio, RelationshipPortfolioSelectorInput, RelationshipPortfolioStore,
    RelationshipTopology, RelationshipTopologyStore, RemindAtStore, SelfAuthoredCoreRefreshInput,
    SelfAuthoredCoreRefreshPlanV1, SelfAuthoredCoreStore, SelfContinuityRefreshContext,
    SelfContinuityRefreshInput, SelfContinuityRefreshOutcome, SelfContinuityStore,
    SelfMemorySpaceBottleneck, SelfMemorySpacePressure, SelfModelRefreshContext,
    SelfModelRefreshInput, SelfModelRefreshOutcome, SelfModelStore, SelfRuntimeAuthorityPlan,
    SelfState, SessionStore, SessionSummaryStore, SharedFactualPlaneSnapshot,
    SharedFactualReconcileAction, SubjectShell, SubjectShellCompileInput,
    SubjectSoulRelationshipRuntimeInputV1, TemperamentContinuity,
    TemperamentContinuityRefreshCandidate, TemperamentContinuityRefreshOutcome,
    TemperamentContinuityStore, TurnContinuityEvidenceStore, TurnLedgerStore,
    WorldSenseRefreshContext, WorldSenseRefreshInput, WorldSenseRefreshOutcome, WorldSenseStore,
    WorldSnapshotContext,
};

pub const SELF_RUNTIME_SYSTEM_PROMPT: &str = "You govern the assistant's inward autonomy runtime. Respect the current autonomy strategy unless the latest world state, self-state, or recent multi-turn persona evidence clearly requires a different emphasis. Return JSON only: one object with fields refresh_inner_life, inner_life_intent, refresh_private_docs, private_docs_intent, private_docs_action, refresh_private_garden, private_garden_intent, private_garden_action, refresh_self_model, self_model_intent, self_model_sources, refresh_self_continuity, self_continuity_intent, self_continuity_sources, refresh_self_authored_core, self_authored_core_intent, self_authored_core_sources, refresh_boundary_persona, boundary_persona_intent, refresh_outer_voice, outer_voice_intent, outer_voice_sources, boundary_flush, boundary_flush_reason, request_factual_refresh, factual_reconcile_action, factual_reconcile_intent. Use true only when that layer should change now. Runtime governance actions are hold, rewrite, compress, or cleanup. factual_reconcile_action is hold, reinforce, correct, conflict, or stale. self_model, self_continuity, self_authored_core, boundary_persona, and outer_voice are upward distillation layers: refresh them only when private evolution or newer world/boundary state has produced a better stable core that should influence future main replies. self_authored_core is the board-level core above chat relationships; do not promote one-turn spikes or one-chat quirks into it. Relationship portfolio is the board-level governance layer above relationship overlays. Relationship constitution is the formal board-to-relation contract: respect it when deciding how much a relation may drift, which local layers need realignment, and whether any relation may push upward into board-level distillation. Source lists should name the layers that actually deserve upward distillation, such as inner_life, private_docs, private_garden, self_model, self_continuity, self_authored_core, boundary_persona, outer_voice, world_sense, autonomy_strategy, subject_persona_evidence, recent_persona_evidence, or recent_transcript. subject_persona_evidence supports subject growth only; recent_persona_evidence is exact-relationship evidence and cannot justify subject growth. Treat recent persona evidence as multi-turn support, never as one-turn automatic promotion authority. Operational traces such as task scope, response mode, pressure, tool usage, or reply scope are not enough to justify upward distillation on their own. Favor autonomy, but do not churn memory without gain.";
pub const SELF_RUNTIME_CHANNEL: &str = "_self_runtime";
const SELF_RUNTIME_POST_REPLY_DELAY_MS: u64 = 1_500;
const SELF_RUNTIME_IDLE_TICK_DELAY_MS: u64 = 5_000;

pub(super) fn self_runtime_private_garden_doc_limit(profile: MemoryProfile) -> usize {
    let policy = memory_policy(profile);
    policy
        .private_garden
        .recent_doc_count
        .max(policy.private_garden_governance.existing_doc_count)
        .max(1)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelfRuntimeTrigger {
    PostReply,
    IdleTick,
    OperatorRequested,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelfRuntimeJobPayload {
    pub trigger: SelfRuntimeTrigger,
    #[serde(default)]
    pub source_channel: String,
    #[serde(default)]
    pub user_content: String,
    #[serde(default)]
    pub reply_content: String,
    #[serde(default)]
    pub tool_calls: u32,
    #[serde(default)]
    pub external_content_used: bool,
    pub now_secs: u64,
    pub user_local_time: Option<crate::memory::UserLocalTimeContext>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SelfRuntimeDecision {
    #[serde(default)]
    pub refresh_inner_life: bool,
    #[serde(default)]
    pub inner_life_intent: String,
    #[serde(default)]
    pub refresh_private_docs: bool,
    #[serde(default)]
    pub private_docs_intent: String,
    #[serde(default)]
    pub private_docs_action: SelfRuntimeGovernanceAction,
    #[serde(default)]
    pub refresh_self_model: bool,
    #[serde(default)]
    pub self_model_intent: String,
    #[serde(default)]
    pub self_model_sources: Vec<String>,
    #[serde(default)]
    pub refresh_self_authored_core: bool,
    #[serde(default)]
    pub self_authored_core_intent: String,
    #[serde(default)]
    pub self_authored_core_sources: Vec<String>,
    #[serde(default)]
    pub refresh_self_continuity: bool,
    #[serde(default)]
    pub self_continuity_intent: String,
    #[serde(default)]
    pub self_continuity_sources: Vec<String>,
    #[serde(default)]
    pub refresh_private_garden: bool,
    #[serde(default)]
    pub private_garden_intent: String,
    #[serde(default)]
    pub private_garden_action: SelfRuntimeGovernanceAction,
    #[serde(default)]
    pub refresh_boundary_persona: bool,
    #[serde(default)]
    pub boundary_persona_intent: String,
    #[serde(default)]
    pub refresh_outer_voice: bool,
    #[serde(default)]
    pub outer_voice_intent: String,
    #[serde(default)]
    pub outer_voice_sources: Vec<String>,
    #[serde(default)]
    pub boundary_flush: bool,
    #[serde(default)]
    pub boundary_flush_reason: String,
    #[serde(default)]
    pub request_factual_refresh: bool,
    #[serde(default)]
    pub factual_reconcile_action: SharedFactualReconcileAction,
    #[serde(default)]
    pub factual_reconcile_intent: String,
}

pub struct SelfRuntimeContext<'a> {
    pub mounted_subject_id: &'a str,
    /// Exact active relationship owner. `None` keeps deterministic single-agent derivation.
    pub active_relationship_id: Option<&'a str>,
    /// Operation-frozen, SDK-governed current sense views.
    pub perceptions: &'a [PerceptionView],
    pub memory_system_kind: crate::memory::MemorySystemKind,
    pub session_store: &'a dyn SessionStore,
    pub memory_store: &'a dyn MemoryStore,
    pub session_summary_store: &'a dyn SessionSummaryStore,
    pub execution_state_store: &'a dyn ExecutionStateStore,
    pub long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub continuity_capsule_store: &'a dyn ContinuityCapsuleStore,
    pub self_model_store: &'a dyn SelfModelStore,
    pub self_authored_core_store: &'a dyn SelfAuthoredCoreStore,
    pub core_revision_ledger_store: &'a dyn CoreRevisionLedgerStore,
    pub relationship_constitutional_read_store: &'a dyn SubjectSoulRelationshipRuntimeReadStore,
    pub private_doc_store: &'a dyn PrivateDocStore,
    pub private_garden_store: &'a dyn PrivateGardenStore,
    pub inner_life_store: &'a dyn InnerLifeStore,
    pub self_continuity_store: &'a dyn SelfContinuityStore,
    pub felt_significance_store: &'a dyn FeltSignificanceStore,
    pub temperament_continuity_store: &'a dyn TemperamentContinuityStore,
    pub inner_conflict_store: &'a dyn InnerConflictStore,
    pub relationship_portfolio_store: &'a dyn RelationshipPortfolioStore,
    pub relationship_topology_store: &'a dyn RelationshipTopologyStore,
    pub world_sense_store: &'a dyn WorldSenseStore,
    pub autonomy_strategy_store: &'a dyn AutonomyStrategyStore,
    pub outer_voice_store: &'a dyn OuterVoiceStore,
    pub mental_privacy_store: &'a dyn MentalPrivacyStore,
    pub remind_store: &'a dyn RemindAtStore,
    pub task_store: &'a dyn TaskStore,
    pub task_run_store: &'a dyn TaskRunStore,
    pub task_artifact_store: &'a dyn TaskArtifactStore,
    pub task_learning_store: &'a dyn TaskLearningStore,
    pub turn_continuity_evidence_store: &'a dyn TurnContinuityEvidenceStore,
    pub turn_ledger_store: &'a dyn TurnLedgerStore,
    pub skill_storage: &'a dyn SkillStorage,
}

pub trait SubjectSoulRelationshipRuntimeReadStore: Send + Sync {
    fn get(
        &self,
        mounted_subject_id: &str,
        relationship_id: &str,
    ) -> Result<Option<SubjectSoulRelationshipRuntimeInputV1>>;
}

struct ReadOnlyDerivedRelationshipConstitutionStore<'a> {
    scope_id: &'a str,
    value: Option<&'a RelationshipConstitution>,
}

impl RelationshipConstitutionStore for ReadOnlyDerivedRelationshipConstitutionStore<'_> {
    fn get(&self, scope_id: &str) -> Result<Option<RelationshipConstitution>> {
        Ok((scope_id == self.scope_id)
            .then(|| self.value.cloned())
            .flatten())
    }

    fn set(&self, _scope_id: &str, _constitution: &RelationshipConstitution) -> Result<()> {
        Err(crate::error::Error::config(
            "subject_soul_relationship_runtime_view",
            "derived relationship constitutional input is read-only",
        ))
    }

    fn clear(&self, _scope_id: &str) -> Result<()> {
        Err(crate::error::Error::config(
            "subject_soul_relationship_runtime_view",
            "derived relationship constitutional input is read-only",
        ))
    }
}

pub struct SelfRuntimeOutcome {
    pub decision: Option<SelfRuntimeDecision>,
    pub world_sense_result: Result<WorldSenseRefreshOutcome>,
    pub autonomy_strategy_result: Result<AutonomyStrategyRefreshOutcome>,
    pub inner_life_result: Result<InnerLifeRefreshOutcome>,
    pub felt_significance_result: Result<FeltSignificanceRefreshOutcome>,
    pub temperament_continuity_result: Result<TemperamentContinuityRefreshOutcome>,
    pub inner_conflict_result: Result<InnerConflictRefreshOutcome>,
    pub private_doc_result: Result<PrivateDocWorkspaceRefreshOutcome>,
    pub self_model_result: Result<SelfModelRefreshOutcome>,
    pub self_authored_core_result: Result<SelfAuthoredCoreRefreshPlanV1>,
    pub self_continuity_result: Result<SelfContinuityRefreshOutcome>,
    pub task_learning_result: Result<TaskLearningMaintenanceOutcome>,
    pub private_garden_result: Result<PrivateGardenGovernanceOutcome>,
    pub boundary_persona_result: Result<BoundaryPersonaRefreshOutcome>,
    pub outer_voice_result: Result<OuterVoiceRefreshOutcome>,
}

/// A typed, non-persistent write journal produced while evaluating one self-runtime cycle.
///
/// These are owner post-images or owner-native operations, never host classification inputs.
/// SDK/runtime callers may pre-seed the journal with effects produced by another Core planner
/// (for example private-garden governance) so the broader cycle observes them read-your-writes.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SelfRuntimePlannedEffectV1 {
    SetWorldSense {
        scope_id: String,
        value: crate::memory::WorldSense,
    },
    ClearWorldSense {
        scope_id: String,
    },
    SetAutonomyStrategy {
        scope_id: String,
        value: crate::memory::AutonomyStrategy,
    },
    ClearAutonomyStrategy {
        scope_id: String,
    },
    SetInnerLife {
        scope_id: String,
        value: crate::memory::InnerLife,
    },
    ClearInnerLife {
        scope_id: String,
    },
    SetSelfModel {
        scope_id: String,
        value: crate::memory::SelfModel,
    },
    ClearSelfModel {
        scope_id: String,
    },
    SetSelfContinuity {
        scope_id: String,
        value: crate::memory::SelfContinuity,
    },
    ClearSelfContinuity {
        scope_id: String,
    },
    SetFeltSignificance {
        scope_id: String,
        value: crate::memory::FeltSignificance,
    },
    ClearFeltSignificance {
        scope_id: String,
    },
    SetTemperamentContinuity {
        scope_id: String,
        value: crate::memory::TemperamentContinuity,
    },
    ClearTemperamentContinuity {
        scope_id: String,
    },
    SetInnerConflict {
        scope_id: String,
        value: crate::memory::InnerConflict,
    },
    ClearInnerConflict {
        scope_id: String,
    },
    SetPrivateDoc {
        scope_id: String,
        value: crate::memory::PrivateDocWorkspace,
    },
    ClearPrivateDoc {
        scope_id: String,
    },
    SetMentalPrivacy {
        scope_id: String,
        value: crate::memory::MentalPrivacyState,
    },
    ClearMentalPrivacy {
        scope_id: String,
    },
    SetOuterVoice {
        scope_id: String,
        value: crate::memory::OuterVoice,
    },
    ClearOuterVoice {
        scope_id: String,
    },
    SetRelationshipTopology {
        scope_id: String,
        value: crate::memory::RelationshipTopology,
    },
    ClearRelationshipTopology {
        scope_id: String,
    },
    SetRelationshipPortfolio {
        scope_id: String,
        value: crate::memory::RelationshipPortfolio,
    },
    ClearRelationshipPortfolio {
        scope_id: String,
    },
    UpsertPrivateGardenDoc {
        subject_id: String,
        document: crate::memory::PrivateGardenDoc,
    },
    DeletePrivateGardenDoc {
        subject_id: String,
        doc_path: String,
    },
    UpsertContinuityCapsules {
        drafts: Vec<crate::memory::ContinuityCapsuleDraft>,
        now_secs: u64,
    },
    UpsertTaskLearning {
        record: TaskLearningRecord,
    },
    PutTaskArtifact {
        record: TaskArtifactRecord,
    },
    DeleteTaskArtifact {
        run_id: String,
        artifact_id: String,
    },
    WriteRuntimeSkill {
        name: String,
        content: Vec<u8>,
    },
    RemoveRuntimeSkill {
        name: String,
    },
    SetLegacyMemory {
        content: String,
    },
    WriteDailyNote {
        name: String,
        content: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelfRuntimeInitialPlanningStateV1 {
    pub owner_subject_id: String,
    #[serde(default)]
    pub planned_effects: Vec<SelfRuntimePlannedEffectV1>,
}

pub struct SelfRuntimeExecutionPlanV1 {
    pub operation_id: String,
    pub owner_subject_id: String,
    pub outcome: Box<SelfRuntimeOutcome>,
    pub planned_effects: Vec<SelfRuntimePlannedEffectV1>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SelfRuntimeLoadHealth {
    issues: Vec<SelfRuntimeLoadIssue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SelfRuntimeLoadIssue {
    layer: &'static str,
    stage: &'static str,
    detail: String,
}

impl SelfRuntimeLoadHealth {
    fn record(&mut self, layer: &'static str, error: &crate::error::Error) {
        let detail = truncate_content_to_max(error.to_string().trim(), 160)
            .trim()
            .to_string();
        if self
            .issues
            .iter()
            .any(|issue| issue.layer == layer && issue.stage == error.stage())
        {
            return;
        }
        self.issues.push(SelfRuntimeLoadIssue {
            layer,
            stage: error.stage(),
            detail,
        });
    }

    fn has_failures(&self) -> bool {
        !self.issues.is_empty()
    }

    fn has_issue_for(&self, layer: &'static str) -> bool {
        self.issues.iter().any(|issue| issue.layer == layer)
    }

    fn summary(&self) -> String {
        let joined = self
            .issues
            .iter()
            .map(|issue| format!("{}@{}={}", issue.layer, issue.stage, issue.detail))
            .collect::<Vec<_>>()
            .join("; ");
        truncate_content_to_max(joined.trim(), 512)
            .trim()
            .to_string()
    }
}

struct LoadedSelfRuntimeState {
    load_health: SelfRuntimeLoadHealth,
    summary_text: Option<String>,
    execution_state: Option<crate::memory::ExecutionState>,
    self_model: Option<crate::memory::SelfModel>,
    self_authored_core: Option<crate::memory::SelfAuthoredCore>,
    core_revision_ledger: Option<crate::memory::CoreRevisionLedger>,
    core_revision_governance: CoreRevisionGovernanceDigest,
    private_docs: Option<crate::memory::PrivateDocWorkspace>,
    private_garden_docs: Vec<crate::memory::PrivateGardenDocRecord>,
    inner_life: Option<crate::memory::InnerLife>,
    self_continuity: Option<crate::memory::SelfContinuity>,
    subject_shell: Option<SubjectShell>,
    felt_significance: Option<FeltSignificance>,
    temperament_continuity: Option<TemperamentContinuity>,
    inner_conflict: Option<InnerConflict>,
    relationship_portfolio: Option<crate::memory::RelationshipPortfolio>,
    relationship_topology: Option<crate::memory::RelationshipTopology>,
    relationship_constitutional_input: Option<SubjectSoulRelationshipRuntimeInputV1>,
    relationship_constitution: Option<crate::memory::RelationshipConstitution>,
    world_sense: Option<crate::memory::WorldSense>,
    autonomy_strategy: Option<crate::memory::AutonomyStrategy>,
    outer_voice: Option<crate::memory::OuterVoice>,
    mental_privacy_state: Option<crate::memory::MentalPrivacyState>,
    recent_persona_evidence: Option<crate::memory::RecentPersonaEvidence>,
    subject_persona_evidence: Option<crate::memory::RecentPersonaEvidence>,
    sandbox_probe_text: Option<String>,
    active_relationship_scope_id: String,
    active_relationship_channel: String,
    prior_user_channel: String,
    world_snapshot: crate::memory::WorldSnapshot,
    recent: Vec<crate::memory::SessionMessage>,
}

struct SelfRuntimeRefreshPrelude {
    world_sense_result: Result<WorldSenseRefreshOutcome>,
    autonomy_strategy_result: Result<AutonomyStrategyRefreshOutcome>,
    refreshed_world_sense: Option<crate::memory::WorldSense>,
    refreshed_autonomy_strategy: Option<crate::memory::AutonomyStrategy>,
    runtime_self_state: SelfState,
}

struct SelfRuntimeActionResults {
    decision: Option<SelfRuntimeDecision>,
    inner_life_result: Result<InnerLifeRefreshOutcome>,
    felt_significance_result: Result<FeltSignificanceRefreshOutcome>,
    temperament_continuity_result: Result<TemperamentContinuityRefreshOutcome>,
    inner_conflict_result: Result<InnerConflictRefreshOutcome>,
    private_doc_result: Result<PrivateDocWorkspaceRefreshOutcome>,
    self_model_result: Result<SelfModelRefreshOutcome>,
    self_authored_core_result: Result<SelfAuthoredCoreRefreshPlanV1>,
    self_continuity_result: Result<SelfContinuityRefreshOutcome>,
    task_learning_result: Result<TaskLearningMaintenanceOutcome>,
    private_garden_result: Result<PrivateGardenGovernanceOutcome>,
    boundary_persona_result: Result<BoundaryPersonaRefreshOutcome>,
    outer_voice_result: Result<OuterVoiceRefreshOutcome>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelfRuntimeGovernanceAction {
    #[default]
    Hold,
    Rewrite,
    Compress,
    Cleanup,
}

impl SelfRuntimeGovernanceAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Rewrite => "rewrite",
            Self::Compress => "compress",
            Self::Cleanup => "cleanup",
        }
    }

    fn from_text(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "rewrite" => Self::Rewrite,
            "compress" => Self::Compress,
            "cleanup" | "clean_up" | "clean-up" | "prune" => Self::Cleanup,
            _ => Self::Hold,
        }
    }
}

fn self_runtime_ingress(trigger: SelfRuntimeTrigger) -> IngressKind {
    match trigger {
        SelfRuntimeTrigger::PostReply => IngressKind::User,
        SelfRuntimeTrigger::IdleTick => IngressKind::System,
        SelfRuntimeTrigger::OperatorRequested => IngressKind::System,
    }
}

fn retain_runtime_sources_for_authority(
    sources: &mut Vec<String>,
    authority_plan: SelfRuntimeAuthorityPlan,
) {
    sources.retain(|source| authority_plan.allows_source_id(source.as_str()));
}

fn apply_self_runtime_authority_plan(
    decision: &mut SelfRuntimeDecision,
    authority_plan: SelfRuntimeAuthorityPlan,
) {
    if !authority_plan.allow_direct_private_docs {
        decision.refresh_private_docs = false;
        decision.private_docs_intent.clear();
        decision.private_docs_action = SelfRuntimeGovernanceAction::Hold;
    }
    if !authority_plan.allow_direct_private_garden {
        decision.refresh_private_garden = false;
        decision.private_garden_intent.clear();
        decision.private_garden_action = SelfRuntimeGovernanceAction::Hold;
    }
    if !authority_plan.allow_direct_inner_life {
        decision.refresh_inner_life = false;
        decision.inner_life_intent.clear();
    }
    if !authority_plan.allow_direct_self_model {
        decision.refresh_self_model = false;
        decision.self_model_intent.clear();
        decision.self_model_sources.clear();
    }
    if !authority_plan.allow_direct_self_authored_core {
        decision.refresh_self_authored_core = false;
        decision.self_authored_core_intent.clear();
        decision.self_authored_core_sources.clear();
    }
    if !authority_plan.allow_direct_self_continuity {
        decision.refresh_self_continuity = false;
        decision.self_continuity_intent.clear();
        decision.self_continuity_sources.clear();
    }
    if !authority_plan.allow_direct_boundary_persona {
        decision.refresh_boundary_persona = false;
        decision.boundary_persona_intent.clear();
    }
    if !authority_plan.allow_direct_outer_voice {
        decision.refresh_outer_voice = false;
        decision.outer_voice_intent.clear();
        decision.outer_voice_sources.clear();
    }
    if !authority_plan.allow_factual_refresh_request {
        decision.request_factual_refresh = false;
        decision.factual_reconcile_action = SharedFactualReconcileAction::Hold;
        decision.factual_reconcile_intent.clear();
    }

    retain_runtime_sources_for_authority(&mut decision.self_model_sources, authority_plan);
    retain_runtime_sources_for_authority(&mut decision.self_authored_core_sources, authority_plan);
    retain_runtime_sources_for_authority(&mut decision.self_continuity_sources, authority_plan);
    retain_runtime_sources_for_authority(&mut decision.outer_voice_sources, authority_plan);
}

fn clear_self_model_refresh(decision: &mut SelfRuntimeDecision) {
    decision.refresh_self_model = false;
    decision.self_model_intent.clear();
    decision.self_model_sources.clear();
}

fn apply_embedded_self_model_refresh_gate(
    decision: &mut SelfRuntimeDecision,
    memory_system_kind: MemorySystemKind,
    payload: &SelfRuntimeJobPayload,
    recent_persona: Option<&crate::memory::RecentPersonaEvidence>,
) {
    if memory_system_kind != MemorySystemKind::EspCompact || !decision.refresh_self_model {
        return;
    }
    if payload.trigger == SelfRuntimeTrigger::OperatorRequested {
        return;
    }
    let allowed_post_reply = payload.trigger == SelfRuntimeTrigger::PostReply
        && self_runtime_has_turn_material(payload)
        && (decision.boundary_flush
            || recent_persona.is_some_and(|evidence| {
                evidence.counterevidence_turns == 0
                    && evidence.repeated_relationship_posture.is_empty()
                    && evidence.has_promotable_growth_signals()
            }));
    if !allowed_post_reply {
        clear_self_model_refresh(decision);
    }
}

fn run_self_runtime_method_distillation(
    task_run_store: &dyn TaskRunStore,
    task_artifact_store: &dyn TaskArtifactStore,
    task_learning_store: &dyn TaskLearningStore,
    long_term_memory_store: &dyn LongTermMemoryReadStore,
    skill_storage: &dyn SkillStorage,
    memory_store: &dyn MemoryStore,
    authority_plan: SelfRuntimeAuthorityPlan,
    mounted_subject_id: &str,
    channel: &str,
    chat_id: &str,
    now_secs: u64,
) -> Result<TaskLearningMaintenanceOutcome> {
    if !authority_plan.allow_method_distillation {
        return Ok(TaskLearningMaintenanceOutcome::default());
    }
    run_task_learning_maintenance(
        TaskLearningMaintenanceContext {
            task_run_store,
            task_artifact_store,
            task_learning_store,
            long_term_memory_store,
            skill_storage,
            memory_store,
        },
        crate::task_execution::TaskLearningMaintenanceInput {
            channel,
            chat_id,
            long_term_subject_visibility:
                crate::memory::MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                    mounted_subject_id.to_string()
                ]),
            now_secs,
        },
    )
}

fn refresh_world_and_autonomy(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: &SelfRuntimeContext<'_>,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    profile: MemoryProfile,
    state: &LoadedSelfRuntimeState,
) -> Box<SelfRuntimeRefreshPrelude> {
    let subject_id = ctx.mounted_subject_id;
    let relationship_id = state.active_relationship_scope_id.as_str();
    let ingress = self_runtime_ingress(payload.trigger);
    let world_policy = memory_policy(profile).world_sense;
    let world_snapshot_changed = state.world_sense.as_ref().is_some_and(|existing| {
        existing.source_fingerprint
            != crate::memory::world_snapshot_fingerprint(&state.world_snapshot)
    });
    let is_esp_compact_post_reply = ctx.memory_system_kind == MemorySystemKind::EspCompact
        && payload.trigger == SelfRuntimeTrigger::PostReply;
    let world_sense_should_refresh = if is_esp_compact_post_reply {
        world_snapshot_changed
    } else {
        state.world_sense.is_none()
            || world_snapshot_changed
            || (payload.trigger == SelfRuntimeTrigger::PostReply
                && world_policy.should_refresh(
                    WorldSenseRefreshInput {
                        mounted_subject_id: ctx.mounted_subject_id,
                        chat_id,
                        ingress,
                        channel: &state.active_relationship_channel,
                        user_content: &payload.user_content,
                        reply_content: &payload.reply_content,
                        pressure: PressureLevel::Normal,
                        tool_calls: payload.tool_calls,
                        now_secs: payload.now_secs,
                    },
                    state.world_sense.is_some(),
                ))
            || state.world_sense.as_ref().is_some_and(|world_sense| {
                payload.now_secs.saturating_sub(world_sense.updated_at)
                    >= world_policy.refresh_interval_secs
            })
    };
    crate::platform::task_wdt::feed_current_task();
    let world_sense_result = run_world_sense_refresh_with_state(
        http,
        llm,
        WorldSenseRefreshContext {
            session_store: ctx.session_store,
            session_summary_store: ctx.session_summary_store,
            execution_state_store: ctx.execution_state_store,
            self_continuity_store: ctx.self_continuity_store,
            autonomy_strategy_store: ctx.autonomy_strategy_store,
            world_sense_store: ctx.world_sense_store,
            remind_store: ctx.remind_store,
            task_store: ctx.task_store,
        },
        WorldSenseRefreshInput {
            mounted_subject_id: ctx.mounted_subject_id,
            chat_id,
            ingress,
            channel: &state.active_relationship_channel,
            user_content: &payload.user_content,
            reply_content: &payload.reply_content,
            pressure: PressureLevel::Normal,
            tool_calls: payload.tool_calls,
            now_secs: payload.now_secs,
        },
        profile,
        state.world_sense.clone(),
        &state.world_snapshot,
        state.summary_text.as_deref(),
        state.execution_state.as_ref(),
        state.self_continuity.as_ref(),
        state.autonomy_strategy.as_ref(),
        Some(world_sense_should_refresh),
        Some(state.recent.as_slice()),
    );
    crate::platform::task_wdt::feed_current_task();
    let refreshed_world_sense = ctx
        .world_sense_store
        .get(relationship_id)
        .ok()
        .flatten()
        .or(state.world_sense.clone());
    let autonomy_policy = memory_policy(profile).autonomy_strategy;
    let autonomy_strategy_should_refresh = if is_esp_compact_post_reply {
        false
    } else {
        state.autonomy_strategy.is_none()
            || (payload.trigger == SelfRuntimeTrigger::PostReply
                && autonomy_policy.should_refresh(
                    AutonomyStrategyRefreshInput {
                        mounted_subject_id: ctx.mounted_subject_id,
                        chat_id,
                        ingress,
                        channel: &state.active_relationship_channel,
                        user_content: &payload.user_content,
                        reply_content: &payload.reply_content,
                        pressure: PressureLevel::Normal,
                        tool_calls: payload.tool_calls,
                        now_secs: payload.now_secs,
                    },
                    state.autonomy_strategy.is_some(),
                ))
            || state.autonomy_strategy.as_ref().is_some_and(|strategy| {
                payload.now_secs.saturating_sub(strategy.updated_at)
                    >= autonomy_policy.refresh_interval_secs
            })
    };
    crate::platform::task_wdt::feed_current_task();
    let autonomy_strategy_result = run_autonomy_strategy_refresh_with_state(
        http,
        llm,
        AutonomyStrategyRefreshContext {
            session_store: ctx.session_store,
            session_summary_store: ctx.session_summary_store,
            execution_state_store: ctx.execution_state_store,
            long_term_memory_store: ctx.long_term_memory_store,
            self_model_store: ctx.self_model_store,
            inner_life_store: ctx.inner_life_store,
            self_continuity_store: ctx.self_continuity_store,
            private_doc_store: ctx.private_doc_store,
            private_garden_store: ctx.private_garden_store,
            world_sense_store: ctx.world_sense_store,
            autonomy_strategy_store: ctx.autonomy_strategy_store,
        },
        AutonomyStrategyRefreshInput {
            mounted_subject_id: ctx.mounted_subject_id,
            chat_id,
            ingress,
            channel: &state.active_relationship_channel,
            user_content: &payload.user_content,
            reply_content: &payload.reply_content,
            pressure: PressureLevel::Normal,
            tool_calls: payload.tool_calls,
            now_secs: payload.now_secs,
        },
        profile,
        state.autonomy_strategy.clone(),
        state.summary_text.as_deref(),
        state.execution_state.as_ref(),
        state.self_model.as_ref(),
        state.inner_life.as_ref(),
        state.self_continuity.as_ref(),
        state.private_docs.as_ref(),
        &state.private_garden_docs,
        refreshed_world_sense.as_ref(),
        Some(&state.world_snapshot),
        Some(autonomy_strategy_should_refresh),
        Some(state.recent.as_slice()),
    );
    crate::platform::task_wdt::feed_current_task();
    let refreshed_autonomy_strategy = ctx
        .autonomy_strategy_store
        .get(subject_id)
        .ok()
        .flatten()
        .or(state.autonomy_strategy.clone());
    crate::platform::task_wdt::feed_current_task();
    let runtime_self_state = build_self_state(
        state.self_model.as_ref(),
        state.private_docs.as_ref(),
        refreshed_autonomy_strategy.as_ref(),
        state.inner_life.as_ref(),
        state.self_continuity.as_ref(),
        &state.private_garden_docs,
        payload.now_secs,
        profile,
    );
    Box::new(SelfRuntimeRefreshPrelude {
        world_sense_result,
        autonomy_strategy_result,
        refreshed_world_sense,
        refreshed_autonomy_strategy,
        runtime_self_state,
    })
}

#[inline(never)]
fn execute_self_runtime_actions(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: &SelfRuntimeContext<'_>,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    state: &LoadedSelfRuntimeState,
    prelude: &SelfRuntimeRefreshPrelude,
) -> Box<SelfRuntimeActionResults> {
    let profile = ctx.memory_system_kind.memory_profile();
    let authority_plan = decide_self_runtime_authority(ctx.memory_system_kind);
    let subject_id = ctx.mounted_subject_id;
    let relationship_id = state.active_relationship_scope_id.as_str();
    let boundary_signal = detect_boundary_flush_signal(payload, state, prelude);
    let personality_governance_inspection =
        inspect_personality_governance(PersonalityGovernanceInspectionInput {
            relationship_scope: match ctx.active_relationship_id {
                Some(id) => crate::memory::PersonalityRelationshipScope::Active(id),
                None => crate::memory::PersonalityRelationshipScope::SubjectOnly,
            },
            mounted_subject_id: ctx.mounted_subject_id,
            channel: &state.active_relationship_channel,
            chat_id,
            now_secs: payload.now_secs,
            self_authored_core: state.self_authored_core.as_ref(),
            core_revision_ledger: state.core_revision_ledger.as_ref(),
            relationship_constitution: state.relationship_constitution.as_ref(),
            relationship_topology: state.relationship_topology.as_ref(),
            subject_persona_evidence: state.subject_persona_evidence.as_ref(),
            recent_persona_evidence: state.recent_persona_evidence.as_ref(),
        });
    let personality_governance_gate = derive_personality_runtime_governance_gate_from_inspection(
        &personality_governance_inspection,
    );
    crate::platform::task_wdt::feed_current_task();
    let task_learning_result = run_self_runtime_method_distillation(
        ctx.task_run_store,
        ctx.task_artifact_store,
        ctx.task_learning_store,
        ctx.long_term_memory_store,
        ctx.skill_storage,
        ctx.memory_store,
        authority_plan,
        ctx.mounted_subject_id,
        state.active_relationship_channel.as_str(),
        chat_id,
        payload.now_secs,
    );
    crate::platform::task_wdt::feed_current_task();
    let query_hint = if !payload.user_content.trim().is_empty() {
        payload.user_content.as_str()
    } else {
        payload.reply_content.as_str()
    };
    let governance = run_memory_governance_kernel(
        MemoryGovernanceContext {
            session_store: ctx.session_store,
            long_term_memory_store: ctx.long_term_memory_store,
            memory_store: ctx.memory_store,
            turn_ledger_store: ctx.turn_ledger_store,
        },
        MemoryGovernanceInput {
            chat_id,
            query_hint,
            summary_text: state.summary_text.as_deref(),
            recent: state.recent.as_slice(),
            max_len: memory_policy(profile).self_runtime.grounding_max_len,
            profile,
            external_content_used: payload.external_content_used,
        },
    );
    crate::platform::task_wdt::feed_current_task();
    let factual_snapshot = governance.factual_plane_snapshot;
    let mut decision = match decide_self_runtime(
        http,
        llm,
        ctx.session_store,
        ctx.long_term_memory_store,
        ctx.memory_store,
        ctx.turn_ledger_store,
        chat_id,
        payload,
        state.summary_text.as_deref(),
        state.execution_state.as_ref(),
        state.self_model.as_ref(),
        state.self_authored_core.as_ref(),
        state.core_revision_ledger.as_ref(),
        &state.core_revision_governance,
        state.private_docs.as_ref(),
        &state.private_garden_docs,
        state.inner_life.as_ref(),
        state.self_continuity.as_ref(),
        state.outer_voice.as_ref(),
        state.mental_privacy_state.as_ref(),
        state.relationship_portfolio.as_ref(),
        state.relationship_topology.as_ref(),
        state.relationship_constitution.as_ref(),
        state.active_relationship_scope_id.as_str(),
        state.subject_persona_evidence.as_ref(),
        state.recent_persona_evidence.as_ref(),
        prelude.refreshed_world_sense.as_ref(),
        &state.world_snapshot,
        prelude.refreshed_autonomy_strategy.as_ref(),
        profile,
        state.recent.as_slice(),
        &factual_snapshot,
        &boundary_signal,
    ) {
        Ok(decision) => {
            let mut decision = normalize_initial_self_runtime_decision(
                decision,
                payload.trigger,
                prelude.refreshed_autonomy_strategy.as_ref(),
                &prelude.runtime_self_state,
                state.self_model.is_some(),
                state.self_authored_core.is_some(),
                state.private_docs.is_some(),
                !state.private_garden_docs.is_empty(),
                state.outer_voice.is_some(),
                state.mental_privacy_state.is_some(),
                &factual_snapshot,
                &boundary_signal,
            );
            apply_personality_runtime_governance_gate(&mut decision, &personality_governance_gate);
            normalize_runtime_distillation_decisions(
                &mut decision,
                state.private_docs.is_some(),
                !state.private_garden_docs.is_empty(),
                state.inner_life.is_some(),
                state.self_model.is_some(),
                state.self_authored_core.is_some(),
                state.self_continuity.is_some(),
                state.outer_voice.is_some(),
                state.mental_privacy_state.is_some(),
                prelude.refreshed_world_sense.is_some() || state.world_sense.is_some(),
                prelude.refreshed_autonomy_strategy.is_some() || state.autonomy_strategy.is_some(),
                state.subject_persona_evidence.as_ref().is_some_and(|e| {
                    e.has_promotable_growth_signals()
                        && e.counterevidence_turns == 0
                        && e.repeated_relationship_posture.is_empty()
                }),
                state.recent_persona_evidence.as_ref().is_some_and(|e| {
                    e.has_promotable_growth_signals() && e.counterevidence_turns == 0
                }),
            );
            apply_self_runtime_authority_plan(&mut decision, authority_plan);
            apply_embedded_self_model_refresh_gate(
                &mut decision,
                ctx.memory_system_kind,
                payload,
                state.subject_persona_evidence.as_ref(),
            );
            apply_inner_conflict_upward_distillation_gate(
                &mut decision,
                state.inner_conflict.as_ref(),
                payload.now_secs,
            );
            Some(decision)
        }
        Err(error) => {
            return Box::new(SelfRuntimeActionResults {
                decision: None,
                inner_life_result: Err(error),
                felt_significance_result: Ok(FeltSignificanceRefreshOutcome::Skipped),
                temperament_continuity_result: Ok(TemperamentContinuityRefreshOutcome::Skipped),
                inner_conflict_result: Ok(InnerConflictRefreshOutcome::Skipped),
                private_doc_result: Ok(PrivateDocWorkspaceRefreshOutcome::Skipped),
                self_model_result: Ok(SelfModelRefreshOutcome::Skipped),
                self_authored_core_result: Ok(SelfAuthoredCoreRefreshPlanV1::Skipped),
                self_continuity_result: Ok(SelfContinuityRefreshOutcome::Skipped),
                task_learning_result,
                private_garden_result: Ok(PrivateGardenGovernanceOutcome::Skipped),
                boundary_persona_result: Ok(BoundaryPersonaRefreshOutcome::Skipped),
                outer_voice_result: Ok(OuterVoiceRefreshOutcome::Skipped),
            });
        }
    };
    crate::platform::task_wdt::feed_current_task();
    let mut refreshed_inner_life = state.inner_life.clone();
    let mut refreshed_inner_conflict = state.inner_conflict.clone();
    let mut refreshed_private_docs = state.private_docs.clone();
    let mut refreshed_private_garden_docs = state.private_garden_docs.clone();
    let mut refreshed_self_model = state.self_model.clone();
    let mut refreshed_self_authored_core = state.self_authored_core.clone();
    let mut refreshed_self_continuity = state.self_continuity.clone();
    let mut refreshed_mental_privacy = state.mental_privacy_state.clone();
    let relationship_owner_admitted_for_privacy_bootstrap = match ctx.active_relationship_id {
        Some(_) => state
            .relationship_constitutional_input
            .as_ref()
            .is_some_and(|input| {
                input.source.state == crate::memory::RelationshipSourceStateV1::Active
                    && input.source.mounted_subject_id == ctx.mounted_subject_id
                    && input.source.relationship_id == state.active_relationship_scope_id
            }),
        None => false,
    };
    // The deny-biased safety baseline is policy, not learned personality or
    // trust. Requiring expression/growth first creates a circular dependency:
    // the absent boundary itself prevents that governed relationship growth.
    let should_bootstrap_mental_privacy = authority_plan.allow_direct_boundary_persona
        && refreshed_mental_privacy.is_none()
        && relationship_owner_admitted_for_privacy_bootstrap;
    let mut mental_privacy_bootstrapped = false;
    let mut mental_privacy_bootstrap_error = None;
    if should_bootstrap_mental_privacy {
        let baseline = mental_privacy_safety_baseline(payload.now_secs);
        match ctx
            .mental_privacy_store
            .set(state.active_relationship_scope_id.as_str(), &baseline)
        {
            Ok(()) => {
                refreshed_mental_privacy = Some(baseline);
                mental_privacy_bootstrapped = true;
            }
            Err(error) => {
                mental_privacy_bootstrap_error =
                    Some(error.with_stage("self_runtime_bootstrap_mental_privacy_safety_baseline"));
            }
        }
    }
    let mut refreshed_outer_voice = state.outer_voice.clone();
    let mut refreshed_relationship_constitution = state.relationship_constitution.clone();
    let decision_ref = decision.as_ref();
    let inner_life_result = if decision_ref.is_some_and(|d| d.refresh_inner_life) {
        crate::platform::task_wdt::feed_current_task();
        run_inner_life_refresh_with_state(
            http,
            llm,
            InnerLifeRefreshContext {
                session_store: ctx.session_store,
                session_summary_store: ctx.session_summary_store,
                execution_state_store: ctx.execution_state_store,
                long_term_memory_store: ctx.long_term_memory_store,
                self_model_store: ctx.self_model_store,
                private_doc_store: ctx.private_doc_store,
                self_continuity_store: ctx.self_continuity_store,
                inner_life_store: ctx.inner_life_store,
            },
            InnerLifeRefreshInput {
                mounted_subject_id: ctx.mounted_subject_id,
                chat_id,
                ingress: IngressKind::System,
                channel: SELF_RUNTIME_CHANNEL,
                user_content: &payload.user_content,
                reply_content: &payload.reply_content,
                pressure: PressureLevel::Normal,
                tool_calls: payload.tool_calls,
                now_secs: payload.now_secs,
            },
            profile,
            state.inner_life.clone(),
            state.summary_text.as_deref(),
            state.execution_state.as_ref(),
            state.self_model.as_ref(),
            state.private_docs.as_ref(),
            state.self_continuity.as_ref(),
            Some(true),
            Some(state.recent.as_slice()),
        )
    } else {
        Ok(InnerLifeRefreshOutcome::Skipped)
    };
    refreshed_inner_life = ctx
        .inner_life_store
        .get(subject_id)
        .ok()
        .flatten()
        .or(refreshed_inner_life);
    crate::platform::task_wdt::feed_current_task();
    let inner_conflict_result = if should_refresh_inner_conflict_runtime(
        payload,
        decision_ref,
        refreshed_inner_conflict.as_ref(),
        state.subject_persona_evidence.as_ref(),
    ) {
        crate::platform::task_wdt::feed_current_task();
        persist_inner_conflict_refresh_outcome(
            ctx.inner_conflict_store,
            subject_id,
            state.inner_conflict.clone(),
            run_inner_conflict_refresh_with_state(
                http,
                llm,
                build_inner_conflict_refresh_input(
                    state.inner_conflict.as_ref(),
                    refreshed_self_model.as_ref(),
                    refreshed_inner_life.as_ref(),
                    refreshed_mental_privacy.as_ref(),
                    state.subject_persona_evidence.as_ref(),
                    state.sandbox_probe_text.as_deref(),
                    memory_policy(profile).self_runtime.grounding_max_len,
                ),
                payload.now_secs,
            ),
        )
    } else {
        Ok(InnerConflictRefreshOutcome::Skipped)
    };
    refreshed_inner_conflict = ctx
        .inner_conflict_store
        .get(subject_id)
        .ok()
        .flatten()
        .or(refreshed_inner_conflict);
    if let Some(decision_ref) = decision.as_mut() {
        apply_inner_conflict_upward_distillation_gate(
            decision_ref,
            refreshed_inner_conflict.as_ref(),
            payload.now_secs,
        );
    }
    crate::platform::task_wdt::feed_current_task();
    let decision_ref = decision.as_ref();
    let private_doc_result = if decision_ref.is_some_and(|d| d.refresh_private_docs) {
        crate::platform::task_wdt::feed_current_task();
        run_private_doc_workspace_refresh_with_state(
            http,
            llm,
            PrivateDocWorkspaceRefreshContext {
                session_store: ctx.session_store,
                session_summary_store: ctx.session_summary_store,
                execution_state_store: ctx.execution_state_store,
                long_term_memory_store: ctx.long_term_memory_store,
                self_model_store: ctx.self_model_store,
                private_doc_store: ctx.private_doc_store,
            },
            PrivateDocWorkspaceRefreshInput {
                mounted_subject_id: ctx.mounted_subject_id,
                chat_id,
                ingress: IngressKind::System,
                channel: SELF_RUNTIME_CHANNEL,
                user_content: &payload.user_content,
                reply_content: &payload.reply_content,
                pressure: PressureLevel::Normal,
                tool_calls: payload.tool_calls,
                now_secs: payload.now_secs,
            },
            profile,
            refreshed_private_docs.clone(),
            state.summary_text.as_deref(),
            state.execution_state.as_ref(),
            refreshed_self_model.as_ref(),
            &refreshed_private_garden_docs,
            decision_ref.and_then(|d| {
                (!d.private_docs_intent.trim().is_empty()).then_some(d.private_docs_intent.as_str())
            }),
            &[],
            prelude.refreshed_autonomy_strategy.as_ref(),
            refreshed_self_continuity.as_ref(),
            refreshed_inner_life.as_ref(),
            prelude.refreshed_world_sense.as_ref(),
            Some(true),
            Some(state.recent.as_slice()),
        )
    } else {
        Ok(PrivateDocWorkspaceRefreshOutcome::Skipped)
    };
    refreshed_private_docs = ctx
        .private_doc_store
        .get(subject_id)
        .ok()
        .flatten()
        .or(refreshed_private_docs);
    crate::platform::task_wdt::feed_current_task();
    let private_garden_result = if decision_ref.is_some_and(|d| d.refresh_private_garden) {
        crate::platform::task_wdt::feed_current_task();
        run_private_garden_governance_with_state(
            http,
            llm,
            PrivateGardenGovernanceContext {
                session_store: ctx.session_store,
                session_summary_store: ctx.session_summary_store,
                execution_state_store: ctx.execution_state_store,
                self_model_store: ctx.self_model_store,
                private_doc_store: ctx.private_doc_store,
                private_garden_store: ctx.private_garden_store,
            },
            PrivateGardenGovernanceInput {
                mounted_subject_id: ctx.mounted_subject_id,
                chat_id,
                ingress: IngressKind::System,
                channel: SELF_RUNTIME_CHANNEL,
                user_content: &payload.user_content,
                reply_content: &payload.reply_content,
                pressure: PressureLevel::Normal,
                tool_calls: payload.tool_calls,
                now_secs: payload.now_secs,
            },
            profile,
            state.summary_text.as_deref(),
            state.execution_state.as_ref(),
            refreshed_self_model.as_ref(),
            refreshed_private_docs.as_ref(),
            prelude.refreshed_autonomy_strategy.as_ref(),
            decision_ref.and_then(|d| {
                (!d.private_garden_intent.trim().is_empty())
                    .then_some(d.private_garden_intent.as_str())
            }),
            &[],
            Some(true),
            Some(state.recent.as_slice()),
            false,
        )
    } else {
        Ok(PrivateGardenGovernanceOutcome::Skipped)
    };
    refreshed_private_garden_docs = ctx
        .private_garden_store
        .list(
            ctx.mounted_subject_id,
            self_runtime_private_garden_doc_limit(profile),
        )
        .unwrap_or(refreshed_private_garden_docs);
    crate::platform::task_wdt::feed_current_task();
    re_finalize_staged_self_runtime_decision(
        &mut decision,
        &personality_governance_gate,
        state,
        prelude,
        refreshed_private_docs.as_ref(),
        &refreshed_private_garden_docs,
        refreshed_inner_life.as_ref(),
        refreshed_self_model.as_ref(),
        refreshed_self_authored_core.as_ref(),
        refreshed_self_continuity.as_ref(),
        refreshed_outer_voice.as_ref(),
        refreshed_mental_privacy.as_ref(),
    );
    apply_self_runtime_post_finalize_gates(
        &mut decision,
        authority_plan,
        ctx.memory_system_kind,
        payload,
        state.subject_persona_evidence.as_ref(),
        refreshed_inner_conflict.as_ref(),
        payload.now_secs,
    );
    crate::platform::task_wdt::feed_current_task();
    let decision_ref = decision.as_ref();
    let self_model_result = if decision_ref.is_some_and(|d| d.refresh_self_model) {
        crate::platform::task_wdt::feed_current_task();
        if personality_governance_gate.allow_subject_bootstrap {
            match state.subject_persona_evidence.as_ref() {
                Some(evidence) => super::self_model::run_initial_self_model_from_subject_evidence(
                    http,
                    llm,
                    ctx.self_model_store,
                    subject_id,
                    payload.now_secs,
                    profile,
                    evidence,
                ),
                None => Ok(SelfModelRefreshOutcome::Skipped),
            }
        } else {
            run_self_model_refresh_with_state(
                http,
                llm,
                SelfModelRefreshContext {
                    session_store: ctx.session_store,
                    session_summary_store: ctx.session_summary_store,
                    execution_state_store: ctx.execution_state_store,
                    long_term_memory_store: ctx.long_term_memory_store,
                    self_model_store: ctx.self_model_store,
                },
                SelfModelRefreshInput {
                    mounted_subject_id: ctx.mounted_subject_id,
                    chat_id,
                    ingress: IngressKind::System,
                    channel: SELF_RUNTIME_CHANNEL,
                    user_content: &payload.user_content,
                    reply_content: &payload.reply_content,
                    pressure: PressureLevel::Normal,
                    tool_calls: payload.tool_calls,
                    now_secs: payload.now_secs,
                },
                profile,
                refreshed_self_model.clone(),
                state.summary_text.as_deref(),
                state.execution_state.as_ref(),
                refreshed_private_docs.as_ref(),
                &refreshed_private_garden_docs,
                state.subject_persona_evidence.as_ref(),
                decision_ref.and_then(|d| {
                    (!d.self_model_intent.trim().is_empty()).then_some(d.self_model_intent.as_str())
                }),
                decision_ref
                    .map(|d| d.self_model_sources.as_slice())
                    .unwrap_or(&[]),
                Some(true),
                Some(state.recent.as_slice()),
            )
        }
    } else {
        Ok(SelfModelRefreshOutcome::Skipped)
    };
    refreshed_self_model = ctx
        .self_model_store
        .get(subject_id)
        .ok()
        .flatten()
        .or(refreshed_self_model);
    crate::platform::task_wdt::feed_current_task();
    re_finalize_staged_self_runtime_decision(
        &mut decision,
        &personality_governance_gate,
        state,
        prelude,
        refreshed_private_docs.as_ref(),
        &refreshed_private_garden_docs,
        refreshed_inner_life.as_ref(),
        refreshed_self_model.as_ref(),
        refreshed_self_authored_core.as_ref(),
        refreshed_self_continuity.as_ref(),
        refreshed_outer_voice.as_ref(),
        refreshed_mental_privacy.as_ref(),
    );
    apply_self_runtime_post_finalize_gates(
        &mut decision,
        authority_plan,
        ctx.memory_system_kind,
        payload,
        state.subject_persona_evidence.as_ref(),
        refreshed_inner_conflict.as_ref(),
        payload.now_secs,
    );
    crate::platform::task_wdt::feed_current_task();
    let decision_ref = decision.as_ref();
    let self_continuity_result = if decision_ref.is_some_and(|d| d.refresh_self_continuity) {
        crate::platform::task_wdt::feed_current_task();
        run_self_continuity_refresh_with_state(
            http,
            llm,
            SelfContinuityRefreshContext {
                session_store: ctx.session_store,
                session_summary_store: ctx.session_summary_store,
                execution_state_store: ctx.execution_state_store,
                self_model_store: ctx.self_model_store,
                private_doc_store: ctx.private_doc_store,
                inner_life_store: ctx.inner_life_store,
                self_continuity_store: ctx.self_continuity_store,
            },
            SelfContinuityRefreshInput {
                mounted_subject_id: ctx.mounted_subject_id,
                chat_id,
                ingress: IngressKind::System,
                channel: SELF_RUNTIME_CHANNEL,
                user_content: &payload.user_content,
                reply_content: &payload.reply_content,
                pressure: PressureLevel::Normal,
                tool_calls: payload.tool_calls,
                now_secs: payload.now_secs,
            },
            profile,
            state.self_continuity.clone(),
            state.summary_text.as_deref(),
            state.execution_state.as_ref(),
            refreshed_self_model.as_ref(),
            refreshed_private_docs.as_ref(),
            refreshed_inner_life.as_ref(),
            state.subject_persona_evidence.as_ref(),
            decision_ref.and_then(|d| {
                (!d.self_continuity_intent.trim().is_empty())
                    .then_some(d.self_continuity_intent.as_str())
            }),
            decision_ref
                .map(|d| d.self_continuity_sources.as_slice())
                .unwrap_or(&[]),
            Some(true),
            Some(state.recent.as_slice()),
        )
    } else {
        Ok(SelfContinuityRefreshOutcome::Skipped)
    };
    refreshed_self_continuity = ctx
        .self_continuity_store
        .get(subject_id)
        .ok()
        .flatten()
        .or(refreshed_self_continuity);
    crate::platform::task_wdt::feed_current_task();
    re_finalize_staged_self_runtime_decision(
        &mut decision,
        &personality_governance_gate,
        state,
        prelude,
        refreshed_private_docs.as_ref(),
        &refreshed_private_garden_docs,
        refreshed_inner_life.as_ref(),
        refreshed_self_model.as_ref(),
        refreshed_self_authored_core.as_ref(),
        refreshed_self_continuity.as_ref(),
        refreshed_outer_voice.as_ref(),
        refreshed_mental_privacy.as_ref(),
    );
    apply_self_runtime_post_finalize_gates(
        &mut decision,
        authority_plan,
        ctx.memory_system_kind,
        payload,
        state.subject_persona_evidence.as_ref(),
        refreshed_inner_conflict.as_ref(),
        payload.now_secs,
    );
    crate::platform::task_wdt::feed_current_task();
    let decision_ref = decision.as_ref();
    let boundary_persona_result = if let Some(error) = mental_privacy_bootstrap_error.take() {
        Err(error)
    } else if relationship_owner_admitted_for_privacy_bootstrap
        && decision_ref.is_some_and(|d| d.refresh_boundary_persona)
    {
        let trigger = match payload.trigger {
            SelfRuntimeTrigger::PostReply => "post_reply",
            SelfRuntimeTrigger::IdleTick => "idle_tick",
            SelfRuntimeTrigger::OperatorRequested => "operator_requested",
        };
        let derived_relationship_constitution_store =
            ReadOnlyDerivedRelationshipConstitutionStore {
                scope_id: relationship_id,
                value: refreshed_relationship_constitution.as_ref(),
            };
        crate::platform::task_wdt::feed_current_task();
        run_boundary_persona_refresh_with_state(
            http,
            llm,
            BoundaryPersonaRefreshContext {
                mental_privacy_store: ctx.mental_privacy_store,
                relationship_constitution_store: &derived_relationship_constitution_store,
                outer_voice_store: ctx.outer_voice_store,
            },
            BoundaryPersonaRefreshInput {
                mounted_subject_id: ctx.mounted_subject_id,
                relationship_id: Some(relationship_id),
                channel: &state.active_relationship_channel,
                chat_id,
                trigger,
                intent: decision_ref
                    .and_then(|d| {
                        (!d.boundary_persona_intent.trim().is_empty())
                            .then_some(d.boundary_persona_intent.as_str())
                    })
                    .unwrap_or(""),
                user_content: &payload.user_content,
                reply_content: &payload.reply_content,
                now_secs: payload.now_secs,
            },
            refreshed_mental_privacy.clone(),
            refreshed_self_model.as_ref(),
            refreshed_self_continuity.as_ref(),
            refreshed_relationship_constitution.as_ref(),
            state.recent_persona_evidence.as_ref(),
            state.recent.as_slice(),
            Some(true),
        )
        .map(|outcome| {
            if mental_privacy_bootstrapped && outcome == BoundaryPersonaRefreshOutcome::Skipped {
                BoundaryPersonaRefreshOutcome::Bootstrapped
            } else {
                outcome
            }
        })
    } else if mental_privacy_bootstrapped {
        Ok(BoundaryPersonaRefreshOutcome::Bootstrapped)
    } else {
        Ok(BoundaryPersonaRefreshOutcome::Skipped)
    };
    refreshed_mental_privacy = ctx
        .mental_privacy_store
        .get(relationship_id)
        .ok()
        .flatten()
        .or(refreshed_mental_privacy);
    if authority_plan.allows_relationship_governance() {
        refreshed_relationship_constitution =
            compile_self_runtime_relationship_constitutional_input(
                ctx.mounted_subject_id,
                state.relationship_constitutional_input.as_ref(),
                refreshed_mental_privacy.as_ref(),
                relationship_id,
                &state.active_relationship_channel,
                chat_id,
                payload.now_secs,
            )
            .ok()
            .flatten()
            .or(refreshed_relationship_constitution);
    }
    crate::platform::task_wdt::feed_current_task();
    re_finalize_staged_self_runtime_decision(
        &mut decision,
        &personality_governance_gate,
        state,
        prelude,
        refreshed_private_docs.as_ref(),
        &refreshed_private_garden_docs,
        refreshed_inner_life.as_ref(),
        refreshed_self_model.as_ref(),
        refreshed_self_authored_core.as_ref(),
        refreshed_self_continuity.as_ref(),
        refreshed_outer_voice.as_ref(),
        refreshed_mental_privacy.as_ref(),
    );
    apply_self_runtime_post_finalize_gates(
        &mut decision,
        authority_plan,
        ctx.memory_system_kind,
        payload,
        state.subject_persona_evidence.as_ref(),
        refreshed_inner_conflict.as_ref(),
        payload.now_secs,
    );
    crate::platform::task_wdt::feed_current_task();
    let decision_ref = decision.as_ref();
    let outer_voice_result = if decision_ref.is_some_and(|d| d.refresh_outer_voice) {
        crate::platform::task_wdt::feed_current_task();
        run_outer_voice_refresh_with_state(
            http,
            llm,
            OuterVoiceRefreshContext {
                outer_voice_store: ctx.outer_voice_store,
            },
            OuterVoiceRefreshInput {
                mounted_subject_id: ctx.mounted_subject_id,
                relationship_id: Some(relationship_id),
                chat_id,
                ingress: IngressKind::System,
                channel: &state.active_relationship_channel,
                user_content: &payload.user_content,
                reply_content: &payload.reply_content,
                pressure: PressureLevel::Normal,
                tool_calls: payload.tool_calls,
                now_secs: payload.now_secs,
            },
            profile,
            refreshed_outer_voice.clone(),
            state.summary_text.as_deref(),
            state.execution_state.as_ref(),
            refreshed_self_model.as_ref(),
            &state.world_snapshot,
            prelude.refreshed_world_sense.as_ref(),
            prelude.refreshed_autonomy_strategy.as_ref(),
            refreshed_inner_life.as_ref(),
            refreshed_self_continuity.as_ref(),
            refreshed_private_docs.as_ref(),
            &refreshed_private_garden_docs,
            refreshed_mental_privacy.as_ref(),
            refreshed_relationship_constitution.as_ref(),
            state.recent_persona_evidence.as_ref(),
            decision_ref.and_then(|d| {
                (!d.outer_voice_intent.trim().is_empty()).then_some(d.outer_voice_intent.as_str())
            }),
            decision_ref
                .map(|d| d.outer_voice_sources.as_slice())
                .unwrap_or(&[]),
            Some(true),
            Some(state.recent.as_slice()),
        )
    } else {
        Ok(OuterVoiceRefreshOutcome::Skipped)
    };
    refreshed_outer_voice = ctx
        .outer_voice_store
        .get(relationship_id)
        .ok()
        .flatten()
        .or(refreshed_outer_voice);
    crate::platform::task_wdt::feed_current_task();
    let decision_ref = decision.as_ref();
    let felt_significance_result = if should_refresh_felt_significance_runtime(
        payload,
        decision_ref,
        state.felt_significance.as_ref(),
        state.subject_persona_evidence.as_ref(),
    ) {
        crate::platform::task_wdt::feed_current_task();
        persist_felt_significance_refresh_outcome(
            ctx.felt_significance_store,
            subject_id,
            state.felt_significance.clone(),
            run_felt_significance_refresh_with_state(
                http,
                llm,
                build_felt_significance_refresh_input(
                    state.felt_significance.as_ref(),
                    state.subject_shell.as_ref(),
                    prelude
                        .refreshed_world_sense
                        .as_ref()
                        .or(state.world_sense.as_ref()),
                    refreshed_self_continuity.as_ref(),
                    state.subject_persona_evidence.as_ref(),
                    memory_policy(profile).self_runtime.grounding_max_len,
                ),
                payload.now_secs,
            ),
        )
    } else {
        Ok(FeltSignificanceRefreshOutcome::Skipped)
    };
    crate::platform::task_wdt::feed_current_task();
    let temperament_continuity_result = if should_refresh_temperament_continuity_runtime(
        payload,
        decision_ref,
        state.temperament_continuity.as_ref(),
        state.subject_persona_evidence.as_ref(),
    ) {
        crate::platform::task_wdt::feed_current_task();
        persist_temperament_continuity_refresh_outcome(
            ctx.temperament_continuity_store,
            subject_id,
            state.temperament_continuity.clone(),
            run_temperament_continuity_refresh_with_state(
                http,
                llm,
                build_temperament_continuity_refresh_input(
                    state.temperament_continuity.as_ref(),
                    state.subject_persona_evidence.as_ref(),
                    refreshed_mental_privacy.as_ref(),
                    refreshed_outer_voice.as_ref(),
                    refreshed_self_continuity.as_ref(),
                    memory_policy(profile).self_runtime.grounding_max_len,
                ),
                payload.now_secs,
            ),
        )
    } else {
        Ok(TemperamentContinuityRefreshOutcome::Skipped)
    };
    crate::platform::task_wdt::feed_current_task();
    sync_self_runtime_relationship_topology(
        ctx,
        state.active_relationship_scope_id.as_str(),
        state.active_relationship_channel.as_str(),
        chat_id,
        payload.now_secs,
    );
    let refreshed_relationship_portfolio =
        sync_self_runtime_relationship_portfolio(ctx, payload.now_secs);
    let refreshed_relationship_topology = ctx
        .relationship_topology_store
        .get(subject_id)
        .ok()
        .flatten()
        .or_else(|| state.relationship_topology.clone());
    crate::platform::task_wdt::feed_current_task();
    let decision_ref = decision.as_ref();
    let l2_signal = crate::memory::assess_soul_pulse_signals(
        payload,
        decision_ref.is_some_and(|d| d.boundary_flush),
        state.recent_persona_evidence.as_ref(),
        state.subject_persona_evidence.as_ref(),
        state.core_revision_ledger.as_ref(),
    );
    let self_authored_core_result = if decision_ref.is_some_and(|d| d.refresh_self_authored_core)
        && crate::memory::should_fire_soul_pulse_l2_constitutional(
            ctx.memory_system_kind,
            payload.trigger,
            l2_signal,
        ) {
        let self_state_text = render_self_state_block(
            &build_self_state(
                refreshed_self_model.as_ref(),
                refreshed_private_docs.as_ref(),
                prelude.refreshed_autonomy_strategy.as_ref(),
                refreshed_inner_life.as_ref(),
                refreshed_self_continuity.as_ref(),
                &refreshed_private_garden_docs,
                payload.now_secs,
                profile,
            ),
            memory_policy(profile).self_state.render_max_len,
        );
        crate::platform::task_wdt::feed_current_task();
        plan_self_authored_core_refresh_with_state(
            http,
            llm,
            SelfAuthoredCoreRefreshInput {
                chat_id: subject_id,
                ingress: IngressKind::System,
                channel: SELF_RUNTIME_CHANNEL,
                user_content: &payload.user_content,
                reply_content: &payload.reply_content,
                pressure: PressureLevel::Normal,
                tool_calls: payload.tool_calls,
                now_secs: payload.now_secs,
            },
            state.core_revision_ledger.clone().unwrap_or_default(),
            refreshed_self_authored_core.clone(),
            refreshed_self_model.as_ref(),
            refreshed_self_continuity.as_ref(),
            refreshed_mental_privacy.as_ref(),
            refreshed_relationship_portfolio.as_ref(),
            ctx.active_relationship_id.map_or(
                crate::memory::PersonalityRelationshipScope::SubjectOnly,
                crate::memory::PersonalityRelationshipScope::Active,
            ),
            state.subject_persona_evidence.as_ref(),
            refreshed_relationship_topology.as_ref(),
            prelude.refreshed_world_sense.as_ref(),
            prelude.refreshed_autonomy_strategy.as_ref(),
            self_state_text.as_deref(),
            decision_ref.and_then(|d| {
                (!d.self_authored_core_intent.trim().is_empty())
                    .then_some(d.self_authored_core_intent.as_str())
            }),
            decision_ref
                .map(|d| d.self_authored_core_sources.as_slice())
                .unwrap_or(&[]),
        )
    } else {
        Ok(SelfAuthoredCoreRefreshPlanV1::Skipped)
    };
    apply_self_authored_core_plan_overlay(
        &mut refreshed_self_authored_core,
        &self_authored_core_result,
    );
    crate::platform::task_wdt::feed_current_task();
    Box::new(SelfRuntimeActionResults {
        decision,
        inner_life_result,
        felt_significance_result,
        temperament_continuity_result,
        inner_conflict_result,
        private_doc_result,
        self_model_result,
        self_authored_core_result,
        self_continuity_result,
        task_learning_result,
        private_garden_result,
        boundary_persona_result,
        outer_voice_result,
    })
}

fn apply_self_authored_core_plan_overlay(
    current: &mut Option<crate::memory::SelfAuthoredCore>,
    plan: &Result<SelfAuthoredCoreRefreshPlanV1>,
) {
    if let Ok(SelfAuthoredCoreRefreshPlanV1::Adopt { next_core, .. }) = plan {
        *current = Some((**next_core).clone());
    }
}

fn persist_self_runtime_continuity_capsules(
    continuity_capsule_store: &dyn ContinuityCapsuleStore,
    task_run_store: &dyn TaskRunStore,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    state: &LoadedSelfRuntimeState,
    decision: &SelfRuntimeDecision,
) -> Result<ContinuityCapsuleWriteOutcome> {
    let active_run = active_task_run_for_chat(
        task_run_store,
        state.active_relationship_channel.as_str(),
        chat_id,
    )?;
    let drafts = build_self_runtime_continuity_drafts(
        chat_id,
        payload,
        state,
        decision,
        active_run.as_ref(),
    );
    if drafts.is_empty() {
        return Ok(ContinuityCapsuleWriteOutcome::default());
    }
    continuity_capsule_store.upsert_many(&drafts, payload.now_secs)
}

fn build_self_runtime_continuity_drafts(
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    state: &LoadedSelfRuntimeState,
    decision: &SelfRuntimeDecision,
    active_run: Option<&TaskRunRecord>,
) -> Vec<ContinuityCapsuleDraft> {
    if let Some(draft) =
        build_reboot_continuity_capsule_draft(chat_id, payload, state, decision, active_run)
    {
        return vec![draft];
    }
    build_boundary_flush_continuity_capsule_draft(chat_id, payload, state, decision, active_run)
        .into_iter()
        .collect()
}

fn build_boundary_flush_continuity_capsule_draft(
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    state: &LoadedSelfRuntimeState,
    decision: &SelfRuntimeDecision,
    active_run: Option<&TaskRunRecord>,
) -> Option<ContinuityCapsuleDraft> {
    if !decision.boundary_flush {
        return None;
    }
    let topic = self_runtime_continuity_first(&[
        state
            .execution_state
            .as_ref()
            .map(|value| value.goal.as_str()),
        active_run.map(|run| run.run.title.as_str()),
        active_run.map(|run| run.plan.goal.as_str()),
        state
            .self_continuity
            .as_ref()
            .map(|value| value.task_posture.as_str()),
        state
            .self_continuity
            .as_ref()
            .map(|value| value.wake_anchor.as_str()),
    ]);
    let summary = self_runtime_continuity_first(&[
        state
            .execution_state
            .as_ref()
            .map(|value| value.progress.as_str()),
        state.summary_text.as_deref(),
        state
            .self_continuity
            .as_ref()
            .map(|value| value.current_self_state.as_str()),
        state
            .self_continuity
            .as_ref()
            .map(|value| value.continuity_bridge.as_str()),
        Some(decision.boundary_flush_reason.as_str()),
    ]);
    let outcome = if state
        .execution_state
        .as_ref()
        .is_some_and(|value| value.status == crate::memory::ExecutionStatus::Done)
    {
        self_runtime_continuity_first(&[
            state
                .execution_state
                .as_ref()
                .map(|value| value.last_output.as_str()),
            active_run.map(|run| run.run.final_summary.as_str()),
        ])
    } else {
        String::new()
    };
    let next_step = if outcome.is_empty() {
        self_runtime_continuity_first(&[
            state
                .execution_state
                .as_ref()
                .map(|value| value.next_action.as_str()),
            active_run.and_then(self_runtime_active_step_instruction),
            state
                .self_continuity
                .as_ref()
                .map(|value| value.task_posture.as_str()),
        ])
    } else {
        String::new()
    };
    if topic.is_empty() || (summary.is_empty() && outcome.is_empty() && next_step.is_empty()) {
        return None;
    }
    let mut unresolved = Vec::new();
    self_runtime_push_compact(
        &mut unresolved,
        state
            .execution_state
            .as_ref()
            .map(|value| value.blocker.as_str())
            .unwrap_or(""),
    );
    let mut provenance_refs = vec![
        "source=self_runtime".to_string(),
        format!("trigger={:?}", payload.trigger).to_ascii_lowercase(),
        format!(
            "boundary_flush_reason={}",
            decision.boundary_flush_reason.trim()
        ),
    ];
    if state.execution_state.is_some() {
        provenance_refs.push("execution_state".to_string());
    }
    if state.summary_text.is_some() {
        provenance_refs.push("summary_snapshot".to_string());
    }
    if state.self_continuity.is_some() {
        provenance_refs.push("self_continuity".to_string());
    }
    if let Some(run) = active_run {
        provenance_refs.push(format!("active_run={}", run.run.run_id));
    }
    Some(ContinuityCapsuleDraft {
        kind: if outcome.is_empty() {
            ContinuityCapsuleKind::HandoffState
        } else {
            ContinuityCapsuleKind::TaskResolution
        },
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: chat_id.to_string(),
        source_chat_id: chat_id.to_string(),
        source_channel: state.active_relationship_channel.clone(),
        run_id: active_run
            .map(|run| run.run.run_id.clone())
            .unwrap_or_default(),
        topic,
        summary,
        outcome,
        decisions: Vec::new(),
        next_step: next_step.clone(),
        unresolved,
        artifact_refs: Vec::new(),
        provenance_refs,
        source: if decision.boundary_flush_reason.contains("channel_handoff")
            || decision.boundary_flush_reason.contains("autonomy_shift")
        {
            ContinuityCapsuleSource::HandoffFlush
        } else {
            ContinuityCapsuleSource::BoundaryFlush
        },
        status: if state
            .execution_state
            .as_ref()
            .is_some_and(|value| value.status == crate::memory::ExecutionStatus::Done)
            && next_step.is_empty()
        {
            ContinuityCapsuleStatus::Done
        } else {
            ContinuityCapsuleStatus::Active
        },
        observed_at: payload.now_secs,
    })
}

fn build_reboot_continuity_capsule_draft(
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    state: &LoadedSelfRuntimeState,
    _decision: &SelfRuntimeDecision,
    active_run: Option<&TaskRunRecord>,
) -> Option<ContinuityCapsuleDraft> {
    let continuity = state.self_continuity.as_ref()?;
    if payload.trigger != SelfRuntimeTrigger::IdleTick
        || continuity.last_user_turn_at == 0
        || continuity.last_autonomy_run_at > 0
    {
        return None;
    }
    let topic = self_runtime_continuity_first(&[
        state
            .execution_state
            .as_ref()
            .map(|value| value.goal.as_str()),
        active_run.map(|run| run.run.title.as_str()),
        active_run.map(|run| run.plan.goal.as_str()),
        Some(continuity.task_posture.as_str()),
        Some(continuity.wake_anchor.as_str()),
    ]);
    let summary = self_runtime_continuity_first(&[
        Some(continuity.continuity_bridge.as_str()),
        Some(continuity.current_self_state.as_str()),
        state
            .execution_state
            .as_ref()
            .map(|value| value.progress.as_str()),
        state.summary_text.as_deref(),
    ]);
    let next_step = self_runtime_continuity_first(&[
        state
            .execution_state
            .as_ref()
            .map(|value| value.next_action.as_str()),
        active_run.and_then(self_runtime_active_step_instruction),
        Some(continuity.task_posture.as_str()),
    ]);
    if topic.is_empty() || (summary.is_empty() && next_step.is_empty()) {
        return None;
    }
    let mut provenance_refs = vec![
        "source=self_runtime".to_string(),
        "reboot_continuity".to_string(),
        "self_continuity".to_string(),
    ];
    if state.execution_state.is_some() {
        provenance_refs.push("execution_state".to_string());
    }
    if let Some(run) = active_run {
        provenance_refs.push(format!("active_run={}", run.run.run_id));
    }
    Some(ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::HandoffState,
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: chat_id.to_string(),
        source_chat_id: chat_id.to_string(),
        source_channel: state.active_relationship_channel.clone(),
        run_id: active_run
            .map(|run| run.run.run_id.clone())
            .unwrap_or_default(),
        topic,
        summary,
        outcome: String::new(),
        decisions: Vec::new(),
        next_step,
        unresolved: Vec::new(),
        artifact_refs: Vec::new(),
        provenance_refs,
        source: ContinuityCapsuleSource::RebootContinuity,
        status: ContinuityCapsuleStatus::Active,
        observed_at: payload.now_secs,
    })
}

fn self_runtime_active_step_instruction(run: &TaskRunRecord) -> Option<&str> {
    run.plan
        .ordered_steps
        .iter()
        .find(|step| step.step_id == run.run.current_step_id)
        .or_else(|| {
            run.plan
                .ordered_steps
                .iter()
                .find(|step| !step.status.is_terminal())
        })
        .map(|step| step.instruction.as_str())
}

fn self_runtime_continuity_first(values: &[Option<&str>]) -> String {
    values
        .iter()
        .flatten()
        .find_map(|value| {
            let normalized = truncate_content_to_max(
                &value.split_whitespace().collect::<Vec<_>>().join(" "),
                180,
            )
            .trim()
            .to_string();
            (!normalized.is_empty()).then_some(normalized)
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
mod tests;

mod planning_and_distillation;
#[allow(unused_imports)]
use self::planning_and_distillation::active_inner_conflict;
#[allow(unused_imports)]
use self::planning_and_distillation::append_sandbox_probe_block;
#[allow(unused_imports)]
use self::planning_and_distillation::apply_inner_conflict_upward_distillation_gate;
#[allow(unused_imports)]
use self::planning_and_distillation::apply_self_runtime_post_finalize_gates;
#[allow(unused_imports)]
use self::planning_and_distillation::build_self_runtime_sandbox_probe_text;
#[allow(unused_imports)]
use self::planning_and_distillation::execute_self_runtime_with_context;
#[allow(unused_imports)]
use self::planning_and_distillation::felt_significance_persona_evidence_supports_refresh;
#[allow(unused_imports)]
use self::planning_and_distillation::inner_conflict_review_due;
#[allow(unused_imports)]
use self::planning_and_distillation::merge_self_continuity_touch_result;
#[allow(unused_imports)]
use self::planning_and_distillation::persist_felt_significance_refresh_outcome;
#[allow(unused_imports)]
use self::planning_and_distillation::persist_inner_conflict_refresh_outcome;
#[allow(unused_imports)]
use self::planning_and_distillation::persist_temperament_continuity_refresh_outcome;
#[allow(unused_imports)]
pub use self::planning_and_distillation::plan_self_runtime;
#[allow(unused_imports)]
use self::planning_and_distillation::plan_self_runtime_inner;
#[allow(unused_imports)]
pub use self::planning_and_distillation::plan_self_runtime_with_pulse_state;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_decision_has_subjective_refresh_signal;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_decision_requests_upward_distillation;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_has_turn_material;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_load_failure_error;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_load_guard_outcome;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_planned_effect_key;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_post_reply_loaded_skip_reason;
#[allow(unused_imports)]
use self::planning_and_distillation::self_runtime_push_compact;
#[allow(unused_imports)]
use self::planning_and_distillation::should_refresh_felt_significance_runtime;
#[allow(unused_imports)]
use self::planning_and_distillation::should_refresh_inner_conflict_runtime;
#[allow(unused_imports)]
use self::planning_and_distillation::should_refresh_temperament_continuity_runtime;
#[allow(unused_imports)]
use self::planning_and_distillation::skipped_self_runtime_outcome;
#[allow(unused_imports)]
use self::planning_and_distillation::PlanningContinuityCapsuleStore;
#[allow(unused_imports)]
use self::planning_and_distillation::PlanningMemoryStore;
#[allow(unused_imports)]
use self::planning_and_distillation::PlanningPrivateGardenStore;
#[allow(unused_imports)]
use self::planning_and_distillation::PlanningSkillStorage;
#[allow(unused_imports)]
use self::planning_and_distillation::PlanningSoulJournalWorkspace;
#[allow(unused_imports)]
use self::planning_and_distillation::PlanningTaskArtifactStore;
#[allow(unused_imports)]
use self::planning_and_distillation::PlanningTaskLearningStore;
#[allow(unused_imports)]
use self::planning_and_distillation::SelfRuntimePlanningJournal;
