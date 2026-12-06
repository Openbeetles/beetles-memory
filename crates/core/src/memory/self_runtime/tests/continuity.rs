use super::*;

#[test]
fn self_runtime_boundary_flush_writes_continuity_capsule_when_signal_is_meaningful() {
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    let task_run_store = StubTaskRunStore::new(Vec::new());
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::PostReply,
        source_channel: "chat_channel".to_string(),
        user_content: "继续把 continuity capsule 收口".to_string(),
        reply_content: "这轮先落 self_runtime continuity".to_string(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };
    let mut state = sample_loaded_self_runtime_state();
    state.summary_text = Some("Self runtime is about to checkpoint the handoff state".to_string());
    state.execution_state = Some(crate::memory::ExecutionState {
        status: crate::memory::ExecutionStatus::Active,
        goal: "Close continuity capsule productionization".to_string(),
        progress: "Task 2 is wiring self-runtime continuity persistence".to_string(),
        blocker: String::new(),
        next_action: "Persist the finalized boundary decision as a capsule".to_string(),
        last_output: String::new(),
        active_constraints: Vec::new(),
        open_questions: Vec::new(),
        latest_observations: Vec::new(),
        next_best_actions: Vec::new(),
        updated_at: 990,
    });
    let decision = SelfRuntimeDecision {
        boundary_flush: true,
        boundary_flush_reason: "channel_handoff".to_string(),
        ..Default::default()
    };

    let outcome = persist_self_runtime_continuity_capsules(
        &continuity_capsule_store,
        &task_run_store,
        "chat-1",
        &payload,
        &state,
        &decision,
    )
    .expect("boundary flush continuity write should succeed");

    assert_eq!(outcome.upserted, 1);
    let stored = continuity_capsule_store
        .list(8)
        .expect("list continuity capsules");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].source, ContinuityCapsuleSource::HandoffFlush);
    assert_eq!(
        stored[0].topic,
        "Close continuity capsule productionization"
    );
    assert_eq!(
        stored[0].next_step,
        "Persist the finalized boundary decision as a capsule"
    );
    assert!(stored[0]
        .provenance_refs
        .iter()
        .any(|value| value == "execution_state"));
}

#[test]
fn self_runtime_reboot_continuity_writes_reboot_capsule_without_new_thread_surface() {
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    let task_run_store = StubTaskRunStore::new(Vec::new());
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::IdleTick,
        source_channel: "self_runtime_idle".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 2_000,
    };
    let mut state = sample_loaded_self_runtime_state();
    state.execution_state = Some(crate::memory::ExecutionState {
        status: crate::memory::ExecutionStatus::Active,
        goal: "Restore continuity after reboot".to_string(),
        progress: "Runtime state was recovered from persisted layers".to_string(),
        blocker: String::new(),
        next_action: "Resume the continuity productionization task".to_string(),
        last_output: String::new(),
        active_constraints: Vec::new(),
        open_questions: Vec::new(),
        latest_observations: Vec::new(),
        next_best_actions: Vec::new(),
        updated_at: 1_950,
    });
    state.self_continuity = Some(crate::memory::SelfContinuity {
        wake_anchor: "Still the same build-recovery self".to_string(),
        current_self_state: "Recovered enough state to resume without replaying transcript"
            .to_string(),
        recent_changes: String::new(),
        continuity_bridge:
            "Resume from the persisted continuity contract instead of rescanning history"
                .to_string(),
        priority_posture: String::new(),
        relationship_posture: String::new(),
        task_posture: "Resume continuity capsule productionization".to_string(),
        last_user_turn_at: 1_900,
        last_user_chat_id: "chat-1".to_string(),
        last_user_channel: "chat_channel".to_string(),
        last_autonomy_run_at: 0,
        updated_at: 1_900,
    });

    let outcome = persist_self_runtime_continuity_capsules(
        &continuity_capsule_store,
        &task_run_store,
        "chat-1",
        &payload,
        &state,
        &SelfRuntimeDecision::default(),
    )
    .expect("reboot continuity write should succeed");

    assert_eq!(outcome.upserted, 1);
    let stored = continuity_capsule_store
        .list(8)
        .expect("list continuity capsules");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].source, ContinuityCapsuleSource::RebootContinuity);
    assert_eq!(stored[0].topic, "Restore continuity after reboot");
    assert!(stored[0].summary.contains("persisted continuity contract"));
    assert_eq!(
        stored[0].next_step,
        "Resume the continuity productionization task"
    );
}

#[test]
fn plan_self_runtime_post_reply_emits_continuity_capsule_after_same_second_seed() {
    let stores = PlanningWriteSpy::default();
    stores.seed(
        "self_continuity",
        "agent:test",
        &crate::memory::SelfContinuity {
            last_user_channel: "previous-channel".into(),
            last_user_turn_at: 95,
            ..Default::default()
        },
    );
    stores.seed(
        "execution_state",
        "chat-1",
        &crate::memory::ExecutionState {
            goal: "继续设备观测".into(),
            progress: "已收到并确认第一组记录".into(),
            next_action: "检查第二组记录".into(),
            ..Default::default()
        },
    );
    let active = sample_task_run_record("run-handoff", TaskRunStatus::Running, 95);
    stores
        .task_runs
        .lock()
        .unwrap()
        .insert(active.run.run_id.clone(), active);
    let earlier = ContinuityCapsuleDraft {
        scope_id: "chat-1".into(),
        run_id: "earlier-run".into(),
        topic: "继续设备观测".into(),
        summary: "同一秒准备的前一笔变更".into(),
        ..Default::default()
    };
    let (changes, _) = crate::memory::plan_continuity_capsules(&[], &[earlier], 100).unwrap();
    let plan = plan_self_runtime(
        "handoff-capsule-op",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".into(),
            planned_effects: vec![SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { changes }],
        },
        &mut PlanningNullHttp,
        &PlanningHoldLlm,
        planning_test_context(&stores),
        "chat-1",
        &SelfRuntimeJobPayload {
            trigger: SelfRuntimeTrigger::PostReply,
            source_channel: "chat_channel".into(),
            user_content: "请在这个通道继续记录。".into(),
            reply_content: "已切换，下一步检查第二组记录。".into(),
            tool_calls: 1,
            external_content_used: false,
            now_secs: 100,
            user_local_time: None,
        },
    )
    .unwrap();
    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
    assert!(stores.capsules.lock().unwrap().is_empty());
    let mut persisted = Vec::new();
    let mut effects = 0;
    for effect in &plan.planned_effects {
        if let SelfRuntimePlannedEffectV1::ApplyContinuityCapsules { changes } = effect {
            changes.apply_to(&mut persisted).unwrap();
            effects += 1;
        }
    }
    assert_eq!(effects, 2);
    assert_eq!(persisted.len(), 2);
    let new = persisted
        .iter()
        .find(|c| c.run_id == "run-handoff")
        .unwrap();
    assert_eq!(new.topic, "继续设备观测");
    assert_eq!(new.source, ContinuityCapsuleSource::HandoffFlush);
    assert_eq!(new.scope_id, "chat-1");
    new.validate_key(&new.capsule_id).unwrap();
}
