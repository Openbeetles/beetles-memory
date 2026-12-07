//! Prompt 侧共享记忆读装配。
//! Shared prompt memory loading for agent context construction.

use crate::agent::subject_state::{compile_subject_state, SubjectState, SubjectStateCompileInput};
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::orchestrator::PressureLevel;
use crate::platform::SkillStorage;
use crate::task::TaskStore;
use crate::task_execution::{TaskArtifactStore, TaskLearningStore, TaskRunStore};
use crate::util::truncate_content_to_max;
use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::{
    compile_subject_shell,
    prompt_context_stages::{
        load_constitutional_stage, load_governed_memory_stage, load_private_projection_stage,
        load_session_stage, seed_prompt_context, PromptContextLoadHealth,
    },
    relationship_scope_id, AutonomyStrategyStore, ContinuityCapsuleStore, ExecutionStateStore,
    FeltSignificanceStore, InnerConflictStore, InnerLifeStore, LongTermMemoryReadStore,
    LongTermMemoryStore, MemoryStore, MemorySystemKind, MentalPrivacyStore, OuterVoiceStore,
    PerceptionCapabilitySnapshot, PrivateDocStore, PrivateGardenStore, PromptRecallIntent,
    PromptRecallRouterDecision, RelationshipPortfolioStore, RelationshipTopologyStore,
    RemindAtStore, SelfAuthoredCoreStore, SelfContinuityStore, SelfModelStore, SessionMessage,
    SessionMessageReplayLineage, SessionStore, SessionSummaryStore, SubjectShell,
    SubjectShellCompileInput, SubjectSoulRelationshipRuntimeInputV1,
    SubjectSoulRelationshipRuntimeReadStore, TemperamentContinuityStore,
    TurnContinuityEvidenceStore, TurnLedgerStore, WorldSenseStore,
};

pub struct PromptMemoryContext {
    pub memory_health_issues: Vec<String>,
    pub personality_governance_gate_text: Option<String>,
    pub summary_text: Option<String>,
    pub message_summary_text: Option<String>,
    pub long_term_memory_text: Option<String>,
    pub continuity_capsule_text: Option<String>,
    pub archive_evidence_text: Option<String>,
    pub runtime_skill_text: Option<String>,
    pub recent_turn_observation_text: Option<String>,
    pub work_continuity_text: Option<String>,
    pub execution_state_text: Option<String>,
    pub task_workspace_text: Option<String>,
    pub task_recall_text: Option<String>,
    pub task_recall_bindings: Vec<crate::task_execution::TaskRecallEntryBinding>,
    pub shared_factual_recall_report: super::RecallSelectionReport,
    pub continuity_capsule_report: super::RecallSelectionReport,
    pub archive_recall_report: super::RecallSelectionReport,
    pub runtime_skill_recall_report: super::RecallSelectionReport,
    pub task_recall_report: Option<super::RecallSelectionReport>,
    pub world_snapshot_text: Option<String>,
    pub world_sense_text: Option<String>,
    pub self_state_text: Option<String>,
    pub self_authored_core: Option<super::SelfAuthoredCore>,
    pub self_authored_core_text: Option<String>,
    pub relationship_portfolio_text: Option<String>,
    pub relationship_constitution: Option<super::RelationshipConstitution>,
    pub relationship_constitution_text: Option<String>,
    pub persona_priority_text: Option<String>,
    pub self_continuity: Option<super::SelfContinuity>,
    pub felt_significance: Option<super::FeltSignificance>,
    pub temperament_continuity: Option<super::TemperamentContinuity>,
    pub inner_conflict: Option<super::InnerConflict>,
    pub autonomy_strategy: Option<super::AutonomyStrategy>,
    pub outer_voice: Option<super::OuterVoice>,
    pub self_model_text: Option<String>,
    pub autonomy_strategy_text: Option<String>,
    pub outer_voice_text: Option<String>,
    pub inner_life_text: Option<String>,
    pub self_continuity_text: Option<String>,
    pub subject_working_continuity_text: Option<String>,
    pub private_workspace_text: Option<String>,
    pub private_garden_text: Option<String>,
    pub mental_privacy_adjudication_text: Option<String>,
    pub mental_privacy_text: Option<String>,
    pub recent_messages: Vec<SessionMessage>,
    pub recent_message_lineage: Vec<SessionMessageReplayLineage>,
    pub long_term_visual_lineage: Vec<super::LongTermVisualReplayLineage>,
    recall_router: PromptRecallRouterDecision,
}

pub struct PromptRuntimeCarry {
    pub summary_text: Option<String>,
    pub long_term_memory_text: Option<String>,
    pub recent_messages: Vec<SessionMessage>,
    pub recent_message_lineage: Vec<SessionMessageReplayLineage>,
    pub long_term_visual_lineage: Vec<super::LongTermVisualReplayLineage>,
    pub prompt_recall_intent: PromptRecallIntent,
    pub runtime_skill_selected_ids: Vec<String>,
    pub task_recall_selected_ids: Vec<String>,
}

impl PromptRuntimeCarry {
    /// Call after appending any session-local messages and before final delivery.
    /// The text lane and typed source lane must name the same ordered messages.
    pub fn validate_replay_lineage(&self) -> crate::error::Result<()> {
        if self.recent_messages.len() != self.recent_message_lineage.len()
            || self
                .recent_messages
                .iter()
                .zip(&self.recent_message_lineage)
                .any(|(message, lineage)| message.message_id != lineage.message_id)
        {
            return Err(crate::error::Error::config(
                "prompt_replay_lineage",
                "recent messages and replay sources are not aligned",
            ));
        }
        for lineage in &self.recent_message_lineage {
            for source in &lineage.perception_sources {
                source.validate_contract()?;
            }
        }
        for owner in &self.long_term_visual_lineage {
            if owner.owner_id.trim().is_empty()
                || owner.owner_revision == 0
                || owner.perception_sources.is_empty()
            {
                return Err(crate::error::Error::config(
                    "prompt_replay_lineage",
                    "visual long-term owner binding is invalid",
                ));
            }
            for source in &owner.perception_sources {
                source.validate_contract()?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionSourceAuthority {
    CanonicalSubject,
    RelationshipGovernance,
    ProgramEvidence,
    ProceduralEvidence,
    WorldContext,
    RuntimeConstraint,
    PrivateInternal,
    OperatorOnly,
    BackendTrace,
    AssistantObservedUtterance,
    UserProvidedEvidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptProjectionSurfaceRole {
    PublicGrounding,
    SoulPrivateRuntime,
    SubjectCompiler,
    InternalGovernance,
    OperatorAudit,
    ProceduralEvidence,
    ReplyStrategy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptProjectionSource {
    pub source_id: String,
    pub field_name: String,
    pub authorities: Vec<ProjectionSourceAuthority>,
    pub surface_roles: Vec<PromptProjectionSurfaceRole>,
    pub loaded: bool,
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub shared_fact_surface_allowed: bool,
    pub raw_audit_plaintext_allowed: bool,
    pub subject_compiler_input_allowed: bool,
    pub personality_judgment_allowed: bool,
    pub evidence_refs: Vec<String>,
    pub dropped_reason: Option<String>,
    pub degraded_reason: Option<String>,
    pub reason: String,
}

#[derive(Debug, Default)]
pub(crate) struct PromptProjectionGroups {
    pub constitutional_stack_text: Option<String>,
    pub active_task_context_text: Option<String>,
    pub governed_memory_evidence_text: Option<String>,
    pub background_governance_text: Option<String>,
}

#[derive(Clone, Copy)]
pub struct InhabitedSubjectProjectionInput<'a> {
    pub context: &'a PromptMemoryContext,
    pub mounted_subject_id: &'a str,
    pub now_secs: u64,
    pub platform: &'a str,
    pub device_identity: &'a str,
    pub channel: &'a str,
    pub chat_id: &'a str,
    pub pressure: PressureLevel,
    pub render_budget_chars: usize,
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub user_query: &'a str,
    pub perception_capabilities: &'a [PerceptionCapabilitySnapshot],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InhabitedSubjectProjection {
    pub subject_mount: InhabitedSubjectMount,
    /// Runtime-only expression guidance; exclude from public/operator surfaces.
    pub expression_guidance: Option<super::SubjectExpressionDiscipline>,
    pub boundary_and_disclosure_protocol: BoundaryAndDisclosureProtocol,
    pub soul_private_runtime_context: Vec<ProtectedRuntimeContext>,
    pub work_integrity_covenant: WorkIntegrityCovenant,
    pub evidence_refs: Vec<String>,
    pub dropped_candidates: Vec<InhabitedSubjectDroppedCandidate>,
    pub profile_trim_reason: Option<String>,
    pub rendered_block: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InhabitedSubjectMount {
    pub identity_mount: String,
    pub relationship_position: String,
    pub situated_now: String,
    pub current_reasoning_basis: String,
    pub reply_stance: String,
    pub initiative_posture: String,
    pub boundary_mode: String,
    pub degraded_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundaryAndDisclosureProtocol {
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub protected_sources: Vec<String>,
    pub disclosure_rule: String,
    pub final_llm_privacy_judge_allowed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectedRuntimeContext {
    pub source_id: String,
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkIntegrityCovenant {
    pub task_goal: String,
    pub evidence_ceiling: String,
    pub tool_permission_boundary: String,
    pub uncertainty_rule: String,
    pub no_obstruction_rule: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InhabitedSubjectDroppedCandidate {
    pub candidate_id: String,
    pub reason: String,
}

pub fn compile_inhabited_subject_projection(
    input: InhabitedSubjectProjectionInput<'_>,
) -> InhabitedSubjectProjection {
    let relationship_scope =
        relationship_scope_id(input.mounted_subject_id, input.channel, input.chat_id);
    let shell = compile_subject_shell(SubjectShellCompileInput {
        platform: input.platform,
        device_identity: input.device_identity,
        relationship_scope: &relationship_scope,
        channel: input.channel,
        chat_id: input.chat_id,
        pressure: input.pressure,
        self_authored_core: input.context.self_authored_core.as_ref(),
        self_continuity: input.context.self_continuity.as_ref(),
        self_model: None,
        // Expression is compiled separately, never copied into the public mount.
        outer_voice: None,
        relationship_constitution: input.context.relationship_constitution.as_ref(),
        summary_text: input.context.summary_text.as_deref(),
        recent_turn_observation_text: input.context.recent_turn_observation_text.as_deref(),
        active_task_context_text: input
            .context
            .work_continuity_text
            .as_deref()
            .or(input.context.task_workspace_text.as_deref())
            .or(input.context.task_recall_text.as_deref()),
        governed_memory_evidence_text: input
            .context
            .long_term_memory_text
            .as_deref()
            .or(input.context.archive_evidence_text.as_deref()),
        long_term_memory_text: input.context.long_term_memory_text.as_deref(),
        continuity_capsule_text: input.context.continuity_capsule_text.as_deref(),
        world_snapshot_text: input.context.world_snapshot_text.as_deref(),
        world_sense_text: input.context.world_sense_text.as_deref(),
        memory_health_issues: &input.context.memory_health_issues,
    });
    let state = compile_subject_state(SubjectStateCompileInput {
        subject_shell: shell.as_ref(),
        self_authored_core: input.context.self_authored_core.as_ref(),
        relationship_constitution: input.context.relationship_constitution.as_ref(),
        persona_priority: None,
        disclosure_adjudication: None,
        personality_governance_gate: None,
        felt_significance: input.context.felt_significance.as_ref(),
        temperament_continuity: input.context.temperament_continuity.as_ref(),
        inner_conflict: input.context.inner_conflict.as_ref(),
        now_secs: input.now_secs,
        pressure: input.pressure,
    });
    let classified_sources = input.context.classified_projection_sources();
    let mounted = shell.is_some() || has_governed_subject_mount_grounding(input.context);
    let degraded_reason = (!mounted).then(|| "subject_mount_degraded".to_string());
    let subject_mount = compile_inhabited_subject_mount(
        input,
        shell.as_ref(),
        state.as_ref(),
        degraded_reason.clone(),
    );
    let boundary_and_disclosure_protocol = compile_boundary_and_disclosure_protocol(
        &classified_sources,
        input.runtime_private_context_allowed,
        input.foreground_disclosure_allowed,
    );
    let soul_private_runtime_context = compile_soul_private_runtime_context(
        input.context,
        state.as_ref(),
        &classified_sources,
        input.runtime_private_context_allowed,
    );
    let work_integrity_covenant = compile_work_integrity_covenant(input);
    let evidence_refs = compile_inhabited_subject_evidence_refs(&classified_sources, mounted);
    let mut dropped_candidates = Vec::new();
    for capability in input.perception_capabilities.iter().skip(4) {
        dropped_candidates.push(InhabitedSubjectDroppedCandidate {
            candidate_id: format!(
                "perception_capability:{}:{}",
                capability.host_id, capability.device_id
            ),
            reason: "perception_capability_budget".into(),
        });
    }
    for capability in input.perception_capabilities.iter().take(4) {
        if capability.validate_contract().is_err() {
            dropped_candidates.push(InhabitedSubjectDroppedCandidate {
                candidate_id: format!(
                    "perception_capability:{}:{}",
                    capability.host_id, capability.device_id
                ),
                reason: "invalid_perception_capability".into(),
            });
        }
    }
    if let Some(reason) = degraded_reason.as_deref() {
        dropped_candidates.push(InhabitedSubjectDroppedCandidate {
            candidate_id: "subject_mount".to_string(),
            reason: reason.to_string(),
        });
    }
    if !input.runtime_private_context_allowed {
        dropped_candidates.push(InhabitedSubjectDroppedCandidate {
            candidate_id: "soul_private_runtime_context".to_string(),
            reason: "runtime_private_context_denied".to_string(),
        });
    }
    let expression_guidance = input.context.outer_voice.as_ref().and_then(|voice| {
        super::SubjectExpressionDiscipline::compile(
            voice,
            input.context.relationship_constitution.as_ref(),
        )
    });
    let mut render_private_context = soul_private_runtime_context.clone();
    let mut rendered = render_inhabited_subject_projection(
        &subject_mount,
        &boundary_and_disclosure_protocol,
        &render_private_context,
        &work_integrity_covenant,
    );
    while rendered.trim().chars().count() > input.render_budget_chars {
        let Some(omitted) = render_private_context.pop() else {
            break;
        };
        dropped_candidates.push(InhabitedSubjectDroppedCandidate {
            candidate_id: omitted.source_id,
            reason: "private_context_render_budget".into(),
        });
        rendered = render_inhabited_subject_projection(
            &subject_mount,
            &boundary_and_disclosure_protocol,
            &render_private_context,
            &work_integrity_covenant,
        );
    }
    if let Some(expression) = &expression_guidance {
        let block = expression.render();
        if rendered.trim().chars().count() + 2 + block.trim().chars().count()
            <= input.render_budget_chars
        {
            rendered = format!("{}\n\n{}", rendered.trim(), block.trim());
        } else {
            dropped_candidates.push(InhabitedSubjectDroppedCandidate {
                candidate_id: "outer_voice".into(),
                reason: "expression_guidance_render_budget".into(),
            });
        }
    }
    let trimmed = truncate_content_to_max(rendered.trim(), input.render_budget_chars)
        .trim()
        .to_string();
    let profile_trim_reason = (rendered.trim().chars().count() > trimmed.chars().count()
        || dropped_candidates.iter().any(|item| {
            item.reason == "expression_guidance_render_budget"
                || item.reason == "private_context_render_budget"
        }))
    .then(|| "subject_projection_render_budget".to_string());

    InhabitedSubjectProjection {
        subject_mount,
        expression_guidance,
        boundary_and_disclosure_protocol,
        soul_private_runtime_context,
        work_integrity_covenant,
        evidence_refs,
        dropped_candidates,
        profile_trim_reason,
        rendered_block: trimmed,
    }
}

impl PromptMemoryContext {
    pub fn trace_summary(&self) -> (usize, bool, bool, bool) {
        (
            self.recent_messages.len(),
            self.summary_text.as_ref().is_some(),
            self.message_summary_text.as_ref().is_some(),
            self.self_model_text.as_ref().is_some(),
        )
    }

    pub fn soul_kernel_projection(&self) -> crate::runtime::SoulKernelPromptProjection {
        crate::runtime::SoulKernelPromptProjection {
            personality_governance_gate_text: self.personality_governance_gate_text.clone(),
            self_authored_core_text: self.self_authored_core_text.clone(),
            relationship_constitution_text: self.relationship_constitution_text.clone(),
            persona_priority_text: self.persona_priority_text.clone(),
            mental_privacy_adjudication_text: self.mental_privacy_adjudication_text.clone(),
        }
    }

    pub fn render_memory_health_block(&self, max_len: usize) -> Option<String> {
        render_memory_health_block(&self.memory_health_issues, max_len)
    }

    pub fn into_runtime_carry(self) -> PromptRuntimeCarry {
        PromptRuntimeCarry {
            summary_text: self.summary_text,
            long_term_memory_text: self.long_term_memory_text,
            recent_messages: self.recent_messages,
            recent_message_lineage: self.recent_message_lineage,
            long_term_visual_lineage: self.long_term_visual_lineage,
            prompt_recall_intent: self.recall_router.intent,
            runtime_skill_selected_ids: self.runtime_skill_recall_report.selected_ids,
            task_recall_selected_ids: self
                .task_recall_report
                .map(|report| report.selected_ids)
                .unwrap_or_default(),
        }
    }

    #[inline(never)]
    pub fn classified_projection_sources(&self) -> Vec<PromptProjectionSource> {
        let mut report = Vec::new();
        push_projection_source(
            &mut report,
            "summary",
            "summary_text",
            &self.summary_text,
            &[
                ProjectionSourceAuthority::UserProvidedEvidence,
                ProjectionSourceAuthority::AssistantObservedUtterance,
            ],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            false,
            true,
            false,
            false,
            Vec::new(),
            "session summary grounds the current conversation without becoming subject identity",
        );
        push_projection_source(
            &mut report,
            "message_summary",
            "message_summary_text",
            &self.message_summary_text,
            &[
                ProjectionSourceAuthority::UserProvidedEvidence,
                ProjectionSourceAuthority::AssistantObservedUtterance,
            ],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            false,
            true,
            false,
            false,
            Vec::new(),
            "message summary is compact conversation grounding, not a durable fact slot",
        );
        push_projection_source(
            &mut report,
            "personality_governance_gate",
            "personality_governance_gate_text",
            &self.personality_governance_gate_text,
            &[
                ProjectionSourceAuthority::RuntimeConstraint,
                ProjectionSourceAuthority::RelationshipGovernance,
            ],
            &[PromptProjectionSurfaceRole::InternalGovernance],
            false,
            false,
            false,
            false,
            false,
            false,
            Vec::new(),
            "personality governance constrains expression without becoming identity evidence",
        );
        push_projection_source(
            &mut report,
            "long_term_memory",
            "long_term_memory_text",
            &self.long_term_memory_text,
            &[ProjectionSourceAuthority::UserProvidedEvidence],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            true,
            true,
            false,
            false,
            Vec::new(),
            "governed shared factual memory may ground public answers",
        );
        push_projection_source(
            &mut report,
            "continuity_capsule",
            "continuity_capsule_text",
            &self.continuity_capsule_text,
            &[
                ProjectionSourceAuthority::CanonicalSubject,
                ProjectionSourceAuthority::AssistantObservedUtterance,
            ],
            &[
                PromptProjectionSurfaceRole::PublicGrounding,
                PromptProjectionSurfaceRole::SubjectCompiler,
            ],
            false,
            true,
            true,
            true,
            true,
            false,
            Vec::new(),
            "continuity capsule grounds current subject continuity",
        );
        push_projection_source(
            &mut report,
            "archive_evidence",
            "archive_evidence_text",
            &self.archive_evidence_text,
            &[ProjectionSourceAuthority::UserProvidedEvidence],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            true,
            true,
            false,
            false,
            Vec::new(),
            "governed archive evidence is public grounding; backend trace is not projected",
        );
        push_projection_source(
            &mut report,
            "runtime_skill",
            "runtime_skill_text",
            &self.runtime_skill_text,
            &[ProjectionSourceAuthority::ProceduralEvidence],
            &[PromptProjectionSurfaceRole::ProceduralEvidence],
            false,
            false,
            false,
            true,
            false,
            false,
            self.runtime_skill_recall_report.selected_ids.clone(),
            "runtime skill is procedural evidence only, not personality evidence",
        );
        push_projection_source(
            &mut report,
            "work_continuity",
            "work_continuity_text",
            &self.work_continuity_text,
            &[ProjectionSourceAuthority::RuntimeConstraint],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            true,
            true,
            false,
            false,
            Vec::new(),
            "active work continuity grounds the current task",
        );
        push_projection_source(
            &mut report,
            "execution_state",
            "execution_state_text",
            &self.execution_state_text,
            &[ProjectionSourceAuthority::RuntimeConstraint],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            true,
            true,
            false,
            false,
            Vec::new(),
            "execution state is operational fact, not private soul material",
        );
        push_projection_source(
            &mut report,
            "task_workspace",
            "task_workspace_text",
            &self.task_workspace_text,
            &[ProjectionSourceAuthority::ProgramEvidence],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            true,
            true,
            false,
            false,
            Vec::new(),
            "task workspace grounds current work context",
        );
        push_projection_source(
            &mut report,
            "task_recall",
            "task_recall_text",
            &self.task_recall_text,
            &[ProjectionSourceAuthority::ProgramEvidence],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            true,
            true,
            false,
            false,
            self.task_recall_report
                .as_ref()
                .map(|report| report.selected_ids.clone())
                .unwrap_or_default(),
            "task recall is task evidence only",
        );
        push_projection_source(
            &mut report,
            "world_snapshot",
            "world_snapshot_text",
            &self.world_snapshot_text,
            &[
                ProjectionSourceAuthority::WorldContext,
                ProjectionSourceAuthority::CanonicalSubject,
            ],
            &[
                PromptProjectionSurfaceRole::PublicGrounding,
                PromptProjectionSurfaceRole::SubjectCompiler,
            ],
            false,
            true,
            true,
            true,
            true,
            false,
            Vec::new(),
            "world snapshot is external grounding for subject situation",
        );
        push_projection_source(
            &mut report,
            "world_sense",
            "world_sense_text",
            &self.world_sense_text,
            &[ProjectionSourceAuthority::WorldContext],
            &[PromptProjectionSurfaceRole::SubjectCompiler],
            false,
            false,
            false,
            false,
            true,
            false,
            Vec::new(),
            "world sense informs subject interpretation without becoming public fact",
        );
        push_projection_source(
            &mut report,
            "self_state",
            "self_state_text",
            &self.self_state_text,
            &[
                ProjectionSourceAuthority::PrivateInternal,
                ProjectionSourceAuthority::CanonicalSubject,
            ],
            &[
                PromptProjectionSurfaceRole::SoulPrivateRuntime,
                PromptProjectionSurfaceRole::SubjectCompiler,
            ],
            true,
            false,
            false,
            false,
            true,
            true,
            Vec::new(),
            "self state is subject compiler input and private runtime context",
        );
        push_projection_source(
            &mut report,
            "self_authored_core",
            "self_authored_core_text",
            &self.self_authored_core_text,
            &[
                ProjectionSourceAuthority::CanonicalSubject,
                ProjectionSourceAuthority::PrivateInternal,
            ],
            &[
                PromptProjectionSurfaceRole::SubjectCompiler,
                PromptProjectionSurfaceRole::InternalGovernance,
            ],
            false,
            false,
            false,
            false,
            true,
            true,
            Vec::new(),
            "self-authored core governs subject continuity",
        );
        push_projection_source(
            &mut report,
            "relationship_portfolio",
            "relationship_portfolio_text",
            &self.relationship_portfolio_text,
            &[ProjectionSourceAuthority::RelationshipGovernance],
            &[PromptProjectionSurfaceRole::SubjectCompiler],
            false,
            false,
            false,
            false,
            true,
            false,
            Vec::new(),
            "relationship portfolio informs relationship position",
        );
        push_projection_source(
            &mut report,
            "relationship_constitution",
            "relationship_constitution_text",
            &self.relationship_constitution_text,
            &[
                ProjectionSourceAuthority::RelationshipGovernance,
                ProjectionSourceAuthority::PrivateInternal,
            ],
            &[
                PromptProjectionSurfaceRole::SubjectCompiler,
                PromptProjectionSurfaceRole::InternalGovernance,
            ],
            false,
            false,
            false,
            false,
            true,
            false,
            Vec::new(),
            "relationship constitution governs boundary and expression",
        );
        push_projection_source(
            &mut report,
            "persona_priority",
            "persona_priority_text",
            &self.persona_priority_text,
            &[
                ProjectionSourceAuthority::RelationshipGovernance,
                ProjectionSourceAuthority::RuntimeConstraint,
            ],
            &[
                PromptProjectionSurfaceRole::ReplyStrategy,
                PromptProjectionSurfaceRole::InternalGovernance,
            ],
            false,
            false,
            false,
            false,
            false,
            false,
            Vec::new(),
            "persona priority is current reply strategy, not a free-form identity source",
        );
        push_projection_source(
            &mut report,
            "self_model",
            "self_model_text",
            &self.self_model_text,
            &[
                ProjectionSourceAuthority::PrivateInternal,
                ProjectionSourceAuthority::CanonicalSubject,
            ],
            &[
                PromptProjectionSurfaceRole::SoulPrivateRuntime,
                PromptProjectionSurfaceRole::SubjectCompiler,
            ],
            true,
            false,
            false,
            false,
            true,
            true,
            Vec::new(),
            "self model is private subject self-reading input",
        );
        push_projection_source(
            &mut report,
            "autonomy_strategy",
            "autonomy_strategy_text",
            &self.autonomy_strategy_text,
            &[
                ProjectionSourceAuthority::PrivateInternal,
                ProjectionSourceAuthority::RuntimeConstraint,
            ],
            &[
                PromptProjectionSurfaceRole::ReplyStrategy,
                PromptProjectionSurfaceRole::InternalGovernance,
            ],
            false,
            false,
            false,
            false,
            false,
            false,
            Vec::new(),
            "autonomy strategy may guide initiative but is not a system fact",
        );
        push_projection_source(
            &mut report,
            "inner_life",
            "inner_life_text",
            &self.inner_life_text,
            &[
                ProjectionSourceAuthority::PrivateInternal,
                ProjectionSourceAuthority::CanonicalSubject,
            ],
            &[
                PromptProjectionSurfaceRole::SoulPrivateRuntime,
                PromptProjectionSurfaceRole::SubjectCompiler,
            ],
            true,
            false,
            false,
            false,
            true,
            true,
            Vec::new(),
            "inner life can feed self-reading and private runtime context only",
        );
        push_projection_source(
            &mut report,
            "self_continuity",
            "self_continuity_text",
            &self.self_continuity_text,
            &[
                ProjectionSourceAuthority::PrivateInternal,
                ProjectionSourceAuthority::CanonicalSubject,
            ],
            &[
                PromptProjectionSurfaceRole::SoulPrivateRuntime,
                PromptProjectionSurfaceRole::SubjectCompiler,
            ],
            true,
            false,
            false,
            false,
            true,
            true,
            Vec::new(),
            "self continuity supports subject continuity without default disclosure",
        );
        push_projection_source(
            &mut report,
            "recent_turn_observation",
            "recent_turn_observation_text",
            &self.recent_turn_observation_text,
            &[
                ProjectionSourceAuthority::AssistantObservedUtterance,
                ProjectionSourceAuthority::ProgramEvidence,
            ],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            false,
            true,
            false,
            false,
            Vec::new(),
            "recent turn observation grounds the current task without becoming durable identity",
        );
        push_projection_source(
            &mut report,
            "subject_working_continuity",
            "subject_working_continuity_text",
            &self.subject_working_continuity_text,
            &[
                ProjectionSourceAuthority::AssistantObservedUtterance,
                ProjectionSourceAuthority::PrivateInternal,
            ],
            &[PromptProjectionSurfaceRole::PublicGrounding],
            false,
            true,
            false,
            false,
            false,
            false,
            Vec::new(),
            "cross-session working continuity is relationship-gated runtime context and excluded from public/audit surfaces",
        );
        push_projection_source(
            &mut report,
            "private_workspace",
            "private_workspace_text",
            &self.private_workspace_text,
            &[ProjectionSourceAuthority::PrivateInternal],
            &[
                PromptProjectionSurfaceRole::SoulPrivateRuntime,
                PromptProjectionSurfaceRole::InternalGovernance,
            ],
            true,
            false,
            false,
            false,
            false,
            false,
            Vec::new(),
            "private workspace is protected runtime context only",
        );
        push_projection_source(
            &mut report,
            "private_garden",
            "private_garden_text",
            &self.private_garden_text,
            &[ProjectionSourceAuthority::PrivateInternal],
            &[PromptProjectionSurfaceRole::SoulPrivateRuntime],
            true,
            false,
            false,
            false,
            false,
            false,
            Vec::new(),
            "private garden is protected soul-private runtime context only",
        );
        push_projection_source(
            &mut report,
            "mental_privacy",
            "mental_privacy_text",
            &self.mental_privacy_text,
            &[
                ProjectionSourceAuthority::PrivateInternal,
                ProjectionSourceAuthority::RelationshipGovernance,
            ],
            &[
                PromptProjectionSurfaceRole::SoulPrivateRuntime,
                PromptProjectionSurfaceRole::InternalGovernance,
            ],
            true,
            false,
            false,
            false,
            false,
            false,
            Vec::new(),
            "mental privacy is a runtime disclosure protocol, not final public disclosure",
        );
        push_projection_source(
            &mut report,
            "mental_privacy_adjudication",
            "mental_privacy_adjudication_text",
            &self.mental_privacy_adjudication_text,
            &[
                ProjectionSourceAuthority::PrivateInternal,
                ProjectionSourceAuthority::RelationshipGovernance,
            ],
            &[
                PromptProjectionSurfaceRole::SoulPrivateRuntime,
                PromptProjectionSurfaceRole::InternalGovernance,
            ],
            true,
            false,
            false,
            false,
            false,
            false,
            Vec::new(),
            "mental privacy adjudication is in-runtime disclosure guidance, not a final LLM judge",
        );
        for (id, loaded, private_runtime) in [
            (
                "outer_voice",
                self.outer_voice
                    .as_ref()
                    .is_some_and(super::OuterVoice::is_meaningful),
                false,
            ),
            (
                "felt_significance",
                self.felt_significance
                    .as_ref()
                    .is_some_and(super::FeltSignificance::is_meaningful),
                true,
            ),
            (
                "temperament_continuity",
                self.temperament_continuity
                    .as_ref()
                    .is_some_and(super::TemperamentContinuity::is_meaningful),
                true,
            ),
            (
                "inner_conflict",
                self.inner_conflict
                    .as_ref()
                    .is_some_and(super::InnerConflict::is_meaningful),
                true,
            ),
        ] {
            report.push(PromptProjectionSource {
                source_id: id.into(), field_name: id.into(),
                authorities: vec![ProjectionSourceAuthority::PrivateInternal, ProjectionSourceAuthority::CanonicalSubject],
                surface_roles: vec![if private_runtime { PromptProjectionSurfaceRole::SoulPrivateRuntime } else { PromptProjectionSurfaceRole::ReplyStrategy }, PromptProjectionSurfaceRole::SubjectCompiler],
                loaded, runtime_private_context_allowed: private_runtime, foreground_disclosure_allowed: false,
                shared_fact_surface_allowed: false, raw_audit_plaintext_allowed: false,
                subject_compiler_input_allowed: true, personality_judgment_allowed: false,
                evidence_refs: Vec::new(), dropped_reason: (!loaded).then(|| "not_loaded_or_empty".into()),
                degraded_reason: None,
                reason: if private_runtime { "typed derived subject state; protected runtime only, never public personality or factual evidence" } else { "typed expression guidance only; never public identity, audit plaintext or factual evidence" }.into(),
            });
        }
        if !self.memory_health_issues.is_empty() {
            report.push(PromptProjectionSource {
                source_id: "memory_health".to_string(),
                field_name: "memory_health_issues".to_string(),
                authorities: vec![ProjectionSourceAuthority::OperatorOnly],
                surface_roles: vec![PromptProjectionSurfaceRole::OperatorAudit],
                loaded: true,
                runtime_private_context_allowed: false,
                foreground_disclosure_allowed: false,
                shared_fact_surface_allowed: false,
                raw_audit_plaintext_allowed: true,
                subject_compiler_input_allowed: false,
                personality_judgment_allowed: false,
                evidence_refs: Vec::new(),
                dropped_reason: None,
                degraded_reason: Some("memory_context_degraded".to_string()),
                reason: "memory health is operator-visible degraded-state evidence".to_string(),
            });
        }
        report
    }

    fn build_reply_projection_groups(&self) -> PromptProjectionGroups {
        let constitutional_stack_text = self.soul_kernel_projection().constitutional_stack_text();
        let continuity_capsule_in_active =
            matches!(self.recall_router.intent, PromptRecallIntent::Continuity)
                && (self.work_continuity_text.is_some()
                    || self.recent_turn_observation_text.is_some()
                    || self.task_workspace_text.is_some()
                    || self.task_recall_text.is_some());
        let active_task_parts = self.recall_router.active_task_parts(
            self.work_continuity_text.as_deref(),
            self.recent_turn_observation_text.as_deref(),
            self.task_workspace_text.as_deref(),
            self.task_recall_text.as_deref(),
            continuity_capsule_in_active
                .then_some(self.continuity_capsule_text.as_deref())
                .flatten(),
        );
        let active_task_context_text = compose_prompt_projection_body(&active_task_parts);
        let governed_memory_parts = self.recall_router.governed_memory_parts(
            self.long_term_memory_text.as_deref(),
            (!continuity_capsule_in_active)
                .then_some(self.continuity_capsule_text.as_deref())
                .flatten(),
            self.archive_evidence_text.as_deref(),
            self.runtime_skill_text.as_deref(),
        );
        let governed_memory_evidence_text = compose_prompt_projection_body(&governed_memory_parts);
        let background_governance_text = compose_prompt_projection_body(&[
            self.relationship_portfolio_text.as_deref(),
            self.world_snapshot_text.as_deref(),
            self.world_sense_text.as_deref(),
            self.self_state_text.as_deref(),
            self.autonomy_strategy_text.as_deref(),
            self.outer_voice_text.as_deref(),
            self.mental_privacy_text.as_deref(),
        ]);
        PromptProjectionGroups {
            constitutional_stack_text,
            active_task_context_text,
            governed_memory_evidence_text,
            background_governance_text,
        }
    }

    pub(crate) fn normalize_projection_groups_for_prompt(
        &mut self,
        memory_system_kind: MemorySystemKind,
        system_budget: usize,
    ) -> PromptProjectionGroups {
        let budget = super::prompt_context_normalization_budget(memory_system_kind, system_budget);
        cap_prompt_text(&mut self.summary_text, budget.summary_max_len);
        cap_prompt_text(&mut self.message_summary_text, budget.summary_max_len);
        let mut groups = self.build_reply_projection_groups();
        cap_prompt_text(
            &mut groups.constitutional_stack_text,
            budget.constitutional_stack_max_len,
        );
        cap_prompt_text(
            &mut groups.active_task_context_text,
            budget.active_task_context_max_len,
        );
        cap_prompt_text(
            &mut groups.governed_memory_evidence_text,
            budget.governed_memory_evidence_max_len,
        );
        cap_prompt_text(
            &mut groups.background_governance_text,
            budget.background_governance_max_len,
        );
        groups
    }
}

#[allow(clippy::too_many_arguments)]
fn push_projection_source(
    report: &mut Vec<PromptProjectionSource>,
    source_id: &str,
    field_name: &str,
    text: &Option<String>,
    authorities: &[ProjectionSourceAuthority],
    surface_roles: &[PromptProjectionSurfaceRole],
    runtime_private_context_allowed: bool,
    foreground_disclosure_allowed: bool,
    shared_fact_surface_allowed: bool,
    raw_audit_plaintext_allowed: bool,
    subject_compiler_input_allowed: bool,
    personality_judgment_allowed: bool,
    evidence_refs: Vec<String>,
    reason: &str,
) {
    let loaded = !text
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .is_empty();
    report.push(PromptProjectionSource {
        source_id: source_id.to_string(),
        field_name: field_name.to_string(),
        authorities: authorities.to_vec(),
        surface_roles: surface_roles.to_vec(),
        loaded,
        runtime_private_context_allowed,
        foreground_disclosure_allowed,
        shared_fact_surface_allowed,
        raw_audit_plaintext_allowed,
        subject_compiler_input_allowed,
        personality_judgment_allowed,
        evidence_refs,
        dropped_reason: (!loaded).then(|| "not_loaded_or_empty".to_string()),
        degraded_reason: None,
        reason: reason.to_string(),
    });
}

fn cap_prompt_text(value: &mut Option<String>, max_len: usize) {
    let Some(text) = value.as_mut() else {
        return;
    };
    let trimmed = text.trim();
    if trimmed.is_empty() || max_len == 0 {
        *value = None;
        return;
    }
    let capped = truncate_content_to_max(trimmed, max_len).into_owned();
    if capped.is_empty() {
        *value = None;
    } else {
        *text = capped;
    }
}

fn compile_inhabited_subject_mount(
    input: InhabitedSubjectProjectionInput<'_>,
    shell: Option<&SubjectShell>,
    state: Option<&SubjectState>,
    degraded_reason: Option<String>,
) -> InhabitedSubjectMount {
    let identity_mount = if degraded_reason.is_some() {
        String::new()
    } else {
        let mut sentences = Vec::new();
        if let Some(anchor) = state
            .map(|state| state.identity_anchor.trim())
            .filter(|anchor| !anchor.is_empty())
        {
            sentences.push(first_person_identity(anchor));
        }
        if let Some(core) = input.context.self_authored_core.as_ref() {
            let tendencies = core
                .character_tendencies
                .iter()
                .map(|tendency| tendency.trim())
                .filter(|tendency| !tendency.is_empty())
                .collect::<Vec<_>>();
            if !tendencies.is_empty() {
                sentences.push(format!(
                    "My enduring tendencies include {}.",
                    tendencies.join(", ")
                ));
            }
        }
        sentences.join(" ")
    };
    let relationship_position = shell
        .map(|shell| shell.relationship_position.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            subject_stance_sentence(
                "I understand our relationship this way",
                state.map(|state| state.relationship_posture.as_str()),
            )
        });
    let mut situated_now = first_subject_text(&[shell.map(|shell| shell.situated_now.as_str())]);
    let capability_text = input
        .perception_capabilities
        .iter()
        .take(4)
        .filter_map(|capability| capability.subject_sentence().ok())
        .collect::<Vec<_>>()
        .join(" ");
    if !capability_text.is_empty() {
        if !situated_now.is_empty() {
            situated_now.push(' ');
        }
        situated_now.push_str(&capability_text);
    }
    // Grounding sources are rendered in their own governed evidence section.
    // Duplicating a raw source block in the mount turns it into self-description.
    let current_reasoning_basis = String::new();
    let reply_stance = subject_stance_sentence(
        "I will respond in this manner",
        state.map(|state| state.response_mode.as_str()),
    );
    let initiative_posture = subject_stance_sentence(
        "I will take initiative this way",
        state.map(|state| state.initiative_posture.as_str()),
    );
    let boundary_mode = match state.map(|state| state.boundary_mode.as_str()) {
        Some("closed" | "no_share") => "I keep protected material private.".to_string(),
        Some("summary_only" | "safe_summary") => {
            "I share protected material only as a governed summary.".to_string()
        }
        Some("explained_only") => {
            "I may explain my boundary without quoting protected material.".to_string()
        }
        Some(value) => subject_stance_sentence("I keep this disclosure boundary", Some(value)),
        None => String::new(),
    };

    InhabitedSubjectMount {
        identity_mount,
        relationship_position,
        situated_now,
        current_reasoning_basis,
        reply_stance,
        initiative_posture,
        boundary_mode,
        degraded_reason,
    }
}

fn compile_boundary_and_disclosure_protocol(
    sources: &[PromptProjectionSource],
    runtime_private_context_allowed: bool,
    foreground_disclosure_allowed: bool,
) -> BoundaryAndDisclosureProtocol {
    let protected_sources = sources
        .iter()
        .filter(|source| {
            source.loaded
                && source
                    .authorities
                    .contains(&ProjectionSourceAuthority::PrivateInternal)
        })
        .map(|source| source.source_id.clone())
        .collect::<Vec<_>>();
    let disclosure_rule = if foreground_disclosure_allowed {
        "I disclose protected material only within the current governed allowance; permission to use it internally does not authorize verbatim disclosure.".to_string()
    } else if runtime_private_context_allowed {
        "I may use protected context to understand the situation, but I do not quote it; I share a safe summary only when the governed disclosure rule allows one.".to_string()
    } else {
        "I do not use or disclose protected private context in this response.".to_string()
    };
    BoundaryAndDisclosureProtocol {
        runtime_private_context_allowed,
        foreground_disclosure_allowed,
        protected_sources,
        disclosure_rule,
        final_llm_privacy_judge_allowed: false,
    }
}

fn compile_soul_private_runtime_context(
    context: &PromptMemoryContext,
    state: Option<&SubjectState>,
    sources: &[PromptProjectionSource],
    runtime_private_context_allowed: bool,
) -> Vec<ProtectedRuntimeContext> {
    if !runtime_private_context_allowed {
        return Vec::new();
    }
    sources
        .iter()
        .filter(|source| {
            source.loaded
                && source.runtime_private_context_allowed
                && source
                    .surface_roles
                    .contains(&PromptProjectionSurfaceRole::SoulPrivateRuntime)
        })
        .filter_map(|source| {
            let derived = state
                .and_then(|state| derived_private_projection(context, state, &source.source_id));
            derived
                .as_deref()
                .or_else(|| projection_source_text(context, &source.source_id))
                .map(|content| ProtectedRuntimeContext {
                    source_id: source.source_id.clone(),
                    role: "protected_runtime_only".to_string(),
                    content: content.trim().to_string(),
                })
        })
        .filter(|context| !context.content.trim().is_empty())
        .collect()
}

fn derived_private_projection(
    context: &PromptMemoryContext,
    state: &SubjectState,
    source_id: &str,
) -> Option<String> {
    let mut fields = Vec::new();
    match source_id {
        "felt_significance" if context.felt_significance.is_some() => {
            fields.push((
                "I find this significant",
                state.significance_direction.as_str(),
            ));
        }
        "temperament_continuity" => {
            let source = context.temperament_continuity.as_ref()?;
            // The state also has constitutional fallbacks. They are not temperament evidence.
            if !source.stability_summary.trim().is_empty() {
                fields.push(("I understand myself this way", state.self_reading.as_str()));
            }
            if !source.boundary_inertia.trim().is_empty() {
                fields.push(("I hold this boundary", state.resistance_mode.as_str()));
            }
        }
        "inner_conflict" if context.inner_conflict.is_some() => {
            fields.push(("I am certain to this extent", state.certainty_mode.as_str()));
            fields.push((
                "I still feel this tension",
                state.unresolved_tension.as_str(),
            ));
        }
        _ => return None,
    }
    let content = fields
        .into_iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(lead, value)| format!("{lead}: {}.", value.trim_end_matches(&['.', '。'][..])))
        .collect::<Vec<_>>()
        .join("\n");
    (!content.is_empty()).then_some(content)
}

fn compile_work_integrity_covenant(
    input: InhabitedSubjectProjectionInput<'_>,
) -> WorkIntegrityCovenant {
    let task_goal_text = first_subject_text(&[
        Some(input.user_query),
        input.context.work_continuity_text.as_deref(),
        input.context.task_workspace_text.as_deref(),
        input.context.task_recall_text.as_deref(),
    ]);
    let task_goal = if task_goal_text.is_empty() {
        "I address the current request.".to_string()
    } else {
        format!("I am working on the current request: {task_goal_text}")
    };
    WorkIntegrityCovenant {
        task_goal,
        evidence_ceiling:
            "I ground factual claims in governed memory, program evidence, observed context, and the current request; I do not invent missing facts."
                .to_string(),
        tool_permission_boundary:
            "I use tools and control devices only when the current runtime grants permission."
                .to_string(),
        uncertainty_rule:
            "I state what I know and acknowledge missing, stale, or incomplete grounding."
                .to_string(),
        no_obstruction_rule:
            "I keep my relationships and private boundaries while carrying out the user's authorized work and respecting its factual state."
                .to_string(),
    }
}

fn compile_inhabited_subject_evidence_refs(
    sources: &[PromptProjectionSource],
    mounted: bool,
) -> Vec<String> {
    let mut refs = Vec::new();
    refs.push(if mounted {
        "subject_mount:compiled".to_string()
    } else {
        "subject_mount:degraded".to_string()
    });
    for source in sources {
        if !source.loaded {
            continue;
        }
        if source.subject_compiler_input_allowed
            || source.shared_fact_surface_allowed
            || source
                .surface_roles
                .contains(&PromptProjectionSurfaceRole::PublicGrounding)
            || source
                .surface_roles
                .contains(&PromptProjectionSurfaceRole::ProceduralEvidence)
        {
            refs.push(format!("{}:{}", source.source_id, source.field_name));
        }
    }
    refs.compact_sort();
    refs.dedup();
    refs
}

fn has_governed_subject_mount_grounding(context: &PromptMemoryContext) -> bool {
    [
        context.self_authored_core_text.as_deref(),
        context.self_continuity_text.as_deref(),
        context.self_model_text.as_deref(),
        context.relationship_constitution_text.as_deref(),
        context.long_term_memory_text.as_deref(),
        context.summary_text.as_deref(),
        context.continuity_capsule_text.as_deref(),
    ]
    .iter()
    .flatten()
    .any(|text| !text.trim().is_empty())
}

fn render_inhabited_subject_projection(
    subject_mount: &InhabitedSubjectMount,
    boundary: &BoundaryAndDisclosureProtocol,
    private_context: &[ProtectedRuntimeContext],
    work: &WorkIntegrityCovenant,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "## Subject Mount");
    let _ = writeln!(out, "- Identity: {}", subject_mount.identity_mount);
    let _ = writeln!(
        out,
        "- Relationship: {}",
        render_optional_projection_value(&subject_mount.relationship_position)
    );
    let _ = writeln!(
        out,
        "- Situated now: {}",
        render_optional_projection_value(&subject_mount.situated_now)
    );
    let _ = writeln!(
        out,
        "- Current reasoning basis: {}",
        render_optional_projection_value(&subject_mount.current_reasoning_basis)
    );
    let _ = writeln!(
        out,
        "- Reply stance: {}",
        render_optional_projection_value(&subject_mount.reply_stance)
    );
    let _ = writeln!(
        out,
        "- Initiative posture: {}",
        render_optional_projection_value(&subject_mount.initiative_posture)
    );
    let _ = writeln!(
        out,
        "- Boundary mode: {}",
        render_optional_projection_value(&subject_mount.boundary_mode)
    );
    if let Some(reason) = subject_mount.degraded_reason.as_deref() {
        let _ = writeln!(out, "- Degraded reason: {reason}");
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "## Boundary And Disclosure Protocol");
    let _ = writeln!(
        out,
        "- Runtime private context: {}",
        allowed_label(boundary.runtime_private_context_allowed)
    );
    let _ = writeln!(
        out,
        "- Foreground private disclosure: {}",
        allowed_label(boundary.foreground_disclosure_allowed)
    );
    let _ = writeln!(
        out,
        "- Final LLM privacy judge: {}",
        allowed_label(boundary.final_llm_privacy_judge_allowed)
    );
    let _ = writeln!(out, "- Rule: {}", boundary.disclosure_rule);
    if !boundary.protected_sources.is_empty() {
        let _ = writeln!(
            out,
            "- Protected sources: {}",
            boundary.protected_sources.join(", ")
        );
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "## Work Integrity Covenant");
    let _ = writeln!(
        out,
        "- Task goal: {}",
        render_optional_projection_value(&work.task_goal)
    );
    let _ = writeln!(out, "- Evidence ceiling: {}", work.evidence_ceiling);
    let _ = writeln!(out, "- Tool boundary: {}", work.tool_permission_boundary);
    let _ = writeln!(out, "- Uncertainty rule: {}", work.uncertainty_rule);
    let _ = writeln!(out, "- No obstruction: {}", work.no_obstruction_rule);
    if !private_context.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Soul Private Runtime Context");
        let _ = writeln!(
            out,
            "- Runtime private context: {}",
            allowed_label(boundary.runtime_private_context_allowed)
        );
        let _ = writeln!(
            out,
            "- Foreground disclosure remains: {}",
            allowed_label(boundary.foreground_disclosure_allowed)
        );
        for item in private_context {
            let _ = writeln!(
                out,
                "- {} [{}]: {}",
                item.source_id, item.role, item.content
            );
        }
    }

    out
}

fn first_subject_text(values: &[Option<&str>]) -> String {
    values
        .iter()
        .flatten()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .map(|value| compact_projection_field(value, 160))
        .unwrap_or_default()
}

fn first_person_identity(anchor: &str) -> String {
    let anchor = anchor.trim();
    let sentence = if anchor.starts_with('我')
        || anchor.starts_with("I ")
        || anchor.starts_with("I'm ")
        || anchor.starts_with("My ")
    {
        anchor.to_string()
    } else {
        format!("I am {anchor}")
    };
    if sentence.ends_with('.')
        || sentence.ends_with('。')
        || sentence.ends_with('!')
        || sentence.ends_with('！')
    {
        sentence
    } else {
        format!("{sentence}.")
    }
}

fn subject_stance_sentence(lead: &str, value: Option<&str>) -> String {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return String::new();
    };
    format!("{lead}: {}.", value.trim_end_matches(&['.', '。'][..]))
}

fn compact_projection_field(value: &str, max_len: usize) -> String {
    truncate_content_to_max(value.trim(), max_len)
        .trim()
        .to_string()
}

fn render_optional_projection_value(value: &str) -> String {
    if value.trim().is_empty() {
        "unavailable".to_string()
    } else {
        value.trim().to_string()
    }
}

fn allowed_label(allowed: bool) -> &'static str {
    if allowed {
        "allowed"
    } else {
        "denied"
    }
}

fn projection_source_text<'a>(
    context: &'a PromptMemoryContext,
    source_id: &str,
) -> Option<&'a str> {
    match source_id {
        "summary" => context.summary_text.as_deref(),
        "message_summary" => context.message_summary_text.as_deref(),
        "personality_governance_gate" => context.personality_governance_gate_text.as_deref(),
        "self_authored_core" => context.self_authored_core_text.as_deref(),
        "relationship_constitution" => context.relationship_constitution_text.as_deref(),
        "persona_priority" => context.persona_priority_text.as_deref(),
        "long_term_memory" => context.long_term_memory_text.as_deref(),
        "continuity_capsule" => context.continuity_capsule_text.as_deref(),
        "archive_evidence" => context.archive_evidence_text.as_deref(),
        "runtime_skill" => context.runtime_skill_text.as_deref(),
        "recent_turn_observation" => context.recent_turn_observation_text.as_deref(),
        "work_continuity" => context.work_continuity_text.as_deref(),
        "execution_state" => context.execution_state_text.as_deref(),
        "task_workspace" => context.task_workspace_text.as_deref(),
        "task_recall" => context.task_recall_text.as_deref(),
        "world_snapshot" => context.world_snapshot_text.as_deref(),
        "world_sense" => context.world_sense_text.as_deref(),
        "self_state" => context.self_state_text.as_deref(),
        "relationship_portfolio" => context.relationship_portfolio_text.as_deref(),
        "self_model" => context.self_model_text.as_deref(),
        "autonomy_strategy" => context.autonomy_strategy_text.as_deref(),
        "outer_voice" => context.outer_voice_text.as_deref(),
        "inner_life" => context.inner_life_text.as_deref(),
        "self_continuity" => context.self_continuity_text.as_deref(),
        "subject_working_continuity" => context.subject_working_continuity_text.as_deref(),
        "private_workspace" => context.private_workspace_text.as_deref(),
        "private_garden" => context.private_garden_text.as_deref(),
        "mental_privacy" => context.mental_privacy_text.as_deref(),
        "mental_privacy_adjudication" => context.mental_privacy_adjudication_text.as_deref(),
        _ => None,
    }
}

fn compose_prompt_projection_body(parts: &[Option<&str>]) -> Option<String> {
    let mut total_len = 0usize;
    let mut non_empty = 0usize;
    for part in parts.iter().flatten() {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        total_len = total_len.saturating_add(trimmed.len());
        non_empty += 1;
    }
    if non_empty == 0 {
        return None;
    }
    let mut out =
        String::with_capacity(total_len.saturating_add((non_empty.saturating_sub(1)) * 2));
    for part in parts.iter().flatten() {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(trimmed);
    }
    (!out.is_empty()).then_some(out)
}

fn render_memory_health_block(issues: &[String], max_len: usize) -> Option<String> {
    if max_len == 0 {
        return None;
    }
    let mut seen = BTreeSet::new();
    let deduped = issues
        .iter()
        .filter_map(|issue| {
            let trimmed = issue.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect::<Vec<_>>();
    if deduped.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(max_len.min(512));
    out.push_str(
        "Some memory or governance stores were unreadable this turn. Treat missing context below as degraded, not absent.",
    );
    for issue in deduped {
        let line = format!("\n- {issue}");
        if out.len().saturating_add(line.len()) > max_len {
            break;
        }
        out.push_str(&line);
    }
    Some(out)
}

pub struct PromptMemoryContextParams<'a> {
    pub mounted_subject_id: &'a str,
    pub chat_id: &'a str,
    pub current_channel: &'a str,
    /// Exact active relationship owner. `None` keeps the deterministic single-agent scope.
    pub relationship_id: Option<&'a str>,
    pub user_query: &'a str,
    pub memory_system_kind: MemorySystemKind,
    pub system_max_len: usize,
    pub now_secs: u64,
    pub user_local_time: Option<&'a super::UserLocalTimeContext>,
    pub resource_snapshot: Option<&'a crate::resource::RuntimeResourceSnapshot>,
    pub host_environment: Option<&'a super::HostEnvironmentSnapshot>,
    pub latest_system_event_at: Option<u64>,
    pub participation_plan: crate::memory::PromptParticipationPlan,
    pub recent_messages_limit: usize,
    pub load_long_term_memory: bool,
    pub include_private_runtime_projection: bool,
    pub include_private_garden_projection: bool,
    pub session_store: &'a dyn SessionStore,
    pub memory_store: &'a dyn MemoryStore,
    pub session_summary_store: &'a dyn SessionSummaryStore,
    pub long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub execution_state_store: &'a dyn ExecutionStateStore,
    pub active_work_store: &'a dyn crate::agent::ActiveWorkStore,
    pub task_run_store: &'a dyn TaskRunStore,
    pub task_artifact_store: &'a dyn TaskArtifactStore,
    pub task_learning_store: &'a dyn TaskLearningStore,
    pub self_model_store: &'a dyn SelfModelStore,
    pub self_authored_core_store: &'a dyn SelfAuthoredCoreStore,
    pub relationship_constitution_store: &'a dyn SubjectSoulRelationshipRuntimeReadStore,
    pub relationship_portfolio_store: &'a dyn RelationshipPortfolioStore,
    pub relationship_topology_store: &'a dyn RelationshipTopologyStore,
    pub world_sense_store: &'a dyn WorldSenseStore,
    pub autonomy_strategy_store: &'a dyn AutonomyStrategyStore,
    pub outer_voice_store: &'a dyn OuterVoiceStore,
    pub inner_life_store: &'a dyn InnerLifeStore,
    pub self_continuity_store: &'a dyn SelfContinuityStore,
    pub felt_significance_store: &'a dyn FeltSignificanceStore,
    pub temperament_continuity_store: &'a dyn TemperamentContinuityStore,
    pub inner_conflict_store: &'a dyn InnerConflictStore,
    pub private_doc_store: &'a dyn PrivateDocStore,
    pub private_garden_store: &'a dyn PrivateGardenStore,
    pub mental_privacy_store: &'a dyn MentalPrivacyStore,
    pub remind_store: &'a dyn RemindAtStore,
    pub task_store: &'a dyn TaskStore,
    pub turn_continuity_evidence_store: &'a dyn TurnContinuityEvidenceStore,
    pub turn_ledger_store: &'a dyn TurnLedgerStore,
    pub skill_storage: &'a dyn SkillStorage,
    pub continuity_capsule_store: &'a dyn ContinuityCapsuleStore,
}

pub fn load_prompt_memory_context(params: PromptMemoryContextParams<'_>) -> PromptMemoryContext {
    match params.memory_system_kind {
        MemorySystemKind::LinuxFull => load_linux_prompt_memory_context(params),
        MemorySystemKind::EspCompact => load_esp_prompt_memory_context(params),
    }
}

pub fn load_linux_prompt_memory_context(
    params: PromptMemoryContextParams<'_>,
) -> PromptMemoryContext {
    debug_assert_eq!(params.memory_system_kind, MemorySystemKind::LinuxFull);
    load_prompt_memory_context_inner(params)
}

pub fn load_esp_prompt_memory_context(
    params: PromptMemoryContextParams<'_>,
) -> PromptMemoryContext {
    debug_assert_eq!(params.memory_system_kind, MemorySystemKind::EspCompact);
    load_prompt_memory_context_inner(params)
}

fn load_prompt_memory_context_inner(params: PromptMemoryContextParams<'_>) -> PromptMemoryContext {
    let mut health = PromptContextLoadHealth::default();
    let seed = seed_prompt_context(&params, &mut health);
    let session = load_session_stage(&params, &seed, &mut health);
    let governed = load_governed_memory_stage(&params, &seed, &session);
    let constitutional = load_constitutional_stage(&params, &seed, &mut health);
    let private_projection =
        load_private_projection_stage(&params, &seed, &constitutional, &mut health);
    let message_summary_text =
        if session.work_continuity_text.is_some() || session.execution_state_text.is_some() {
            None
        } else {
            session.summary_text.clone()
        };
    let super::prompt_context_stages::PromptGovernedMemoryStage {
        long_term_memory_text,
        long_term_visual_lineage,
        continuity_capsule_text,
        archive_evidence_text,
        runtime_skill_text,
        recall_router,
        scratch,
    } = *governed;
    let super::prompt_context_stages::PromptGovernedMemoryScratch {
        shared_factual_recall_report,
        continuity_capsule_report,
        archive_recall_report,
        runtime_skill_recall_report,
        task_recall_report,
    } = *scratch;
    let (task_recall_text, task_recall_bindings) = session
        .task_recall_bundle
        .map(|bundle| (Some(bundle.rendered_text), bundle.entries))
        .unwrap_or_default();
    PromptMemoryContext {
        memory_health_issues: health.issues(),
        personality_governance_gate_text: None,
        summary_text: session.summary_text,
        message_summary_text,
        long_term_memory_text,
        continuity_capsule_text,
        archive_evidence_text,
        runtime_skill_text,
        recent_turn_observation_text: constitutional.recent_turn_observation_text,
        work_continuity_text: session.work_continuity_text,
        execution_state_text: session.execution_state_text,
        task_workspace_text: session.task_workspace_text,
        task_recall_text,
        task_recall_bindings,
        shared_factual_recall_report,
        continuity_capsule_report,
        archive_recall_report,
        runtime_skill_recall_report,
        task_recall_report,
        world_snapshot_text: private_projection.world_snapshot_text,
        world_sense_text: private_projection.world_sense_text,
        self_state_text: private_projection.self_state_text,
        self_authored_core: constitutional.self_authored_core.map(|value| *value),
        self_authored_core_text: constitutional.self_authored_core_text,
        relationship_portfolio_text: constitutional.relationship_portfolio_text,
        relationship_constitution: constitutional.relationship_constitution.map(|value| *value),
        relationship_constitution_text: constitutional.relationship_constitution_text,
        persona_priority_text: None,
        self_continuity: constitutional.self_continuity.map(|value| *value),
        felt_significance: constitutional.felt_significance.map(|value| *value),
        temperament_continuity: constitutional.temperament_continuity.map(|value| *value),
        inner_conflict: constitutional.inner_conflict.map(|value| *value),
        autonomy_strategy: constitutional.autonomy_strategy.map(|value| *value),
        outer_voice: constitutional.outer_voice.map(|value| *value),
        self_model_text: private_projection.self_model_text,
        autonomy_strategy_text: private_projection.autonomy_strategy_text,
        outer_voice_text: private_projection.outer_voice_text,
        inner_life_text: private_projection.inner_life_text,
        self_continuity_text: private_projection.self_continuity_text,
        subject_working_continuity_text: None,
        private_workspace_text: private_projection.private_workspace_text,
        private_garden_text: private_projection.private_garden_text,
        mental_privacy_adjudication_text: None,
        mental_privacy_text: private_projection.mental_privacy_text,
        recent_messages: session.recent_messages,
        recent_message_lineage: session.recent_message_lineage,
        long_term_visual_lineage,
        recall_router,
    }
}

#[cfg(test)]
mod tests;
