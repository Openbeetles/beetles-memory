use super::{
    self_runtime_push_compact, LoadedSelfRuntimeState, SelfRuntimeDecision, SelfRuntimeJobPayload,
    SelfRuntimeTrigger,
};
use crate::error::Result;
use crate::memory::{
    continuity_capsule::first_topic, ContinuityCapsuleDraft, ContinuityCapsuleKind,
    ContinuityCapsuleScopeKind, ContinuityCapsuleSource, ContinuityCapsuleStatus,
    ContinuityCapsuleStore, ContinuityCapsuleWriteOutcome,
};
use crate::task_execution::{active_task_run_for_chat, TaskRunRecord, TaskRunStore};
use crate::util::truncate_content_to_max;

pub(super) fn persist_self_runtime_continuity_capsules(
    continuity_capsule_store: &dyn ContinuityCapsuleStore,
    task_run_store: &dyn TaskRunStore,
    chat_id: &str,
    payload: &SelfRuntimeJobPayload,
    state: &LoadedSelfRuntimeState,
    decision: &SelfRuntimeDecision,
) -> Result<ContinuityCapsuleWriteOutcome> {
    let reboot = state.self_continuity.as_ref().filter(|continuity| {
        payload.trigger == SelfRuntimeTrigger::IdleTick
            && continuity.last_user_turn_at > 0
            && continuity.last_autonomy_run_at == 0
    });
    if !decision.boundary_flush && reboot.is_none() {
        return Ok(ContinuityCapsuleWriteOutcome::default());
    }
    let active_run = active_task_run_for_chat(
        task_run_store,
        state.active_relationship_channel.as_str(),
        chat_id,
    )?;
    let draft = reboot
        .and_then(|continuity| {
            build_reboot_continuity_capsule_draft(
                chat_id,
                payload,
                state,
                continuity,
                active_run.as_ref(),
            )
        })
        .or_else(|| {
            build_boundary_flush_continuity_capsule_draft(
                chat_id,
                payload,
                state,
                decision,
                active_run.as_ref(),
            )
        });
    match draft {
        Some(draft) => {
            continuity_capsule_store.upsert_many(std::slice::from_ref(&draft), payload.now_secs)
        }
        None => Ok(ContinuityCapsuleWriteOutcome::default()),
    }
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
    let topic = first_topic(
        [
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
        ]
        .into_iter()
        .flatten(),
    );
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
    continuity: &crate::memory::SelfContinuity,
    active_run: Option<&TaskRunRecord>,
) -> Option<ContinuityCapsuleDraft> {
    let topic = first_topic(
        [
            state
                .execution_state
                .as_ref()
                .map(|value| value.goal.as_str()),
            active_run.map(|run| run.run.title.as_str()),
            active_run.map(|run| run.plan.goal.as_str()),
            Some(continuity.task_posture.as_str()),
            Some(continuity.wake_anchor.as_str()),
        ]
        .into_iter()
        .flatten(),
    );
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
