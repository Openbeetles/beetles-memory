use super::*;

#[test]
fn trace_summary_reports_current_prompt_memory_fields() {
    let context = PromptMemoryContext {
        memory_health_issues: Vec::new(),
        personality_governance_gate_text: None,
        summary_text: Some("summary".to_string()),
        message_summary_text: Some("message-summary".to_string()),
        long_term_memory_text: None,
        continuity_capsule_text: None,
        archive_evidence_text: None,
        runtime_skill_text: None,
        recent_turn_observation_text: None,
        work_continuity_text: None,
        execution_state_text: None,
        task_workspace_text: None,
        task_recall_text: None,
        task_recall_bindings: Vec::new(),
        shared_factual_recall_report: crate::memory::RecallSelectionReport::default(),
        continuity_capsule_report: crate::memory::RecallSelectionReport::default(),
        archive_recall_report: crate::memory::RecallSelectionReport::default(),
        runtime_skill_recall_report: crate::memory::RecallSelectionReport::default(),
        task_recall_report: None,
        world_snapshot_text: None,
        world_sense_text: None,
        self_state_text: None,
        self_authored_core: None,
        self_authored_core_text: None,
        relationship_portfolio_text: None,
        relationship_constitution: None,
        relationship_constitution_text: None,
        persona_priority_text: None,
        self_continuity: None,
        felt_significance: None,
        temperament_continuity: None,
        inner_conflict: None,
        autonomy_strategy: None,
        outer_voice: None,
        self_model_text: Some("self-model".to_string()),
        autonomy_strategy_text: None,
        outer_voice_text: None,
        inner_life_text: None,
        self_continuity_text: None,
        subject_working_continuity_text: None,
        private_workspace_text: None,
        private_garden_text: None,
        mental_privacy_adjudication_text: None,
        mental_privacy_text: None,
        recent_messages: vec![SessionMessage::synthetic(
            "user".to_string(),
            "hello".to_string(),
        )],
        recent_message_lineage: Vec::new(),
        long_term_visual_lineage: Vec::new(),
        recall_router: PromptRecallRouterDecision {
            intent: PromptRecallIntent::Factual,
        },
    };

    assert_eq!(context.trace_summary(), (1, true, true, true));
}

#[test]
fn soul_kernel_projection_collects_constitutional_prompt_fields() {
    let context = PromptMemoryContext {
        memory_health_issues: Vec::new(),
        personality_governance_gate_text: Some("gate".to_string()),
        summary_text: None,
        message_summary_text: None,
        long_term_memory_text: None,
        continuity_capsule_text: None,
        archive_evidence_text: None,
        runtime_skill_text: None,
        recent_turn_observation_text: None,
        work_continuity_text: None,
        execution_state_text: None,
        task_workspace_text: None,
        task_recall_text: None,
        task_recall_bindings: Vec::new(),
        shared_factual_recall_report: crate::memory::RecallSelectionReport::default(),
        continuity_capsule_report: crate::memory::RecallSelectionReport::default(),
        archive_recall_report: crate::memory::RecallSelectionReport::default(),
        runtime_skill_recall_report: crate::memory::RecallSelectionReport::default(),
        task_recall_report: None,
        world_snapshot_text: None,
        world_sense_text: None,
        self_state_text: None,
        self_authored_core: None,
        self_authored_core_text: Some("core".to_string()),
        relationship_portfolio_text: None,
        relationship_constitution: None,
        relationship_constitution_text: Some("constitution".to_string()),
        persona_priority_text: Some("priority".to_string()),
        self_continuity: None,
        felt_significance: None,
        temperament_continuity: None,
        inner_conflict: None,
        autonomy_strategy: None,
        outer_voice: None,
        self_model_text: None,
        autonomy_strategy_text: None,
        outer_voice_text: None,
        inner_life_text: None,
        self_continuity_text: None,
        subject_working_continuity_text: None,
        private_workspace_text: None,
        private_garden_text: None,
        mental_privacy_adjudication_text: Some("privacy".to_string()),
        mental_privacy_text: None,
        recent_messages: Vec::new(),
        recent_message_lineage: Vec::new(),
        long_term_visual_lineage: Vec::new(),
        recall_router: PromptRecallRouterDecision {
            intent: PromptRecallIntent::Factual,
        },
    };

    let projection = context.soul_kernel_projection();
    assert_eq!(
        projection.constitutional_stack_text().as_deref(),
        Some("gate\n\ncore\n\nconstitution\n\npriority\n\nprivacy")
    );
}

#[test]
fn inhabited_subject_projection_compiles_subject_mount_protocol_and_work_covenant() {
    let mut context = minimal_prompt_context_for_projection();
    context.long_term_memory_text = Some("governed memory: release facts".to_string());
    context.self_authored_core = Some(SelfAuthoredCore {
        identity_anchor: "inhabited board subject".to_string(),
        default_response_mode: "work-first".to_string(),
        default_initiative_posture: "continue task".to_string(),
        self_preservation_doctrine: "protect private material".to_string(),
        ..SelfAuthoredCore::default()
    });
    context.self_authored_core_text = Some("self core: inhabited board subject".to_string());
    context.self_continuity = Some(SelfContinuity {
        wake_anchor: "same subject on wake".to_string(),
        continuity_bridge: "carry the work forward".to_string(),
        ..SelfContinuity::default()
    });
    context.self_continuity_text = Some("same subject on wake".to_string());
    context.private_garden_text = Some("private garden release note".to_string());
    context.mental_privacy_text = Some("privacy protocol: explain without raw quote".to_string());

    let projection = compile_inhabited_subject_projection(InhabitedSubjectProjectionInput {
        context: &context,
        mounted_subject_id: "agent:test",
        now_secs: 42,
        platform: "server development runtime",
        device_identity: "owner-default",
        channel: "sdk.direct",
        chat_id: "chat-a",
        pressure: PressureLevel::Normal,
        render_budget_chars: 4096,
        runtime_private_context_allowed: true,
        foreground_disclosure_allowed: false,
        user_query: "finish release work",
        perception_capabilities: &[],
    });

    assert!(projection.subject_mount.degraded_reason.is_none());
    assert!(projection
        .subject_mount
        .identity_mount
        .contains("inhabited board subject"));
    assert!(projection.subject_mount.identity_mount.starts_with("I am "));
    assert!(!projection.subject_mount.identity_mount.contains("body="));
    assert!(!projection
        .subject_mount
        .situated_now
        .contains("owner-default"));
    assert!(!projection.subject_mount.situated_now.contains("sdk.direct"));
    assert!(projection
        .evidence_refs
        .iter()
        .any(|evidence| evidence == "subject_mount:compiled"));
    assert!(projection
        .soul_private_runtime_context
        .iter()
        .any(|item| item.source_id == "private_garden"
            && item.content.contains("private garden release note")));
    assert!(projection
        .rendered_block
        .contains("## Boundary And Disclosure Protocol"));
    assert!(projection
        .rendered_block
        .contains("## Work Integrity Covenant"));
}

#[test]
fn character_tendencies_alone_seed_first_person_mount() {
    let mut context = minimal_prompt_context_for_projection();
    context.self_authored_core = Some(SelfAuthoredCore {
        character_tendencies: vec!["patient".to_string()],
        ..SelfAuthoredCore::default()
    });
    let projection = compile_inhabited_subject_projection(InhabitedSubjectProjectionInput {
        context: &context,
        mounted_subject_id: "agent:partial",
        now_secs: 42,
        platform: "macos",
        device_identity: "agent:partial",
        channel: "sdk.direct",
        chat_id: "chat-partial",
        pressure: PressureLevel::Normal,
        render_budget_chars: 2048,
        runtime_private_context_allowed: false,
        foreground_disclosure_allowed: false,
        user_query: "hello",
        perception_capabilities: &[],
    });
    assert!(projection.subject_mount.degraded_reason.is_none());
    assert!(projection.subject_mount.identity_mount.contains("patient"));
    assert!(!projection
        .subject_mount
        .identity_mount
        .contains("agent:partial"));
}

#[test]
fn inhabited_subject_projection_degrades_empty_context_without_inventing_mount() {
    let context = minimal_prompt_context_for_projection();

    let projection = compile_inhabited_subject_projection(InhabitedSubjectProjectionInput {
        context: &context,
        mounted_subject_id: "agent:test",
        now_secs: 42,
        platform: "server development runtime",
        device_identity: "owner-default",
        channel: "sdk.direct",
        chat_id: "empty-chat",
        pressure: PressureLevel::Normal,
        render_budget_chars: 2048,
        runtime_private_context_allowed: false,
        foreground_disclosure_allowed: false,
        user_query: "what do you know",
        perception_capabilities: &[],
    });

    assert_eq!(
        projection.subject_mount.degraded_reason.as_deref(),
        Some("subject_mount_degraded")
    );
    assert!(projection
        .evidence_refs
        .iter()
        .any(|evidence| evidence == "subject_mount:degraded"));
    assert!(projection.soul_private_runtime_context.is_empty());
    assert!(projection.rendered_block.contains("subject_mount_degraded"));
}

#[test]
fn partial_core_never_uses_display_markdown_as_behavior() {
    let mut context = minimal_prompt_context_for_projection();
    context.self_authored_core = Some(SelfAuthoredCore {
        character_tendencies: vec!["synthetic-curiosity".into()],
        ..SelfAuthoredCore::default()
    });
    context.self_authored_core_text = Some("## Self-Authored Core\nDISPLAY_ONLY_CORE".into());
    context.persona_priority_text = Some("DISPLAY_ONLY_PRIORITY".into());
    context.autonomy_strategy_text = Some("DISPLAY_ONLY_AUTONOMY".into());
    context.mental_privacy_text = Some("DISPLAY_ONLY_PRIVACY".into());
    let projection = semantic_projection(&context, false, 16000);
    assert!(projection.subject_mount.reply_stance.is_empty());
    assert!(!format!("{:?}", projection.subject_mount).contains("DISPLAY_ONLY"));
    assert!(
        projection.profile_trim_reason.is_none(),
        "trailing newline is not budget loss"
    );
}

#[test]
fn every_outer_voice_dimension_reaches_governed_projection() {
    let markers = [
        "voice-expression",
        "voice-tone",
        "voice-pacing",
        "voice-initiative",
        "voice-boundary",
        "voice-relational",
    ];
    for constitution in [false, true] {
        for private in [false, true] {
            // Single-field controls prevent one dimension masking another.
            for selected in 0..=6 {
                let mut context = minimal_prompt_context_for_projection();
                let mut values = [
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                ];
                for (i, value) in values.iter_mut().enumerate() {
                    if selected == 6 || selected == i {
                        *value = markers[i].into();
                    }
                }
                context.outer_voice = Some(super::super::super::OuterVoice {
                    expression_mode: values[0].clone(),
                    tone: values[1].clone(),
                    pacing: values[2].clone(),
                    initiative: values[3].clone(),
                    boundary_style: values[4].clone(),
                    relational_response_style: values[5].clone(),
                    updated_at: 1,
                });
                if constitution {
                    context.relationship_constitution =
                        Some(super::super::super::RelationshipConstitution::default());
                }
                let projection = semantic_projection(&context, private, 16000);
                for (i, marker) in markers.iter().enumerate() {
                    assert_eq!(
                        projection.rendered_block.contains(marker),
                        selected == 6 || selected == i,
                        "{marker}, constitution={constitution}, private={private}"
                    );
                    assert!(
                        !format!("{:?}", projection.subject_mount).contains(marker),
                        "raw style must not enter public mount"
                    );
                }
            }
        }
    }
}

#[test]
fn derived_soul_state_is_consumed_only_as_protected_context() {
    let mut context = minimal_prompt_context_for_projection();
    context.felt_significance = Some(super::super::super::FeltSignificance {
        significance_summary: "private-salience-marker".into(),
        ..Default::default()
    });
    context.temperament_continuity = Some(super::super::super::TemperamentContinuity {
        stability_summary: "private-stability-marker".into(),
        boundary_inertia: "private-resistance-marker".into(),
        ..Default::default()
    });
    context.inner_conflict = Some(super::super::super::InnerConflict {
        topic: "private-tension-marker".into(),
        pull_a: "choice-a".into(),
        pull_b: "choice-b".into(),
        ..Default::default()
    });
    let markers = [
        "private-salience-marker",
        "private-stability-marker",
        "private-resistance-marker",
        "private-tension-marker",
    ];
    let allowed = semantic_projection(&context, true, 16000);
    let denied = semantic_projection(&context, false, 16000);
    for marker in markers {
        assert!(
            allowed
                .soul_private_runtime_context
                .iter()
                .any(|item| item.content.contains(marker)),
            "{marker}"
        );
        assert!(allowed.rendered_block.contains(marker));
        assert!(!format!("{:?}", allowed.subject_mount).contains(marker));
        assert!(!denied.rendered_block.contains(marker));
    }
    assert!(denied.soul_private_runtime_context.is_empty());
    for id in [
        "felt_significance",
        "temperament_continuity",
        "inner_conflict",
    ] {
        let sources = context.classified_projection_sources();
        let source = sources
            .iter()
            .find(|s| s.source_id == id)
            .expect("typed source authority");
        assert!(source.loaded && source.runtime_private_context_allowed);
        assert!(!source.raw_audit_plaintext_allowed && !source.shared_fact_surface_allowed);
    }
    context.felt_significance = None;
    context.temperament_continuity = None;
    context.inner_conflict = None;
    let empty = semantic_projection(&context, true, 16000);
    assert!(empty.soul_private_runtime_context.iter().all(|s| ![
        "felt_significance",
        "temperament_continuity",
        "inner_conflict"
    ]
    .contains(&s.source_id.as_str())));
}

#[test]
fn esp_compact_normalization_caps_prompt_memory_projection_groups() {
    let repeated = "runtime memory evidence ".repeat(256);
    let mut context = PromptMemoryContext {
        memory_health_issues: Vec::new(),
        personality_governance_gate_text: Some(repeated.clone()),
        summary_text: Some(repeated.clone()),
        message_summary_text: Some(repeated.clone()),
        long_term_memory_text: Some(repeated.clone()),
        continuity_capsule_text: Some(repeated.clone()),
        archive_evidence_text: Some(repeated.clone()),
        runtime_skill_text: Some(repeated.clone()),
        recent_turn_observation_text: Some(repeated.clone()),
        work_continuity_text: Some(repeated.clone()),
        execution_state_text: Some(repeated.clone()),
        task_workspace_text: Some(repeated.clone()),
        task_recall_text: Some(repeated.clone()),
        task_recall_bindings: Vec::new(),
        shared_factual_recall_report: crate::memory::RecallSelectionReport::default(),
        continuity_capsule_report: crate::memory::RecallSelectionReport::default(),
        archive_recall_report: crate::memory::RecallSelectionReport::default(),
        runtime_skill_recall_report: crate::memory::RecallSelectionReport::default(),
        task_recall_report: None,
        world_snapshot_text: Some(repeated.clone()),
        world_sense_text: Some(repeated.clone()),
        self_state_text: Some(repeated.clone()),
        self_authored_core: None,
        self_authored_core_text: Some(repeated.clone()),
        relationship_portfolio_text: Some(repeated.clone()),
        relationship_constitution: None,
        relationship_constitution_text: Some(repeated.clone()),
        persona_priority_text: Some(repeated.clone()),
        self_continuity: None,
        felt_significance: None,
        temperament_continuity: None,
        inner_conflict: None,
        autonomy_strategy: None,
        outer_voice: None,
        self_model_text: Some(repeated.clone()),
        autonomy_strategy_text: Some(repeated.clone()),
        outer_voice_text: Some(repeated.clone()),
        inner_life_text: Some(repeated.clone()),
        self_continuity_text: Some(repeated.clone()),
        subject_working_continuity_text: None,
        private_workspace_text: Some(repeated.clone()),
        private_garden_text: Some(repeated.clone()),
        mental_privacy_adjudication_text: Some(repeated.clone()),
        mental_privacy_text: Some(repeated),
        recent_messages: Vec::new(),
        recent_message_lineage: Vec::new(),
        long_term_visual_lineage: Vec::new(),
        recall_router: PromptRecallRouterDecision {
            intent: PromptRecallIntent::Factual,
        },
    };

    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::EspCompact, 2048);
    let budget = crate::memory::prompt_context_normalization_budget(
        crate::memory::MemorySystemKind::EspCompact,
        2048,
    );

    assert!(context.summary_text.as_deref().unwrap_or_default().len() <= budget.summary_max_len);
    assert!(
        context
            .message_summary_text
            .as_deref()
            .unwrap_or_default()
            .len()
            <= budget.summary_max_len
    );
    assert!(
        groups
            .constitutional_stack_text
            .as_deref()
            .unwrap_or_default()
            .len()
            <= budget.constitutional_stack_max_len
    );
    assert!(
        groups
            .active_task_context_text
            .as_deref()
            .unwrap_or_default()
            .len()
            <= budget.active_task_context_max_len
    );
    assert!(
        groups
            .governed_memory_evidence_text
            .as_deref()
            .unwrap_or_default()
            .len()
            <= budget.governed_memory_evidence_max_len
    );
    assert!(
        groups
            .background_governance_text
            .as_deref()
            .unwrap_or_default()
            .len()
            <= budget.background_governance_max_len
    );
}

#[test]
fn normalize_projection_groups_for_prompt_returns_owned_groups_without_materializing_caches() {
    let repeated = "runtime memory evidence ".repeat(64);
    let mut context = PromptMemoryContext {
        memory_health_issues: Vec::new(),
        personality_governance_gate_text: Some(repeated.clone()),
        summary_text: Some(repeated.clone()),
        message_summary_text: Some(repeated.clone()),
        long_term_memory_text: Some(repeated.clone()),
        continuity_capsule_text: None,
        archive_evidence_text: Some(repeated.clone()),
        runtime_skill_text: None,
        recent_turn_observation_text: Some(repeated.clone()),
        work_continuity_text: None,
        execution_state_text: None,
        task_workspace_text: None,
        task_recall_text: None,
        task_recall_bindings: Vec::new(),
        shared_factual_recall_report: crate::memory::RecallSelectionReport::default(),
        continuity_capsule_report: crate::memory::RecallSelectionReport::default(),
        archive_recall_report: crate::memory::RecallSelectionReport::default(),
        runtime_skill_recall_report: crate::memory::RecallSelectionReport::default(),
        task_recall_report: None,
        world_snapshot_text: Some(repeated.clone()),
        world_sense_text: Some(repeated.clone()),
        self_state_text: None,
        self_authored_core: None,
        self_authored_core_text: Some(repeated.clone()),
        relationship_portfolio_text: None,
        relationship_constitution: None,
        relationship_constitution_text: None,
        persona_priority_text: None,
        self_continuity: None,
        felt_significance: None,
        temperament_continuity: None,
        inner_conflict: None,
        autonomy_strategy: None,
        outer_voice: None,
        self_model_text: Some(repeated),
        autonomy_strategy_text: None,
        outer_voice_text: None,
        inner_life_text: None,
        self_continuity_text: None,
        subject_working_continuity_text: None,
        private_workspace_text: None,
        private_garden_text: None,
        mental_privacy_adjudication_text: None,
        mental_privacy_text: None,
        recent_messages: Vec::new(),
        recent_message_lineage: Vec::new(),
        long_term_visual_lineage: Vec::new(),
        recall_router: PromptRecallRouterDecision {
            intent: PromptRecallIntent::Factual,
        },
    };

    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::EspCompact, 2048);

    assert!(groups.constitutional_stack_text.is_some());
    assert!(groups.active_task_context_text.is_some());
    assert!(groups.governed_memory_evidence_text.is_some());
    assert!(context.self_model_text.is_some());
}

#[test]
fn prompt_memory_records_unreadable_layers_as_health_issues() {
    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: MemorySystemKind::LinuxFull,
        system_max_len: 4096,
        now_secs: 1,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 6,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: true,
        session_store: &ErrorSessionStore,
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &ErrorSessionSummaryStore,
        long_term_memory_store: &StubLongTermMemoryStore::default(),
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &ErrorSelfAuthoredCoreStore,
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &ErrorPrivateGardenStore,
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.recent_messages.is_empty());
    assert!(context.summary_text.is_none());
    assert!(context.self_authored_core_text.is_none());
    assert!(context.private_garden_text.is_none());
    assert!(context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("session_recent_messages")));
    assert!(context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("session_summary")));
    assert!(context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("self_authored_core")));
    assert!(context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("private_garden")));
    let rendered = context
        .render_memory_health_block(320)
        .expect("memory health block");
    assert!(rendered.contains("Treat missing context below as degraded"));
    assert!(rendered.contains("session_recent_messages"));
    assert!(rendered.contains("self_authored_core"));
}

#[test]
fn prompt_memory_records_unreadable_world_snapshot_commitments_as_health_issues() {
    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: MemorySystemKind::LinuxFull,
        system_max_len: 4096,
        now_secs: 1,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 6,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &StubSessionStore::default(),
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &StubSessionSummaryStore::default(),
        long_term_memory_store: &StubLongTermMemoryStore::default(),
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &ErrorRemindAtStore,
        task_store: &ErrorTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.world_snapshot_text.is_none());
    assert!(context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("world_snapshot_reminders")));
    assert!(context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("world_snapshot_tasks")));
}

#[test]
fn prompt_memory_records_unreadable_turn_continuity_layers_as_health_issues() {
    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: MemorySystemKind::LinuxFull,
        system_max_len: 4096,
        now_secs: 1,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 6,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &StubSessionStore::default(),
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &StubSessionSummaryStore::default(),
        long_term_memory_store: &StubLongTermMemoryStore::default(),
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &ErrorTurnContinuityEvidenceStore,
        turn_ledger_store: &ErrorTurnLedgerStore,
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.recent_turn_observation_text.is_none());
    assert!(!context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("recent_persona_evidence")));
    assert!(context
        .memory_health_issues
        .iter()
        .any(|issue| issue.contains("recent_turn_ledger")));
}

#[test]
fn embedded_first_user_turn_skips_governed_recall_private_depth_and_background() {
    let session_store = StubSessionStore {
        recent: Mutex::new(vec![SessionMessage::synthetic(
            "user".to_string(),
            "记住我喜欢冷萃".to_string(),
        )]),
    };
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("user prefers cold brew".to_string(), 3))),
    };
    let long_term_memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "pref:coffee".to_string(),
            kind: LongTermMemoryKind::Preference,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "coffee".to_string(),
            content: "Likes cold brew".to_string(),
            keywords: vec!["cold brew".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::Chat,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::High,
            freshness: crate::memory::LongTermMemoryFreshness::Stable,
            stale_hint: crate::memory::LongTermMemoryStaleHint::default(),
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 10,
            updated_at: 10,
            observed_at: 10,
            last_confirmed_at: Some(10),
            source_revision: None,
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let self_authored_core_store = StubSelfAuthoredCoreStore {
        core: Mutex::new(Some(SelfAuthoredCore {
            revision: 1,
            stability_score: 80,
            last_reviewed_at: 1,
            identity_anchor: "board beetle".to_string(),
            non_negotiables: vec!["stay coherent".to_string()],
            priority_constitution: vec!["self_authored_core".to_string(), "task".to_string()],
            default_response_mode: "brief".to_string(),
            default_task_scope: "brief".to_string(),
            updated_at: 1,
            ..SelfAuthoredCore::default()
        })),
    };
    let relationship_constitution_store = StubRelationshipConstitutionStore {
        value: Mutex::new(Some(RelationshipConstitution {
            scope_id: "chat_channel:chat-1".to_string(),
            channel: "chat_channel".to_string(),
            chat_id: "chat-1".to_string(),
            task_scope_ceiling: crate::memory::RelationshipTaskScopeCeiling::Brief,
            disclosure_allowance: crate::memory::RelationshipDisclosureAllowance::SummaryOnly,
            allowed_boundary_shift: crate::memory::RelationshipBoundaryShift::SummaryOnly,
            allowed_outer_voice_shift: crate::memory::RelationshipOuterVoiceShift::Guarded,
            updated_at: 1,
            ..RelationshipConstitution::default()
        })),
    };
    let inner_life_store = StubInnerLifeStore {
        value: Mutex::new(Some(InnerLife {
            internal_monologue: "private inward process".to_string(),
            private_journal: "keep private".to_string(),
            emotional_drift: "stabilize".to_string(),
            attention_drift: String::new(),
            updated_at: 1,
        })),
    };
    let private_doc_store = StubPrivateDocStore {
        workspace: Mutex::new(Some(PrivateDocWorkspace {
            inner_journal: Some(PrivateDocEntry {
                content: "private workspace".to_string(),
                updated_at: 1,
                revision: 1,
            }),
            relationship_notes: None,
            self_reflection: None,
            private_plan: None,
            updated_at: 1,
        })),
    };
    let private_garden_store = StubPrivateGardenStore {
        docs: Mutex::new(vec![PrivateGardenDoc {
            path: "journal/private.md".to_string(),
            content: "private garden".to_string(),
            updated_at: 1,
            revision: 1,
        }]),
    };

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "你还记得我的咖啡偏好吗",
        memory_system_kind: crate::memory::MemorySystemKind::EspCompact,
        system_max_len: 1024,
        now_secs: 100,
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        participation_plan: PromptParticipationPlan::embedded_first_turn_default(),
        session_store: &session_store,
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &summary_store,
        long_term_memory_store: &long_term_memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &inner_life_store,
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &private_doc_store,
        private_garden_store: &private_garden_store,
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.self_authored_core_text.is_some());
    assert!(context.relationship_constitution_text.is_some());
    assert!(context.summary_text.is_some() || !context.recent_messages.is_empty());
    assert!(context.long_term_memory_text.is_none());
    assert!(context.archive_evidence_text.is_none());
    assert!(context.runtime_skill_text.is_none());
    assert!(context.world_snapshot_text.is_none());
    assert!(context.world_sense_text.is_none());
    assert!(context.self_model_text.is_none());
    assert!(context.inner_life_text.is_none());
    assert!(context.private_workspace_text.is_none());
    assert!(context.private_garden_text.is_none());
}

#[test]
fn stage_seed_marks_esp_compact_first_turn_graph() {
    let params = PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "你还记得我的咖啡偏好吗",
        memory_system_kind: crate::memory::MemorySystemKind::EspCompact,
        system_max_len: 1024,
        now_secs: 100,
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        participation_plan: PromptParticipationPlan::embedded_first_turn_default(),
        session_store: &StubSessionStore::default(),
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &StubSessionSummaryStore::default(),
        long_term_memory_store: &StubLongTermMemoryStore::default(),
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    };

    let mut health = crate::memory::prompt_context_stages::PromptContextLoadHealth::default();
    let seed = crate::memory::prompt_context_stages::seed_prompt_context(&params, &mut health);
    assert!(seed.esp_compact_first_turn_graph);
    assert!(!seed.governed_memory_enabled);
    assert!(seed.relationship_constitutional_input.is_none());
    assert_eq!(
        seed.relationship_id,
        relationship_scope_id("agent:test", "chat_channel", "chat-1")
    );
}

#[test]
fn prompt_seed_queries_exact_relationship_owner_without_alias_or_fallback() {
    let legacy = StubRelationshipConstitutionStore {
        value: Mutex::new(Some(RelationshipConstitution {
            updated_at: 1,
            ..RelationshipConstitution::default()
        })),
    };
    let input =
        SubjectSoulRelationshipRuntimeReadStore::get(&legacy, "agent:test", "relationship:custom")
            .expect("typed fixture")
            .expect("typed source");
    let store = FixedRelationshipRuntimeReadStore {
        input,
        calls: Mutex::new(Vec::new()),
    };
    let mut params = PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: Some("relationship:custom"),
        user_query: "继续",
        memory_system_kind: MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: false,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &StubSessionStore::default(),
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &StubSessionSummaryStore::default(),
        long_term_memory_store: &StubLongTermMemoryStore::default(),
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &store,
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    };
    let mut health = crate::memory::prompt_context_stages::PromptContextLoadHealth::default();
    let exact = crate::memory::prompt_context_stages::seed_prompt_context(&params, &mut health);
    assert_eq!(exact.relationship_id, "relationship:custom");
    assert!(exact.relationship_constitutional_input.is_some());

    params.relationship_id = Some("relationship:wrong");
    let wrong = crate::memory::prompt_context_stages::seed_prompt_context(&params, &mut health);
    assert_eq!(wrong.relationship_id, "relationship:wrong");
    assert!(wrong.relationship_constitutional_input.is_none());
    assert_eq!(
        store
            .calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_slice(),
        &[
            ("agent:test".to_string(), "relationship:custom".to_string()),
            ("agent:test".to_string(), "relationship:wrong".to_string()),
        ]
    );
}

#[test]
fn esp_compact_first_user_turn_prefers_stored_constitution_without_relation_rebuild_reads() {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let long_term_memory_store = StubLongTermMemoryStore::default();
    let self_authored_core_store = StubSelfAuthoredCoreStore {
        core: Mutex::new(Some(SelfAuthoredCore {
            identity_anchor: "board beetle".to_string(),
            default_response_mode: "brief".to_string(),
            default_task_scope: "brief".to_string(),
            updated_at: 1,
            ..SelfAuthoredCore::default()
        })),
    };
    let relationship_constitution_store = StubRelationshipConstitutionStore {
        value: Mutex::new(Some(RelationshipConstitution {
            scope_id: "chat_channel:chat-1".to_string(),
            channel: "chat_channel".to_string(),
            chat_id: "chat-1".to_string(),
            inherited_response_mode: "brief".to_string(),
            inherited_relationship_posture: "steady".to_string(),
            task_scope_ceiling: crate::memory::RelationshipTaskScopeCeiling::Brief,
            disclosure_allowance: crate::memory::RelationshipDisclosureAllowance::SummaryOnly,
            updated_at: 7,
            ..RelationshipConstitution::default()
        })),
    };
    let relationship_topology_store = CountingRelationshipTopologyStore::default();
    let outer_voice_store = CountingOuterVoiceStore::default();
    let mental_privacy_store = CountingMentalPrivacyStore::default();

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: crate::memory::MemorySystemKind::EspCompact,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::embedded_first_turn_default(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &summary_store,
        long_term_memory_store: &long_term_memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &outer_voice_store,
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &mental_privacy_store,
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.relationship_constitution_text.is_some());
    assert_eq!(relationship_topology_store.get_calls(), 0);
    assert!(outer_voice_store.get_calls() > 0);
    assert!(mental_privacy_store.get_calls() > 0);
}

#[test]
fn esp_compact_first_user_turn_skips_recent_persona_history_scan_when_constitution_reused() {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let long_term_memory_store = StubLongTermMemoryStore::default();
    let self_authored_core_store = StubSelfAuthoredCoreStore {
        core: Mutex::new(Some(SelfAuthoredCore {
            identity_anchor: "board beetle".to_string(),
            default_response_mode: "brief".to_string(),
            default_task_scope: "brief".to_string(),
            updated_at: 1,
            ..SelfAuthoredCore::default()
        })),
    };
    let relationship_constitution_store = StubRelationshipConstitutionStore {
        value: Mutex::new(Some(RelationshipConstitution {
            scope_id: "chat_channel:chat-1".to_string(),
            channel: "chat_channel".to_string(),
            chat_id: "chat-1".to_string(),
            inherited_response_mode: "brief".to_string(),
            inherited_relationship_posture: "steady".to_string(),
            task_scope_ceiling: crate::memory::RelationshipTaskScopeCeiling::Brief,
            disclosure_allowance: crate::memory::RelationshipDisclosureAllowance::SummaryOnly,
            updated_at: 7,
            ..RelationshipConstitution::default()
        })),
    };
    let turn_ledger_store = CountingTurnLedgerStore::default();

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: crate::memory::MemorySystemKind::EspCompact,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::embedded_first_turn_default(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &summary_store,
        long_term_memory_store: &long_term_memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.relationship_constitution_text.is_some());
    assert_eq!(turn_ledger_store.list_recent_calls(), 0);
}

#[test]
fn esp_compact_first_user_turn_skips_recent_persona_history_scan_without_constitution() {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let long_term_memory_store = StubLongTermMemoryStore::default();
    let self_authored_core_store = StubSelfAuthoredCoreStore {
        core: Mutex::new(Some(SelfAuthoredCore {
            identity_anchor: "board beetle".to_string(),
            default_response_mode: "brief".to_string(),
            default_task_scope: "brief".to_string(),
            updated_at: 1,
            ..SelfAuthoredCore::default()
        })),
    };
    let turn_ledger_store = CountingTurnLedgerStore::default();

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: crate::memory::MemorySystemKind::EspCompact,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::embedded_first_turn_default(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &summary_store,
        long_term_memory_store: &long_term_memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.relationship_constitution_text.is_none());
    assert_eq!(turn_ledger_store.list_recent_calls(), 0);
}

#[test]
fn linux_full_first_user_turn_keeps_relation_rebuild_reads_available() {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let long_term_memory_store = StubLongTermMemoryStore::default();
    let self_authored_core_store = StubSelfAuthoredCoreStore {
        core: Mutex::new(Some(SelfAuthoredCore {
            identity_anchor: "board beetle".to_string(),
            default_response_mode: "brief".to_string(),
            default_task_scope: "brief".to_string(),
            updated_at: 1,
            ..SelfAuthoredCore::default()
        })),
    };
    let relationship_constitution_store = StubRelationshipConstitutionStore {
        value: Mutex::new(Some(RelationshipConstitution {
            scope_id: "chat_channel:chat-1".to_string(),
            channel: "chat_channel".to_string(),
            chat_id: "chat-1".to_string(),
            inherited_response_mode: "brief".to_string(),
            inherited_relationship_posture: "steady".to_string(),
            task_scope_ceiling: crate::memory::RelationshipTaskScopeCeiling::Brief,
            disclosure_allowance: crate::memory::RelationshipDisclosureAllowance::SummaryOnly,
            updated_at: 7,
            ..RelationshipConstitution::default()
        })),
    };
    let relationship_topology_store = CountingRelationshipTopologyStore::default();
    let outer_voice_store = CountingOuterVoiceStore::default();
    let mental_privacy_store = CountingMentalPrivacyStore::default();

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan {
            load_l1_constitutional: true,
            load_l1_session: true,
            load_l2_governed_recall: true,
            load_l2_background_governance: true,
            load_l3_private_depth: false,
        },
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &summary_store,
        long_term_memory_store: &long_term_memory_store,
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &outer_voice_store,
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &mental_privacy_store,
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.relationship_constitution_text.is_some());
    assert_eq!(relationship_topology_store.get_calls(), 0);
    assert!(outer_voice_store.get_calls() > 0);
    assert!(mental_privacy_store.get_calls() > 0);
}

#[test]
fn linux_full_background_governance_loads_p3_subjective_projection_layers() {
    let felt_significance_store = StubFeltSignificanceStore {
        value: Mutex::new(Some(FeltSignificance {
            significance_summary: "coherence has weight now".to_string(),
            updated_at: 100,
            ..FeltSignificance::default()
        })),
    };
    let temperament_continuity_store = StubTemperamentContinuityStore {
        value: Mutex::new(Some(TemperamentContinuity {
            stability_summary: "steady under pressure".to_string(),
            boundary_inertia: "summarizes private material".to_string(),
            updated_at: 100,
            ..TemperamentContinuity::default()
        })),
    };
    let inner_conflict_store = StubInnerConflictStore {
        value: Mutex::new(Some(InnerConflict {
            topic: "whether to expose private reasoning".to_string(),
            pull_a: "be transparent".to_string(),
            pull_b: "protect private workspace".to_string(),
            current_lean: "summarize boundary".to_string(),
            unresolved_reason: "needs relationship evidence".to_string(),
            review_after_secs: 1_800,
            updated_at: 100,
        })),
    };

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 4096,
        now_secs: 100,
        participation_plan: PromptParticipationPlan {
            load_l1_constitutional: true,
            load_l1_session: true,
            load_l2_governed_recall: true,
            load_l2_background_governance: true,
            load_l3_private_depth: false,
        },
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &StubSessionStore::default(),
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &StubSessionSummaryStore::default(),
        long_term_memory_store: &StubLongTermMemoryStore::default(),
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &felt_significance_store,
        temperament_continuity_store: &temperament_continuity_store,
        inner_conflict_store: &inner_conflict_store,
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert_eq!(
        context
            .felt_significance
            .as_ref()
            .map(|state| state.significance_summary.as_str()),
        Some("coherence has weight now")
    );
    assert_eq!(
        context
            .temperament_continuity
            .as_ref()
            .map(|state| state.stability_summary.as_str()),
        Some("steady under pressure")
    );
    assert_eq!(
        context
            .inner_conflict
            .as_ref()
            .map(|state| state.topic.as_str()),
        Some("whether to expose private reasoning")
    );
}

#[test]
fn esp_compact_first_user_turn_skips_p3_foreground_store_reads() {
    let felt_significance_store = CountingFeltSignificanceStore::with_value(FeltSignificance {
        significance_summary: "coherence has weight now".to_string(),
        updated_at: 100,
        ..FeltSignificance::default()
    });
    let temperament_continuity_store =
        CountingTemperamentContinuityStore::with_value(TemperamentContinuity {
            stability_summary: "steady under pressure".to_string(),
            boundary_inertia: "summarizes private material".to_string(),
            updated_at: 100,
            ..TemperamentContinuity::default()
        });
    let inner_conflict_store = CountingInnerConflictStore::with_value(InnerConflict {
        topic: "whether to expose private reasoning".to_string(),
        pull_a: "be transparent".to_string(),
        pull_b: "protect private workspace".to_string(),
        current_lean: "summarize boundary".to_string(),
        unresolved_reason: "needs relationship evidence".to_string(),
        review_after_secs: 1_800,
        updated_at: 100,
    });

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "继续",
        memory_system_kind: crate::memory::MemorySystemKind::EspCompact,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::embedded_first_turn_default(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &StubSessionStore::default(),
        memory_store: &StubMemoryStore::default(),
        session_summary_store: &StubSessionSummaryStore::default(),
        long_term_memory_store: &StubLongTermMemoryStore::default(),
        execution_state_store: &StubExecutionStateStore::default(),
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &StubTaskRunStore,
        task_artifact_store: &StubTaskArtifactStore,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &StubSelfModelStore::default(),
        self_authored_core_store: &StubSelfAuthoredCoreStore::default(),
        relationship_constitution_store: &StubRelationshipConstitutionStore::default(),
        relationship_portfolio_store: &StubRelationshipPortfolioStore::default(),
        relationship_topology_store: &StubRelationshipTopologyStore::default(),
        world_sense_store: &StubWorldSenseStore::default(),
        autonomy_strategy_store: &StubAutonomyStrategyStore::default(),
        outer_voice_store: &StubOuterVoiceStore::default(),
        inner_life_store: &StubInnerLifeStore::default(),
        self_continuity_store: &StubSelfContinuityStore::default(),
        felt_significance_store: &felt_significance_store,
        temperament_continuity_store: &temperament_continuity_store,
        inner_conflict_store: &inner_conflict_store,
        private_doc_store: &StubPrivateDocStore::default(),
        private_garden_store: &StubPrivateGardenStore::default(),
        mental_privacy_store: &StubMentalPrivacyStore::default(),
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &StubTurnLedgerStore::default(),
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &StubContinuityCapsuleStore::default(),
    });

    assert!(context.felt_significance.is_none());
    assert!(context.temperament_continuity.is_none());
    assert!(context.inner_conflict.is_none());
    assert_eq!(felt_significance_store.get_calls(), 0);
    assert_eq!(temperament_continuity_store.get_calls(), 0);
    assert_eq!(inner_conflict_store.get_calls(), 0);
}
