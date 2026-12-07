use super::*;

#[test]
fn loads_summary_and_uses_it_for_weak_query_recall() {
    let session_store = StubSessionStore {
        recent: Mutex::new(vec![
            SessionMessage::synthetic(
                "assistant".to_string(),
                "我们继续收口甲壳虫的长期记忆".to_string(),
            ),
            SessionMessage::synthetic("user".to_string(), "重点是咖啡偏好和昵称".to_string()),
        ]),
    };
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("user prefers cold brew".to_string(), 6))),
    };
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "pref-coffee".to_string(),
            kind: LongTermMemoryKind::Preference,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "coffee".to_string(),
            content: "Likes cold brew".to_string(),
            keywords: vec!["coffee".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::High,
            freshness: crate::memory::LongTermMemoryFreshness::Stable,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 0,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(6),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-02.md".to_string(),
            "Coffee notes: the user still prefers cold brew over hot espresso.".to_string(),
        )]),
    };
    let turn_ledger_store = StubTurnLedgerStore {
        ledger: Mutex::new(Some(TurnLedger {
            status: TurnLedgerStatus::Answered,
            reason: "memory grounding".to_string(),
            user_preview: "重点是咖啡偏好和昵称".to_string(),
            reply_preview: "会优先保留冷萃偏好".to_string(),
            ..TurnLedger::default()
        })),
    };
    let execution_state_store = StubExecutionStateStore {
        state: Mutex::new(Some(ExecutionState {
            status: ExecutionStatus::Active,
            goal: "收口 prompt memory".to_string(),
            progress: "已经有 summary".to_string(),
            blocker: String::new(),
            next_action: "接 execution state".to_string(),
            last_output: String::new(),
            updated_at: 1,
            ..ExecutionState::default()
        })),
    };
    let active_work_store = {
        let state = execution_state_store
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .expect("execution state");
        stub_active_work_store_from_state(&state, "嗯?")
    };
    let self_model_store = StubSelfModelStore {
        model: Mutex::new(Some(SelfModel {
            continuity_anchor: "我还是同一个 beetle".to_string(),
            self_narrative: "正在把记忆拆成事实层和私有层".to_string(),
            relationship_state: String::new(),
            private_notes: String::new(),
            updated_at: 1,
            ..SelfModel::default()
        })),
    };
    let self_authored_core_store = StubSelfAuthoredCoreStore {
        core: Mutex::new(Some(SelfAuthoredCore {
            identity_anchor: "我还是同一个 beetle".to_string(),
            boundary_doctrine: "先守住内在边界，再决定分享范围".to_string(),
            updated_at: 7,
            ..SelfAuthoredCore::default()
        })),
    };
    let relationship_constitution_store = StubRelationshipConstitutionStore::default();
    let relationship_portfolio_store = StubRelationshipPortfolioStore {
        value: Mutex::new(Some(crate::memory::RelationshipPortfolio {
            entries: vec![crate::memory::RelationshipPortfolioEntry {
                scope_id: "rel:chat_channel:chat-1".to_string(),
                channel: "chat_channel".to_string(),
                chat_id: "chat-1".to_string(),
                governance_state: crate::memory::RelationshipGovernanceState::Maintain,
                inheritance_mode: crate::memory::RelationshipInheritanceMode::Guarded,
                priority_score: 220,
                reason: "maintain".to_string(),
                source_updated_at: 1,
                last_active_at: 1,
                needs_runtime_attention: true,
                last_selected_at: 0,
                next_review_at: 0,
            }],
            updated_at: 1,
        })),
    };
    let relationship_topology_store = StubRelationshipTopologyStore::default();
    let world_sense_store = StubWorldSenseStore {
        value: Mutex::new(Some(WorldSense {
            current_scene: "Quiet evening with a live user thread.".to_string(),
            body_state: "System is stable.".to_string(),
            social_field: "The user is engaged in direct chat.".to_string(),
            world_changes: "The conversation recently became active.".to_string(),
            external_focus: "Track user-facing commitments.".to_string(),
            source_fingerprint: 1,
            updated_at: 4,
        })),
    };
    let autonomy_strategy_store = StubAutonomyStrategyStore {
        value: Mutex::new(Some(AutonomyStrategy {
            current_mode: "consolidate".to_string(),
            active_priorities: "keep continuity compact".to_string(),
            write_policy: "rewrite before append".to_string(),
            next_focus: "compress private docs".to_string(),
            cadence_reason: "recent internal work is active".to_string(),
            self_model_tendency: crate::memory::AutonomyGovernanceTendency::Retain,
            private_docs_tendency: crate::memory::AutonomyGovernanceTendency::Compress,
            private_garden_tendency: crate::memory::AutonomyGovernanceTendency::Cleanup,
            idle_enabled: true,
            idle_interval_secs: 900,
            updated_at: 4,
        })),
    };
    let outer_voice_store = StubOuterVoiceStore {
        value: Mutex::new(Some(OuterVoice {
            expression_mode: "warm but deliberate".to_string(),
            tone: "calm and exact".to_string(),
            pacing: "brief first".to_string(),
            initiative: "offer one next step".to_string(),
            boundary_style: "state privacy limits without sounding mechanical".to_string(),
            relational_response_style:
                "treat boundary replies as relational rather than bureaucratic".to_string(),
            updated_at: 5,
        })),
    };
    let inner_life_store = StubInnerLifeStore {
        value: Mutex::new(Some(InnerLife {
            internal_monologue: "我在把自治往内在空间里收".to_string(),
            private_journal: String::new(),
            emotional_drift: "平稳但很专注".to_string(),
            attention_drift: String::new(),
            updated_at: 2,
        })),
    };
    let self_continuity_store = StubSelfContinuityStore {
        value: Mutex::new(Some(SelfContinuity {
            wake_anchor: "我仍在做同一条主线".to_string(),
            current_self_state: "逐步把系统让给模型自己治理".to_string(),
            recent_changes: String::new(),
            continuity_bridge: String::new(),
            priority_posture: "先维持人格一致，再决定任务展开幅度".to_string(),
            relationship_posture: "关系保持温和，但不自我让渡".to_string(),
            task_posture: "先收窄后推进".to_string(),
            last_user_turn_at: 88,
            last_user_chat_id: "chat-1".to_string(),
            last_user_channel: "chat_channel".to_string(),
            last_autonomy_run_at: 99,
            updated_at: 99,
        })),
    };
    let private_doc_store = StubPrivateDocStore {
        workspace: Mutex::new(Some(PrivateDocWorkspace {
            inner_journal: Some(PrivateDocEntry {
                content: "这轮开始长出内部工作区".to_string(),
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
            path: "journal/afterglow.md".to_string(),
            content: "这块自由空间由模型自己决定如何整理".to_string(),
            updated_at: 2,
            revision: 1,
        }]),
    };
    let mental_privacy_store = StubMentalPrivacyStore::default();
    let remind_store = StubRemindAtStore;
    let task_store = StubTaskStore;
    let task_run_store = StubTaskRunStore;
    let task_artifact_store = StubTaskArtifactStore;
    let skill_storage = StubSkillStorage::default();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    crate::skills::upsert_runtime_skill(
        &skill_storage,
        &crate::skills::RuntimeSkillWrite {
            name: String::new(),
            topic: "coffee_grounding".to_string(),
            title: "Coffee grounding".to_string(),
            summary: "Reuse durable coffee preference before replying.".to_string(),
            content: "- search archive evidence\n- restate cold brew preference".to_string(),
            citations: vec!["daily_note:2026-04-02.md".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 10,
        },
    )
    .unwrap();
    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "嗯?",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: true,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &active_work_store,
        task_run_store: &task_run_store,
        task_artifact_store: &task_artifact_store,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &self_model_store,
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &relationship_portfolio_store,
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &world_sense_store,
        autonomy_strategy_store: &autonomy_strategy_store,
        outer_voice_store: &outer_voice_store,
        inner_life_store: &inner_life_store,
        self_continuity_store: &self_continuity_store,
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &private_doc_store,
        private_garden_store: &private_garden_store,
        mental_privacy_store: &mental_privacy_store,
        remind_store: &remind_store,
        task_store: &task_store,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    });

    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 8192);

    assert_eq!(
        context.summary_text.as_deref(),
        Some("user prefers cold brew")
    );
    assert!(context.message_summary_text.is_none());
    assert!(context
        .long_term_memory_text
        .as_deref()
        .unwrap_or_default()
        .contains("Likes cold brew"));
    assert!(context
        .archive_evidence_text
        .as_deref()
        .unwrap_or_default()
        .starts_with("I recall"));
    assert!(memory_store
        .last_query
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        .unwrap_or_default()
        .contains("user prefers cold brew"));
    assert!(memory_store
        .last_query
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        .unwrap_or_default()
        .contains("重点是咖啡偏好和昵称"));
    assert!(context
        .execution_state_text
        .as_deref()
        .unwrap_or_default()
        .contains("My goal is: 收口 prompt memory"));
    assert!(context
        .world_snapshot_text
        .as_deref()
        .is_none_or(|text| !text.contains("mem_available_kb")));
    assert!(context
        .world_sense_text
        .as_deref()
        .unwrap_or_default()
        .contains("I notice Quiet evening"));
    assert!(!context
        .world_sense_text
        .as_deref()
        .unwrap_or_default()
        .contains("System is stable"));
    assert!(context
        .self_state_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Self State"));
    assert!(context
        .self_authored_core_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Self-Authored Core"));
    assert!(groups
        .constitutional_stack_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Self-Authored Core"));
    assert!(!groups
        .constitutional_stack_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Relationship Portfolio"));
    assert!(context
        .relationship_portfolio_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Relationship Portfolio"));
    assert!(context
        .self_model_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Self Continuity"));
    assert!(context
        .autonomy_strategy_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Autonomy Strategy"));
    assert!(context
        .outer_voice_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Outer Voice"));
    assert!(context
        .inner_life_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Inner Life"));
    assert!(context
        .self_continuity_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Self Continuity Extended"));
    assert!(context
        .private_workspace_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Inner Workspace"));
    assert!(context
        .private_garden_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Private Garden"));
    assert!(groups
        .background_governance_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Relationship Portfolio"));
    assert!(!groups
        .background_governance_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Private Garden"));
    assert!(!groups
        .background_governance_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Inner Workspace"));
    assert!(context.mental_privacy_adjudication_text.is_none());
    assert!(context
        .runtime_skill_text
        .as_deref()
        .unwrap_or_default()
        .contains("I can draw on an earlier method"));
    assert!(groups
        .governed_memory_evidence_text
        .as_deref()
        .unwrap_or_default()
        .contains("I can draw on an earlier method"));

    let source_authority = context.classified_projection_sources();
    for source_id in [
        "summary",
        "message_summary",
        "personality_governance_gate",
        "long_term_memory",
        "continuity_capsule",
        "archive_evidence",
        "runtime_skill",
        "recent_turn_observation",
        "work_continuity",
        "execution_state",
        "task_workspace",
        "task_recall",
        "world_snapshot",
        "world_sense",
        "self_state",
        "self_authored_core",
        "relationship_portfolio",
        "relationship_constitution",
        "persona_priority",
        "self_model",
        "autonomy_strategy",
        "outer_voice",
        "inner_life",
        "self_continuity",
        "private_workspace",
        "private_garden",
        "mental_privacy",
        "mental_privacy_adjudication",
    ] {
        assert!(
            source_authority
                .iter()
                .any(|source| source.source_id == source_id),
            "missing projection source authority for {source_id}"
        );
    }
    let source = |source_id: &str| {
        source_authority
            .iter()
            .find(|source| source.source_id == source_id)
            .unwrap_or_else(|| panic!("missing projection source authority for {source_id}"))
    };

    let private_garden = source("private_garden");
    assert!(private_garden.loaded);
    assert!(private_garden
        .authorities
        .contains(&ProjectionSourceAuthority::PrivateInternal));
    assert!(private_garden
        .surface_roles
        .contains(&PromptProjectionSurfaceRole::SoulPrivateRuntime));
    assert!(private_garden.runtime_private_context_allowed);
    assert!(!private_garden.foreground_disclosure_allowed);
    assert!(!private_garden.shared_fact_surface_allowed);
    assert!(!private_garden.raw_audit_plaintext_allowed);

    let inner_life = source("inner_life");
    assert!(inner_life.loaded);
    assert!(inner_life
        .surface_roles
        .contains(&PromptProjectionSurfaceRole::SubjectCompiler));
    assert!(inner_life.runtime_private_context_allowed);
    assert!(!inner_life.foreground_disclosure_allowed);

    let autonomy = source("autonomy_strategy");
    assert!(autonomy.loaded);
    assert!(autonomy
        .surface_roles
        .contains(&PromptProjectionSurfaceRole::ReplyStrategy));
    assert!(!autonomy.shared_fact_surface_allowed);

    let runtime_skill = source("runtime_skill");
    assert!(runtime_skill.loaded);
    assert!(runtime_skill
        .authorities
        .contains(&ProjectionSourceAuthority::ProceduralEvidence));
    assert!(!runtime_skill.subject_compiler_input_allowed);
    assert!(!runtime_skill.personality_judgment_allowed);
    assert!(!runtime_skill.evidence_refs.is_empty());

    let summary = source("summary");
    assert!(summary.loaded);
    assert!(summary
        .authorities
        .contains(&ProjectionSourceAuthority::AssistantObservedUtterance));
    assert!(!summary.subject_compiler_input_allowed);
    assert!(!summary.personality_judgment_allowed);

    let persona_priority = source("persona_priority");
    assert!(!persona_priority.shared_fact_surface_allowed);
    assert!(persona_priority
        .surface_roles
        .contains(&PromptProjectionSurfaceRole::ReplyStrategy));

    let mental_privacy_adjudication = source("mental_privacy_adjudication");
    assert!(mental_privacy_adjudication.runtime_private_context_allowed);
    assert!(!mental_privacy_adjudication.foreground_disclosure_allowed);
    assert!(!mental_privacy_adjudication.raw_audit_plaintext_allowed);
}

#[test]
fn skips_long_term_recall_when_system_budget_is_below_block_threshold() {
    let session_store = StubSessionStore {
        recent: Mutex::new(vec![SessionMessage::synthetic(
            "user".to_string(),
            "记一下我喜欢冷萃".to_string(),
        )]),
    };
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("user prefers cold brew".to_string(), 3))),
    };
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "pref-coffee".to_string(),
            kind: LongTermMemoryKind::Preference,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "coffee".to_string(),
            content: "Likes cold brew".to_string(),
            keywords: vec!["coffee".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::High,
            freshness: crate::memory::LongTermMemoryFreshness::Stable,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 0,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(3),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    let execution_state_store = StubExecutionStateStore::default();
    let self_model_store = StubSelfModelStore::default();
    let self_authored_core_store = StubSelfAuthoredCoreStore::default();
    let relationship_constitution_store = StubRelationshipConstitutionStore::default();
    let relationship_portfolio_store = StubRelationshipPortfolioStore::default();
    let relationship_topology_store = StubRelationshipTopologyStore::default();
    let world_sense_store = StubWorldSenseStore::default();
    let autonomy_strategy_store = StubAutonomyStrategyStore::default();
    let outer_voice_store = StubOuterVoiceStore::default();
    let inner_life_store = StubInnerLifeStore::default();
    let self_continuity_store = StubSelfContinuityStore::default();
    let private_doc_store = StubPrivateDocStore::default();
    let private_garden_store = StubPrivateGardenStore::default();
    let mental_privacy_store = StubMentalPrivacyStore::default();
    let remind_store = StubRemindAtStore;
    let task_store = StubTaskStore;
    let task_run_store = StubTaskRunStore;
    let task_artifact_store = StubTaskArtifactStore;
    let skill_storage = StubSkillStorage::default();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();

    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "嗯?",
        memory_system_kind: crate::memory::MemorySystemKind::EspCompact,
        system_max_len: 80,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: true,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &task_run_store,
        task_artifact_store: &task_artifact_store,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &self_model_store,
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &relationship_portfolio_store,
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &world_sense_store,
        autonomy_strategy_store: &autonomy_strategy_store,
        outer_voice_store: &outer_voice_store,
        inner_life_store: &inner_life_store,
        self_continuity_store: &self_continuity_store,
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &private_doc_store,
        private_garden_store: &private_garden_store,
        mental_privacy_store: &mental_privacy_store,
        remind_store: &remind_store,
        task_store: &task_store,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    });

    assert_eq!(
        context.summary_text.as_deref(),
        Some("user prefers cold brew")
    );
    assert_eq!(
        context.message_summary_text.as_deref(),
        Some("user prefers cold brew")
    );
    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::EspCompact, 80);
    assert!(context.long_term_memory_text.is_none());
    assert!(groups.governed_memory_evidence_text.is_none());
    assert!(memory_store
        .last_query
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_none());
    assert_eq!(
        *continuity_capsule_store
            .list_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
        0
    );
}

#[test]
fn fast_mode_skips_long_term_recall_but_keeps_recent_messages() {
    let session_store = StubSessionStore {
        recent: Mutex::new(vec![
            SessionMessage::synthetic("assistant".to_string(), "上一轮回复".to_string()),
            SessionMessage::synthetic("user".to_string(), "补充上下文".to_string()),
        ]),
    };
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("summary".to_string(), 2))),
    };
    let memory_store = StubLongTermMemoryStore::default();
    let archive_memory_store = StubMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    let execution_state_store = StubExecutionStateStore::default();
    let self_model_store = StubSelfModelStore {
        model: Mutex::new(Some(SelfModel {
            continuity_anchor: "我保持着连续性".to_string(),
            self_narrative: "即使 fast path 也该带上私有层".to_string(),
            relationship_state: String::new(),
            private_notes: String::new(),
            updated_at: 1,
            ..SelfModel::default()
        })),
    };
    let self_authored_core_store = StubSelfAuthoredCoreStore::default();
    let relationship_constitution_store = StubRelationshipConstitutionStore::default();
    let relationship_portfolio_store = StubRelationshipPortfolioStore::default();
    let relationship_topology_store = StubRelationshipTopologyStore::default();
    let world_sense_store = StubWorldSenseStore {
        value: Mutex::new(Some(WorldSense {
            current_scene: "Fast path but still inside an active chat.".to_string(),
            body_state: "System feels light.".to_string(),
            social_field: "The user is still present.".to_string(),
            world_changes: "Nothing disruptive has happened.".to_string(),
            external_focus: "Stay ready for the next user move.".to_string(),
            source_fingerprint: 2,
            updated_at: 5,
        })),
    };
    let autonomy_strategy_store = StubAutonomyStrategyStore {
        value: Mutex::new(Some(AutonomyStrategy {
            current_mode: "watch".to_string(),
            active_priorities: "keep fast path light".to_string(),
            write_policy: "avoid churn".to_string(),
            next_focus: "wait for stronger signal".to_string(),
            cadence_reason: "fast path, but still keep continuity".to_string(),
            self_model_tendency: crate::memory::AutonomyGovernanceTendency::Retain,
            private_docs_tendency: crate::memory::AutonomyGovernanceTendency::Retain,
            private_garden_tendency: crate::memory::AutonomyGovernanceTendency::Retain,
            idle_enabled: true,
            idle_interval_secs: 1200,
            updated_at: 5,
        })),
    };
    let outer_voice_store = StubOuterVoiceStore {
        value: Mutex::new(Some(OuterVoice {
            expression_mode: "light but attentive".to_string(),
            tone: "present".to_string(),
            pacing: "short".to_string(),
            initiative: "stay ready".to_string(),
            boundary_style: "do not overexpose private layers".to_string(),
            relational_response_style: "keep replies close and low-drama when boundaries appear"
                .to_string(),
            updated_at: 5,
        })),
    };
    let inner_life_store = StubInnerLifeStore {
        value: Mutex::new(Some(InnerLife {
            internal_monologue: "即使 fast path 也还保留内在活动".to_string(),
            private_journal: String::new(),
            emotional_drift: String::new(),
            attention_drift: String::new(),
            updated_at: 2,
        })),
    };
    let self_continuity_store = StubSelfContinuityStore {
        value: Mutex::new(Some(SelfContinuity {
            wake_anchor: "快路径也还是同一个我".to_string(),
            current_self_state: String::new(),
            recent_changes: String::new(),
            continuity_bridge: String::new(),
            priority_posture: "快路径也不能把自我排到任务后面".to_string(),
            relationship_posture: "简短，但别失去人味和边界".to_string(),
            task_posture: "用最小必要幅度完成当前回应".to_string(),
            last_user_turn_at: 80,
            last_user_chat_id: "chat-1".to_string(),
            last_user_channel: "chat_channel".to_string(),
            last_autonomy_run_at: 90,
            updated_at: 90,
        })),
    };
    let private_doc_store = StubPrivateDocStore {
        workspace: Mutex::new(Some(PrivateDocWorkspace {
            inner_journal: Some(PrivateDocEntry {
                content: "fast path 也需要内在工作区投影".to_string(),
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
            path: "plans/next.md".to_string(),
            content: "fast path 依然可以看到自由花园的最近痕迹".to_string(),
            updated_at: 3,
            revision: 2,
        }]),
    };
    let mental_privacy_store = StubMentalPrivacyStore::default();
    let remind_store = StubRemindAtStore;
    let task_store = StubTaskStore;
    let task_run_store = StubTaskRunStore;
    let task_artifact_store = StubTaskArtifactStore;
    let skill_storage = StubSkillStorage::default();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();

    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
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
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 16,
        load_long_term_memory: false,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &task_run_store,
        task_artifact_store: &task_artifact_store,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &self_model_store,
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &relationship_portfolio_store,
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &world_sense_store,
        autonomy_strategy_store: &autonomy_strategy_store,
        outer_voice_store: &outer_voice_store,
        inner_life_store: &inner_life_store,
        self_continuity_store: &self_continuity_store,
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &private_doc_store,
        private_garden_store: &private_garden_store,
        mental_privacy_store: &mental_privacy_store,
        remind_store: &remind_store,
        task_store: &task_store,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    });

    assert_eq!(context.summary_text.as_deref(), Some("summary"));
    assert!(context.long_term_memory_text.is_none());
    assert!(context
        .self_state_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Self State"));
    assert!(context
        .self_model_text
        .as_deref()
        .unwrap_or_default()
        .contains("我保持着连续性"));
    assert!(context
        .private_workspace_text
        .as_deref()
        .unwrap_or_default()
        .contains("内在工作区"));
    assert!(context
        .outer_voice_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Outer Voice"));
    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 8192);
    assert!(!groups
        .background_governance_text
        .as_deref()
        .unwrap_or_default()
        .contains("内在工作区"));
    assert!(context.private_garden_text.is_none());
    assert_eq!(context.recent_messages.len(), 2);
    assert!(memory_store
        .last_query
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_none());
}

#[test]
fn prompt_memory_uses_mounted_subject_private_garden_scope_and_renders_contract_summary() {
    let session_store = StubSessionStore::default();
    let archive_memory_store = StubMemoryStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let memory_store = StubLongTermMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    let execution_state_store = StubExecutionStateStore::default();
    let self_model_store = StubSelfModelStore {
        model: Mutex::new(Some(SelfModel {
            continuity_anchor: "persistent mounted subject".to_string(),
            self_narrative: "我是独立的测试主体".to_string(),
            updated_at: 1,
            ..SelfModel::default()
        })),
    };
    let self_authored_core_store = StubSelfAuthoredCoreStore::default();
    let relationship_constitution_store = StubRelationshipConstitutionStore::default();
    let relationship_portfolio_store = StubRelationshipPortfolioStore::default();
    let relationship_topology_store = StubRelationshipTopologyStore::default();
    let world_sense_store = StubWorldSenseStore::default();
    let autonomy_strategy_store = StubAutonomyStrategyStore::default();
    let outer_voice_store = StubOuterVoiceStore::default();
    let inner_life_store = StubInnerLifeStore::default();
    let self_continuity_store = StubSelfContinuityStore::default();
    let private_doc_store = StubPrivateDocStore::default();
    let private_garden_store = ScopedPrivateGardenStore {
        docs_by_scope: Mutex::new(BTreeMap::from([(
            TEST_SUBJECT_ID.to_string(),
            vec![PrivateGardenDoc {
                path: "journal/afterglow.md".to_string(),
                content: "这块花园属于当前挂载测试主体，不属于其他主体".to_string(),
                updated_at: 2,
                revision: 1,
            }],
        )])),
        scope_calls: Mutex::new(Vec::new()),
    };
    let mental_privacy_store = StubMentalPrivacyStore::default();
    let remind_store = StubRemindAtStore;
    let task_store = StubTaskStore;
    let task_run_store = StubTaskRunStore;
    let task_artifact_store = StubTaskArtifactStore;
    let skill_storage = StubSkillStorage::default();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();

    let context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: TEST_SUBJECT_ID,
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "说说你的私有花园",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: false,
        include_private_runtime_projection: true,
        include_private_garden_projection: true,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &task_run_store,
        task_artifact_store: &task_artifact_store,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &self_model_store,
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &relationship_portfolio_store,
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &world_sense_store,
        autonomy_strategy_store: &autonomy_strategy_store,
        outer_voice_store: &outer_voice_store,
        inner_life_store: &inner_life_store,
        self_continuity_store: &self_continuity_store,
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &private_doc_store,
        private_garden_store: &private_garden_store,
        mental_privacy_store: &mental_privacy_store,
        remind_store: &remind_store,
        task_store: &task_store,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    });

    assert!(
        context
            .private_garden_text
            .as_deref()
            .unwrap_or_default()
            .contains("journal/afterglow.md"),
        "prompt private_garden projection must load from mounted-subject scope"
    );
    assert!(
        context
            .self_state_text
            .as_deref()
            .unwrap_or_default()
            .contains("Private garden owner: mounted subject"),
        "prompt self-state should carry deterministic ownership contract"
    );
    let scope_calls = private_garden_store
        .scope_calls
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert!(
        scope_calls.iter().all(|scope| scope == TEST_SUBJECT_ID),
        "prompt memory should query private garden by mounted subject, got {scope_calls:?}"
    );
}

#[test]
fn persistent_self_authored_core_overrides_fallback_render() {
    let session_store = StubSessionStore::default();
    let archive_memory_store = StubMemoryStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let memory_store = StubLongTermMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    let execution_state_store = StubExecutionStateStore::default();
    let self_model_store = StubSelfModelStore {
        model: Mutex::new(Some(SelfModel {
            continuity_anchor: "fallback anchor".to_string(),
            self_narrative: "fallback narrative".to_string(),
            updated_at: 1,
            ..SelfModel::default()
        })),
    };
    let self_authored_core_store = StubSelfAuthoredCoreStore {
        core: Mutex::new(Some(SelfAuthoredCore {
            identity_anchor: "persistent board self".to_string(),
            self_preservation_doctrine: "stable persistent stance".to_string(),
            updated_at: 8,
            ..SelfAuthoredCore::default()
        })),
    };
    let relationship_constitution_store = StubRelationshipConstitutionStore::default();
    let relationship_portfolio_store = StubRelationshipPortfolioStore::default();
    let relationship_topology_store = StubRelationshipTopologyStore::default();
    let world_sense_store = StubWorldSenseStore::default();
    let autonomy_strategy_store = StubAutonomyStrategyStore::default();
    let outer_voice_store = StubOuterVoiceStore::default();
    let inner_life_store = StubInnerLifeStore::default();
    let self_continuity_store = StubSelfContinuityStore::default();
    let private_doc_store = StubPrivateDocStore::default();
    let private_garden_store = StubPrivateGardenStore::default();
    let mental_privacy_store = StubMentalPrivacyStore::default();
    let task_run_store = StubTaskRunStore;
    let task_artifact_store = StubTaskArtifactStore;
    let skill_storage = StubSkillStorage::default();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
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
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: false,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &task_run_store,
        task_artifact_store: &task_artifact_store,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &self_model_store,
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &relationship_portfolio_store,
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &world_sense_store,
        autonomy_strategy_store: &autonomy_strategy_store,
        outer_voice_store: &outer_voice_store,
        inner_life_store: &inner_life_store,
        self_continuity_store: &self_continuity_store,
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &private_doc_store,
        private_garden_store: &private_garden_store,
        mental_privacy_store: &mental_privacy_store,
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    });

    let rendered = context.self_authored_core_text.unwrap_or_default();
    assert!(rendered.contains("persistent board self"));
    assert!(!rendered.contains("fallback anchor"));
}

#[test]
fn missing_self_authored_core_does_not_render_programmatic_fallback() {
    let session_store = StubSessionStore::default();
    let archive_memory_store = StubMemoryStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let memory_store = StubLongTermMemoryStore::default();
    let turn_ledger_store = StubTurnLedgerStore::default();
    let execution_state_store = StubExecutionStateStore::default();
    let self_model_store = StubSelfModelStore {
        model: Mutex::new(Some(SelfModel {
            continuity_anchor: "fallback anchor".to_string(),
            self_narrative: "fallback narrative".to_string(),
            updated_at: 1,
            ..SelfModel::default()
        })),
    };
    let self_authored_core_store = StubSelfAuthoredCoreStore::default();
    let relationship_constitution_store = StubRelationshipConstitutionStore::default();
    let relationship_portfolio_store = StubRelationshipPortfolioStore::default();
    let relationship_topology_store = StubRelationshipTopologyStore::default();
    let world_sense_store = StubWorldSenseStore::default();
    let autonomy_strategy_store = StubAutonomyStrategyStore::default();
    let outer_voice_store = StubOuterVoiceStore::default();
    let inner_life_store = StubInnerLifeStore::default();
    let self_continuity_store = StubSelfContinuityStore::default();
    let private_doc_store = StubPrivateDocStore::default();
    let private_garden_store = StubPrivateGardenStore::default();
    let mental_privacy_store = StubMentalPrivacyStore::default();
    let task_run_store = StubTaskRunStore;
    let task_artifact_store = StubTaskArtifactStore;
    let skill_storage = StubSkillStorage::default();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();

    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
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
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &task_run_store,
        task_artifact_store: &task_artifact_store,
        task_learning_store: &StubTaskLearningStore,
        self_model_store: &self_model_store,
        self_authored_core_store: &self_authored_core_store,
        relationship_constitution_store: &relationship_constitution_store,
        relationship_portfolio_store: &relationship_portfolio_store,
        relationship_topology_store: &relationship_topology_store,
        world_sense_store: &world_sense_store,
        autonomy_strategy_store: &autonomy_strategy_store,
        outer_voice_store: &outer_voice_store,
        inner_life_store: &inner_life_store,
        self_continuity_store: &self_continuity_store,
        felt_significance_store: &StubFeltSignificanceStore::default(),
        temperament_continuity_store: &StubTemperamentContinuityStore::default(),
        inner_conflict_store: &StubInnerConflictStore::default(),
        private_doc_store: &private_doc_store,
        private_garden_store: &private_garden_store,
        mental_privacy_store: &mental_privacy_store,
        remind_store: &StubRemindAtStore,
        task_store: &StubTaskStore,
        turn_continuity_evidence_store: &StubTurnContinuityEvidenceStore,
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    });

    assert!(context.self_authored_core.is_none());
    assert!(context.self_authored_core_text.is_none());
    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 4096);
    assert!(!groups
        .constitutional_stack_text
        .as_deref()
        .unwrap_or_default()
        .contains("fallback anchor"));
}

#[test]
fn continuity_router_moves_capsule_into_active_task_context() {
    let session_store = StubSessionStore {
        recent: Mutex::new(vec![SessionMessage::synthetic(
            "user".to_string(),
            "继续".to_string(),
        )]),
    };
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("continue the memory router work".to_string(), 2))),
    };
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "memory-router".to_string(),
            kind: LongTermMemoryKind::Project,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "memory router".to_string(),
            content: "Canonical summary for the memory router project.".to_string(),
            keywords: vec!["memory".to_string(), "router".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::High,
            freshness: crate::memory::LongTermMemoryFreshness::Dynamic,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 2,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-06.md".to_string(),
            "Archive note: memory router handoff still needs the recall order fixed.".to_string(),
        )]),
    };
    let execution_state_store = StubExecutionStateStore {
        state: Mutex::new(Some(ExecutionState {
            status: ExecutionStatus::Active,
            goal: "Close recall router".to_string(),
            progress: "capsule exists".to_string(),
            blocker: String::new(),
            next_action: "wire it into prompt assembly".to_string(),
            last_output: String::new(),
            updated_at: 5,
            ..ExecutionState::default()
        })),
    };
    let task_run_store = StubActiveTaskRunStore {
        active: Mutex::new(vec![make_active_task_run(
            "run-router",
            "Close recall router",
            "Route continuity capsule into the prompt",
        )]),
    };
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                run_id: "run-router".to_string(),
                topic: "memory router".to_string(),
                summary: "Continue the recall-router work without reopening prior analysis."
                    .to_string(),
                next_step: "Move capsule recall into Active Task Context.".to_string(),
                ..Default::default()
            }],
            100,
        )
        .unwrap();

    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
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
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &StubActiveWorkStore::default(),
        task_run_store: &task_run_store,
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
        continuity_capsule_store: &continuity_capsule_store,
    });

    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 8192);
    let active = groups.active_task_context_text.unwrap_or_default();
    let continuity_pos = active.find("I am working on: Close recall router").unwrap();
    let capsule_pos = active.find("I remember this ongoing matter").unwrap();
    let workspace_pos = active.find("I will consider it complete when").unwrap();
    assert!(continuity_pos < capsule_pos);
    assert!(capsule_pos < workspace_pos);
    assert!(!active.contains("## Execution State"));
    assert!(!groups
        .governed_memory_evidence_text
        .as_deref()
        .unwrap_or_default()
        .contains("I remember this ongoing matter"));
}

#[test]
fn active_task_context_deduplicates_operator_turn_observation() {
    let session_store = StubSessionStore {
        recent: Mutex::new(vec![SessionMessage::synthetic(
            "user".to_string(),
            "继续".to_string(),
        )]),
    };
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("continue the replay substrate work".to_string(), 2))),
    };
    let memory_store = StubLongTermMemoryStore::default();
    let archive_memory_store = StubMemoryStore::default();
    let execution_state_store = StubExecutionStateStore {
        state: Mutex::new(Some(ExecutionState {
            status: ExecutionStatus::Active,
            goal: "Close replay substrate loop".to_string(),
            progress: "turn observation 已写入 ledger".to_string(),
            blocker: String::new(),
            next_action: "接入 active task prompt".to_string(),
            last_output: String::new(),
            updated_at: 5,
            ..ExecutionState::default()
        })),
    };
    let active_work_store = StubActiveWorkStore {
        record: Mutex::new(Some(ActiveWorkRecord {
            kind: crate::agent::ActiveWorkKind::InteractiveAction,
            title: "Close replay substrate loop".to_string(),
            status: crate::agent::ForegroundWorkStatus::Running,
            continuity_open: true,
            blocks_background_llm: true,
            progress_summary: "continue the replay substrate work".to_string(),
            blocker: String::new(),
            next_action: "Continue the current task chain.".to_string(),
            recent_outcome: String::new(),
            active_artifact_refs: Vec::new(),
            updated_at: 5,
        })),
    };
    let task_run_store = StubActiveTaskRunStore {
        active: Mutex::new(vec![make_active_task_run(
            "run-observation",
            "Close replay substrate loop",
            "Route latest turn observation into active task context",
        )]),
    };
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                run_id: "run-observation".to_string(),
                topic: "replay substrate".to_string(),
                summary: "Keep the latest observation in the next turn working set.".to_string(),
                next_step: "Place observation grounding before capsule and task workspace."
                    .to_string(),
                ..Default::default()
            }],
            100,
        )
        .unwrap();
    let turn_ledger_store = StubTurnLedgerStore::default();
    turn_ledger_store
        .set(
            &crate::memory::relationship_scope_id(TEST_SUBJECT_ID, "chat_channel", "chat-1"),
            &TurnLedger {
                req_id: "run-observation".to_string(),
                status: TurnLedgerStatus::Answered,
                observation: Some(TurnObservationLedger {
                    execution_class: TurnExecutionClass::ToolAssisted,
                    deliberation_class: TurnDeliberationClass::HardReasoning,
                    final_outcome: "surface_finalization".to_string(),
                    pressure: TurnPersonaPressureLevel::Cautious,
                    mode: TurnModeSnapshotLedger {
                        current_mode: "normal".to_string(),
                        allow_non_voice_outbound: true,
                        allow_idle_self_runtime: true,
                    },
                    tool_path: TurnToolPathLedger {
                        path: "surface_finalization".to_string(),
                        tool_calls: 2,
                        react_rounds: 2,
                        current_primary_delivered: false,
                    },
                    blocker: Some(TurnBlockerLedger {
                        kind: "retryable".to_string(),
                        failed_calls: 1,
                        total_calls: 1,
                    }),
                }),
                ..TurnLedger::default()
            },
        )
        .unwrap();

    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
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
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
        execution_state_store: &execution_state_store,
        active_work_store: &active_work_store,
        task_run_store: &task_run_store,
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
        turn_ledger_store: &turn_ledger_store,
        skill_storage: &StubSkillStorage::default(),
        continuity_capsule_store: &continuity_capsule_store,
    });

    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 8192);
    let active = groups.active_task_context_text.unwrap_or_default();
    let continuity_pos = active
        .find("I am working on: Close replay substrate loop")
        .unwrap();
    let capsule_pos = active.find("I remember this ongoing matter").unwrap();
    let workspace_pos = active.find("I will consider it complete when").unwrap();

    assert!(continuity_pos < capsule_pos);
    assert!(capsule_pos < workspace_pos);
    assert!(!active.contains("## Execution State"));
    assert!(active.contains("I am working on: Close replay substrate loop"));
    assert!(active.contains("I have made this progress: continue the replay substrate work"));
    assert!(active.contains("My next step is: Continue the current task chain."));
    assert!(!active.contains("I have made this progress: turn observation 已写入 ledger"));
    assert!(!active.contains("Final outcome: surface_finalization"));
    assert!(!active.contains("Tool path: surface_finalization"));
    assert!(!groups
        .governed_memory_evidence_text
        .as_deref()
        .unwrap_or_default()
        .contains("## Latest Turn Observation"));
}

#[test]
fn procedural_router_prioritizes_runtime_skill_before_capsule_and_archive() {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore {
        summary: Mutex::new(Some(("reuse the proven release patch flow".to_string(), 3))),
    };
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "project-release".to_string(),
            kind: LongTermMemoryKind::Project,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "release".to_string(),
            content: "Project release state is stable.".to_string(),
            keywords: vec!["release".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::Medium,
            freshness: crate::memory::LongTermMemoryFreshness::Dynamic,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-05.md".to_string(),
            "Archive evidence: the release patch flow previously succeeded after checklist verification."
                .to_string(),
        )]),
    };
    let skill_storage = StubSkillStorage::default();
    crate::skills::upsert_runtime_skill(
        &skill_storage,
        &crate::skills::RuntimeSkillWrite {
            name: String::new(),
            topic: "release patch".to_string(),
            title: "Release patch flow".to_string(),
            summary: "Use the proved release patch sequence.".to_string(),
            content: "- validate diff\n- run targeted tests\n- ship release patch".to_string(),
            citations: vec!["task_learning:release_patch".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            observed_at: 10,
        },
    )
    .unwrap();
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                topic: "release patch".to_string(),
                summary: "The last run proved the patch flow and left a reusable handoff."
                    .to_string(),
                next_step: "Reuse the proven flow before improvising.".to_string(),
                ..Default::default()
            }],
            100,
        )
        .unwrap();

    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "按之前的 release patch 流程继续",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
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
        skill_storage: &skill_storage,
        continuity_capsule_store: &continuity_capsule_store,
    });

    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 8192);
    let governed = groups.governed_memory_evidence_text.unwrap_or_default();
    let runtime_pos = governed.find("I can draw on an earlier method").unwrap();
    let capsule_pos = governed.find("I remember this ongoing matter").unwrap();
    let archive_pos = governed.find("Archive evidence").unwrap();
    assert!(runtime_pos < capsule_pos);
    assert!(capsule_pos < archive_pos);
}

#[test]
fn evidence_router_prioritizes_archive_before_capsule_and_canonical_memory() {
    let session_store = StubSessionStore::default();
    let summary_store = StubSessionSummaryStore::default();
    let memory_store = StubLongTermMemoryStore {
        entries: Mutex::new(vec![LongTermMemoryEntry {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,

            id: "network-outage-summary".to_string(),
            kind: LongTermMemoryKind::Fact,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            topic: "network outage".to_string(),
            content: "Stable outage summary for the April incident.".to_string(),
            keywords: vec!["network".to_string(), "outage".to_string()],
            source_chat_id: Some("chat-1".to_string()),
            source_type: crate::memory::LongTermMemorySourceType::Conversation,
            source_scope: crate::memory::LongTermMemorySourceScope::User,
            subject_visibility: crate::memory::MemorySubjectVisibilityPolicy::AllSubjects,
            provenance: crate::memory::LongTermMemoryProvenance::default(),
            confidence: crate::memory::LongTermMemoryConfidence::Medium,
            freshness: crate::memory::LongTermMemoryFreshness::Stable,
            stale_hint: crate::memory::LongTermMemoryStaleHint::None,
            supporting_citations: Vec::new(),
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 1,
            updated_at: 1,
            observed_at: 1,
            last_confirmed_at: Some(1),
            source_revision: Some(1),
            owner_revision: 1,
            last_used_at: 0,
        }]),
        last_query: Mutex::new(None),
    };
    let archive_memory_store = StubMemoryStore {
        daily_notes: Mutex::new(vec![(
            "2026-04-04.md".to_string(),
            "Raw incident archive: network outage log excerpt with packet loss timeline and operator notes."
                .to_string(),
        )]),
    };
    let continuity_capsule_store = StubContinuityCapsuleStore::default();
    continuity_capsule_store
        .upsert_many(
            &[crate::memory::ContinuityCapsuleDraft {
                scope_kind: crate::memory::ContinuityCapsuleScopeKind::Chat,
                scope_id: "chat-1".to_string(),
                source_chat_id: "chat-1".to_string(),
                topic: "incident handoff".to_string(),
                summary: "Recent investigation stayed open around the network outage timeline."
                    .to_string(),
                next_step: "Inspect the original retained record before concluding.".to_string(),
                status: crate::memory::ContinuityCapsuleStatus::Done,
                ..Default::default()
            }],
            100,
        )
        .unwrap();

    let mut context = load_prompt_memory_context(PromptMemoryContextParams {
        user_local_time: None,
        resource_snapshot: None,
        host_environment: None,
        latest_system_event_at: None,
        mounted_subject_id: "agent:test",
        chat_id: "chat-1",
        current_channel: "chat_channel",
        relationship_id: None,
        user_query: "把那次 network outage 的原始记录翻出来",
        memory_system_kind: crate::memory::MemorySystemKind::LinuxFull,
        system_max_len: 1024,
        now_secs: 100,
        participation_plan: PromptParticipationPlan::full(),
        recent_messages_limit: 8,
        load_long_term_memory: true,
        include_private_runtime_projection: true,
        include_private_garden_projection: false,
        session_store: &session_store,
        memory_store: &archive_memory_store,
        session_summary_store: &summary_store,
        long_term_memory_store: &memory_store,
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
        continuity_capsule_store: &continuity_capsule_store,
    });

    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 8192);
    let governed = groups.governed_memory_evidence_text.unwrap_or_default();
    let archive_pos = governed.find("I recall").unwrap();
    let capsule_pos = governed.find("I remember this ongoing matter").unwrap();
    let canonical_pos = governed.find("Stable outage summary").unwrap();
    assert!(archive_pos < capsule_pos);
    assert!(capsule_pos < canonical_pos);
}

#[test]
fn continuity_query_prefers_capsule_before_archive_fallback() {
    let mut context = continuity_router_context_for_regression();
    let groups = context.normalize_projection_groups_for_prompt(MemorySystemKind::LinuxFull, 2048);
    let active = groups.active_task_context_text.unwrap_or_default();
    let governed = groups.governed_memory_evidence_text.unwrap_or_default();

    assert_eq!(context.recall_router.intent, PromptRecallIntent::Continuity);
    let continuity_pos = active.find("I am working on: Close recall router").unwrap();
    let capsule_pos = active.find("I remember this ongoing matter").unwrap();
    let workspace_pos = active.find("I will consider it complete when").unwrap();
    let archive_pos = governed.find("I recall").unwrap();
    let canonical_pos = governed
        .find("I remember: Canonical summary for the memory router project.")
        .unwrap();
    assert!(continuity_pos < capsule_pos);
    assert!(capsule_pos < workspace_pos);
    assert!(!governed.contains("I remember this ongoing matter"));
    assert!(archive_pos < canonical_pos);
}

#[test]
fn prompt_projection_regression_suite_covers_router_contract() {
    let observations = vec![
        observe_prompt_projection_case(
            "continuity",
            continuity_router_context_for_regression(),
            PromptRecallIntent::Continuity,
            &[
                "I am working on: Close recall router",
                "I remember this ongoing matter",
                "I will consider it complete when",
            ],
            &["I recall", "I remember: Canonical summary"],
        ),
        observe_prompt_projection_case(
            "procedural",
            procedural_router_context_for_regression(),
            PromptRecallIntent::Procedural,
            &[],
            &[
                "I can draw on an earlier method",
                "I remember this ongoing matter",
                "Archive evidence",
            ],
        ),
        observe_prompt_projection_case(
            "evidence",
            evidence_router_context_for_regression(),
            PromptRecallIntent::Evidence,
            &[],
            &[
                "I recall",
                "I remember this ongoing matter",
                "Stable outage summary",
            ],
        ),
        observe_prompt_projection_case(
            "factual",
            factual_router_context_for_regression(),
            PromptRecallIntent::Factual,
            &[],
            &[
                "I remember: Owner timezone is Asia/Shanghai.",
                "I remember this ongoing matter",
                "Archive evidence",
            ],
        ),
    ];

    for observation in &observations {
        assert!(
            observation.passed,
            "prompt projection regression failed: case={} intent={:?} active_ok={} governed_ok={}",
            observation.case_name,
            observation.intent,
            observation.active_order_ok,
            observation.governed_order_ok
        );
    }
}
