use super::*;

#[test]
fn sandbox_probe_text_uses_existing_counterfactual_and_arena_ledgers_only() {
    let ledgers = vec![crate::memory::TurnLedger {
        counterfactual: Some(crate::memory::TurnCounterfactualLedger {
            summary: "selected cautious branch before identity promotion".to_string(),
            selected_branch: crate::memory::TurnCounterfactualBranchLedger {
                branch: "hold promotion".to_string(),
                score: 8,
                summary: "wait for repeated evidence".to_string(),
                ..crate::memory::TurnCounterfactualBranchLedger::default()
            },
            ..crate::memory::TurnCounterfactualLedger::default()
        }),
        adversarial_arena: Some(crate::memory::TurnAdversarialArenaLedger {
            subject_kind: "identity_pressure".to_string(),
            disposition: "held_for_clarification".to_string(),
            summary: "defender kept boundary against one-turn pressure".to_string(),
            winner: crate::memory::TurnAdversarialArenaClaimLedger {
                role: "defender".to_string(),
                label: "keep boundary".to_string(),
                evidence_score: 7,
                ..crate::memory::TurnAdversarialArenaClaimLedger::default()
            },
            ..crate::memory::TurnAdversarialArenaLedger::default()
        }),
        ..crate::memory::TurnLedger::default()
    }];

    let rendered =
        build_self_runtime_sandbox_probe_text(&ledgers, 1024).expect("sandbox probe evidence");

    assert!(rendered.contains("candidate evidence, not a write authority"));
    assert!(rendered.contains("selected cautious branch"));
    assert!(rendered.contains("identity_pressure"));
    assert!(rendered.contains("keep boundary"));
}

#[test]
fn meaningful_existing_or_persona_evidence_allows_post_reply_felt_significance_refresh() {
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::PostReply,
        source_channel: "chat_channel".to_string(),
        user_content: "user turn".to_string(),
        reply_content: "reply turn".to_string(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };
    let decision = SelfRuntimeDecision {
        refresh_inner_life: true,
        ..SelfRuntimeDecision::default()
    };

    assert!(should_refresh_felt_significance_runtime(
        &payload,
        Some(&decision),
        Some(&crate::memory::FeltSignificance {
            significance_summary: "already has subjective weight".to_string(),
            ..crate::memory::FeltSignificance::default()
        }),
        None,
    ));
    assert!(should_refresh_felt_significance_runtime(
        &payload,
        Some(&decision),
        None,
        Some(&crate::memory::RecentPersonaEvidence {
            meaningful_turns: 12,
            repeated_relationship_posture: "architecture partner".to_string(),
            ..crate::memory::RecentPersonaEvidence::default()
        }),
    ));
}

#[test]
fn embedded_self_model_gate_rejects_idle_and_operational_only_post_reply() {
    let idle_payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::IdleTick,
        source_channel: "self_runtime_idle".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };
    let mut idle_decision = SelfRuntimeDecision {
        refresh_self_model: true,
        self_model_intent: "distill idle private material".to_string(),
        self_model_sources: vec!["inner_life".to_string()],
        ..SelfRuntimeDecision::default()
    };
    apply_embedded_self_model_refresh_gate(
        &mut idle_decision,
        MemorySystemKind::EspCompact,
        &idle_payload,
        Some(&crate::memory::RecentPersonaEvidence {
            repeated_relationship_posture: "stable warm boundary".to_string(),
            updated_at: 100,
            ..crate::memory::RecentPersonaEvidence::default()
        }),
    );
    assert!(!idle_decision.refresh_self_model);
    assert!(idle_decision.self_model_intent.is_empty());
    assert!(idle_decision.self_model_sources.is_empty());

    let post_reply_payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::PostReply,
        source_channel: "chat_channel".to_string(),
        user_content: "user turn".to_string(),
        reply_content: "reply turn".to_string(),
        tool_calls: 2,
        external_content_used: false,
        now_secs: 1_000,
    };
    let operational_only = crate::memory::RecentPersonaEvidence {
        sampled_turns: 6,
        meaningful_turns: 6,
        repeated_response_mode: "compact".to_string(),
        repeated_task_scope: "implementation".to_string(),
        pressure_pattern: "normal=6".to_string(),
        tool_usage_pattern: "tool_calls=6".to_string(),
        updated_at: 120,
        ..crate::memory::RecentPersonaEvidence::default()
    };
    let mut operational_decision = SelfRuntimeDecision {
        refresh_self_model: true,
        self_model_intent: "promote tool-heavy turn".to_string(),
        self_model_sources: vec!["subject_persona_evidence".to_string()],
        ..SelfRuntimeDecision::default()
    };
    apply_embedded_self_model_refresh_gate(
        &mut operational_decision,
        MemorySystemKind::EspCompact,
        &post_reply_payload,
        Some(&operational_only),
    );
    assert!(!operational_decision.refresh_self_model);
    assert!(operational_decision.self_model_intent.is_empty());
    assert!(operational_decision.self_model_sources.is_empty());
}

#[test]
fn embedded_self_model_gate_allows_promotable_post_reply_and_operator_request() {
    let post_reply_payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::PostReply,
        source_channel: "chat_channel".to_string(),
        user_content: "user turn".to_string(),
        reply_content: "reply turn".to_string(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };
    let promotable = crate::memory::RecentPersonaEvidence {
        sampled_turns: 4,
        meaningful_turns: 4,
        repeated_value_orientation: "truth_before_comfort".to_string(),
        updated_at: 200,
        ..crate::memory::RecentPersonaEvidence::default()
    };
    let mut post_reply_decision = SelfRuntimeDecision {
        refresh_self_model: true,
        self_model_intent: "distill repeated subject priority".to_string(),
        self_model_sources: vec!["subject_persona_evidence".to_string()],
        ..SelfRuntimeDecision::default()
    };
    apply_embedded_self_model_refresh_gate(
        &mut post_reply_decision,
        MemorySystemKind::EspCompact,
        &post_reply_payload,
        Some(&promotable),
    );
    let relationship_scoped = crate::memory::RecentPersonaEvidence {
        repeated_relationship_posture: "warm but bounded".to_string(),
        ..promotable.clone()
    };
    let mut relationship_decision = post_reply_decision.clone();
    apply_embedded_self_model_refresh_gate(
        &mut relationship_decision,
        MemorySystemKind::EspCompact,
        &post_reply_payload,
        Some(&relationship_scoped),
    );
    assert!(!relationship_decision.refresh_self_model);
    assert!(relationship_decision.self_model_sources.is_empty());

    assert!(post_reply_decision.refresh_self_model);
    assert!(post_reply_decision
        .self_model_intent
        .contains("subject priority"));
    assert_eq!(
        post_reply_decision.self_model_sources,
        vec!["subject_persona_evidence".to_string()]
    );

    let operator_payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "operator".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };
    let mut operator_decision = SelfRuntimeDecision {
        refresh_self_model: true,
        self_model_intent: "operator requested self-model repair".to_string(),
        self_model_sources: vec!["inner_life".to_string()],
        ..SelfRuntimeDecision::default()
    };
    apply_embedded_self_model_refresh_gate(
        &mut operator_decision,
        MemorySystemKind::EspCompact,
        &operator_payload,
        None,
    );
    assert!(operator_decision.refresh_self_model);
}

#[test]
fn upward_distillation_post_reply_runs_inner_conflict_gate_first() {
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::PostReply,
        source_channel: "chat_channel".to_string(),
        user_content: "user turn".to_string(),
        reply_content: "reply turn".to_string(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };
    let decision = SelfRuntimeDecision {
        refresh_self_model: true,
        refresh_self_continuity: true,
        refresh_self_authored_core: true,
        ..SelfRuntimeDecision::default()
    };

    assert!(should_refresh_inner_conflict_runtime(
        &payload,
        Some(&decision),
        None,
        None,
    ));
}

#[test]
fn first_idle_tick_waits_for_strategy_cadence() {
    assert!(!idle_self_runtime_due(1_000, 60, 980, 0, 480));
    assert!(!idle_self_runtime_due(1_000, 300, 400, 0, 900));
    assert!(idle_self_runtime_due(1_000, 900, 0, 0, 900));
    assert!(idle_self_runtime_due(1_000, 900, 50, 100, 900));
}

#[test]
fn post_reply_enqueue_runs_for_missing_core_or_runtime_signal() {
    let continuity = crate::memory::SelfContinuity {
        last_user_channel: "chat_channel".to_string(),
        last_autonomy_run_at: 900,
        ..crate::memory::SelfContinuity::default()
    };
    let strategy = crate::memory::AutonomyStrategy {
        idle_enabled: true,
        idle_interval_secs: 300,
        ..crate::memory::AutonomyStrategy::default()
    };

    assert!(should_enqueue_self_runtime_post_reply_with_state(
        Some(&continuity),
        Some(&strategy),
        false,
        "chat_channel",
        0,
        false,
        1_000,
        MemoryProfile::Standard,
    ));
    assert!(should_enqueue_self_runtime_post_reply_with_state(
        Some(&continuity),
        Some(&strategy),
        true,
        "chat_channel",
        1,
        false,
        1_000,
        MemoryProfile::Standard,
    ));
    assert!(should_enqueue_self_runtime_post_reply_with_state(
        Some(&continuity),
        Some(&strategy),
        true,
        "work_channel",
        0,
        false,
        1_000,
        MemoryProfile::Standard,
    ));
}

#[test]
fn post_reply_enqueue_skips_when_runtime_is_fresh_and_untriggered() {
    let continuity = crate::memory::SelfContinuity {
        last_user_channel: "chat_channel".to_string(),
        last_autonomy_run_at: 950,
        ..crate::memory::SelfContinuity::default()
    };
    let strategy = crate::memory::AutonomyStrategy {
        idle_enabled: true,
        idle_interval_secs: 300,
        ..crate::memory::AutonomyStrategy::default()
    };

    assert!(!should_enqueue_self_runtime_post_reply_with_state(
        Some(&continuity),
        Some(&strategy),
        true,
        "chat_channel",
        0,
        false,
        1_000,
        MemoryProfile::Standard,
    ));
}

#[test]
fn self_runtime_uses_atomic_core_plan_post_image_without_store_reread() {
    let mut current = Some(crate::memory::SelfAuthoredCore {
        revision: 1,
        identity_anchor: "prior".to_string(),
        ..crate::memory::SelfAuthoredCore::default()
    });
    let plan = Ok(SelfAuthoredCoreRefreshPlanV1::Adopt {
        expected_prior: crate::memory::SelfAuthoredCoreExpectedPriorV1 {
            core_revision: Some(1),
            core_digest: Some("a".repeat(64)),
            ledger_digest: "b".repeat(64),
        },
        next_core: Box::new(crate::memory::SelfAuthoredCore {
            revision: 2,
            supersedes_revision: Some(1),
            identity_anchor: "planned post-image".to_string(),
            ..crate::memory::SelfAuthoredCore::default()
        }),
        next_ledger: crate::memory::CoreRevisionLedger::default(),
        origin: crate::memory::SubjectSoulRevisionOriginV1::SelfGovernedRevision,
        proposal_ref: format!("self-authored-proposal:{}", "c".repeat(64)),
        source_refs: vec!["self_model".to_string()],
    });

    apply_self_authored_core_plan_overlay(&mut current, &plan);

    let overlaid = current.expect("planned Core post-image");
    assert_eq!(overlaid.revision, 2);
    assert_eq!(overlaid.identity_anchor, "planned post-image");
}
