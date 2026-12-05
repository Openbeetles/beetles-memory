mod support;

use std::sync::Arc;

use bm_core::memory::RelationshipScope;
#[cfg(feature = "sqlite-store")]
use bm_core::memory::TranscriptLifecycleTransition;
use bm_sdk::{
    default_agent_subject_id, default_memory_space_id, CanonicalTurnDelta, ConversationScope,
    IngressKind, MemoryBriefProjectionRequest, MemoryClock, MemoryIdentity, MemoryPrivacyPolicy,
    MemoryProjectionRequest, MemoryRecallTemporalOperation, MemoryRuntime, MemoryScope,
    MemoryTurnBatchFinalizeItem, MemoryTurnBatchFinalizeRequest, MemoryTurnDeliveryStatus,
    MemoryTurnProtocol, MemoryTurnSource, PostTurnLearningInputV3, PressureLevel,
    ProceduralProjectionBindingV1, RuntimeLifecycleModeInput, StoreBackendConfig,
    SubjectScopedRuntime, TranscriptAssistantMessage, TranscriptInputMessage,
};
#[cfg(feature = "sqlite-store")]
use bm_sdk::{
    MemoryCapabilityPolicy, MemoryTranscriptLifecycleRequest, MemoryTurnFinalizeRequest,
    NoopMemoryAuditSink,
};

fn explicit_rel_scoped_runtime(
    owner: &str,
    agent: &str,
    channel: &str,
    chat_id: &str,
    rel_id: Option<&str>,
) -> SubjectScopedRuntime {
    let mounted = default_agent_subject_id(agent);
    SubjectScopedRuntime {
        memory_space_id: default_memory_space_id(owner),
        mounted_subject_id: mounted.clone(),
        actor_subject_id: mounted,
        agent_id: agent.to_owned(),
        relationship_scope: rel_id.map(|id| RelationshipScope {
            relationship_id: id.to_owned(),
            channel: channel.to_owned(),
            conversation_id: Some(chat_id.to_owned()),
        }),
        projection_policy: "subject_aware_default".to_owned(),
        write_policy: "subject_candidate_then_space_governance".to_owned(),
    }
}

struct FixedClock(u64);
impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

fn make_turn(
    turn_id: &str,
    channel: &str,
    chat_id: &str,
    subject: &str,
    user_msg: &str,
    reply_msg: &str,
) -> CanonicalTurnDelta {
    CanonicalTurnDelta {
        turn_id: turn_id.to_owned(),
        conversation: ConversationScope {
            channel: channel.to_owned(),
            chat_id: chat_id.to_owned(),
            conversation_id: Some(chat_id.to_owned()),
        },
        subject: subject.to_owned(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: channel.to_owned(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user(user_msg)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant(reply_msg),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    }
}

#[test]
#[cfg(feature = "sqlite-store")]
fn cross_channel_continuity_bridges_same_owner_and_withdraws_exact_zero_on_delete_raw() {
    let store_dir = std::env::temp_dir().join(format!(
        "bm-swc-sqlite-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cfg = StoreBackendConfig::sqlite(store_dir.join("store.db"), support::host_test_profile())
        .unwrap();
    let store = support::open_memory_store(cfg.clone()).unwrap();

    let cli_runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("cli", "conv-cli").unwrap())
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_000_100)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap();

    cli_runtime
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: make_turn(
                "turn-cli-1",
                "cli",
                "conv-cli",
                cli_runtime.subject_id(),
                "Deploying firmware build 4299-alpha to staging rig",
                "I will watch serial telemetry on staging rig 4299-alpha.",
            ),
            learning: PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    let web_runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("web", "conv-web").unwrap())
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_000_110)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap();

    let projected = web_runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "web-turn-1".to_owned(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "How is the staging rollout going?".to_owned(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();

    assert!(
        projected
            .provider_payload()
            .system_memory_block()
            .contains("4299-alpha"),
        "web surface must immediately see cli turn continuity with zero LLM calls; actual block:\n{}",
        projected.provider_payload().system_memory_block(),
    );
    assert!(
        !projected
            .report()
            .ui_api_projection()
            .contains("4299-alpha")
            && !projected
                .report()
                .shared_fact_projection()
                .contains("4299-alpha"),
        "public UI and shared-fact surfaces must keep runtime continuity redacted"
    );

    cli_runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: cli_runtime.memory_space_id().to_owned(),
            channel_id: "cli".to_owned(),
            conversation_id: "conv-cli".to_owned(),
            turn_id: Some("turn-cli-1".to_owned()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "user_deleted_turn".to_owned(),
        })
        .unwrap();

    let after_delete = web_runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "web-turn-2".to_owned(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "How is the staging rollout going?".to_owned(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(
        !after_delete
            .provider_payload()
            .system_memory_block()
            .contains("4299-alpha"),
        "DeleteRaw must withdraw working continuity pulse to exact-zero"
    );

    drop(cli_runtime);
    drop(web_runtime);
    drop(store);
    let _reopened = support::open_memory_store(cfg).unwrap();
    let _ = std::fs::remove_dir_all(&store_dir);
}

#[test]
fn cross_relationship_isolation_and_finalize_turn_batch_idempotency() {
    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();

    let alice_dm = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("dm", "chat-alice").unwrap())
        .scoped_runtime(explicit_rel_scoped_runtime(
            "owner-1",
            "agent-main",
            "dm",
            "chat-alice",
            Some("rel-alice"),
        ))
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_000_200)))
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();

    let batch_req = MemoryTurnBatchFinalizeRequest {
        items: vec![
            MemoryTurnBatchFinalizeItem {
                turn: make_turn(
                    "alice-b1",
                    "dm",
                    "chat-alice",
                    alice_dm.subject_id(),
                    "Private medical lab code X99-SECRET",
                    "Noted privately for our next check-in.",
                ),
                learning: PostTurnLearningInputV3::empty(),
            },
            MemoryTurnBatchFinalizeItem {
                turn: make_turn(
                    "alice-b2",
                    "dm",
                    "chat-alice",
                    alice_dm.subject_id(),
                    "Also schedule follow-up on Friday",
                    "Will remind you Friday morning.",
                ),
                learning: PostTurnLearningInputV3::empty(),
            },
        ],
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    };

    let first_batch = alice_dm.finalize_turn_batch(batch_req.clone()).unwrap();
    assert_eq!(first_batch.committed_count, 2);
    assert_eq!(first_batch.replayed_count, 0);
    assert_eq!(first_batch.working_continuity_pulses_recorded, 2);

    let replay_batch = alice_dm.finalize_turn_batch(batch_req).unwrap();
    assert_eq!(replay_batch.committed_count, 0);
    assert_eq!(replay_batch.replayed_count, 2);

    // `project_brief` skips raw recent_messages while keeping same-conversation working pulses + signed receipt:
    let brief_proj = alice_dm
        .project_brief(MemoryBriefProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "alice-b3".to_owned(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "Confirm follow-up".to_owned(),
            system_max_len: 2048,
            max_episodic_pulses: 4,
            max_factual_items: 2,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(brief_proj.provider_payload().recent_messages().is_empty());
    assert!(brief_proj
        .provider_payload()
        .system_memory_block()
        .contains("X99-SECRET"));
    assert!(brief_proj.report().selection_receipt().is_some());

    // Same relationship `rel-alice` on a different channel/chat sees continuity:
    let alice_voice = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("realtime", "voice-alice").unwrap())
        .scoped_runtime(explicit_rel_scoped_runtime(
            "owner-1",
            "agent-main",
            "realtime",
            "voice-alice",
            Some("rel-alice"),
        ))
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_000_210)))
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    let alice_proj = alice_voice
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "v-alice-1".to_owned(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "What did we just discuss?".to_owned(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(
        alice_proj
            .provider_payload()
            .system_memory_block()
            .contains("X99-SECRET"),
        "alice voice block:\n{}",
        alice_proj.provider_payload().system_memory_block(),
    );

    // Different relationship `rel-bob` AND public room (`None`) MUST see exact-zero of `X99-SECRET`!
    for other_rt in [
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
            .scope(MemoryScope::new("dm", "chat-bob").unwrap())
            .scoped_runtime(explicit_rel_scoped_runtime(
                "owner-1",
                "agent-main",
                "dm",
                "chat-bob",
                Some("rel-bob"),
            ))
            .store(store.clone())
            .clock(Arc::new(FixedClock(1_800_000_220)))
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .build()
            .unwrap(),
        MemoryRuntime::builder()
            .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
            .scope(MemoryScope::new("group", "room-public").unwrap())
            .scoped_runtime(explicit_rel_scoped_runtime(
                "owner-1",
                "agent-main",
                "group",
                "room-public",
                None,
            ))
            .store(store)
            .clock(Arc::new(FixedClock(1_800_000_220)))
            .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
            .build()
            .unwrap(),
    ] {
        let out = other_rt
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Turn {
                    turn_id: "other-turn-1".to_owned(),
                },
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: "Any updates?".to_owned(),
                system_max_len: 4096,
                recent_messages_limit: 4,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .unwrap();
        assert!(
            !out.provider_payload()
                .system_memory_block()
                .contains("X99-SECRET"),
            "private relationship pulse must NEVER leak to another relationship or public room"
        );
    }
}
