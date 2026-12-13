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
    MemoryCapabilityPolicy, MemoryTranscriptLifecycleRequest, MemoryTranscriptReplayRequest,
    MemoryTurnFinalizeRequest, NoopMemoryAuditSink, TranscriptReplayView,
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

#[derive(Default)]
struct WakeCounter(std::sync::atomic::AtomicUsize);

impl bm_sdk::MemoryLearningWakeSink for WakeCounter {
    fn wake(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl WakeCounter {
    fn calls(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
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

fn batch(turns: impl IntoIterator<Item = CanonicalTurnDelta>) -> MemoryTurnBatchFinalizeRequest {
    MemoryTurnBatchFinalizeRequest {
        items: turns
            .into_iter()
            .map(|turn| MemoryTurnBatchFinalizeItem {
                turn,
                learning: PostTurnLearningInputV3::empty(),
            })
            .collect(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

#[cfg(feature = "sqlite-store")]
struct SqliteFixture(std::path::PathBuf);

#[cfg(feature = "sqlite-store")]
impl SqliteFixture {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "bm-swc-sqlite-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn config(&self) -> StoreBackendConfig {
        StoreBackendConfig::sqlite(self.0.join("store.db"), support::host_test_profile()).unwrap()
    }
}

#[cfg(feature = "sqlite-store")]
impl Drop for SqliteFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[cfg(feature = "sqlite-store")]
fn cross_channel_continuity_bridges_same_owner_and_withdraws_exact_zero_on_delete_raw() {
    let fixture = SqliteFixture::new();
    let cfg = fixture.config();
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

    let before = web_runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::HistoricalAsOf {
                as_of_time: 1_800_000_099,
            },
            user_query: "How is the staging rollout going?".to_owned(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(!before
        .provider_payload()
        .system_memory_block()
        .contains("4299-alpha"));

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
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: make_turn(
                "turn-cli-2",
                "cli",
                "conv-cli",
                cli_runtime.subject_id(),
                "Check independent build 6401-beta",
                "I will inspect 6401-beta.",
            ),
            learning: PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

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

    assert!(after_delete
        .provider_payload()
        .system_memory_block()
        .contains("6401-beta"));

    drop(cli_runtime);
    drop(web_runtime);
    drop(store);
    let _reopened = support::open_memory_store(cfg).unwrap();
}

#[test]
#[cfg(feature = "sqlite-store")]
fn conflicting_second_turn_rolls_back_the_batch_across_sqlite_reopen() {
    let fixture = SqliteFixture::new();
    let open = || {
        let store = support::open_memory_store(fixture.config()).unwrap();
        support::test_runtime_with_scope(store, support::host_test_profile(), "dm", "batch")
    };
    let runtime = open();
    let previous = make_turn(
        "existing",
        "dm",
        "batch",
        runtime.subject_id(),
        "first",
        "noted",
    );
    let first = make_turn("new", "dm", "batch", runtime.subject_id(), "next", "noted");
    runtime
        .finalize_turn_batch(batch([previous.clone()]))
        .unwrap();

    let wakes = Arc::new(WakeCounter::default());
    runtime.register_learning_wake_sink(wakes.clone());
    let queue = runtime.deferred_governance_report().unwrap();
    assert_eq!(queue.total, 1);
    let mut conflict = previous;
    conflict.input_messages[0].content = "different payload".to_owned();
    let error = runtime
        .finalize_turn_batch(batch([first.clone(), conflict]))
        .err()
        .expect("second item conflicts with an existing committed turn");
    let bm_sdk::Error::Other { source, stage } = error else {
        panic!("expected the second turn to conflict with its recorded learning evidence");
    };
    assert_eq!(stage, "post_turn_learning_evidence");
    assert_eq!(
        source
            .downcast_ref::<bm_sdk::ProceduralLearningSdkError>()
            .unwrap()
            .key,
        bm_sdk::ProceduralLearningErrorKeyV1::EvidenceConflict,
    );
    assert_eq!(wakes.calls(), 0);
    drop(runtime);

    let reopened = open();
    assert_eq!(reopened.deferred_governance_report().unwrap(), queue);
    let transcript = reopened
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: reopened.memory_space_id().to_owned(),
            channel_id: "dm".to_owned(),
            conversation_id: "batch".to_owned(),
            limit: 4,
            cursor: None,
            view: TranscriptReplayView::ModelContext,
        })
        .unwrap();
    let ids: Vec<_> = transcript
        .slice
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect();
    assert_eq!(ids, ["existing"]);

    let retry = reopened.finalize_turn_batch(batch([first])).unwrap();
    assert_eq!((retry.committed_count, retry.replayed_count), (1, 0));
    assert_eq!(retry.turn_reports[0].sequence, 2);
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

    let mut user_only = make_turn(
        "alice-b2",
        "dm",
        "chat-alice",
        alice_dm.subject_id(),
        "Also schedule follow-up on Friday",
        "",
    );
    user_only.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
    user_only.assistant_messages.clear();
    let batch_req = batch([
        make_turn(
            "alice-b1",
            "dm",
            "chat-alice",
            alice_dm.subject_id(),
            "Private medical lab code X99-SECRET",
            "Noted privately for our next check-in.",
        ),
        user_only,
    ]);

    let wakes = Arc::new(WakeCounter::default());
    alice_dm.register_learning_wake_sink(wakes.clone());
    let first_batch = alice_dm.finalize_turn_batch(batch_req.clone()).unwrap();
    assert_eq!(wakes.calls(), 1);
    assert_eq!(first_batch.committed_count, 2);
    assert_eq!(first_batch.replayed_count, 0);
    assert_eq!(first_batch.working_continuity_pulses_recorded, 1);

    let replay_batch = alice_dm.finalize_turn_batch(batch_req).unwrap();
    assert_eq!(replay_batch.committed_count, 0);
    assert_eq!(replay_batch.replayed_count, 2);
    assert_eq!(replay_batch.working_continuity_pulses_recorded, 0);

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

#[test]
fn system_event_continuity_bridges_owner_channels_isolates_quota_and_withdraws() {
    use bm_core::memory::{
        ContinuityPulseKind, MemoryEvidenceAuthority, TranscriptLifecycleTransition,
    };
    use bm_sdk::{
        MemoryCapabilityPolicy, MemoryTranscriptLifecycleRequest, MemoryTurnFinalizeRequest,
        NoopMemoryAuditSink,
    };

    let store = support::open_memory_store(
        StoreBackendConfig::in_memory(support::host_test_profile()).unwrap(),
    )
    .unwrap();

    let daemon_rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("daemon", "host-ops").unwrap())
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_001_000)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .build()
        .unwrap();

    let user_turn = make_turn(
        "user-desktop-1",
        "desktop",
        "desk-1",
        daemon_rt.subject_id(),
        "USER-ANCHOR-91 keep this conversation",
        "Noted.",
    );
    let desktop_rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("desktop", "desk-1").unwrap())
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_000_900)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    desktop_rt
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: user_turn,
            learning: PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    let make_sys_turn = |id: &str, channel: &str, text: &str| CanonicalTurnDelta {
        turn_id: id.to_owned(),
        conversation: ConversationScope {
            channel: channel.to_owned(),
            chat_id: "host-ops".to_owned(),
            conversation_id: Some("host-ops".to_owned()),
        },
        subject: daemon_rt.subject_id().to_owned(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::System,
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
        input_messages: vec![TranscriptInputMessage::new(
            "system",
            text,
            MemoryEvidenceAuthority::RuntimeObservation,
        )],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("restarted worker"),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };

    // `cron` channel system ticks must NOT enter working continuity.
    let cron_rt = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("cron", "host-ops").unwrap())
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_000_950)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    cron_rt
        .finalize_turn(MemoryTurnFinalizeRequest {
            turn: make_sys_turn("cron-1", "cron", "CRON-NOISE-99"),
            learning: PostTurnLearningInputV3::empty(),
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    // Non-cron system events (>6) must evict only old system events, preserving UserExchange.
    for i in 0..8 {
        let mut t = make_sys_turn(
            &format!("sys-{i}"),
            "daemon",
            &format!("SYS-REPAIR-{i} service restarted"),
        );
        if i == 7 {
            t.turn_id = "sys-latest".to_owned();
        }
        daemon_rt
            .finalize_turn(MemoryTurnFinalizeRequest {
                turn: t,
                learning: PostTurnLearningInputV3::empty(),
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .unwrap();
    }

    let wechat_owner = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-main", "owner-1").unwrap())
        .scope(MemoryScope::new("wechat", "owner-dm").unwrap())
        .store(store.clone())
        .clock(Arc::new(FixedClock(1_800_001_100)))
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    let owner_brief = wechat_owner
        .project_brief(MemoryBriefProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "wechat-ask-1".to_owned(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "昨晚出啥事没？".to_owned(),
            system_max_len: 4096,
            max_episodic_pulses: 8,
            max_factual_items: 0,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    let owner_block = owner_brief.provider_payload().system_memory_block();
    assert!(
        owner_block.contains("USER-ANCHOR-91"),
        "system events must not evict user exchange:\n{owner_block}"
    );
    assert!(
        owner_block.contains("(daemon [system]) SYS-REPAIR-7"),
        "latest system event must render with [system] tag:\n{owner_block}"
    );
    assert!(!owner_block.contains("CRON-NOISE-99"));
    assert!(!owner_block.contains("SYS-REPAIR-0"));
    assert!(!owner_block.contains("SYS-REPAIR-1"));

    // External relationship scope must NEVER receive SystemEvent pulses.
    let external_rel_rt = MemoryRuntime::builder()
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
        .clock(Arc::new(FixedClock(1_800_001_100)))
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .build()
        .unwrap();
    let ext_out = external_rel_rt
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "ext-ask-1".to_owned(),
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
        !ext_out
            .provider_payload()
            .system_memory_block()
            .contains("SYS-REPAIR-"),
        "external relationship must never see system events"
    );

    // Mask withdraws the system event pulse from continuity.
    let _ = ContinuityPulseKind::SystemEvent;
    daemon_rt
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: daemon_rt.memory_space_id().to_owned(),
            channel_id: "daemon".to_owned(),
            conversation_id: "host-ops".to_owned(),
            turn_id: Some("sys-latest".to_owned()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "hide_ops_event".to_owned(),
        })
        .unwrap();
    let after_mask = wechat_owner
        .project_brief(MemoryBriefProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: "wechat-ask-2".to_owned(),
            },
            temporal_operation: MemoryRecallTemporalOperation::Current,
            user_query: "昨晚出啥事没？".to_owned(),
            system_max_len: 4096,
            max_episodic_pulses: 8,
            max_factual_items: 0,
            include_procedural_hints: false,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(
        !after_mask
            .provider_payload()
            .system_memory_block()
            .contains("SYS-REPAIR-7"),
        "Mask must withdraw system event pulse"
    );
}
