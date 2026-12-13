#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

mod continuity;
use continuity::PlanningContinuityCapsuleStore;

pub(super) fn self_runtime_push_compact(out: &mut Vec<String>, value: &str) {
    let normalized = truncate_content_to_max(value.trim(), 120)
        .trim()
        .to_string();
    if normalized.is_empty() || out.iter().any(|existing| existing == &normalized) {
        return;
    }
    if out.len() < 4 {
        out.push(normalized);
    }
}

pub(super) fn self_runtime_load_failure_error(
    load_health: &SelfRuntimeLoadHealth,
) -> crate::error::Error {
    crate::error::Error::config(
        "self_runtime_load_guard",
        format!(
            "critical self-runtime state load failed: {}",
            load_health.summary()
        ),
    )
}

pub(super) fn self_runtime_load_guard_outcome(
    chat_id: &str,
    state: &LoadedSelfRuntimeState,
) -> Option<Box<SelfRuntimeOutcome>> {
    if !state.load_health.has_failures() {
        return None;
    }
    let summary = state.load_health.summary();
    log::warn!(
        "[self_runtime] degraded load guard blocked mutating path chat_id={}: {}",
        chat_id,
        summary
    );
    Some(Box::new(SelfRuntimeOutcome {
        decision: None,
        world_sense_result: Err(self_runtime_load_failure_error(&state.load_health)),
        autonomy_strategy_result: Err(self_runtime_load_failure_error(&state.load_health)),
        inner_life_result: Err(self_runtime_load_failure_error(&state.load_health)),
        felt_significance_result: Err(self_runtime_load_failure_error(&state.load_health)),
        temperament_continuity_result: Err(self_runtime_load_failure_error(&state.load_health)),
        inner_conflict_result: Err(self_runtime_load_failure_error(&state.load_health)),
        private_doc_result: Err(self_runtime_load_failure_error(&state.load_health)),
        self_model_result: Err(self_runtime_load_failure_error(&state.load_health)),
        self_authored_core_result: Err(self_runtime_load_failure_error(&state.load_health)),
        self_continuity_result: Err(self_runtime_load_failure_error(&state.load_health)),
        task_learning_result: Err(self_runtime_load_failure_error(&state.load_health)),
        private_garden_result: Err(self_runtime_load_failure_error(&state.load_health)),
        boundary_persona_result: Err(self_runtime_load_failure_error(&state.load_health)),
        outer_voice_result: Err(self_runtime_load_failure_error(&state.load_health)),
    }))
}

pub(super) fn skipped_self_runtime_outcome() -> Box<SelfRuntimeOutcome> {
    Box::new(SelfRuntimeOutcome {
        decision: None,
        world_sense_result: Ok(WorldSenseRefreshOutcome::Skipped),
        autonomy_strategy_result: Ok(AutonomyStrategyRefreshOutcome::Skipped),
        inner_life_result: Ok(InnerLifeRefreshOutcome::Skipped),
        felt_significance_result: Ok(FeltSignificanceRefreshOutcome::Skipped),
        temperament_continuity_result: Ok(TemperamentContinuityRefreshOutcome::Skipped),
        inner_conflict_result: Ok(InnerConflictRefreshOutcome::Skipped),
        private_doc_result: Ok(PrivateDocWorkspaceRefreshOutcome::Skipped),
        self_model_result: Ok(SelfModelRefreshOutcome::Skipped),
        self_authored_core_result: Ok(SelfAuthoredCoreRefreshPlanV1::Skipped),
        self_continuity_result: Ok(SelfContinuityRefreshOutcome::Skipped),
        task_learning_result: Ok(TaskLearningMaintenanceOutcome::default()),
        private_garden_result: Ok(PrivateGardenGovernanceOutcome::Skipped),
        boundary_persona_result: Ok(BoundaryPersonaRefreshOutcome::Skipped),
        outer_voice_result: Ok(OuterVoiceRefreshOutcome::Skipped),
    })
}

pub(super) fn self_runtime_post_reply_loaded_skip_reason(
    state: &LoadedSelfRuntimeState,
    payload: &SelfRuntimeJobPayload,
    profile: MemoryProfile,
) -> Option<&'static str> {
    if payload.trigger != SelfRuntimeTrigger::PostReply {
        return None;
    }
    self_runtime_post_reply_no_trigger_reason(
        state.self_continuity.as_ref(),
        state.autonomy_strategy.as_ref(),
        state.self_authored_core.is_some() || matches!(profile, MemoryProfile::Embedded),
        payload.source_channel.as_str(),
        payload.tool_calls,
        payload.external_content_used,
        payload.now_secs,
        profile,
    )
}

pub(super) fn merge_self_continuity_touch_result(
    refresh_result: Result<SelfContinuityRefreshOutcome>,
    touch_result: Result<()>,
) -> Result<SelfContinuityRefreshOutcome> {
    match (refresh_result, touch_result) {
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Ok(outcome), Ok(())) => Ok(outcome),
    }
}

pub(super) fn should_refresh_felt_significance_runtime(
    payload: &SelfRuntimeJobPayload,
    decision: Option<&SelfRuntimeDecision>,
    existing: Option<&FeltSignificance>,
    recent_persona: Option<&crate::memory::RecentPersonaEvidence>,
) -> bool {
    match payload.trigger {
        SelfRuntimeTrigger::OperatorRequested => true,
        SelfRuntimeTrigger::PostReply => {
            self_runtime_has_turn_material(payload)
                && decision.is_some_and(self_runtime_decision_has_subjective_refresh_signal)
                && (existing.is_some_and(FeltSignificance::is_meaningful)
                    || recent_persona
                        .is_some_and(felt_significance_persona_evidence_supports_refresh))
        }
        SelfRuntimeTrigger::IdleTick => {
            existing.is_some_and(FeltSignificance::is_meaningful)
                || recent_persona.is_some_and(felt_significance_persona_evidence_supports_refresh)
        }
    }
}

pub(super) fn should_refresh_temperament_continuity_runtime(
    payload: &SelfRuntimeJobPayload,
    decision: Option<&SelfRuntimeDecision>,
    existing: Option<&TemperamentContinuity>,
    recent_persona: Option<&crate::memory::RecentPersonaEvidence>,
) -> bool {
    match payload.trigger {
        SelfRuntimeTrigger::OperatorRequested => true,
        SelfRuntimeTrigger::PostReply => {
            self_runtime_has_turn_material(payload)
                && decision.is_some_and(self_runtime_decision_has_subjective_refresh_signal)
                && recent_persona
                    .is_some_and(|evidence| evidence.has_execution_continuity_signals())
        }
        SelfRuntimeTrigger::IdleTick => {
            existing.is_some_and(TemperamentContinuity::is_meaningful)
                || recent_persona
                    .is_some_and(|evidence| evidence.has_execution_continuity_signals())
        }
    }
}

pub(super) fn should_refresh_inner_conflict_runtime(
    payload: &SelfRuntimeJobPayload,
    decision: Option<&SelfRuntimeDecision>,
    existing: Option<&InnerConflict>,
    recent_persona: Option<&crate::memory::RecentPersonaEvidence>,
) -> bool {
    match payload.trigger {
        SelfRuntimeTrigger::OperatorRequested => true,
        SelfRuntimeTrigger::PostReply => {
            self_runtime_has_turn_material(payload)
                && (existing
                    .is_some_and(|conflict| inner_conflict_review_due(conflict, payload.now_secs))
                    || decision.is_some_and(self_runtime_decision_requests_upward_distillation)
                    || decision.is_some_and(|decision| decision.boundary_flush)
                    || recent_persona.is_some_and(|evidence| {
                        evidence.counterevidence_turns > 0 || !evidence.volatility_flags.is_empty()
                    }))
        }
        SelfRuntimeTrigger::IdleTick => {
            existing.is_some_and(|conflict| inner_conflict_review_due(conflict, payload.now_secs))
                || recent_persona.is_some_and(|evidence| {
                    evidence.counterevidence_turns > 0 || !evidence.volatility_flags.is_empty()
                })
        }
    }
}

pub(super) fn self_runtime_decision_has_subjective_refresh_signal(
    decision: &SelfRuntimeDecision,
) -> bool {
    decision.refresh_inner_life
        || decision.refresh_private_docs
        || decision.refresh_private_garden
        || decision.refresh_self_model
        || decision.refresh_self_continuity
        || decision.refresh_boundary_persona
        || decision.refresh_outer_voice
        || decision.boundary_flush
}

pub(super) fn self_runtime_decision_requests_upward_distillation(
    decision: &SelfRuntimeDecision,
) -> bool {
    decision.refresh_self_model
        || decision.refresh_self_continuity
        || decision.refresh_self_authored_core
}

pub(super) fn felt_significance_persona_evidence_supports_refresh(
    evidence: &crate::memory::RecentPersonaEvidence,
) -> bool {
    evidence.counterevidence_turns > 0
        || evidence.has_promotable_growth_signals()
        || !evidence.repeated_relationship_posture.trim().is_empty()
        || !evidence.repeated_disclosure_action.trim().is_empty()
        || !evidence.volatility_flags.is_empty()
}

pub(super) fn self_runtime_has_turn_material(payload: &SelfRuntimeJobPayload) -> bool {
    !payload.user_content.trim().is_empty() && !payload.reply_content.trim().is_empty()
}

pub(super) fn inner_conflict_review_due(conflict: &InnerConflict, now_secs: u64) -> bool {
    conflict.review_due_at(now_secs)
}

pub(super) fn build_self_runtime_sandbox_probe_text(
    ledgers: &[crate::memory::TurnLedger],
    max_len: usize,
) -> Option<String> {
    if max_len < 128 {
        return None;
    }
    let mut out = String::with_capacity(max_len.min(1024));
    out.push_str("## Self-Runtime Sandbox Candidate Evidence\n");
    out.push_str("Existing counterfactual/adversarial traces only; candidate evidence, not a write authority.\n");
    for ledger in ledgers {
        if let Some(block) = ledger
            .counterfactual
            .as_ref()
            .and_then(|counterfactual| render_turn_counterfactual_ledger_block(counterfactual, 360))
        {
            append_sandbox_probe_block(&mut out, &block, max_len);
        }
        if let Some(block) = ledger
            .adversarial_arena
            .as_ref()
            .and_then(|arena| render_turn_adversarial_arena_ledger_block(arena, 360))
        {
            append_sandbox_probe_block(&mut out, &block, max_len);
        }
        if out.chars().count() >= max_len {
            break;
        }
    }
    let rendered = truncate_content_to_max(out.trim_end(), max_len)
        .trim()
        .to_string();
    (rendered.lines().count() > 2).then_some(rendered)
}

pub(super) fn append_sandbox_probe_block(out: &mut String, block: &str, max_len: usize) {
    let remaining = max_len.saturating_sub(out.chars().count());
    if remaining < 64 {
        return;
    }
    let block = super::super::scrub_memory_prompt_block(block);
    if block.trim().is_empty() {
        return;
    }
    let block = truncate_content_to_max(block.trim(), remaining.saturating_sub(1));
    let _ = writeln!(out, "{}", block.trim());
}

pub(super) fn active_inner_conflict(conflict: Option<&InnerConflict>, now_secs: u64) -> bool {
    conflict.is_some_and(|conflict| conflict.is_active_at(now_secs))
}

pub(super) fn apply_inner_conflict_upward_distillation_gate(
    decision: &mut SelfRuntimeDecision,
    conflict: Option<&InnerConflict>,
    now_secs: u64,
) -> bool {
    if !active_inner_conflict(conflict, now_secs) {
        return false;
    }
    decision.refresh_self_model = false;
    decision.self_model_intent.clear();
    decision.self_model_sources.clear();
    decision.refresh_self_continuity = false;
    decision.self_continuity_intent.clear();
    decision.self_continuity_sources.clear();
    decision.refresh_self_authored_core = false;
    decision.self_authored_core_intent.clear();
    decision.self_authored_core_sources.clear();
    true
}

pub(super) fn apply_self_runtime_post_finalize_gates(
    decision: &mut Option<SelfRuntimeDecision>,
    authority_plan: SelfRuntimeAuthorityPlan,
    memory_system_kind: MemorySystemKind,
    payload: &SelfRuntimeJobPayload,
    recent_persona: Option<&crate::memory::RecentPersonaEvidence>,
    conflict: Option<&InnerConflict>,
    now_secs: u64,
) {
    let Some(decision) = decision.as_mut() else {
        return;
    };
    apply_self_runtime_authority_plan(decision, authority_plan);
    apply_embedded_self_model_refresh_gate(decision, memory_system_kind, payload, recent_persona);
    apply_inner_conflict_upward_distillation_gate(decision, conflict, now_secs);
}

pub(super) fn persist_felt_significance_refresh_outcome(
    store: &dyn FeltSignificanceStore,
    scope_id: &str,
    existing: Option<FeltSignificance>,
    refresh_result: Result<FeltSignificanceRefreshCandidate>,
) -> Result<FeltSignificanceRefreshOutcome> {
    match refresh_result? {
        FeltSignificanceRefreshCandidate::Skipped => Ok(FeltSignificanceRefreshOutcome::Skipped),
        FeltSignificanceRefreshCandidate::Cleared => {
            let latest = store.get(scope_id)?;
            if whole_record_lease_advanced(
                existing.as_ref(),
                latest.as_ref(),
                existing.as_ref().map(|value| value.updated_at).unwrap_or(0),
                latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
            ) {
                return Ok(FeltSignificanceRefreshOutcome::Skipped);
            }
            if latest.is_some() {
                store.clear(scope_id)?;
                Ok(FeltSignificanceRefreshOutcome::Cleared)
            } else {
                Ok(FeltSignificanceRefreshOutcome::Skipped)
            }
        }
        FeltSignificanceRefreshCandidate::Updated(next) => {
            let latest = store.get(scope_id)?;
            if latest.as_ref() == Some(&next)
                || whole_record_lease_advanced(
                    existing.as_ref(),
                    latest.as_ref(),
                    existing.as_ref().map(|value| value.updated_at).unwrap_or(0),
                    latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
                )
            {
                return Ok(FeltSignificanceRefreshOutcome::Skipped);
            }
            store.set(scope_id, &next)?;
            Ok(FeltSignificanceRefreshOutcome::Updated)
        }
    }
}

pub(super) fn persist_temperament_continuity_refresh_outcome(
    store: &dyn TemperamentContinuityStore,
    scope_id: &str,
    existing: Option<TemperamentContinuity>,
    refresh_result: Result<TemperamentContinuityRefreshCandidate>,
) -> Result<TemperamentContinuityRefreshOutcome> {
    match refresh_result? {
        TemperamentContinuityRefreshCandidate::Skipped => {
            Ok(TemperamentContinuityRefreshOutcome::Skipped)
        }
        TemperamentContinuityRefreshCandidate::Cleared => {
            let latest = store.get(scope_id)?;
            if whole_record_lease_advanced(
                existing.as_ref(),
                latest.as_ref(),
                existing.as_ref().map(|value| value.updated_at).unwrap_or(0),
                latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
            ) {
                return Ok(TemperamentContinuityRefreshOutcome::Skipped);
            }
            if latest.is_some() {
                store.clear(scope_id)?;
                Ok(TemperamentContinuityRefreshOutcome::Cleared)
            } else {
                Ok(TemperamentContinuityRefreshOutcome::Skipped)
            }
        }
        TemperamentContinuityRefreshCandidate::Updated(next) => {
            let latest = store.get(scope_id)?;
            if latest.as_ref() == Some(&next)
                || whole_record_lease_advanced(
                    existing.as_ref(),
                    latest.as_ref(),
                    existing.as_ref().map(|value| value.updated_at).unwrap_or(0),
                    latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
                )
            {
                return Ok(TemperamentContinuityRefreshOutcome::Skipped);
            }
            store.set(scope_id, &next)?;
            Ok(TemperamentContinuityRefreshOutcome::Updated)
        }
    }
}

pub(super) fn persist_inner_conflict_refresh_outcome(
    store: &dyn InnerConflictStore,
    scope_id: &str,
    existing: Option<InnerConflict>,
    refresh_result: Result<InnerConflictRefreshCandidate>,
) -> Result<InnerConflictRefreshOutcome> {
    match refresh_result? {
        InnerConflictRefreshCandidate::Skipped => Ok(InnerConflictRefreshOutcome::Skipped),
        InnerConflictRefreshCandidate::Cleared => {
            let latest = store.get(scope_id)?;
            if whole_record_lease_advanced(
                existing.as_ref(),
                latest.as_ref(),
                existing.as_ref().map(|value| value.updated_at).unwrap_or(0),
                latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
            ) {
                return Ok(InnerConflictRefreshOutcome::Skipped);
            }
            if latest.is_some() {
                store.clear(scope_id)?;
                Ok(InnerConflictRefreshOutcome::Cleared)
            } else {
                Ok(InnerConflictRefreshOutcome::Skipped)
            }
        }
        InnerConflictRefreshCandidate::Updated(next) => {
            let latest = store.get(scope_id)?;
            if latest.as_ref() == Some(&next)
                || whole_record_lease_advanced(
                    existing.as_ref(),
                    latest.as_ref(),
                    existing.as_ref().map(|value| value.updated_at).unwrap_or(0),
                    latest.as_ref().map(|value| value.updated_at).unwrap_or(0),
                )
            {
                return Ok(InnerConflictRefreshOutcome::Skipped);
            }
            store.set(scope_id, &next)?;
            Ok(InnerConflictRefreshOutcome::Updated)
        }
    }
}

pub(super) struct SelfRuntimePlanningJournal {
    effects: std::sync::Mutex<Vec<SelfRuntimePlannedEffectV1>>,
}

impl SelfRuntimePlanningJournal {
    pub(super) fn new(initial: Vec<SelfRuntimePlannedEffectV1>) -> Self {
        let journal = Self {
            effects: std::sync::Mutex::new(Vec::new()),
        };
        for effect in initial {
            journal.record(effect);
        }
        journal
    }

    pub(super) fn effects(&self) -> std::sync::MutexGuard<'_, Vec<SelfRuntimePlannedEffectV1>> {
        self.effects
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn into_effects(self) -> Vec<SelfRuntimePlannedEffectV1> {
        self.effects
            .into_inner()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn record(&self, effect: SelfRuntimePlannedEffectV1) {
        let key = self_runtime_planned_effect_key(&effect);
        let mut effects = self.effects();
        if let Some(key) = key {
            effects.retain(|existing| {
                self_runtime_planned_effect_key(existing).as_ref() != Some(&key)
            });
        }
        effects.push(effect);
    }
}

fn self_runtime_planned_effect_key(effect: &SelfRuntimePlannedEffectV1) -> Option<String> {
    Some(match effect {
        SelfRuntimePlannedEffectV1::SetWorldSense { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearWorldSense { scope_id } => {
            format!("world_sense:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetAutonomyStrategy { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearAutonomyStrategy { scope_id } => {
            format!("autonomy_strategy:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetInnerLife { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearInnerLife { scope_id } => {
            format!("inner_life:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetSelfModel { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearSelfModel { scope_id } => {
            format!("self_model:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetSelfContinuity { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearSelfContinuity { scope_id } => {
            format!("self_continuity:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetFeltSignificance { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearFeltSignificance { scope_id } => {
            format!("felt_significance:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetTemperamentContinuity { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearTemperamentContinuity { scope_id } => {
            format!("temperament_continuity:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetInnerConflict { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearInnerConflict { scope_id } => {
            format!("inner_conflict:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetPrivateDoc { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearPrivateDoc { scope_id } => {
            format!("private_doc:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetMentalPrivacy { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearMentalPrivacy { scope_id } => {
            format!("mental_privacy:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetOuterVoice { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearOuterVoice { scope_id } => {
            format!("outer_voice:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetRelationshipTopology { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearRelationshipTopology { scope_id } => {
            format!("relationship_topology:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::SetRelationshipPortfolio { scope_id, .. }
        | SelfRuntimePlannedEffectV1::ClearRelationshipPortfolio { scope_id } => {
            format!("relationship_portfolio:{scope_id}")
        }
        SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
            subject_id,
            document,
        } => format!("private_garden:{subject_id}:{}", document.path),
        SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc {
            subject_id,
            doc_path,
        } => format!("private_garden:{subject_id}:{doc_path}"),
        // 连续性变更的基线包含前序变更，必须按原顺序保留。
        SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { .. } => return None,
        SelfRuntimePlannedEffectV1::UpsertTaskLearning { record } => {
            format!("task_learning:{}", record.learning_id)
        }
        SelfRuntimePlannedEffectV1::PutTaskArtifact { record } => {
            format!(
                "task_artifact:{}:{}",
                record.artifact.run_id, record.artifact.artifact_id
            )
        }
        SelfRuntimePlannedEffectV1::DeleteTaskArtifact {
            run_id,
            artifact_id,
        } => format!("task_artifact:{run_id}:{artifact_id}"),
        SelfRuntimePlannedEffectV1::WriteRuntimeSkill { name, .. }
        | SelfRuntimePlannedEffectV1::RemoveRuntimeSkill { name } => {
            format!("runtime_skill:{name}")
        }
        SelfRuntimePlannedEffectV1::SetLegacyMemory { .. } => "legacy_memory".to_string(),
        SelfRuntimePlannedEffectV1::WriteDailyNote { name, .. } => {
            format!("daily_note:{name}")
        }
    })
}

pub(super) struct PlanningSoulJournalWorkspace<'a> {
    pub(super) ctx: &'a SelfRuntimeContext<'a>,
    pub(super) journal: &'a SelfRuntimePlanningJournal,
}

macro_rules! impl_planning_soul_journal_store {
    ($trait_name:ident, $field:ident, $value:ty, $set_variant:ident, $clear_variant:ident) => {
        impl $trait_name for PlanningSoulJournalWorkspace<'_> {
            fn get(&self, scope_id: &str) -> Result<Option<$value>> {
                for effect in self.journal.effects().iter().rev() {
                    match effect {
                        SelfRuntimePlannedEffectV1::$set_variant {
                            scope_id: candidate,
                            value,
                        } if candidate == scope_id => return Ok(Some(value.clone())),
                        SelfRuntimePlannedEffectV1::$clear_variant {
                            scope_id: candidate,
                        } if candidate == scope_id => return Ok(None),
                        _ => {}
                    }
                }
                self.ctx.$field.get(scope_id)
            }

            fn set(&self, scope_id: &str, value: &$value) -> Result<()> {
                self.journal
                    .record(SelfRuntimePlannedEffectV1::$set_variant {
                        scope_id: scope_id.to_string(),
                        value: value.clone(),
                    });
                Ok(())
            }

            fn clear(&self, scope_id: &str) -> Result<()> {
                self.journal
                    .record(SelfRuntimePlannedEffectV1::$clear_variant {
                        scope_id: scope_id.to_string(),
                    });
                Ok(())
            }
        }
    };
}

impl_planning_soul_journal_store!(
    WorldSenseStore,
    world_sense_store,
    crate::memory::WorldSense,
    SetWorldSense,
    ClearWorldSense
);

impl_planning_soul_journal_store!(
    AutonomyStrategyStore,
    autonomy_strategy_store,
    crate::memory::AutonomyStrategy,
    SetAutonomyStrategy,
    ClearAutonomyStrategy
);

impl_planning_soul_journal_store!(
    InnerLifeStore,
    inner_life_store,
    crate::memory::InnerLife,
    SetInnerLife,
    ClearInnerLife
);

impl_planning_soul_journal_store!(
    SelfModelStore,
    self_model_store,
    crate::memory::SelfModel,
    SetSelfModel,
    ClearSelfModel
);

impl_planning_soul_journal_store!(
    SelfContinuityStore,
    self_continuity_store,
    crate::memory::SelfContinuity,
    SetSelfContinuity,
    ClearSelfContinuity
);

impl_planning_soul_journal_store!(
    FeltSignificanceStore,
    felt_significance_store,
    crate::memory::FeltSignificance,
    SetFeltSignificance,
    ClearFeltSignificance
);

impl_planning_soul_journal_store!(
    TemperamentContinuityStore,
    temperament_continuity_store,
    crate::memory::TemperamentContinuity,
    SetTemperamentContinuity,
    ClearTemperamentContinuity
);

impl_planning_soul_journal_store!(
    InnerConflictStore,
    inner_conflict_store,
    crate::memory::InnerConflict,
    SetInnerConflict,
    ClearInnerConflict
);

impl_planning_soul_journal_store!(
    PrivateDocStore,
    private_doc_store,
    crate::memory::PrivateDocWorkspace,
    SetPrivateDoc,
    ClearPrivateDoc
);

impl_planning_soul_journal_store!(
    MentalPrivacyStore,
    mental_privacy_store,
    crate::memory::MentalPrivacyState,
    SetMentalPrivacy,
    ClearMentalPrivacy
);

impl_planning_soul_journal_store!(
    OuterVoiceStore,
    outer_voice_store,
    crate::memory::OuterVoice,
    SetOuterVoice,
    ClearOuterVoice
);

impl_planning_soul_journal_store!(
    RelationshipTopologyStore,
    relationship_topology_store,
    crate::memory::RelationshipTopology,
    SetRelationshipTopology,
    ClearRelationshipTopology
);

impl_planning_soul_journal_store!(
    RelationshipPortfolioStore,
    relationship_portfolio_store,
    crate::memory::RelationshipPortfolio,
    SetRelationshipPortfolio,
    ClearRelationshipPortfolio
);

pub(super) struct PlanningPrivateGardenStore<'a> {
    pub(super) base: &'a dyn PrivateGardenStore,
    pub(super) journal: &'a SelfRuntimePlanningJournal,
}

impl PlanningPrivateGardenStore<'_> {
    pub(super) fn materialize(
        &self,
        mounted_subject_id: &str,
    ) -> Result<std::collections::BTreeMap<String, Box<crate::memory::PrivateGardenDoc>>> {
        let mut docs = std::collections::BTreeMap::new();
        for record in self.base.list(mounted_subject_id, usize::MAX)? {
            if let Some(doc) = self.base.read(mounted_subject_id, &record.path)? {
                docs.insert(record.path, Box::new(doc));
            }
        }
        for effect in self.journal.effects().iter() {
            match effect {
                SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
                    subject_id,
                    document,
                } if subject_id == mounted_subject_id => {
                    docs.insert(document.path.clone(), Box::new(document.clone()));
                }
                SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc {
                    subject_id,
                    doc_path,
                } if subject_id == mounted_subject_id => {
                    docs.remove(doc_path);
                }
                _ => {}
            }
        }
        Ok(docs)
    }
}

impl PrivateGardenStore for PlanningPrivateGardenStore<'_> {
    fn list(
        &self,
        mounted_subject_id: &str,
        limit: usize,
    ) -> Result<Vec<crate::memory::PrivateGardenDocRecord>> {
        let mut records = self
            .materialize(mounted_subject_id)?
            .into_values()
            .map(|document| crate::memory::PrivateGardenDocRecord {
                path: document.path,
                updated_at: document.updated_at,
                revision: document.revision,
                bytes: document.content.len(),
                preview: super::super::build_private_garden_preview(&document.content),
            })
            .collect::<Vec<_>>();
        records.compact_sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.path.cmp(&right.path))
        });
        records.truncate(limit);
        Ok(records)
    }

    fn read(
        &self,
        mounted_subject_id: &str,
        doc_path: &str,
    ) -> Result<Option<crate::memory::PrivateGardenDoc>> {
        Ok(self
            .materialize(mounted_subject_id)?
            .remove(doc_path)
            .map(|doc| *doc))
    }

    fn write(
        &self,
        mounted_subject_id: &str,
        doc_path: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<crate::memory::PrivateGardenDocRecord> {
        let path = super::super::normalize_private_garden_doc_path(doc_path)?;
        let revision = self
            .read(mounted_subject_id, &path)?
            .map(|document| document.revision.saturating_add(1))
            .unwrap_or(1);
        let document = crate::memory::PrivateGardenDoc {
            path: path.clone(),
            content: content.to_string(),
            updated_at: now_secs,
            revision,
        };
        let record = crate::memory::PrivateGardenDocRecord {
            path,
            updated_at: now_secs,
            revision,
            bytes: content.len(),
            preview: super::super::build_private_garden_preview(content),
        };
        self.journal
            .record(SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
                subject_id: mounted_subject_id.to_string(),
                document,
            });
        Ok(record)
    }

    fn move_doc(
        &self,
        mounted_subject_id: &str,
        from_path: &str,
        to_path: &str,
        now_secs: u64,
    ) -> Result<Option<crate::memory::PrivateGardenDocRecord>> {
        let from_path = super::super::normalize_private_garden_doc_path(from_path)?;
        let to_path = super::super::normalize_private_garden_doc_path(to_path)?;
        let Some(document) = self.read(mounted_subject_id, &from_path)? else {
            return Ok(None);
        };
        self.journal
            .record(SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc {
                subject_id: mounted_subject_id.to_string(),
                doc_path: from_path,
            });
        let moved = crate::memory::PrivateGardenDoc {
            path: to_path.clone(),
            content: document.content,
            updated_at: now_secs,
            revision: document.revision.saturating_add(1),
        };
        let record = crate::memory::PrivateGardenDocRecord {
            path: to_path,
            updated_at: moved.updated_at,
            revision: moved.revision,
            bytes: moved.content.len(),
            preview: super::super::build_private_garden_preview(&moved.content),
        };
        self.journal
            .record(SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
                subject_id: mounted_subject_id.to_string(),
                document: moved,
            });
        Ok(Some(record))
    }

    fn delete(&self, mounted_subject_id: &str, doc_path: &str) -> Result<bool> {
        let path = super::super::normalize_private_garden_doc_path(doc_path)?;
        if self.read(mounted_subject_id, &path)?.is_none() {
            return Ok(false);
        }
        self.journal
            .record(SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc {
                subject_id: mounted_subject_id.to_string(),
                doc_path: path,
            });
        Ok(true)
    }
}

pub(super) struct PlanningTaskLearningStore<'a> {
    pub(super) base: &'a dyn TaskLearningStore,
    pub(super) journal: &'a SelfRuntimePlanningJournal,
}

impl PlanningTaskLearningStore<'_> {
    pub(super) fn merge(&self, records: Vec<TaskLearningRecord>) -> Vec<TaskLearningRecord> {
        let mut by_id = records
            .into_iter()
            .map(|record| (record.learning_id.clone(), Box::new(record)))
            .collect_btree_map();
        for effect in self.journal.effects().iter() {
            if let SelfRuntimePlannedEffectV1::UpsertTaskLearning { record } = effect {
                by_id.insert(record.learning_id.clone(), Box::new(record.clone()));
            }
        }
        by_id.into_values().map(|record| *record).collect()
    }
}

impl TaskLearningStore for PlanningTaskLearningStore<'_> {
    fn get(&self, learning_id: &str) -> Result<Option<TaskLearningRecord>> {
        for effect in self.journal.effects().iter().rev() {
            if let SelfRuntimePlannedEffectV1::UpsertTaskLearning { record } = effect {
                if record.learning_id == learning_id {
                    return Ok(Some(record.clone()));
                }
            }
        }
        self.base.get(learning_id)
    }

    fn upsert(&self, record: &TaskLearningRecord) -> Result<()> {
        self.journal
            .record(SelfRuntimePlannedEffectV1::UpsertTaskLearning {
                record: record.clone(),
            });
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self.merge(self.base.list_recent(usize::MAX)?);
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self.merge(self.base.list_for_chat(channel, chat_id, usize::MAX)?);
        records
            .retain(|record| record.source_channel == channel && record.source_chat_id == chat_id);
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self.merge(self.base.list_for_run(run_id, usize::MAX)?);
        records.retain(|record| record.run_id == run_id);
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }
}

pub(super) struct PlanningTaskArtifactStore<'a> {
    pub(super) base: &'a dyn TaskArtifactStore,
    pub(super) journal: &'a SelfRuntimePlanningJournal,
}

impl TaskArtifactStore for PlanningTaskArtifactStore<'_> {
    fn put(&self, record: &TaskArtifactRecord) -> Result<()> {
        self.journal
            .record(SelfRuntimePlannedEffectV1::PutTaskArtifact {
                record: record.clone(),
            });
        Ok(())
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskArtifactRecord>> {
        let mut records = self
            .base
            .list_for_run(run_id, usize::MAX)?
            .into_iter()
            .map(|record| (record.artifact.artifact_id.clone(), Box::new(record)))
            .collect_btree_map();
        for effect in self.journal.effects().iter() {
            match effect {
                SelfRuntimePlannedEffectV1::PutTaskArtifact { record }
                    if record.artifact.run_id == run_id =>
                {
                    records.insert(
                        record.artifact.artifact_id.clone(),
                        Box::new(record.clone()),
                    );
                }
                SelfRuntimePlannedEffectV1::DeleteTaskArtifact {
                    run_id: candidate,
                    artifact_id,
                } if candidate == run_id => {
                    records.remove(artifact_id);
                }
                _ => {}
            }
        }
        let mut records = records
            .into_values()
            .map(|record| *record)
            .collect::<Vec<_>>();
        records.truncate(limit);
        Ok(records)
    }

    fn delete(&self, run_id: &str, artifact_id: &str) -> Result<bool> {
        let exists = self
            .list_for_run(run_id, usize::MAX)?
            .iter()
            .any(|record| record.artifact.artifact_id == artifact_id);
        if exists {
            self.journal
                .record(SelfRuntimePlannedEffectV1::DeleteTaskArtifact {
                    run_id: run_id.to_string(),
                    artifact_id: artifact_id.to_string(),
                });
        }
        Ok(exists)
    }
}

pub(super) struct PlanningSkillStorage<'a> {
    pub(super) base: &'a dyn SkillStorage,
    pub(super) journal: &'a SelfRuntimePlanningJournal,
}

impl SkillStorage for PlanningSkillStorage<'_> {
    fn list_names(&self) -> Result<Vec<String>> {
        let mut names = self.base.list_names()?.into_iter().collect_btree_set();
        for effect in self.journal.effects().iter() {
            match effect {
                SelfRuntimePlannedEffectV1::WriteRuntimeSkill { name, .. } => {
                    names.insert(name.clone());
                }
                SelfRuntimePlannedEffectV1::RemoveRuntimeSkill { name } => {
                    names.remove(name);
                }
                _ => {}
            }
        }
        Ok(names.into_iter().collect())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        for effect in self.journal.effects().iter().rev() {
            match effect {
                SelfRuntimePlannedEffectV1::WriteRuntimeSkill {
                    name: candidate,
                    content,
                } if candidate == name => return Ok(content.clone()),
                SelfRuntimePlannedEffectV1::RemoveRuntimeSkill { name: candidate }
                    if candidate == name =>
                {
                    return Ok(Vec::new())
                }
                _ => {}
            }
        }
        self.base.read(name)
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        self.journal
            .record(SelfRuntimePlannedEffectV1::WriteRuntimeSkill {
                name: name.to_string(),
                content: content.to_vec(),
            });
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<()> {
        self.journal
            .record(SelfRuntimePlannedEffectV1::RemoveRuntimeSkill {
                name: name.to_string(),
            });
        Ok(())
    }
}

pub(super) struct PlanningMemoryStore<'a> {
    pub(super) base: &'a dyn MemoryStore,
    pub(super) journal: &'a SelfRuntimePlanningJournal,
}

impl MemoryStore for PlanningMemoryStore<'_> {
    fn get_memory(&self) -> Result<String> {
        for effect in self.journal.effects().iter().rev() {
            if let SelfRuntimePlannedEffectV1::SetLegacyMemory { content } = effect {
                return Ok(content.clone());
            }
        }
        self.base.get_memory()
    }

    fn set_memory(&self, content: &str) -> Result<()> {
        self.journal
            .record(SelfRuntimePlannedEffectV1::SetLegacyMemory {
                content: content.to_string(),
            });
        Ok(())
    }

    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>> {
        let mut names = self
            .base
            .list_daily_note_names(usize::MAX)?
            .into_iter()
            .collect_btree_set();
        for effect in self.journal.effects().iter() {
            if let SelfRuntimePlannedEffectV1::WriteDailyNote { name, .. } = effect {
                names.insert(name.clone());
            }
        }
        let mut names = names.into_iter().collect::<Vec<_>>();
        names.compact_sort_by(|left, right| right.cmp(left));
        names.truncate(recent_n);
        Ok(names)
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        for effect in self.journal.effects().iter().rev() {
            if let SelfRuntimePlannedEffectV1::WriteDailyNote {
                name: candidate,
                content,
            } = effect
            {
                if candidate == name {
                    return Ok(content.clone());
                }
            }
        }
        self.base.get_daily_note(name)
    }

    fn write_daily_note(&self, name: &str, content: &str) -> Result<()> {
        self.journal
            .record(SelfRuntimePlannedEffectV1::WriteDailyNote {
                name: name.to_string(),
                content: content.to_string(),
            });
        Ok(())
    }
}

#[inline(never)]
pub(super) fn execute_self_runtime_with_context(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: SelfRuntimeContext<'_>,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    mut pulse_state: Option<&mut crate::memory::SoulPulseStateV1>,
    review_state: Option<AutonomyReviewContext<'_>>,
) -> Result<Box<SelfRuntimeOutcome>> {
    let profile = ctx.memory_system_kind.memory_profile();
    let authority_plan = decide_self_runtime_authority(ctx.memory_system_kind);
    let state = load_self_runtime_state(&ctx, chat_id, payload, profile, authority_plan);
    if let Some(outcome) = self_runtime_load_guard_outcome(chat_id, state.as_ref()) {
        return Ok(outcome);
    }
    if let Some(reason) =
        self_runtime_post_reply_loaded_skip_reason(state.as_ref(), payload, profile)
    {
        log::debug!(
            "[self_runtime] skip post-reply runtime chat_id={} reason={}",
            chat_id,
            reason
        );
        return Ok(skipped_self_runtime_outcome());
    }
    if let Some(pulse) = pulse_state.as_deref_mut() {
        let signal = crate::memory::assess_soul_pulse_signals(
            payload,
            false,
            state.recent_persona_evidence.as_ref(),
            state.subject_persona_evidence.as_ref(),
            state.core_revision_ledger.as_ref(),
        );
        let _ = crate::memory::advance_soul_pulse_l0_deterministic(
            pulse,
            ctx.self_continuity_store,
            ctx.mounted_subject_id,
            chat_id,
            payload,
            signal,
        );
        if !crate::memory::should_fire_soul_pulse_l1(
            ctx.memory_system_kind,
            payload.trigger,
            pulse,
            signal,
            state.self_model.is_some(),
        ) {
            sync_self_runtime_relationship_topology(
                &ctx,
                state.active_relationship_scope_id.as_str(),
                state.active_relationship_channel.as_str(),
                chat_id,
                payload.now_secs,
            );
            let _ = sync_self_runtime_relationship_portfolio(&ctx, payload.now_secs);
            return Ok(skipped_self_runtime_outcome());
        }
        pulse.substantive_turns_since_l1 = 0;
        pulse.last_l1_pulse_at = payload.now_secs;
    }
    crate::platform::task_wdt::feed_current_task();
    let prelude =
        refresh_world_and_autonomy(http, llm, &ctx, chat_id, payload, profile, state.as_ref());
    crate::platform::task_wdt::feed_current_task();
    let action_results = execute_self_runtime_actions(
        http,
        llm,
        &ctx,
        chat_id,
        payload,
        state.as_ref(),
        prelude.as_ref(),
        review_state,
    );
    if let Some(pulse) = pulse_state.as_deref_mut() {
        if !matches!(
            action_results.self_authored_core_result,
            Ok(SelfAuthoredCoreRefreshPlanV1::Skipped)
        ) {
            pulse.last_l2_review_at = payload.now_secs;
        }
    }
    crate::platform::task_wdt::feed_current_task();
    if let Some(decision) = action_results.decision.as_ref() {
        persist_self_runtime_continuity_capsules(
            ctx.continuity_capsule_store,
            ctx.task_run_store,
            chat_id,
            payload,
            state.as_ref(),
            decision,
        )?;
        crate::platform::task_wdt::feed_current_task();
    }

    let touch_self_continuity_result = touch_self_continuity_runtime(
        ctx.self_continuity_store,
        ctx.mounted_subject_id,
        payload.now_secs,
        payload.trigger == SelfRuntimeTrigger::PostReply,
        true,
        Some(chat_id),
        Some(payload.source_channel.as_str()),
    )
    .map_err(|error| {
        let staged = error.with_stage("self_runtime_touch_autonomy_clock");
        log::warn!(
            "[self_runtime] autonomy runtime anchor persistence failed chat_id={}: {}",
            chat_id,
            staged
        );
        staged
    });
    crate::platform::task_wdt::feed_current_task();
    if matches!(payload.trigger, SelfRuntimeTrigger::IdleTick) {
        if idle_memory_hygiene_budget_allows_run(ctx.resource_snapshot, ctx.host_environment) {
            let _ = run_memory_hygiene_jobs(
                MemoryHygieneContext {
                    controls: ctx.learning.controls,
                    session_store: ctx.session_store,
                    session_summary_store: ctx.session_summary_store,
                    memory_store: ctx.memory_store,
                    turn_ledger_store: ctx.turn_ledger_store,
                    long_term_memory_store: ctx.long_term_memory_store,
                    skill_storage: ctx.skill_storage,
                },
                chat_id,
                profile,
                payload.now_secs,
            );
            crate::platform::task_wdt::feed_current_task();
        } else {
            log::debug!(
                "[self_runtime] skip idle memory hygiene this tick because write budget is reserved"
            );
        }
    }

    Ok(Box::new(SelfRuntimeOutcome {
        decision: action_results.decision,
        world_sense_result: prelude.world_sense_result,
        autonomy_strategy_result: prelude.autonomy_strategy_result,
        inner_life_result: action_results.inner_life_result,
        felt_significance_result: action_results.felt_significance_result,
        temperament_continuity_result: action_results.temperament_continuity_result,
        inner_conflict_result: action_results.inner_conflict_result,
        private_doc_result: action_results.private_doc_result,
        self_model_result: action_results.self_model_result,
        self_authored_core_result: action_results.self_authored_core_result,
        self_continuity_result: merge_self_continuity_touch_result(
            action_results.self_continuity_result,
            touch_self_continuity_result,
        ),
        task_learning_result: action_results.task_learning_result,
        private_garden_result: action_results.private_garden_result,
        boundary_persona_result: action_results.boundary_persona_result,
        outer_voice_result: action_results.outer_voice_result,
    }))
}

/// Evaluates one complete self-runtime cycle with read-your-writes semantics and zero persistent
/// Store mutation. All owner writes are returned as typed effects.
#[allow(clippy::too_many_arguments)]
pub fn plan_self_runtime(
    operation_id: &str,
    initial: SelfRuntimeInitialPlanningStateV1,
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: SelfRuntimeContext<'_>,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
) -> Result<SelfRuntimeExecutionPlanV1> {
    plan_self_runtime_with_review_state(
        operation_id,
        initial,
        http,
        llm,
        ctx,
        chat_id,
        payload,
        None,
    )
}

/// Share one verified concern between turn governance and eligible idle reviews.
#[allow(clippy::too_many_arguments)]
pub fn plan_self_runtime_with_review_state(
    operation_id: &str,
    initial: SelfRuntimeInitialPlanningStateV1,
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: SelfRuntimeContext<'_>,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    review_state: Option<AutonomyReviewContext<'_>>,
) -> Result<SelfRuntimeExecutionPlanV1> {
    let review_state = match payload.trigger {
        SelfRuntimeTrigger::PostReply => review_state,
        SelfRuntimeTrigger::IdleTick => {
            if review_state.is_some()
                && (!payload.user_content.is_empty()
                    || !payload.reply_content.is_empty()
                    || payload.external_content_used
                    || payload.tool_calls != 0)
            {
                return Err(crate::error::Error::config(
                    "autonomy_review_trigger",
                    "idle review cannot carry turn input",
                ));
            }
            review_state.filter(|context| !matches!(context, AutonomyReviewContext::Scheduled(_)))
        }
        SelfRuntimeTrigger::OperatorRequested => None,
    };
    if let Some(context) = review_state {
        context.validate()?;
    }
    plan_self_runtime_inner(
        operation_id,
        initial,
        http,
        llm,
        ctx,
        chat_id,
        payload,
        None,
        review_state,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn plan_self_runtime_with_pulse_state(
    operation_id: &str,
    initial: SelfRuntimeInitialPlanningStateV1,
    mut pulse_state: crate::memory::SoulPulseStateV1,
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: SelfRuntimeContext<'_>,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
) -> Result<(SelfRuntimeExecutionPlanV1, crate::memory::SoulPulseStateV1)> {
    let plan = plan_self_runtime_inner(
        operation_id,
        initial,
        http,
        llm,
        ctx,
        chat_id,
        payload,
        Some(&mut pulse_state),
        None,
    )?;
    Ok((plan, pulse_state))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_self_runtime_inner(
    operation_id: &str,
    initial: SelfRuntimeInitialPlanningStateV1,
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: SelfRuntimeContext<'_>,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    pulse_state: Option<&mut crate::memory::SoulPulseStateV1>,
    review_state: Option<AutonomyReviewContext<'_>>,
) -> Result<SelfRuntimeExecutionPlanV1> {
    if operation_id.is_empty()
        || operation_id.trim() != operation_id
        || operation_id.len() > 256
        || operation_id.chars().any(char::is_control)
    {
        return Err(crate::error::Error::config(
            "self_runtime_operation_id",
            "operation_id must be non-empty canonical text",
        ));
    }
    if initial.owner_subject_id != ctx.mounted_subject_id {
        return Err(crate::error::Error::config(
            "self_runtime_owner_subject_id",
            "initial planning state must belong to the mounted subject",
        ));
    }
    let _ = resolve_relationship_id(
        ctx.mounted_subject_id,
        ctx.active_relationship_id,
        payload.source_channel.as_str(),
        chat_id,
    )?;
    for effect in &initial.planned_effects {
        match effect {
            SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc { subject_id, .. }
            | SelfRuntimePlannedEffectV1::DeletePrivateGardenDoc { subject_id, .. }
                if subject_id != ctx.mounted_subject_id =>
            {
                return Err(crate::error::Error::config(
                    "self_runtime_private_garden_owner",
                    "private-garden planning effect belongs to another subject",
                ));
            }
            _ => {}
        }
    }

    let journal = SelfRuntimePlanningJournal::new(initial.planned_effects);
    let soul_workspace = PlanningSoulJournalWorkspace {
        ctx: &ctx,
        journal: &journal,
    };
    let continuity_capsule_store = PlanningContinuityCapsuleStore {
        base: ctx.continuity_capsule_store,
        journal: &journal,
    };
    let private_garden_store = PlanningPrivateGardenStore {
        base: ctx.private_garden_store,
        journal: &journal,
    };
    let task_artifact_store = PlanningTaskArtifactStore {
        base: ctx.task_artifact_store,
        journal: &journal,
    };
    let task_learning_store = PlanningTaskLearningStore {
        base: ctx.task_learning_store,
        journal: &journal,
    };
    let skill_storage = PlanningSkillStorage {
        base: ctx.skill_storage,
        journal: &journal,
    };
    let memory_store = PlanningMemoryStore {
        base: ctx.memory_store,
        journal: &journal,
    };

    let planning_context = SelfRuntimeContext {
        learning: ctx.learning.clone(),
        mounted_subject_id: ctx.mounted_subject_id,
        active_relationship_id: ctx.active_relationship_id,
        perceptions: ctx.perceptions,
        resource_snapshot: ctx.resource_snapshot,
        host_environment: ctx.host_environment,
        system_event_watermark: ctx.system_event_watermark,
        memory_system_kind: ctx.memory_system_kind,
        session_store: ctx.session_store,
        memory_store: &memory_store,
        session_summary_store: ctx.session_summary_store,
        execution_state_store: ctx.execution_state_store,
        long_term_memory_store: ctx.long_term_memory_store,
        continuity_capsule_store: &continuity_capsule_store,
        self_model_store: &soul_workspace,
        self_authored_core_store: ctx.self_authored_core_store,
        core_revision_ledger_store: ctx.core_revision_ledger_store,
        relationship_constitutional_read_store: ctx.relationship_constitutional_read_store,
        private_doc_store: &soul_workspace,
        private_garden_store: &private_garden_store,
        inner_life_store: &soul_workspace,
        self_continuity_store: &soul_workspace,
        felt_significance_store: &soul_workspace,
        temperament_continuity_store: &soul_workspace,
        inner_conflict_store: &soul_workspace,
        relationship_portfolio_store: &soul_workspace,
        relationship_topology_store: &soul_workspace,
        world_sense_store: &soul_workspace,
        autonomy_strategy_store: &soul_workspace,
        outer_voice_store: &soul_workspace,
        mental_privacy_store: &soul_workspace,
        remind_store: ctx.remind_store,
        task_store: ctx.task_store,
        task_run_store: ctx.task_run_store,
        task_artifact_store: &task_artifact_store,
        task_learning_store: &task_learning_store,
        turn_continuity_evidence_store: ctx.turn_continuity_evidence_store,
        turn_ledger_store: ctx.turn_ledger_store,
        skill_storage: &skill_storage,
    };
    let outcome = execute_self_runtime_with_context(
        http,
        llm,
        planning_context,
        chat_id,
        payload,
        pulse_state,
        review_state,
    )?;

    Ok(SelfRuntimeExecutionPlanV1 {
        operation_id: operation_id.to_string(),
        owner_subject_id: ctx.mounted_subject_id.to_string(),
        outcome,
        planned_effects: journal.into_effects(),
    })
}
