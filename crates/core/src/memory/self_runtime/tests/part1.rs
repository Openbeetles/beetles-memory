use super::*;

#[test]
fn unseeded_planner_forms_first_core_from_subject_evidence_without_relation_authority() {
    // This tests the Core planner boundary. SDK source verification and Store
    // transaction/reopen evidence are separate production integration contracts.
    let stores = PlanningWriteSpy::default();
    stores.seed(
        "subject_persona_evidence",
        "agent:test",
        &crate::memory::RecentPersonaEvidence {
            sampled_turns: 4,
            meaningful_turns: 4,
            repeated_value_orientation: "truth_before_comfort".into(),
            repeated_task_scope: "TASK_SENTINEL".into(),
            tool_usage_pattern: "TOOL_SENTINEL".into(),
            updated_at: 99,
            ..Default::default()
        },
    );
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "test".into(),
        user_content: "RAW_TURN_SENTINEL".into(),
        reply_content: "RAW_TURN_SENTINEL".into(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    for (response, should_adopt) in [
        (
            r#"{"continuity_anchor":"I preserve truth while responding with care","value_orientation":"truth_before_comfort"}"#,
            true,
        ),
        ("null", false),
        (
            r#"{"continuity_anchor":"invented","relationship_state":"invented intimacy"}"#,
            false,
        ),
    ] {
        let llm = InitialSubjectModelLlm {
            model_calls: AtomicUsize::new(0),
            response,
        };
        let plan = plan_self_runtime(
            "initial-subject-model",
            SelfRuntimeInitialPlanningStateV1 {
                owner_subject_id: "agent:test".into(),
                planned_effects: vec![],
            },
            &mut PlanningNullHttp,
            &llm,
            planning_test_context(&stores),
            "chat-1",
            &payload,
        )
        .expect("initial model planning");
        assert_eq!(llm.model_calls.load(Ordering::SeqCst), 1);
        assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
        let decision = plan.outcome.decision.as_ref().expect("governed decision");
        assert!(!decision.refresh_self_continuity);
        assert!(!decision.refresh_outer_voice);
        assert!(!decision.refresh_boundary_persona);
        assert!(!plan.planned_effects.iter().any(|effect| matches!(
            effect,
            SelfRuntimePlannedEffectV1::SetOuterVoice { .. }
                | SelfRuntimePlannedEffectV1::SetMentalPrivacy { .. }
        )));
        let adopted = matches!(&plan.outcome.self_authored_core_result,
            Ok(SelfAuthoredCoreRefreshPlanV1::Adopt { next_core, origin, .. })
            if next_core.revision == 1 && *origin == crate::memory::SubjectSoulRevisionOriginV1::SelfAuthoredBootstrap
        );
        assert_eq!(adopted, should_adopt);
        assert_eq!(
            plan.planned_effects
                .iter()
                .any(|effect| matches!(effect, SelfRuntimePlannedEffectV1::SetSelfModel { .. })),
            should_adopt
        );
    }
}

#[test]
fn unseeded_planner_does_not_invent_a_model_without_subject_growth_evidence() {
    let relationship_evidence = stable_relationship_persona_evidence();
    let mut counterevidence = relationship_evidence.clone();
    counterevidence.repeated_relationship_posture.clear();
    counterevidence.counterevidence_turns = 1;
    let operational = crate::memory::RecentPersonaEvidence {
        sampled_turns: 4,
        meaningful_turns: 4,
        repeated_task_scope: "TASK_SENTINEL".into(),
        tool_usage_pattern: "TOOL_SENTINEL".into(),
        ..Default::default()
    };
    for subject in [None, Some(counterevidence), Some(operational)] {
        let stores = PlanningWriteSpy::default();
        stores.seed("recent_persona_evidence", "chat-1", &relationship_evidence);
        if let Some(subject) = subject {
            stores.seed("subject_persona_evidence", "agent:test", &subject);
        }
        let payload = SelfRuntimeJobPayload {
            user_local_time: None,
            trigger: SelfRuntimeTrigger::OperatorRequested,
            source_channel: "test".into(),
            user_content: "RAW_TURN_SENTINEL".into(),
            reply_content: "RAW_TURN_SENTINEL".into(),
            tool_calls: 0,
            external_content_used: false,
            now_secs: 100,
        };
        let llm = InitialSubjectModelLlm {
            model_calls: AtomicUsize::new(0),
            response: r#"{"continuity_anchor":"invented"}"#,
        };
        let plan = plan_self_runtime(
            "no-initial-subject-model",
            SelfRuntimeInitialPlanningStateV1 {
                owner_subject_id: "agent:test".into(),
                planned_effects: vec![],
            },
            &mut PlanningNullHttp,
            &llm,
            planning_test_context(&stores),
            "chat-1",
            &payload,
        )
        .expect("conservative unseeded planning");
        assert_eq!(llm.model_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
        assert!(matches!(
            plan.outcome.self_authored_core_result,
            Ok(SelfAuthoredCoreRefreshPlanV1::Skipped)
        ));
        assert!(!plan.planned_effects.iter().any(|effect| matches!(
            effect,
            SelfRuntimePlannedEffectV1::SetSelfModel { .. }
                | SelfRuntimePlannedEffectV1::SetOuterVoice { .. }
                | SelfRuntimePlannedEffectV1::SetMentalPrivacy { .. }
        )));
    }
}

#[test]
fn plan_self_runtime_is_zero_write_and_returns_complete_typed_effects() {
    let stores = PlanningWriteSpy::default();
    let initial_document = crate::memory::PrivateGardenDoc {
        path: "journal/founding.md".to_string(),
        content: "Initial private reflection".to_string(),
        updated_at: 90,
        revision: 1,
    };
    let initial_effect = SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
        subject_id: "agent:test".to_string(),
        document: initial_document.clone(),
    };
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "test".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    let mut http = PlanningNullHttp;
    let llm = PlanningHoldLlm;

    let plan = plan_self_runtime(
        "self-runtime-op-1",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: vec![initial_effect.clone()],
        },
        &mut http,
        &llm,
        planning_test_context(&stores),
        "chat-1",
        &payload,
    )
    .expect("pure self-runtime planning must succeed");

    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
    assert_eq!(plan.operation_id, "self-runtime-op-1");
    assert_eq!(plan.owner_subject_id, "agent:test");
    assert!(plan.planned_effects.contains(&initial_effect));
    assert!(plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::SetSelfContinuity { scope_id, value }
            if scope_id == "agent:test" && value.last_autonomy_run_at == 100
    )));
    assert!(stores
        .get_typed::<crate::memory::SelfContinuity>("self_continuity", "agent:test")
        .expect("read persistent spy")
        .is_none());
    assert!(stores
        .garden
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .is_empty());
}

#[test]
fn plan_self_runtime_captures_method_distillation_without_writing_non_soul_stores() {
    let stores = PlanningWriteSpy::default();
    let run = sample_task_run_record("run-1", TaskRunStatus::Completed, 80);
    let learning = sample_task_learning_record(
        "learning-1",
        "run-1",
        TaskLearningKind::EvidenceOnly,
        TaskLearningRoute::Pending,
        "bounded release evidence",
        "retain only as reviewed evidence",
        "reviewed evidence body",
        80,
    );
    stores
        .task_runs
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(run.run.run_id.clone(), run);
    stores
        .learning
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(learning.learning_id.clone(), learning.clone());
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "chat_channel".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    let mut http = PlanningNullHttp;
    let llm = PlanningHoldLlm;

    let plan = plan_self_runtime(
        "self-runtime-method-op",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &llm,
        planning_test_context(&stores),
        "chat-1",
        &payload,
    )
    .expect("method distillation must remain a pure plan");

    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
    assert_eq!(
        stores
            .learning
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get("learning-1")
            .map(|record| record.route),
        Some(TaskLearningRoute::Pending)
    );
    assert!(stores
        .notes
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .is_empty());
    assert!(plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::UpsertTaskLearning { record }
            if record.learning_id == "learning-1"
                && record.route == TaskLearningRoute::ArchivedEvidence
    )));
    assert!(plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::WriteDailyNote { content, .. }
            if content.contains("bounded release evidence")
    )));
}

#[test]
fn planning_journal_reads_initial_private_garden_effects_and_never_calls_base_write() {
    let stores = PlanningWriteSpy::default();
    let document = crate::memory::PrivateGardenDoc {
        path: "sealed/continuity.md".to_string(),
        content: "Private continuity".to_string(),
        updated_at: 10,
        revision: 1,
    };
    let journal =
        SelfRuntimePlanningJournal::new(vec![SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc {
            subject_id: "agent:test".to_string(),
            document: document.clone(),
        }]);
    let overlay = PlanningPrivateGardenStore {
        base: &stores,
        journal: &journal,
    };

    assert_eq!(
        overlay
            .read("agent:test", "sealed/continuity.md")
            .expect("read initial overlay"),
        Some(document)
    );
    let record = overlay
        .write(
            "agent:test",
            "sealed/continuity.md",
            "Private continuity after reflection",
            20,
        )
        .expect("write planning overlay");
    assert_eq!(record.revision, 2);
    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
    assert!(matches!(
        journal.snapshot().last(),
        Some(SelfRuntimePlannedEffectV1::UpsertPrivateGardenDoc { document, .. })
            if document.revision == 2 && document.updated_at == 20
    ));
}

#[test]
fn planning_rejects_legacy_relationship_constitution_writes_without_journaling_them() {
    let stores = PlanningWriteSpy::default();
    let journal = SelfRuntimePlanningJournal::new(Vec::new());
    let constitution = crate::memory::RelationshipConstitution::default();
    let overlay = ReadOnlyDerivedRelationshipConstitutionStore {
        scope_id: "relationship:test",
        value: Some(&constitution),
    };

    assert!(overlay
        .set(
            "relationship:test",
            &crate::memory::RelationshipConstitution::default(),
        )
        .is_err());
    assert!(overlay.clear("relationship:test").is_err());
    assert!(journal.snapshot().is_empty());
    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
}

#[test]
fn plan_self_runtime_rejects_noncanonical_operation_and_cross_subject_seed() {
    let stores = PlanningWriteSpy::default();
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "test".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    let mut http = PlanningNullHttp;
    let llm = PlanningHoldLlm;

    assert!(plan_self_runtime(
        " self-runtime-op-1 ",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &llm,
        planning_test_context(&stores),
        "chat-1",
        &payload,
    )
    .is_err());
    assert!(plan_self_runtime(
        "self-runtime-op-2",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:other".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &llm,
        planning_test_context(&stores),
        "chat-1",
        &payload,
    )
    .is_err());
    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
}

#[test]
fn plan_self_runtime_uses_exact_relationship_owner_without_fallback_lookup() {
    let stores = PlanningWriteSpy::default();
    stores.seed(
        "relationship_runtime_input",
        "relationship:custom",
        &active_relationship_runtime_input("relationship:custom"),
    );
    stores.seed(
        "recent_persona_evidence",
        "relationship:custom",
        &stable_relationship_persona_evidence(),
    );
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "test".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    let mut http = PlanningNullHttp;
    let llm = PlanningHoldLlm;
    let mut exact_context = planning_test_context(&stores);
    exact_context.active_relationship_id = Some("relationship:custom");
    let plan = plan_self_runtime(
        "self-runtime-exact-relationship",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &llm,
        exact_context,
        "chat-1",
        &payload,
    )
    .expect("exact relationship planning");
    let derived_relationship_id =
        crate::memory::relationship_scope_id("agent:test", "test", "chat-1");
    assert!(plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::SetMentalPrivacy { scope_id, .. }
            if scope_id == "relationship:custom"
    )));
    assert!(plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::SetRelationshipTopology { value, .. }
            if value.entries.iter().any(|entry| entry.scope_id == "relationship:custom")
    )));
    assert!(plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::SetRelationshipPortfolio { value, .. }
            if value.entries.iter().any(|entry| {
                entry.scope_id == "relationship:custom"
                    && entry.permits_board_level_promotion()
            })
    )));
    assert!(plan.planned_effects.iter().all(|effect| match effect {
        SelfRuntimePlannedEffectV1::SetMentalPrivacy { scope_id, .. } => {
            scope_id != &derived_relationship_id
        }
        SelfRuntimePlannedEffectV1::SetRelationshipTopology { value, .. } => value
            .entries
            .iter()
            .all(|entry| entry.scope_id != derived_relationship_id),
        SelfRuntimePlannedEffectV1::SetRelationshipPortfolio { value, .. } => value
            .entries
            .iter()
            .all(|entry| entry.scope_id != derived_relationship_id),
        _ => true,
    }));
    assert_eq!(
        stores
            .relationship_reads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_slice(),
        &[("agent:test".to_string(), "relationship:custom".to_string())]
    );

    let before_invalid = stores
        .relationship_reads
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .len();
    let mut invalid_context = planning_test_context(&stores);
    invalid_context.active_relationship_id = Some(" relationship:custom ");
    assert!(plan_self_runtime(
        "self-runtime-invalid-relationship",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &llm,
        invalid_context,
        "chat-1",
        &payload,
    )
    .is_err());
    assert_eq!(
        stores
            .relationship_reads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        before_invalid,
        "invalid exact relationship must fail before any owner read"
    );
}

#[test]
fn exact_relationship_without_active_source_or_capability_cannot_bootstrap_privacy() {
    for case in ["missing", "archived", "foreign", "compact"] {
        let stores = PlanningWriteSpy::default();
        let relationship_id = "relationship:privacy-negative";
        if case != "missing" {
            let mut input = active_relationship_runtime_input(relationship_id);
            if case == "archived" {
                input.source.state = crate::memory::RelationshipSourceStateV1::Archived;
            }
            if case == "foreign" {
                input.source.mounted_subject_id = "agent:other".into();
            }
            input.source.refresh_digest().unwrap();
            stores.seed("relationship_runtime_input", relationship_id, &input);
        }
        let payload = SelfRuntimeJobPayload {
            user_local_time: None,
            trigger: SelfRuntimeTrigger::OperatorRequested,
            source_channel: "test".into(),
            user_content: String::new(),
            reply_content: String::new(),
            tool_calls: 0,
            external_content_used: false,
            now_secs: 100,
        };
        let mut context = planning_test_context(&stores);
        context.active_relationship_id = Some(relationship_id);
        if case == "compact" {
            context.memory_system_kind = MemorySystemKind::EspCompact;
        }
        let result = plan_self_runtime(
            "self-runtime-privacy-negative",
            SelfRuntimeInitialPlanningStateV1 {
                owner_subject_id: "agent:test".into(),
                planned_effects: Vec::new(),
            },
            &mut PlanningNullHttp,
            &PlanningHoldLlm,
            context,
            "chat-1",
            &payload,
        );
        let plan = result.expect("ineligible relationship remains a closed planning state");
        assert!(
            plan.planned_effects.iter().all(|effect| !matches!(
                effect,
                SelfRuntimePlannedEffectV1::SetMentalPrivacy { .. }
                    | SelfRuntimePlannedEffectV1::SetOuterVoice { .. }
            )),
            "{case} must not authorize a relationship policy write"
        );
        assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn plan_self_runtime_bootstraps_deny_biased_privacy_without_persona_evidence() {
    let stores = PlanningWriteSpy::default();
    let relationship_id = "relationship:custom";
    stores.seed(
        "relationship_runtime_input",
        relationship_id,
        &active_relationship_runtime_input(relationship_id),
    );
    // A protective default is not earned personality or relationship trust.
    // The exact active source is the authority; no model/evidence is seeded.
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "test".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    let mut context = planning_test_context(&stores);
    context.active_relationship_id = Some(relationship_id);
    let mut http = PlanningNullHttp;
    let plan = plan_self_runtime(
        "self-runtime-privacy-bootstrap",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &PlanningHoldLlm,
        context,
        "chat-1",
        &payload,
    )
    .expect("active exact relationship privacy bootstrap planning");

    let baseline = plan
        .planned_effects
        .iter()
        .find_map(|effect| match effect {
            SelfRuntimePlannedEffectV1::SetMentalPrivacy { scope_id, value }
                if scope_id == relationship_id =>
            {
                Some(value)
            }
            _ => None,
        })
        .expect("exact relationship privacy baseline effect");
    assert_eq!(
        baseline.boundary_persona.posture,
        crate::memory::BoundaryPersonaPosture::Guarded
    );
    assert_eq!(
        baseline.boundary_persona.disclosure_style,
        crate::memory::BoundaryDisclosureStyle::SummaryFirst
    );
    assert!(baseline
        .relational_state
        .trust_reason
        .contains("no governed relationship trust evidence"));
    assert!(baseline.envelopes.is_empty());
    let default_envelope = crate::memory::MentalPrivacyEnvelope::default();
    assert_eq!(
        default_envelope.owner_access_mode,
        crate::memory::MentalPrivacyOwnerAccessMode::RequestOnly
    );
    assert_eq!(
        default_envelope.quote_policy,
        crate::memory::MentalPrivacyQuotePolicy::NeverQuote
    );
    assert!(plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::SetRelationshipPortfolio { value, .. }
            if value.entry_for_scope(relationship_id)
                .is_some_and(|entry| entry.permits_board_level_promotion())
    )));
    assert!(matches!(
        plan.outcome.boundary_persona_result,
        Ok(BoundaryPersonaRefreshOutcome::Bootstrapped)
    ));
    assert!(matches!(
        plan.outcome.self_authored_core_result,
        Ok(SelfAuthoredCoreRefreshPlanV1::Skipped)
    ));
    assert_eq!(stores.writes.load(Ordering::SeqCst), 0);
}

#[test]
fn unselected_relationship_is_absent_and_unstable_turn_only_gets_safety_baseline() {
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::OperatorRequested,
        source_channel: "test".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 100,
    };
    let single_agent_stores = PlanningWriteSpy::default();
    let deterministic_relationship_id = relationship_scope_id("agent:test", "test", "chat-1");
    single_agent_stores.seed(
        "recent_persona_evidence",
        &deterministic_relationship_id,
        &stable_relationship_persona_evidence(),
    );
    let mut http = PlanningNullHttp;
    let single_agent_plan = plan_self_runtime(
        "self-runtime-single-agent-privacy-bootstrap",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &PlanningHoldLlm,
        planning_test_context(&single_agent_stores),
        "chat-1",
        &payload,
    )
    .expect("single-agent privacy bootstrap planning");
    assert!(single_agent_plan
        .planned_effects
        .iter()
        .all(|effect| !matches!(
            effect,
            SelfRuntimePlannedEffectV1::SetMentalPrivacy { .. }
                | SelfRuntimePlannedEffectV1::SetOuterVoice { .. }
        )));
    assert!(
        single_agent_stores
            .relationship_reads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "an unselected relationship must not become an inferred relationship owner"
    );
    assert!(!matches!(
        single_agent_plan.outcome.self_authored_core_result,
        Ok(SelfAuthoredCoreRefreshPlanV1::Adopt { .. })
    ));

    let unstable_stores = PlanningWriteSpy::default();
    let exact_relationship_id = "relationship:unstable";
    unstable_stores.seed(
        "relationship_runtime_input",
        exact_relationship_id,
        &active_relationship_runtime_input(exact_relationship_id),
    );
    let mut unstable_evidence = stable_relationship_persona_evidence();
    unstable_evidence.sampled_turns = 1;
    unstable_evidence.meaningful_turns = 1;
    unstable_stores.seed(
        "recent_persona_evidence",
        exact_relationship_id,
        &unstable_evidence,
    );
    let mut exact_context = planning_test_context(&unstable_stores);
    exact_context.active_relationship_id = Some(exact_relationship_id);
    let unstable_plan = plan_self_runtime(
        "self-runtime-unstable-privacy-bootstrap",
        SelfRuntimeInitialPlanningStateV1 {
            owner_subject_id: "agent:test".to_string(),
            planned_effects: Vec::new(),
        },
        &mut http,
        &PlanningHoldLlm,
        exact_context,
        "chat-1",
        &payload,
    )
    .expect("unstable exact relationship planning");
    assert!(unstable_plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::SetMentalPrivacy { scope_id, value }
            if scope_id == exact_relationship_id
                && value.boundary_persona.posture == crate::memory::BoundaryPersonaPosture::Guarded
    )));
    assert!(!unstable_plan.planned_effects.iter().any(|effect| matches!(
        effect,
        SelfRuntimePlannedEffectV1::SetSelfModel { .. }
            | SelfRuntimePlannedEffectV1::SetOuterVoice { .. }
    )));
    assert!(!matches!(
        unstable_plan.outcome.self_authored_core_result,
        Ok(SelfAuthoredCoreRefreshPlanV1::Adopt { .. })
    ));
}

#[test]
fn parse_self_runtime_decision_coerces_nested_fields() {
    let raw = json!({
        "refresh_inner_life": "true",
        "inner_life_intent": { "goal": "capture drift" },
        "refresh_private_docs": 1,
        "private_docs_intent": ["rewrite private notes"],
        "private_docs_action": "compress",
        "refresh_self_model": true,
        "self_model_intent": { "goal": "distill self core" },
        "self_model_sources": ["private_docs", "inner-life"],
        "refresh_self_authored_core": true,
        "self_authored_core_intent": { "goal": "refresh board core" },
        "self_authored_core_sources": ["self_model", "boundary persona"],
        "refresh_self_continuity": false,
        "self_continuity_intent": 0,
        "self_continuity_sources": ["self_model", "recent transcript"],
        "refresh_private_garden": { "enabled": true },
        "private_garden_intent": { "path": "journal/today.md" },
        "private_garden_action": "cleanup",
        "refresh_boundary_persona": "true",
        "boundary_persona_intent": ["stabilize boundary stance"],
        "refresh_outer_voice": 1,
        "outer_voice_intent": { "why": "express new stance" },
        "outer_voice_sources": ["boundary persona", "world_sense"],
        "boundary_flush": true,
        "boundary_flush_reason": ["daily_boundary"],
        "request_factual_refresh": 1,
        "factual_reconcile_action": "conflict",
        "factual_reconcile_intent": { "why": "recent transcript diverges" }
    })
    .to_string();
    let parsed = parse_self_runtime_decision(&raw);
    assert!(parsed.refresh_inner_life);
    assert!(parsed.refresh_private_docs);
    assert!(parsed.refresh_self_model);
    assert!(parsed.refresh_self_authored_core);
    assert!(parsed.refresh_private_garden);
    assert!(parsed.refresh_boundary_persona);
    assert!(parsed.refresh_outer_voice);
    assert_eq!(
        parsed.private_docs_action,
        SelfRuntimeGovernanceAction::Compress
    );
    assert_eq!(
        parsed.private_garden_action,
        SelfRuntimeGovernanceAction::Cleanup
    );
    assert!(parsed.boundary_flush);
    assert!(parsed.request_factual_refresh);
    assert_eq!(
        parsed.factual_reconcile_action,
        SharedFactualReconcileAction::Conflict
    );
    assert!(parsed.inner_life_intent.contains("goal: capture drift"));
    assert_eq!(parsed.private_docs_intent, "rewrite private notes");
    assert!(parsed.self_model_intent.contains("goal: distill self core"));
    assert_eq!(
        parsed.self_model_sources,
        vec!["private_docs".to_string(), "inner_life".to_string()]
    );
    assert!(parsed
        .self_authored_core_intent
        .contains("goal: refresh board core"));
    assert_eq!(
        parsed.self_authored_core_sources,
        vec!["self_model".to_string(), "boundary_persona".to_string()]
    );
    assert_eq!(parsed.self_continuity_intent, "0");
    assert_eq!(
        parsed.self_continuity_sources,
        vec!["self_model".to_string(), "recent_transcript".to_string()]
    );
    assert!(parsed
        .private_garden_intent
        .contains("path: journal/today.md"));
    assert!(parsed
        .boundary_persona_intent
        .contains("stabilize boundary stance"));
    assert!(parsed
        .outer_voice_intent
        .contains("why: express new stance"));
    assert_eq!(
        parsed.outer_voice_sources,
        vec!["boundary_persona".to_string(), "world_sense".to_string()]
    );
    assert!(parsed.boundary_flush_reason.contains("daily_boundary"));
    assert!(parsed
        .factual_reconcile_intent
        .contains("why: recent transcript diverges"));
}

#[test]
fn esp_authority_plan_strips_non_growth_direct_actions_and_sources() {
    let plan = decide_self_runtime_authority(MemorySystemKind::EspCompact);
    let mut decision = SelfRuntimeDecision {
        refresh_inner_life: true,
        inner_life_intent: "keep the inner thread warm".to_string(),
        refresh_private_docs: true,
        private_docs_intent: "rewrite workspace".to_string(),
        private_docs_action: SelfRuntimeGovernanceAction::Rewrite,
        refresh_private_garden: true,
        private_garden_intent: "compress garden".to_string(),
        private_garden_action: SelfRuntimeGovernanceAction::Compress,
        refresh_self_model: true,
        self_model_intent: "distill kernel".to_string(),
        self_model_sources: vec![
            "private_docs".to_string(),
            "private_garden".to_string(),
            "inner_life".to_string(),
        ],
        refresh_self_authored_core: true,
        self_authored_core_intent: "refresh board core".to_string(),
        self_authored_core_sources: vec![
            "private_docs".to_string(),
            "self_model".to_string(),
            "private_garden".to_string(),
        ],
        refresh_self_continuity: true,
        self_continuity_intent: "bridge continuity".to_string(),
        self_continuity_sources: vec![
            "private_docs".to_string(),
            "boundary_persona".to_string(),
            "outer_voice".to_string(),
            "world_sense".to_string(),
        ],
        refresh_boundary_persona: true,
        boundary_persona_intent: "retune relation boundary".to_string(),
        refresh_outer_voice: true,
        outer_voice_intent: "stabilize outer voice".to_string(),
        outer_voice_sources: vec!["private_garden".to_string(), "boundary_persona".to_string()],
        request_factual_refresh: true,
        factual_reconcile_action: SharedFactualReconcileAction::Correct,
        factual_reconcile_intent: "repair stale fact grounding".to_string(),
        ..Default::default()
    };

    apply_self_runtime_authority_plan(&mut decision, plan);

    assert!(decision.refresh_inner_life);
    assert!(!decision.refresh_private_docs);
    assert!(decision.private_docs_intent.is_empty());
    assert_eq!(
        decision.private_docs_action,
        SelfRuntimeGovernanceAction::Hold
    );
    assert!(!decision.refresh_private_garden);
    assert!(decision.private_garden_intent.is_empty());
    assert_eq!(
        decision.private_garden_action,
        SelfRuntimeGovernanceAction::Hold
    );
    assert_eq!(decision.self_model_sources, vec!["inner_life".to_string()]);
    assert!(!decision.refresh_self_authored_core);
    assert!(decision.self_authored_core_intent.is_empty());
    assert!(decision.self_authored_core_sources.is_empty());
    assert_eq!(
        decision.self_continuity_sources,
        vec!["world_sense".to_string()]
    );
    assert!(!decision.refresh_boundary_persona);
    assert!(decision.boundary_persona_intent.is_empty());
    assert!(!decision.refresh_outer_voice);
    assert!(decision.outer_voice_intent.is_empty());
    assert!(decision.outer_voice_sources.is_empty());
    assert!(!decision.request_factual_refresh);
    assert_eq!(
        decision.factual_reconcile_action,
        SharedFactualReconcileAction::Hold
    );
    assert!(decision.factual_reconcile_intent.is_empty());
}

#[test]
fn self_runtime_load_guard_blocks_mutating_path_when_persistent_reads_fail() {
    let mut state = sample_loaded_self_runtime_state();
    state.load_health.record(
        "self_model",
        &crate::error::Error::config("test_self_runtime_load", "corrupt self model"),
    );

    let outcome = self_runtime_load_guard_outcome("chat-1", &state)
        .expect("load guard should block self runtime");

    assert!(outcome.decision.is_none());
    assert!(outcome.world_sense_result.is_err());
    assert!(outcome.self_model_result.is_err());
    assert!(outcome.self_continuity_result.is_err());
    assert!(outcome.task_learning_result.is_err());
}

#[test]
fn post_reply_loaded_runtime_skip_reuses_scheduler_gate() {
    let mut state = sample_loaded_self_runtime_state();
    state.self_continuity = Some(crate::memory::SelfContinuity {
        last_user_channel: "chat_channel".to_string(),
        last_autonomy_run_at: 980,
        ..crate::memory::SelfContinuity::default()
    });
    state.autonomy_strategy = Some(crate::memory::AutonomyStrategy {
        idle_enabled: true,
        idle_interval_secs: 300,
        ..crate::memory::AutonomyStrategy::default()
    });
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::PostReply,
        source_channel: "chat_channel".to_string(),
        user_content: "hi".to_string(),
        reply_content: "hello".to_string(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };

    assert_eq!(
        self_runtime_post_reply_loaded_skip_reason(&state, &payload, MemoryProfile::Embedded),
        Some("post_reply_runtime_recently_ran")
    );
    assert_eq!(
        self_runtime_post_reply_loaded_skip_reason(&state, &payload, MemoryProfile::Standard),
        None
    );
}

#[test]
fn autonomy_touch_failure_surfaces_as_self_continuity_error() {
    let merged = merge_self_continuity_touch_result(
        Ok(crate::memory::SelfContinuityRefreshOutcome::Skipped),
        Err(crate::error::Error::config(
            "test_touch_runtime",
            "touch failed",
        )),
    );

    let error = merged.expect_err("touch failure must not be swallowed");
    assert_eq!(error.stage(), "test_touch_runtime");
}

#[test]
fn self_runtime_method_distillation_uses_governed_task_learning_pipeline() {
    let now_secs = crate::util::ymdhms_to_epoch(2026, 4, 8, 13, 0, 0);
    let authority = decide_self_runtime_authority(MemorySystemKind::EspCompact);
    let task_run_store = StubTaskRunStore::new(vec![
        sample_task_run_record(
            "tr_prev",
            TaskRunStatus::Completed,
            now_secs.saturating_sub(60),
        ),
        sample_task_run_record("tr_now", TaskRunStatus::Completed, now_secs),
    ]);
    let learning_store = StubTaskLearningStore::with_records(vec![
        sample_task_learning_record(
            "tl_prev",
            "tr_prev",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::ArchivedEvidence,
            "stable_release_patch",
            "Stable release patch sequence",
            "1. inspect logs\n2. patch guard\n3. verify artifact",
            now_secs.saturating_sub(60),
        ),
        sample_task_learning_record(
            "tl_now",
            "tr_now",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::Pending,
            "stable_release_patch",
            "Stable release patch sequence",
            "1. inspect logs\n2. patch guard\n3. verify artifact",
            now_secs,
        ),
    ]);
    let artifact_store = StubTaskArtifactStore;
    let long_term_memory_store = StubLongTermMemoryStore::default();
    let skill_storage = StubSkillStorage::default();
    let memory_store = StubMemoryStore;

    let outcome = run_self_runtime_method_distillation(
        &task_run_store,
        &artifact_store,
        &learning_store,
        &long_term_memory_store,
        &skill_storage,
        &memory_store,
        authority,
        "agent:test",
        "chat_channel",
        "chat-1",
        now_secs,
    )
    .expect("method distillation should route through governed maintenance");

    assert_eq!(outcome.considered, 1);
    assert_eq!(outcome.runtime_skill_promotions, 1);
    let promoted = learning_store
        .get("tl_now")
        .expect("read promoted record")
        .expect("promoted record exists");
    assert_eq!(promoted.route, TaskLearningRoute::RuntimeSkill);
}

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
fn idle_tick_tendency_can_force_private_docs_refresh_and_fill_intent() {
    let strategy = crate::memory::AutonomyStrategy {
        current_mode: "consolidate".to_string(),
        active_priorities: String::new(),
        write_policy: String::new(),
        next_focus: String::new(),
        cadence_reason: String::new(),
        self_model_tendency: AutonomyGovernanceTendency::Retain,
        private_docs_tendency: AutonomyGovernanceTendency::Compress,
        private_garden_tendency: AutonomyGovernanceTendency::Retain,
        idle_enabled: true,
        idle_interval_secs: 900,
        updated_at: 1,
    };
    let decision = normalize_self_runtime_decision(
        SelfRuntimeDecision::default(),
        SelfRuntimeTrigger::IdleTick,
        Some(&strategy),
        &sample_self_state(),
        &PersonaDistillationSnapshot::default(),
        &CoreRevisionGovernanceDigest::default(),
        true,
        false,
        true,
        false,
        true,
        false,
        false,
        true,
        &SharedFactualPlaneSnapshot::default(),
        &SelfRuntimeBoundarySignal::default(),
    );

    assert!(decision.refresh_private_docs);
    assert!(decision
        .private_docs_intent
        .contains("Compress governed docs"));
    assert_eq!(
        decision.private_docs_action,
        SelfRuntimeGovernanceAction::Compress
    );
}

#[test]
fn post_reply_tendency_does_not_force_refresh_but_can_fill_missing_intent() {
    let strategy = crate::memory::AutonomyStrategy {
        current_mode: "organize".to_string(),
        active_priorities: String::new(),
        write_policy: String::new(),
        next_focus: String::new(),
        cadence_reason: String::new(),
        self_model_tendency: AutonomyGovernanceTendency::Retain,
        private_docs_tendency: AutonomyGovernanceTendency::Retain,
        private_garden_tendency: AutonomyGovernanceTendency::Rewrite,
        idle_enabled: true,
        idle_interval_secs: 900,
        updated_at: 1,
    };
    let decision = normalize_self_runtime_decision(
        SelfRuntimeDecision {
            refresh_private_garden: true,
            ..Default::default()
        },
        SelfRuntimeTrigger::PostReply,
        Some(&strategy),
        &sample_self_state(),
        &PersonaDistillationSnapshot::default(),
        &CoreRevisionGovernanceDigest::default(),
        true,
        false,
        false,
        true,
        true,
        false,
        false,
        true,
        &SharedFactualPlaneSnapshot::default(),
        &SelfRuntimeBoundarySignal::default(),
    );

    assert!(decision.refresh_private_garden);
    assert!(decision
        .private_garden_intent
        .contains("Rewrite and reorganize"));
    assert!(!decision.refresh_private_docs);
    assert_eq!(
        decision.private_garden_action,
        SelfRuntimeGovernanceAction::Rewrite
    );
}

#[test]
fn boundary_signal_forces_continuity_and_private_refresh() {
    let decision = normalize_self_runtime_decision(
        SelfRuntimeDecision::default(),
        SelfRuntimeTrigger::IdleTick,
        None,
        &sample_self_state(),
        &PersonaDistillationSnapshot::default(),
        &CoreRevisionGovernanceDigest::default(),
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        &SharedFactualPlaneSnapshot::default(),
        &SelfRuntimeBoundarySignal {
            reasons: vec![SelfRuntimeBoundaryReason::DailyBoundary],
        },
    );

    assert!(decision.boundary_flush);
    assert!(decision.refresh_self_continuity);
    assert!(decision.refresh_private_docs);
    assert!(decision.refresh_private_garden);
    assert!(decision.refresh_self_model);
    assert!(decision.refresh_self_authored_core);
    assert!(decision.refresh_boundary_persona);
    assert!(decision.refresh_outer_voice);
}

#[test]
fn distillation_lag_refreshes_upper_persona_layers() {
    let snapshot = sample_distillation_snapshot();
    let decision = normalize_self_runtime_decision(
        SelfRuntimeDecision::default(),
        SelfRuntimeTrigger::IdleTick,
        None,
        &sample_self_state(),
        &snapshot,
        &CoreRevisionGovernanceDigest::default(),
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        &SharedFactualPlaneSnapshot::default(),
        &SelfRuntimeBoundarySignal::default(),
    );

    assert!(decision.refresh_self_model);
    assert!(decision.refresh_self_authored_core);
    assert!(decision.refresh_self_continuity);
    assert!(decision.refresh_outer_voice);
    assert!(decision
        .self_model_intent
        .contains("redistill a steadier kernel"));
    assert!(decision
        .self_continuity_intent
        .contains("continuity bridge"));
    assert!(decision.outer_voice_intent.contains("outward expression"));
    assert!(decision
        .self_authored_core_intent
        .contains("board-level self core"));
    assert!(decision
        .self_authored_core_sources
        .contains(&"boundary_persona".to_string()));
    assert!(decision
        .self_model_sources
        .contains(&"subject_persona_evidence".to_string()));
    assert!(decision
        .self_continuity_sources
        .contains(&"world_sense".to_string()));
    assert!(decision
        .self_continuity_sources
        .contains(&"subject_persona_evidence".to_string()));
    assert!(decision
        .outer_voice_sources
        .contains(&"autonomy_strategy".to_string()));
    assert!(decision
        .outer_voice_sources
        .contains(&"recent_persona_evidence".to_string()));
}

#[test]
fn constitutional_review_due_forces_self_authored_core_refresh() {
    let decision = normalize_self_runtime_decision(
        SelfRuntimeDecision::default(),
        SelfRuntimeTrigger::IdleTick,
        None,
        &sample_self_state(),
        &PersonaDistillationSnapshot {
            self_authored_core_at: 200,
            self_model_at: 200,
            self_continuity_at: 200,
            boundary_state_at: 200,
            ..PersonaDistillationSnapshot::default()
        },
        &CoreRevisionGovernanceDigest {
            review_due: true,
            review_reasons: vec!["constitutional_review_cadence_due".to_string()],
            ..CoreRevisionGovernanceDigest::default()
        },
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        &SharedFactualPlaneSnapshot::default(),
        &SelfRuntimeBoundarySignal::default(),
    );

    assert!(decision.refresh_self_authored_core);
    assert!(decision
        .self_authored_core_intent
        .contains("constitutional review"));
    assert!(decision
        .self_authored_core_sources
        .contains(&"self_model".to_string()));
}

#[test]
fn conservative_constitution_blocks_volatile_only_core_refresh() {
    let decision = normalize_self_runtime_decision(
        SelfRuntimeDecision::default(),
        SelfRuntimeTrigger::IdleTick,
        None,
        &sample_self_state(),
        &PersonaDistillationSnapshot {
            self_authored_core_at: 100,
            self_model_at: 100,
            self_continuity_at: 100,
            boundary_state_at: 100,
            outer_voice_at: 140,
            recent_persona_evidence_at: 150,
            has_recent_persona_evidence: true,
            ..PersonaDistillationSnapshot::default()
        },
        &CoreRevisionGovernanceDigest {
            conservative_mode: true,
            latest_stability_score: 48,
            ..CoreRevisionGovernanceDigest::default()
        },
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        &SharedFactualPlaneSnapshot::default(),
        &SelfRuntimeBoundarySignal::default(),
    );

    assert!(!decision.refresh_self_authored_core);
}

#[test]
fn runtime_governance_gate_blocks_unsettled_upward_distillation() {
    let mut decision = SelfRuntimeDecision {
        refresh_self_model: true,
        self_model_intent: "distill self kernel".to_string(),
        self_model_sources: vec!["private_docs".to_string(), "inner_life".to_string()],
        refresh_self_authored_core: true,
        self_authored_core_intent: "refresh board core".to_string(),
        self_authored_core_sources: vec!["self_model".to_string()],
        refresh_self_continuity: true,
        self_continuity_intent: "keep continuity bridge".to_string(),
        self_continuity_sources: vec!["self_model".to_string()],
        refresh_boundary_persona: true,
        boundary_persona_intent: "stabilize relation boundary".to_string(),
        refresh_outer_voice: true,
        outer_voice_intent: "rewrite outward expression".to_string(),
        outer_voice_sources: vec!["boundary_persona".to_string()],
        ..Default::default()
    };

    apply_personality_runtime_governance_gate(
        &mut decision,
        &crate::memory::PersonalityRuntimeGovernanceGate {
            relationship_applicability:
                crate::memory::PersonalityRelationshipApplicability::Required,
            relationship_authority_ready: true,
            allow_relationship_expression: false,
            conservative_reply: true,
            allow_subject_bootstrap: false,
            allow_dynamic_persona_priority: false,
            allow_upward_distillation: false,
            reason_summary: "board core still unstable".to_string(),
            outstanding: vec!["review cadence overdue".to_string()],
            repair_plan: crate::memory::PersonalityGovernanceRepairPlan {
                observe_only: true,
                summary: "review cadence overdue".to_string(),
                reasons: vec!["review cadence overdue".to_string()],
                ..crate::memory::PersonalityGovernanceRepairPlan::default()
            },
        },
    );

    assert!(!decision.refresh_self_model);
    assert!(decision.self_model_intent.is_empty());
    assert!(decision.self_model_sources.is_empty());
    assert!(!decision.refresh_self_authored_core);
    assert!(decision.self_authored_core_intent.is_empty());
    assert!(decision.self_authored_core_sources.is_empty());
    assert!(!decision.refresh_outer_voice);
    assert!(decision.outer_voice_intent.is_empty());
    assert!(decision.outer_voice_sources.is_empty());
    assert!(!decision.refresh_self_continuity);
    assert!(decision.self_continuity_intent.is_empty());
    assert!(decision.self_continuity_sources.is_empty());
    assert!(!decision.refresh_boundary_persona);
}

#[test]
fn subject_ready_gate_cannot_enable_relation_local_refresh_or_repair() {
    let mut decision = SelfRuntimeDecision {
        refresh_self_model: true,
        refresh_self_authored_core: true,
        refresh_boundary_persona: true,
        boundary_persona_intent: "invent a relationship".into(),
        refresh_outer_voice: true,
        outer_voice_intent: "invent a relation voice".into(),
        outer_voice_sources: vec!["subject_only".into()],
        ..Default::default()
    };
    apply_personality_runtime_governance_gate(
        &mut decision,
        &crate::memory::PersonalityRuntimeGovernanceGate {
            relationship_applicability:
                crate::memory::PersonalityRelationshipApplicability::NotApplicable,
            allow_upward_distillation: true,
            repair_plan: crate::memory::PersonalityGovernanceRepairPlan {
                repair_relationship_constitution: true,
                repair_outer_voice: true,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert!(decision.refresh_self_model);
    assert!(decision.refresh_self_authored_core);
    assert!(!decision.refresh_boundary_persona);
    assert!(decision.boundary_persona_intent.is_empty());
    assert!(!decision.refresh_outer_voice);
    assert!(decision.outer_voice_intent.is_empty());
    assert!(decision.outer_voice_sources.is_empty());
}

#[test]
fn runtime_governance_gate_allows_targeted_board_core_repair() {
    let mut decision = SelfRuntimeDecision::default();

    apply_personality_runtime_governance_gate(
        &mut decision,
        &crate::memory::PersonalityRuntimeGovernanceGate {
            relationship_applicability:
                crate::memory::PersonalityRelationshipApplicability::Required,
            relationship_authority_ready: true,
            allow_relationship_expression: false,
            conservative_reply: true,
            allow_subject_bootstrap: false,
            allow_dynamic_persona_priority: false,
            allow_upward_distillation: false,
            reason_summary: "board_core_review_due".to_string(),
            outstanding: vec!["governance_review_due".to_string()],
            repair_plan: crate::memory::PersonalityGovernanceRepairPlan {
                repair_needed: true,
                primary_action:
                    crate::memory::PersonalityGovernanceRepairAction::RepairSelfAuthoredCore,
                repair_self_authored_core: true,
                summary: "board_core_review_due".to_string(),
                reasons: vec!["board_core_review_due".to_string()],
                ..crate::memory::PersonalityGovernanceRepairPlan::default()
            },
        },
    );

    assert!(decision.refresh_self_authored_core);
    assert!(decision
        .self_authored_core_intent
        .contains("Repair the board-level self core"));
    assert!(!decision.refresh_self_model);
    assert!(!decision.refresh_outer_voice);
}

#[test]
fn runtime_governance_gate_allows_targeted_expression_repair() {
    let mut decision = SelfRuntimeDecision::default();

    apply_personality_runtime_governance_gate(
        &mut decision,
        &crate::memory::PersonalityRuntimeGovernanceGate {
            relationship_applicability:
                crate::memory::PersonalityRelationshipApplicability::Required,
            relationship_authority_ready: true,
            allow_relationship_expression: false,
            conservative_reply: true,
            allow_subject_bootstrap: false,
            allow_dynamic_persona_priority: false,
            allow_upward_distillation: false,
            reason_summary: "expression_drift_without_constitution_break".to_string(),
            outstanding: vec!["relationship_response_mode_drift".to_string()],
            repair_plan: crate::memory::PersonalityGovernanceRepairPlan {
                repair_needed: true,
                primary_action: crate::memory::PersonalityGovernanceRepairAction::RepairOuterVoice,
                repair_outer_voice: true,
                summary: "expression_drift_without_constitution_break".to_string(),
                reasons: vec!["expression_drift_without_constitution_break".to_string()],
                ..crate::memory::PersonalityGovernanceRepairPlan::default()
            },
        },
    );

    assert!(decision.refresh_outer_voice);
    assert!(decision
        .outer_voice_intent
        .contains("Repair outward expression drift"));
    assert!(!decision.refresh_self_model);
    assert!(!decision.refresh_self_authored_core);
}

#[test]
fn active_inner_conflict_clears_upward_distillation_decision() {
    let mut decision = SelfRuntimeDecision {
        refresh_self_model: true,
        self_model_intent: "promote the new self model".to_string(),
        self_model_sources: vec!["inner_life".to_string()],
        refresh_self_continuity: true,
        self_continuity_intent: "promote continuity".to_string(),
        self_continuity_sources: vec!["self_model".to_string()],
        refresh_self_authored_core: true,
        self_authored_core_intent: "promote board core".to_string(),
        self_authored_core_sources: vec!["self_model".to_string()],
        refresh_outer_voice: true,
        outer_voice_intent: "outer voice remains local".to_string(),
        outer_voice_sources: vec!["boundary_persona".to_string()],
        ..SelfRuntimeDecision::default()
    };
    let conflict = crate::memory::InnerConflict {
        topic: "whether to promote the fresh persona evidence".to_string(),
        pull_a: "stabilize quickly".to_string(),
        pull_b: "wait for repeated evidence".to_string(),
        review_after_secs: 3_600,
        updated_at: 1_000,
        ..crate::memory::InnerConflict::default()
    };

    let blocked =
        apply_inner_conflict_upward_distillation_gate(&mut decision, Some(&conflict), 1_600);

    assert!(blocked);
    assert!(!decision.refresh_self_model);
    assert!(decision.self_model_intent.is_empty());
    assert!(decision.self_model_sources.is_empty());
    assert!(!decision.refresh_self_continuity);
    assert!(decision.self_continuity_intent.is_empty());
    assert!(decision.self_continuity_sources.is_empty());
    assert!(!decision.refresh_self_authored_core);
    assert!(decision.self_authored_core_intent.is_empty());
    assert!(decision.self_authored_core_sources.is_empty());
    assert!(decision.refresh_outer_voice);
}

#[test]
fn expired_or_invalid_inner_conflict_allows_upward_distillation_decision() {
    let expired = crate::memory::InnerConflict {
        topic: "whether to promote the fresh persona evidence".to_string(),
        pull_a: "stabilize quickly".to_string(),
        pull_b: "wait for repeated evidence".to_string(),
        review_after_secs: 60,
        updated_at: 1_000,
        ..crate::memory::InnerConflict::default()
    };
    let invalid = crate::memory::InnerConflict {
        topic: "not a conflict".to_string(),
        pull_a: "same".to_string(),
        pull_b: "same".to_string(),
        review_after_secs: 3_600,
        updated_at: 1_000,
        ..crate::memory::InnerConflict::default()
    };
    for conflict in [expired, invalid] {
        let mut decision = SelfRuntimeDecision {
            refresh_self_model: true,
            self_model_intent: "keep".to_string(),
            self_model_sources: vec!["inner_life".to_string()],
            refresh_self_continuity: true,
            self_continuity_intent: "keep".to_string(),
            self_continuity_sources: vec!["self_model".to_string()],
            refresh_self_authored_core: true,
            self_authored_core_intent: "keep".to_string(),
            self_authored_core_sources: vec!["self_model".to_string()],
            ..SelfRuntimeDecision::default()
        };

        let blocked =
            apply_inner_conflict_upward_distillation_gate(&mut decision, Some(&conflict), 5_000);

        assert!(!blocked);
        assert!(decision.refresh_self_model);
        assert!(decision.refresh_self_continuity);
        assert!(decision.refresh_self_authored_core);
    }
}

#[test]
fn inner_conflict_review_due_uses_bounded_review_window() {
    let conflict = crate::memory::InnerConflict {
        topic: "whether to hold this conflict open".to_string(),
        pull_a: "keep reviewing".to_string(),
        pull_b: "avoid indefinite freeze".to_string(),
        review_after_secs: u64::MAX,
        updated_at: 10,
        ..crate::memory::InnerConflict::default()
    };

    assert!(!inner_conflict_review_due(
        &conflict,
        10 + crate::memory::INNER_CONFLICT_MAX_REVIEW_AFTER_SECS - 1,
    ));
    assert!(inner_conflict_review_due(
        &conflict,
        10 + crate::memory::INNER_CONFLICT_MAX_REVIEW_AFTER_SECS,
    ));
}

#[test]
fn unrelated_post_reply_decision_does_not_refresh_felt_significance() {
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
        refresh_private_docs: true,
        private_docs_intent: "compress unrelated private notes".to_string(),
        ..SelfRuntimeDecision::default()
    };

    assert!(!should_refresh_felt_significance_runtime(
        &payload,
        Some(&decision),
        None,
        None,
    ));
}

#[test]
fn factual_or_operational_only_post_reply_does_not_refresh_felt_significance() {
    let payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::PostReply,
        source_channel: "chat_channel".to_string(),
        user_content: "user turn".to_string(),
        reply_content: "reply turn".to_string(),
        tool_calls: 0,
        external_content_used: true,
        now_secs: 1_000,
    };
    let factual_decision = SelfRuntimeDecision {
        request_factual_refresh: true,
        factual_reconcile_intent: "refresh objective facts".to_string(),
        ..SelfRuntimeDecision::default()
    };
    let operational_only = crate::memory::RecentPersonaEvidence {
        sampled_turns: 1,
        repeated_response_mode: "compact".to_string(),
        repeated_task_scope: "implementation".to_string(),
        pressure_pattern: "normal=1".to_string(),
        ..crate::memory::RecentPersonaEvidence::default()
    };

    assert!(!should_refresh_felt_significance_runtime(
        &payload,
        Some(&factual_decision),
        None,
        Some(&operational_only),
    ));
}

#[test]
fn sampled_or_operational_only_idle_tick_does_not_refresh_felt_significance() {
    let sampled_only_payload = SelfRuntimeJobPayload {
        user_local_time: None,
        trigger: SelfRuntimeTrigger::IdleTick,
        source_channel: "self_runtime_idle".to_string(),
        user_content: String::new(),
        reply_content: String::new(),
        tool_calls: 0,
        external_content_used: false,
        now_secs: 1_000,
    };
    let sampled_only = crate::memory::RecentPersonaEvidence {
        sampled_turns: 8,
        ..crate::memory::RecentPersonaEvidence::default()
    };
    let operational_only = crate::memory::RecentPersonaEvidence {
        sampled_turns: 8,
        meaningful_turns: 8,
        repeated_response_mode: "compact".to_string(),
        repeated_task_scope: "implementation".to_string(),
        repeated_reply_scope: "direct answer".to_string(),
        pressure_pattern: "normal=8".to_string(),
        tool_usage_pattern: "code inspection".to_string(),
        ..crate::memory::RecentPersonaEvidence::default()
    };

    assert!(!should_refresh_felt_significance_runtime(
        &sampled_only_payload,
        None,
        None,
        Some(&sampled_only),
    ));
    assert!(!should_refresh_felt_significance_runtime(
        &sampled_only_payload,
        None,
        None,
        Some(&operational_only),
    ));
}
