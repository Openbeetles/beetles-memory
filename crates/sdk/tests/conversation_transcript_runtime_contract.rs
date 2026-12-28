#![cfg(feature = "nonproduction-replay-harness")]

#[path = "conversation_transcript_runtime_contract/catalog_disclosure.rs"]
mod catalog_disclosure;
#[path = "conversation_transcript_runtime_contract/compaction.rs"]
mod compaction;
mod support;

use bm_core::platform::Platform as _;
use bm_sdk::{
    default_agent_subject_id, primary_human_subject_id, ActorAttribution, CanonicalTurnDelta,
    ConversationKey, ConversationScope, DerivedMemoryPlane, DerivedMemoryRef, HostOpaqueRef,
    HostRefRelation, HostRefVisibility, LongTermMemoryDraft, LongTermMemoryKind,
    LongTermMemoryProvenance, MemoryArchiveScope, MemoryCandidateContent,
    MemoryCandidateSemanticDecision, MemoryCandidateSemanticJudgment, MemoryCandidateTarget,
    MemoryConversationListRequest, MemoryEvidenceAuthority, MemoryInspectionRequest,
    MemoryMaintenanceRequest, MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryProjectionRequest,
    MemoryRecallRequest, MemoryReplayRequest, MemorySemanticJudgmentSource,
    MemorySpaceExportRequest, MemorySpaceImportRequest, MemorySpacePrivateMaterialPolicy,
    MemorySubjectVisibilityPolicy, MemoryTranscriptActivityRequest,
    MemoryTranscriptAttrWriteRequest, MemoryTranscriptCommitRequest, MemoryTranscriptExportRequest,
    MemoryTranscriptLifecycleRequest, MemoryTranscriptReplayRequest, MemoryTranscriptSearchRequest,
    MemoryTranscriptSearchScope, MemoryTranscriptTimelineRequest, MemoryTurnDeliveryStatus,
    MemoryTurnFinalizeRequest, MemoryTurnProtocol, MemoryTurnSource, MemoryWriteCandidate,
    MemoryWriteRequest, ParsedLongTermMemoryExtraction, PressureLevel, ProfileId,
    RuntimeLifecycleModeInput, TranscriptAssistantMessage, TranscriptAttrEnvelope,
    TranscriptAttrGovernance, TranscriptAttrLink, TranscriptAttrRedactionPolicy,
    TranscriptAttrScope, TranscriptAttrSource, TranscriptAttrSourceKind, TranscriptAttrTarget,
    TranscriptAttrValueKind, TranscriptCatalogLifecycle, TranscriptEvidenceRef,
    TranscriptInputMessage, TranscriptLifecycleTransition, TranscriptQueryCursor,
    TranscriptRedactionReason, TranscriptReplayView, TranscriptSearchLifecycle,
    TranscriptSearchSort, TranscriptTimelineAnchor, TranscriptUtcRange,
};
use serde_json::json;

use support::{
    empty_store_platform, test_runtime_with_delegated_actor, test_runtime_with_scope_and_subject,
    test_runtime_with_scope_subject_and_privacy, StaticHttpClient, StaticLlmClient,
};

fn turn_source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: bm_sdk::IngressKind::User,
        channel: "llm.gateway".to_string(),
        provider: Some("ollama".to_string()),
        protocol: MemoryTurnProtocol::OllamaChat,
        endpoint: Some("/api/chat".to_string()),
        model_alias: Some("qwen".to_string()),
        model_resolved: Some("qwen3".to_string()),
        request_id: Some("req-transcript".to_string()),
        client_conversation_hint: Some("window-a".to_string()),
    }
}

fn finalize_request(user: &str, assistant: &str) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: format!("turn-{}", user.len()),
            conversation: ConversationScope {
                channel: "llm.gateway".to_string(),
                chat_id: "chat-a".to_string(),
                conversation_id: Some("conversation-a".to_string()),
            },
            subject: "subject-default".to_string(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: turn_source(),
            actor: None,
            input_messages: vec![TranscriptInputMessage::user(user)],
            assistant_messages: vec![TranscriptAssistantMessage::complete(
                TranscriptInputMessage::assistant(assistant),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        },
        learning: bm_sdk::PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

fn indexed_transcript_turn(index: usize) -> CanonicalTurnDelta {
    let mut request = finalize_request(
        &format!("history user message {index}"),
        &format!("history assistant message {index}"),
    );
    request.turn.turn_id = format!("history-turn-{index:03}");
    request.turn
}

#[test]
fn cancelled_turn_replays_all_settled_assistant_messages_in_order() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut turn = finalize_request("请接着说", "第一段").turn;
    turn.turn_id = "settled-interruption".into();
    turn.delivery_status = MemoryTurnDeliveryStatus::Cancelled;
    turn.assistant_messages = vec![
        TranscriptAssistantMessage::complete(TranscriptInputMessage::assistant("第一段")),
        TranscriptAssistantMessage::complete(TranscriptInputMessage::assistant("第二段")),
        TranscriptAssistantMessage::interrupted_delivered_prefix(
            TranscriptInputMessage::assistant("第三段已经说出"),
        ),
    ];
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .unwrap();
    let stored = &replay.slice.turns[0];
    assert_eq!(stored.delivery_status, MemoryTurnDeliveryStatus::Cancelled);
    assert_eq!(stored.assistant_messages.len(), 3);
    assert_eq!(
        stored
            .assistant_messages
            .iter()
            .map(|entry| entry.message.content.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["第一段", "第二段", "第三段已经说出"]
    );
}

fn commit_repeated_turn_with_readmission(
    runtime: &bm_sdk::MemoryRuntime,
    store: &bm_sdk::MemoryStoreHandle,
    request: MemoryTranscriptCommitRequest,
) {
    let before = store.export_replay_snapshot().unwrap();
    if let Err(error) = runtime.commit_transcript(request.clone()) {
        let expired = std::iter::successors(
            Some(&error as &(dyn std::error::Error + 'static)),
            |source| source.source(),
        )
        .any(|source| {
            source.downcast_ref::<bm_sdk::RuntimeBudgetReadmissionRequired>()
                == Some(&bm_sdk::RuntimeBudgetReadmissionRequired::StaleOrExpired)
        });
        assert!(expired, "unexpected transcript commit rejection: {error}");
        // A post-commit lifecycle error must never be mistaken for a zero-write rejection.
        assert_eq!(store.export_replay_snapshot().unwrap(), before);
        runtime.refresh_runtime_resource_snapshot().unwrap();
        // Exactly one new public call replans the same intent under fresh real resources.
        // No stale plan/admission, second retry, TTL override, or arbitrary-error fallback.
        runtime.commit_transcript(request).unwrap();
    }
}

fn register_chat_subjects(platform: &bm_sdk::MemoryStoreHandle) {
    let mut registry = bm_sdk::SubjectRegistry::single_agent_default_with_subject(
        "owner-default",
        "agent-main",
        None,
        "subject-default",
    )
    .unwrap();
    registry
        .upsert_subject(bm_sdk::SubjectDescriptor::agent_persona(
            "subject-other",
            "Other Agent",
        ))
        .unwrap();
    platform.initialize_subject_registry(registry).unwrap();
}

fn repeated_turns_reopen_contract(mut open: impl FnMut() -> bm_sdk::MemoryStoreHandle) {
    let profile = support::host_test_profile();
    let mut identities = std::collections::BTreeSet::new();
    {
        let platform = open();
        register_chat_subjects(&platform);
        let runtime = test_runtime_with_scope_and_subject(
            platform.clone(),
            profile,
            "llm.gateway",
            "chat-a",
            "subject-default",
        );
        // Exceed the Session ring size: its count cannot be a message identity.
        for index in 0..70 {
            let mut request = finalize_request("repeated-cobalt-user", "repeated answer");
            request.turn.turn_id = format!("repeat-{index}");
            request.turn.source.request_id = Some(format!("request-{index}"));
            request.turn.input_messages[0].observed_at = 1_800_000_000 + index;
            request.turn.assistant_messages[0].message.observed_at = 1_800_000_000 + index;
            if index < 2 {
                runtime.finalize_turn(request.clone()).unwrap();
                let before = platform.export_replay_snapshot().unwrap();
                runtime.finalize_turn(request.clone()).unwrap();
                assert_eq!(platform.export_replay_snapshot().unwrap(), before);
            } else {
                commit_repeated_turn_with_readmission(
                    &runtime,
                    &platform,
                    MemoryTranscriptCommitRequest {
                        turn: request.turn.clone(),
                        host_refs: vec![],
                    },
                );
            }
            let key =
                ConversationKey::from_delta(runtime.memory_space_id(), &request.turn).unwrap();
            let record = platform
                .replay_harness()
                .conversation_transcript_store()
                .get_turn(&key, runtime.subject_id(), &request.turn.turn_id)
                .unwrap()
                .unwrap();
            assert_eq!(record.input_messages.len(), 1);
            assert_eq!(record.input_messages[0].content, "repeated-cobalt-user");
            assert_eq!(record.input_messages[0].observed_at, 1_800_000_000 + index);
            assert!(identities.insert(record.input_messages[0].message_id.clone()));
            assert!(identities.insert(record.assistant_messages[0].message.message_id.clone()));
            if index == 69 {
                let before = platform.export_replay_snapshot().unwrap();
                request.turn.input_messages[0].content = "changed payload".into();
                assert!(runtime
                    .commit_transcript(MemoryTranscriptCommitRequest {
                        turn: request.turn,
                        host_refs: vec![]
                    })
                    .is_err());
                assert_eq!(platform.export_replay_snapshot().unwrap(), before);
            }
        }
    }
    let platform = open();
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    for view in [
        TranscriptReplayView::HostUi,
        TranscriptReplayView::ModelContext,
    ] {
        let mut cursor = None;
        let mut restored_ids = std::collections::BTreeSet::new();
        loop {
            let page = runtime
                .replay_transcript(MemoryTranscriptReplayRequest {
                    memory_space_id: runtime.memory_space_id().into(),
                    channel_id: "llm.gateway".into(),
                    conversation_id: "conversation-a".into(),
                    limit: 8,
                    cursor,
                    view,
                })
                .unwrap();
            for turn in &page.slice.turns {
                assert_eq!(turn.input_messages.len(), 1);
                assert_eq!(
                    turn.input_messages[0].content.as_deref(),
                    Some("repeated-cobalt-user")
                );
                assert_eq!(
                    turn.input_messages[0].observed_at,
                    1_800_000_000 + turn.sequence - 1
                );
                for message in turn
                    .input_messages
                    .iter()
                    .chain(turn.assistant_messages.iter().map(|entry| &entry.message))
                {
                    assert!(
                        restored_ids.insert(message.message_id.clone()),
                        "replay must not overlap"
                    );
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(
            restored_ids, identities,
            "reopen replay must neither omit nor invent messages"
        );
        let timeline = runtime
            .query_transcript_timeline(MemoryTranscriptTimelineRequest {
                channel_id: "llm.gateway".into(),
                conversation_id: "conversation-a".into(),
                anchor: TranscriptTimelineAnchor::Latest,
                limit: 8,
                cursor: None,
                view,
            })
            .unwrap();
        assert_eq!(timeline.page.turns.len(), 8);
        for turn in &timeline.page.turns {
            assert_eq!(turn.input_messages.len(), 1);
            assert_eq!(
                turn.input_messages[0].content.as_deref(),
                Some("repeated-cobalt-user")
            );
            assert!(identities.contains(&turn.input_messages[0].message_id));
        }
        let search = runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                range: None,
                scope: MemoryTranscriptSearchScope::ExactConversation {
                    channel_id: "llm.gateway".into(),
                    conversation_id: "conversation-a".into(),
                },
                query_text: "cobalt".into(),
                sort: TranscriptSearchSort::ObservedAtDescending,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 8,
                cursor: None,
                view,
            })
            .unwrap();
        assert_eq!(search.page.hits.len(), 8);
    }
    let other = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-other",
    );
    let replay = other
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: other.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(replay.slice.turns.is_empty());
}

#[test]
fn repeated_turns_survive_in_memory_runtime_recreation() {
    let store = empty_store_platform(support::host_test_profile());
    repeated_turns_reopen_contract(|| store.clone());
}

#[test]
#[cfg(feature = "sqlite-store")]
fn repeated_turns_survive_sqlite_close_reopen() {
    let root = std::env::temp_dir().join(format!(
        "bm-repeat-sqlite-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    repeated_turns_reopen_contract(|| {
        support::open_memory_store(
            bm_sdk::StoreBackendConfig::sqlite(root.join("store.db"), support::host_test_profile())
                .unwrap(),
        )
        .unwrap()
    });
    std::fs::remove_dir_all(root).unwrap();
}

fn host_ref() -> HostOpaqueRef {
    host_ref_with_visibility("T-42", HostRefVisibility::Export)
}

fn host_ref_with_visibility(id: &str, visibility: HostRefVisibility) -> HostOpaqueRef {
    HostOpaqueRef {
        host_kind: "generic-host".to_string(),
        business_ref_type: "ticket".to_string(),
        business_ref_id: id.to_string(),
        relation: HostRefRelation::Related,
        visibility,
        label: Some(format!("opaque ticket {id}")),
    }
}

fn model_usage_attr(
    key: ConversationKey,
    turn_id: &str,
    message_id: &str,
    visibility: HostRefVisibility,
) -> TranscriptAttrEnvelope {
    TranscriptAttrEnvelope {
        attr_id: format!("usage-{turn_id}-{message_id}"),
        target: TranscriptAttrTarget {
            key,
            scope: TranscriptAttrScope::Message,
            turn_id: turn_id.to_string(),
            message_id: Some(message_id.to_string()),
        },
        key: "host.beetle_agent.model_usage".to_string(),
        value_kind: TranscriptAttrValueKind::JsonObject,
        schema_ref: Some("beetle-agent.model-usage.v1".to_string()),
        value: json!({
            "status": "measured",
            "input_tokens": 33,
            "output_tokens": 7,
            "usage_source": "provider_reported"
        }),
        visibility,
        source: TranscriptAttrSource {
            writer: "beetle-agent".to_string(),
            source_kind: TranscriptAttrSourceKind::ProviderReported,
            written_at: 1_800_000_010,
            audit_reason: "model invocation completed".to_string(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 4096,
            redaction_policy: TranscriptAttrRedactionPolicy::MetadataSurvivesMask,
            export_allowed: false,
        },
        links: vec![TranscriptAttrLink {
            relation: "model_invocation".to_string(),
            ref_kind: "model_invocation_id".to_string(),
            ref_id: "model-1".to_string(),
        }],
        created_at: 1_800_000_010,
        updated_at: 1_800_000_010,
    }
}

#[test]
fn finalize_turn_commits_conversation_transcript_in_runtime_memory_space() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );

    let report = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("记住我是青川", "好的，青川。"),
        )
        .unwrap();
    assert!(report.session_commit.committed);

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();

    assert_eq!(replay.slice.turns.len(), 1);
    assert_eq!(replay.slice.turns[0].subject, "subject-default");
    assert_eq!(
        replay.slice.turns[0].input_messages[0].content.as_deref(),
        Some("记住我是青川")
    );
    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn host_desktop_profiles_can_read_host_ui_transcript_without_debug_replay() {
    #[cfg(target_os = "macos")]
    let profiles = [
        ProfileId::DesktopMacosStandaloneMemory,
        ProfileId::DesktopMacosEmbeddedSdk,
    ];
    #[cfg(target_os = "windows")]
    let profiles = [ProfileId::DesktopWindowsEmbeddedSdk];
    #[cfg(target_os = "linux")]
    let profiles = [ProfileId::DesktopLinuxEmbeddedSdk];

    for profile in profiles {
        let platform = empty_store_platform(profile);
        let runtime = test_runtime_with_scope_and_subject(
            platform,
            profile,
            "llm.gateway",
            "chat-a",
            "subject-default",
        );

        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: finalize_request("桌面写入聊天", "桌面读回聊天。").turn,
                host_refs: vec![host_ref_with_visibility("UI-1", HostRefVisibility::HostUi)],
            })
            .expect("desktop transcript commit should be allowed");

        let replay = runtime
            .replay_transcript(MemoryTranscriptReplayRequest {
                memory_space_id: runtime.memory_space_id().to_string(),
                channel_id: "llm.gateway".to_string(),
                conversation_id: "conversation-a".to_string(),
                limit: 10,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .expect("desktop HostUi transcript read should be allowed");

        assert_eq!(replay.slice.view, TranscriptReplayView::HostUi);
        assert_eq!(replay.slice.turns.len(), 1);
        assert_eq!(
            replay.slice.turns[0].input_messages[0].content.as_deref(),
            Some("桌面写入聊天")
        );
        assert_eq!(replay.slice.turns[0].host_refs.len(), 1);
        assert_eq!(replay.slice.turns[0].host_refs[0].business_ref_id, "UI-1");

        assert!(
            runtime
                .replay(MemoryReplayRequest {
                    chat_id: "chat-a".to_string(),
                    limit: 10,
                })
                .is_err(),
            "desktop HostUi transcript read must not enable intelligence replay for {}",
            profile.as_str()
        );
    }
}

#[test]
fn desktop_transcript_export_fails_closed_when_privacy_denies_export() {
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let platform = empty_store_platform(profile);
    let mut privacy = MemoryPrivacyPolicy::standard_private_boundary();
    privacy.export_allowed = false;
    let runtime = test_runtime_with_scope_subject_and_privacy(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
        privacy,
    );

    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: finalize_request("privacy-gated export", "transcript remains replayable").turn,
            host_refs: Vec::new(),
        })
        .expect("privacy export denial must not hide transcript commit");
    runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .expect("privacy export denial must not hide host transcript replay");

    let error = runtime
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
        })
        .expect_err("transcript export must fail closed at the runtime boundary");
    assert_eq!(error.stage(), "memory_runtime_operation");
    assert!(error.to_string().contains("export.transcript"));
}

#[test]
fn runtime_records_transcript_attrs_and_replays_host_ui_message_usage() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: finalize_request("统计这条模型回复", "已统计。").turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .unwrap();
    let turn = &replay.slice.turns[0];
    let message_id = turn.assistant_messages[0].message.message_id.clone();
    let attr = model_usage_attr(
        replay.slice.key.clone(),
        &turn.turn_id,
        &message_id,
        HostRefVisibility::HostUi,
    );

    let report = runtime
        .record_transcript_attrs(MemoryTranscriptAttrWriteRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            attrs: vec![attr.clone()],
            idempotency_key: Some("usage-write-1".to_string()),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(report.accepted_attrs, vec![attr.clone()]);
    assert!(report.rejected_attrs.is_empty());
    assert!(report.redactions_preview.is_empty());
    assert!(!report.profile_budget_applied);
    assert!(report.audit_event_id.is_some());

    let host_ui = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(
        host_ui.slice.turns[0].assistant_messages[0].message.attrs,
        vec![attr]
    );
}

#[test]
fn runtime_transcript_attr_dry_run_reports_without_persisting() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: finalize_request("dry run attr", "not persisted.").turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    let key = ConversationKey::new(
        runtime.memory_space_id().to_string(),
        "llm.gateway",
        "conversation-a",
    )
    .unwrap();
    let attr = model_usage_attr(key, "turn-12", "missing-message", HostRefVisibility::HostUi);

    let report = runtime
        .record_transcript_attrs(MemoryTranscriptAttrWriteRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            attrs: vec![attr],
            idempotency_key: Some("usage-write-dry-run".to_string()),
            dry_run: true,
        })
        .unwrap();

    assert!(report.accepted_attrs.is_empty());
    assert_eq!(report.rejected_attrs.len(), 1);
    assert_eq!(report.redactions_preview.len(), 1);
    assert_eq!(
        report.redactions_preview[0].reason,
        TranscriptRedactionReason::AttrVisibility
    );
    assert!(report.audit_event_id.is_some());
    let host_ui = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(host_ui.slice.turns[0].assistant_messages[0]
        .message
        .attrs
        .is_empty());
}

#[test]
fn finalize_turn_preserves_host_provided_actor_attribution() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let human_subject_id = primary_human_subject_id("owner-default");
    let mounted_subject_id = default_agent_subject_id("agent-alpha");
    let runtime = test_runtime_with_delegated_actor(
        platform.clone(),
        profile,
        "agent-alpha",
        &human_subject_id,
        "chat-a",
    );
    let mut request = finalize_request("由宿主事件触发", "已记录。");
    request.turn.subject = mounted_subject_id.clone();
    request.turn.actor = Some(ActorAttribution {
        speaker_id: "runtime-dispatcher".to_string(),
        speaker_kind: "runtime".to_string(),
        subject_id: Some(mounted_subject_id.clone()),
        actor_subject_id: Some(human_subject_id.clone()),
        mounted_subject_id: Some(mounted_subject_id.clone()),
        agent_id: Some("agent-alpha".to_string()),
        triggered_by: Some("host:event:42".to_string()),
    });

    runtime
        .finalize_turn_with_inline_governance(None, None, request)
        .unwrap();

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::OperatorAudit,
        })
        .unwrap();

    let turn = &replay.slice.turns[0];
    assert_eq!(
        turn.actor.actor_subject_id.as_deref(),
        Some(human_subject_id.as_str())
    );
    assert_eq!(
        turn.actor.mounted_subject_id.as_deref(),
        Some(mounted_subject_id.as_str())
    );
    assert_eq!(turn.actor.agent_id.as_deref(), Some("agent-alpha"));
    assert_eq!(
        turn.input_messages[0].actor.triggered_by.as_deref(),
        Some("host:event:42")
    );
}

#[test]
fn projection_uses_transcript_substrate_after_session_shadow_is_cleared() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request(
                "transcript-only user evidence",
                "transcript-only assistant evidence",
            ),
        )
        .unwrap();
    runtime
        .replay_harness()
        .session_store()
        .clear("chat-a")
        .unwrap();

    let projection = runtime
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "what evidence exists?".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();

    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
    assert!(projection
        .provider_payload()
        .recent_messages()
        .iter()
        .any(|message| message.content == "transcript-only user evidence"));
    assert!(projection
        .provider_payload()
        .recent_messages()
        .iter()
        .any(|message| message.content == "transcript-only assistant evidence"));
}

#[test]
fn projection_does_not_fallback_to_session_shadow_after_transcript_mask() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let finalize = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request(
                "masked transcript user evidence",
                "masked transcript assistant evidence",
            ),
        )
        .unwrap();
    let turn_id = finalize.transcript_commit.unwrap().turn_id;
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn_id),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "projection_should_fail_closed".to_string(),
        })
        .unwrap();

    let projection = runtime
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "what evidence exists?".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();

    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
    assert!(!projection
        .provider_payload()
        .recent_messages()
        .iter()
        .any(|message| message.content.contains("masked transcript")));
}

#[test]
fn transcript_backed_projection_honors_recent_message_limit() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("limit first user", "limit first assistant"),
        )
        .unwrap();
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("limit second user", "limit second assistant"),
        )
        .unwrap();
    runtime
        .replay_harness()
        .session_store()
        .clear("chat-a")
        .unwrap();

    let projection = runtime
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "limit evidence".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 1,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();

    assert_eq!(projection.provider_payload().recent_messages().len(), 1);
    assert!(!projection
        .provider_payload()
        .recent_messages()
        .iter()
        .any(|message| message.content == "limit first user"));
    assert!(projection
        .provider_payload()
        .recent_messages()
        .iter()
        .any(|message| message.content == "limit second assistant"));
}

#[test]
fn fresh_runtime_does_not_fallback_to_session_shadow_after_transcript_mask() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let finalize = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request(
                "fresh runtime masked user evidence",
                "fresh runtime masked assistant evidence",
            ),
        )
        .unwrap();
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(finalize.transcript_commit.unwrap().turn_id),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "fresh_runtime_consumer_should_fail_closed".to_string(),
        })
        .unwrap();

    let fresh_runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let projection = fresh_runtime
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "what evidence exists?".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .unwrap();

    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
    assert!(!projection
        .provider_payload()
        .system_memory_block()
        .contains("fresh runtime masked"));
}

#[test]
fn fresh_runtime_does_not_fallback_to_session_shadow_after_transcript_raw_delete() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let finalize = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request(
                "fresh runtime deleted user evidence",
                "fresh runtime deleted assistant evidence",
            ),
        )
        .unwrap();
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(finalize.transcript_commit.unwrap().turn_id),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "fresh_runtime_delete_raw_should_fail_closed".to_string(),
        })
        .unwrap();

    let fresh_runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let inspect = fresh_runtime
        .inspect(MemoryInspectionRequest {
            query: "deleted evidence".to_string(),
            system_max_len: 4096,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();

    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
    assert!(!format!("{:?}", inspect.working).contains("fresh runtime deleted"));
}

#[test]
fn import_rejects_tampered_transcript_alias_before_runtime_projection() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request(
                "corrupt alias raw user evidence",
                "corrupt alias raw assistant evidence",
            ),
        )
        .unwrap();
    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );

    let mut snapshot = platform.replay_harness().export_store_snapshot().unwrap();
    let (_, meta_value) = snapshot
        .json
        .get_mut("conversation_meta")
        .and_then(|docs| docs.iter_mut().next())
        .expect("conversation meta doc");
    *meta_value = serde_json::json!({
        "key": 7,
        "mounted_subject_id": "subject-default",
    });
    let corrupt_platform = empty_store_platform(profile);
    let error = corrupt_platform
        .replay_harness()
        .import_store_snapshot(&snapshot)
        .expect_err("tampered conversation meta must fail at the import boundary");
    assert_eq!(error.stage(), "store_snapshot_import");
}

#[test]
fn recall_inspect_and_maintenance_do_not_fallback_to_session_shadow_after_transcript_mask() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let finalize = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request(
                "forbidden redaction user evidence",
                "forbidden redaction assistant evidence",
            ),
        )
        .unwrap();
    let turn_id = finalize.transcript_commit.unwrap().turn_id;
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn_id),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "consumer_paths_should_fail_closed".to_string(),
        })
        .unwrap();

    let recall = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            query: "evidence".to_string(),
            limit: 8,
            tool_registry_refs: Vec::new(),
        })
        .unwrap();
    assert!(!format!("{:?}", recall.working).contains("forbidden redaction"));

    let inspect = runtime
        .inspect(MemoryInspectionRequest {
            query: "evidence".to_string(),
            system_max_len: 4096,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
        })
        .unwrap();
    assert!(!format!("{:?}", inspect.working).contains("forbidden redaction"));

    let mut http = StaticHttpClient;
    let llm = StaticLlmClient::summary_response("Summary: consumer mask check");
    let maintenance = runtime
        .maintain(
            &mut http,
            &llm,
            MemoryMaintenanceRequest {
                ingress: bm_sdk::IngressKind::User,
                user_content: "new unmasked input".to_string(),
                reply_content: "new unmasked reply".to_string(),
                tool_calls: 0,
                external_content_used: false,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            },
        )
        .unwrap()
        .report
        .expect("maintenance report");
    assert_eq!(maintenance.after_count, 0);
    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
}

#[test]
fn runtime_lifecycle_request_deletes_raw_transcript_and_leaves_no_session_copy() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(None, None, finalize_request("需要脱敏", "已记录。"))
        .unwrap();

    let lifecycle = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: None,
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "privacy_request".to_string(),
        })
        .unwrap();
    assert_eq!(lifecycle.transcript.affected_turns, 1);

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();

    assert_eq!(replay.slice.turns[0].input_messages[0].content, None);
    assert!(replay.slice.audit.redacted_messages > 0);
    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
}

#[test]
fn lifecycle_request_without_affected_turns_reports_noop() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("存在的 turn", "已记录。"),
        )
        .unwrap();

    let lifecycle = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some("missing-turn".to_string()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "no matching turn".to_string(),
        })
        .unwrap();

    assert_eq!(lifecycle.transcript.affected_turns, 0);
    assert!(!lifecycle.lifecycle_report.changed);
}

#[test]
fn candidate_write_records_transcript_derived_ref_for_lifecycle_impact() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let finalize = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("我偏好简洁回答", "已记录。"),
        )
        .unwrap();
    assert!(finalize
        .transcript_commit
        .as_ref()
        .is_some_and(|commit| commit.committed));

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .unwrap();
    let turn = &replay.slice.turns[0];
    let message = &turn.input_messages[0];
    let evidence_ref = TranscriptEvidenceRef {
        canonical_turn_digest: None,
        memory_space_id: runtime.memory_space_id().to_string(),
        channel_id: "llm.gateway".to_string(),
        conversation_id: "conversation-a".to_string(),
        turn_id: turn.turn_id.clone(),
        message_id: Some(message.message_id.clone()),
        subject_id: Some("subject-default".to_string()),
        authority: Some(MemoryEvidenceAuthority::UserAsserted),
    };

    let write = runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "candidate-concise-style".to_string(),
                authority: MemoryEvidenceAuthority::UserAsserted,
                target: MemoryCandidateTarget::LongTermMemory {
                    kind: LongTermMemoryKind::Preference,
                    topic: "response_style".to_string(),
                },
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::OnlySubjects(
                    vec![runtime.subject_id().to_owned()],
                )),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "response_style".to_string(),
                    body: "The user prefers concise answers.".to_string(),
                    keywords: vec!["concise".to_string()],
                },
                evidence_refs: vec![evidence_ref.display_citation()],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::LlmGovernance,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(MemoryCandidateTarget::LongTermMemory {
                        kind: LongTermMemoryKind::Preference,
                        topic: "response_style".to_string(),
                    }),
                    reason: "user_asserted_preference".to_string(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .unwrap();
    assert_eq!(write.changed, 1);

    let err = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn.turn_id.clone()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "review_preference_source".to_string(),
        })
        .expect("facet-backed transcript source withdrawal must compose with lifecycle");

    assert_eq!(err.transcript.affected_turns, 1);
}

#[test]
fn candidate_write_records_only_second_stage_accepted_derived_refs() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("我发了一段不能直接变成长记忆的材料", "我会只保留证据。"),
        )
        .unwrap();

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .unwrap();
    let turn = &replay.slice.turns[0];
    let message = &turn.input_messages[0];
    let evidence_ref = TranscriptEvidenceRef {
        canonical_turn_digest: None,
        memory_space_id: runtime.memory_space_id().to_string(),
        channel_id: "llm.gateway".to_string(),
        conversation_id: "conversation-a".to_string(),
        turn_id: turn.turn_id.clone(),
        message_id: Some(message.message_id.clone()),
        subject_id: Some("subject-default".to_string()),
        authority: Some(MemoryEvidenceAuthority::UserAsserted),
    };

    let mut positive_turn = finalize_request("我喜欢简洁且准确的回复。", "我会保留这个明确偏好。");
    positive_turn.turn.turn_id = "turn-positive-preference".into();
    positive_turn.turn.source.request_id = Some("request-positive-preference".into());
    runtime
        .finalize_turn_with_inline_governance(None, None, positive_turn)
        .unwrap();
    let positive_evidence = TranscriptEvidenceRef {
        turn_id: "turn-positive-preference".into(),
        message_id: None,
        ..evidence_ref.clone()
    };

    let write = runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![
                MemoryWriteCandidate {
                    candidate_id: "candidate-structured-fact".to_string(),
                    authority: MemoryEvidenceAuthority::UserAsserted,
                    target: MemoryCandidateTarget::LongTermMemory {
                        kind: LongTermMemoryKind::Fact,
                        topic: "release_notes_blob".to_string(),
                    },
                    long_term_subject_visibility: Some(
                        MemorySubjectVisibilityPolicy::OnlySubjects(vec![runtime
                            .subject_id()
                            .to_owned()]),
                    ),
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    content: MemoryCandidateContent::Text {
                        topic: "release_notes_blob".to_string(),
                        body: "# Release notes\n- copied item\n- another copied item".to_string(),
                        keywords: vec!["release".to_string()],
                    },
                    evidence_refs: vec![evidence_ref.display_citation()],
                    canonical_entities: Vec::new(),
                    semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                        source: MemorySemanticJudgmentSource::LlmGovernance,
                        decision: MemoryCandidateSemanticDecision::Accept,
                        governed_target: Some(MemoryCandidateTarget::LongTermMemory {
                            kind: LongTermMemoryKind::Fact,
                            topic: "release_notes_blob".to_string(),
                        }),
                        reason: "candidate_requires_second_stage_shared_fact_governance"
                            .to_string(),
                    }),
                    governed_evidence_refs: Vec::new(),
                },
                MemoryWriteCandidate {
                    candidate_id: "candidate-positive-preference".to_string(),
                    authority: MemoryEvidenceAuthority::UserAsserted,
                    target: MemoryCandidateTarget::LongTermMemory {
                        kind: LongTermMemoryKind::Preference,
                        topic: "response_style".to_string(),
                    },
                    long_term_subject_visibility: Some(
                        MemorySubjectVisibilityPolicy::OnlySubjects(vec![runtime
                            .subject_id()
                            .to_owned()]),
                    ),
                    privacy: MemoryPrivacyClass::SharedWithSubject,
                    content: MemoryCandidateContent::Text {
                        topic: "response_style".to_string(),
                        body: "用户偏好简洁且准确的回复。".to_string(),
                        keywords: vec!["summary".to_string()],
                    },
                    evidence_refs: vec![positive_evidence.display_citation()],
                    canonical_entities: Vec::new(),
                    semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                        source: MemorySemanticJudgmentSource::LlmGovernance,
                        decision: MemoryCandidateSemanticDecision::Accept,
                        governed_target: Some(MemoryCandidateTarget::LongTermMemory {
                            kind: LongTermMemoryKind::Preference,
                            topic: "response_style".to_string(),
                        }),
                        reason: "explicit_user_preference".to_string(),
                    }),
                    governed_evidence_refs: Vec::new(),
                },
            ],
        })
        .unwrap();
    assert_eq!(write.changed, 1);
    let accepted = &write
        .semantic_governance
        .as_ref()
        .unwrap()
        .accepted_candidate_ids;
    assert!(accepted.contains(&"candidate-structured-fact".to_string()));
    assert!(accepted.contains(&"candidate-positive-preference".to_string()));
    let key =
        ConversationKey::new(runtime.memory_space_id(), "llm.gateway", "conversation-a").unwrap();
    let derived = platform
        .replay_harness()
        .conversation_transcript_store()
        .list_derived_memory_refs(&key, runtime.subject_id(), None)
        .unwrap();
    let derived = derived
        .iter()
        .filter(|item| {
            matches!(
                item.plane,
                DerivedMemoryPlane::SharedFact | DerivedMemoryPlane::LongTerm
            )
        })
        .collect::<Vec<_>>();
    assert!(
        !derived.is_empty(),
        "real accepted factual derived reference"
    );
    assert!(
        derived
            .iter()
            .all(|item| item.plane == DerivedMemoryPlane::LongTerm
                && item.source.turn_id == "turn-positive-preference"),
        "only second-stage accepted source is linked"
    );

    let lifecycle = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn.turn_id.clone()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "second_stage_rejected_candidates_are_not_memory_impact".to_string(),
        })
        .unwrap();

    assert!(
        lifecycle.transcript.derived_memory_refs.is_empty(),
        "second-stage rejected candidates must not be reported as accepted memory impact: {:?}",
        lifecycle.transcript.derived_memory_refs
    );
}

#[test]
fn long_term_extraction_records_transcript_derived_ref_for_lifecycle_impact() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("我喜欢结构化摘要", "已记录。"),
        )
        .unwrap();
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .unwrap();
    let turn = &replay.slice.turns[0];
    let message = &turn.input_messages[0];
    let evidence_ref = TranscriptEvidenceRef {
        canonical_turn_digest: None,
        memory_space_id: runtime.memory_space_id().to_string(),
        channel_id: "llm.gateway".to_string(),
        conversation_id: "conversation-a".to_string(),
        turn_id: turn.turn_id.clone(),
        message_id: Some(message.message_id.clone()),
        subject_id: Some("subject-default".to_string()),
        authority: Some(MemoryEvidenceAuthority::UserAsserted),
    };

    let write = runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![LongTermMemoryDraft {
                    kind: LongTermMemoryKind::Preference,
                    privacy: bm_sdk::MemoryPrivacyClass::SharedWithSubject,
                    topic: "summary_style".to_string(),
                    content: "The user likes structured summaries.".to_string(),
                    keywords: vec!["structured".to_string()],
                    source_chat_id: Some("chat-a".to_string()),
                    source_type: None,
                    source_scope: None,
                    subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![runtime
                        .subject_id()
                        .to_owned()]),
                    provenance: LongTermMemoryProvenance::new(
                        MemoryEvidenceAuthority::UserAsserted,
                    ),
                    confidence: None,
                    freshness: None,
                    stale_hint: None,
                    supporting_citations: vec![evidence_ref.display_citation()],
                    canonical_entities: Vec::new(),
                    evidence_count: None,
                    observed_at: Some(10),
                    source_revision: None,
                    governed_evidence_refs: Vec::new(),
                }],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .unwrap();
    assert_eq!(write.changed, 1);

    let err = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn.turn_id.clone()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "review_extraction_source".to_string(),
        })
        .expect("facet-backed transcript source withdrawal commits atomically");

    assert_eq!(err.transcript.affected_turns, 1);
}

#[test]
fn automatic_post_turn_extraction_records_transcript_derived_ref_for_lifecycle_impact() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut http = StaticHttpClient;
    let llm = StaticLlmClient::summary_response(
        r#"[
            {
                "plane": "factual",
                "op": "upsert",
                "kind": "fact",
                "source_authority": "user_asserted",
                "topic": "primary_llm",
                "content": "当前主模型是 OpenAI。",
                "keywords": ["OpenAI", "主模型"]
            }
        ]"#,
    );
    let request = finalize_request(
        "当前主模型已经切到 OpenAI",
        "收到，这轮把主模型事实和证据一起写回 shared factual plane。",
    );
    let turn_id = request.turn.turn_id.clone();

    let report = runtime
        .finalize_turn_with_inline_governance(Some(&mut http), Some(&llm), request)
        .unwrap();
    assert_eq!(report.semantic_governance.accepted_count, 1);
    let entries = platform
        .replay_harness()
        .memory_space_long_term_memory_read_store(runtime.memory_space_id())
        .expect("scoped long-term read store")
        .list(10)
        .unwrap();
    assert!(
        entries.iter().any(|entry| entry.topic == "primary_llm"
            && entry
                .supporting_citations
                .iter()
                .any(|citation| TranscriptEvidenceRef::parse_display_citation(citation).is_some())),
        "automatic extraction should persist structured transcript citations: {entries:?}"
    );
    let transcript_store = platform.replay_harness().conversation_transcript_store();
    let key = ConversationKey::new(
        runtime.memory_space_id().to_string(),
        "llm.gateway",
        "conversation-a",
    )
    .unwrap();
    let derived_refs = transcript_store
        .list_derived_memory_refs(&key, runtime.subject_id(), None)
        .unwrap();
    assert!(
        derived_refs
            .iter()
            .any(|derived| derived.plane == DerivedMemoryPlane::SharedFact
                && derived.source.turn_id == turn_id),
        "automatic extraction should record derived refs: {derived_refs:?}"
    );

    let err = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn_id.clone()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "review_automatic_extraction_source".to_string(),
        })
        .expect("facet-backed transcript source withdrawal commits atomically");

    assert_eq!(err.transcript.affected_turns, 1);
}

#[test]
fn soul_candidate_handoff_records_transcript_derived_ref_for_lifecycle_impact() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("这段自我理解交给灵魂治理", "我会作为候选交给灵魂治理。"),
        )
        .unwrap();

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .unwrap();
    let turn = &replay.slice.turns[0];
    let message = &turn.input_messages[0];
    let evidence_ref = TranscriptEvidenceRef {
        canonical_turn_digest: None,
        memory_space_id: runtime.memory_space_id().to_string(),
        channel_id: "llm.gateway".to_string(),
        conversation_id: "conversation-a".to_string(),
        turn_id: turn.turn_id.clone(),
        message_id: Some(message.message_id.clone()),
        subject_id: Some("subject-default".to_string()),
        authority: Some(MemoryEvidenceAuthority::UserAsserted),
    };

    let write = runtime
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "candidate-soul-handoff".to_string(),
                authority: MemoryEvidenceAuthority::UserAsserted,
                target: MemoryCandidateTarget::Soul {
                    surface: "self_understanding".to_string(),
                },
                long_term_subject_visibility: None,
                privacy: MemoryPrivacyClass::SoulPrivate,
                content: MemoryCandidateContent::Text {
                    topic: "self_understanding".to_string(),
                    body: "Soul governance should review this material.".to_string(),
                    keywords: vec!["soul".to_string()],
                },
                evidence_refs: vec![evidence_ref.display_citation()],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::LlmGovernance,
                    decision: MemoryCandidateSemanticDecision::HandoffToSoulGovernance,
                    governed_target: Some(MemoryCandidateTarget::Soul {
                        surface: "self_understanding".to_string(),
                    }),
                    reason: "requires_soul_governance".to_string(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .unwrap();
    assert_eq!(write.changed, 0);

    let lifecycle = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn.turn_id.clone()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "review_soul_handoff_source".to_string(),
        })
        .unwrap();

    assert_eq!(lifecycle.transcript.derived_memory_refs.len(), 1);
    assert_eq!(
        lifecycle.transcript.derived_memory_refs[0].plane,
        DerivedMemoryPlane::SoulCandidateHandoff
    );
    assert_eq!(
        lifecycle.transcript.derived_memory_refs[0].source.turn_id,
        turn.turn_id
    );
}

#[test]
fn memory_space_export_redacts_raw_conversation_transcript_by_default() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let finalize = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("导出前需要保护", "已记录。"),
        )
        .unwrap();
    let turn_id = finalize.transcript_commit.unwrap().turn_id;
    let key = ConversationKey::new(
        runtime.memory_space_id().to_string(),
        "llm.gateway".to_string(),
        "conversation-a".to_string(),
    )
    .unwrap();
    platform
        .replay_harness()
        .conversation_transcript_store()
        .append_derived_memory_ref(
            &key,
            &DerivedMemoryRef {
                plane: DerivedMemoryPlane::PrivateGarden,
                store_key: format!(
                    "private_garden:{}::journal/export-check.md",
                    runtime.subject_id()
                ),
                subject_id: Some(runtime.subject_id().to_string()),
                source: TranscriptEvidenceRef {
                    canonical_turn_digest: None,
                    memory_space_id: runtime.memory_space_id().to_string(),
                    channel_id: "llm.gateway".to_string(),
                    conversation_id: "conversation-a".to_string(),
                    turn_id: turn_id.clone(),
                    message_id: None,
                    subject_id: Some(runtime.subject_id().to_string()),
                    authority: Some(MemoryEvidenceAuthority::PrivateGardenInternal),
                },
                created_at: 1_800_000_000,
            },
        )
        .unwrap();
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::RawOwnerOnly,
        })
        .unwrap();
    let assistant_message_id = replay.slice.turns[0].assistant_messages[0]
        .message
        .message_id
        .clone();
    runtime
        .record_transcript_attrs(MemoryTranscriptAttrWriteRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            attrs: vec![model_usage_attr(
                key.clone(),
                &turn_id,
                &assistant_message_id,
                HostRefVisibility::HostUi,
            )],
            idempotency_key: Some("export-privacy-attr-write".to_string()),
            dry_run: false,
        })
        .unwrap();

    let redacted = runtime
        .export_memory_space(MemorySpaceExportRequest {
            scope: MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id())
                .expect("runtime archive scope"),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        })
        .unwrap();
    assert!(redacted.privacy_redactions > 0);
    assert!(!redacted
        .archive
        .contains_json_namespace("conversation_transcript"));
    assert!(!redacted
        .archive
        .contains_json_namespace("conversation_transcript_turn"));
    assert!(!redacted
        .archive
        .contains_json_namespace("conversation_meta"));
    assert!(!redacted
        .archive
        .contains_json_namespace("conversation_transcript_alias"));
    assert!(!redacted
        .archive
        .contains_json_namespace("conversation_transcript_derived_ref"));
    assert!(!redacted
        .archive
        .contains_json_namespace("conversation_transcript_attr"));

    let raw = runtime
        .export_memory_space(MemorySpaceExportRequest {
            scope: MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id())
                .expect("runtime archive scope"),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        })
        .unwrap();
    assert!(!raw
        .archive
        .contains_json_namespace("conversation_transcript"));
    assert!(raw
        .archive
        .contains_json_namespace("conversation_transcript_turn"));
    assert!(raw.archive.contains_json_namespace("conversation_meta"));
    assert!(!raw
        .archive
        .contains_json_namespace("conversation_transcript_alias"));
    assert!(raw
        .archive
        .contains_json_namespace("conversation_transcript_derived_ref"));
    assert!(raw
        .archive
        .contains_json_namespace("conversation_transcript_attr"));
}

#[test]
fn archived_scope_cannot_replace_turns_appended_since_export() {
    let profile = support::host_test_profile();
    let runtime = test_runtime_with_scope_and_subject(
        empty_store_platform(profile),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let scope =
        MemoryArchiveScope::subject(runtime.memory_space_id(), runtime.subject_id()).unwrap();
    let export = || {
        runtime
            .export_memory_space(MemorySpaceExportRequest {
                scope: scope.clone(),
                private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            })
            .unwrap()
            .archive
    };
    let append = |id: &str| {
        let mut turn = finalize_request(id, "response").turn;
        turn.turn_id = id.into();
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn,
                host_refs: Vec::new(),
            })
            .unwrap();
    };
    append("retained");
    let archive = export();
    append("local-first");
    append("local-second");
    let before = export();
    let error = runtime
        .import_memory_space(MemorySpaceImportRequest {
            scope: scope.clone(),
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            archive,
        })
        .expect_err("a snapshot omitting two local turns must be rejected atomically");
    let bm_sdk::Error::Other { source, .. } = error else {
        panic!("unexpected archive error {error}")
    };
    assert_eq!(
        source.downcast_ref::<bm_sdk::MemorySpaceImportConflict>(),
        Some(&bm_sdk::MemorySpaceImportConflict::TranscriptTurnsOmitted {
            scope: scope.clone(),
            turn_count: 2
        })
    );
    assert_eq!(export().root(), before.root());
}

#[test]
fn private_subject_archive_roundtrips_transcript_query_closure_with_fresh_cursor_authority() {
    let profile = support::host_test_profile();
    let source_store = empty_store_platform(profile);
    let source = test_runtime_with_scope_and_subject(
        source_store,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    for index in 1..=9 {
        let mut request = finalize_request(
            &format!("archive cobalt message {index}"),
            &format!("archive response {index}"),
        );
        request.turn.turn_id = format!("archive-turn-{index:02}");
        source
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: request.turn,
                host_refs: Vec::new(),
            })
            .unwrap();
    }
    let source_page = source
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: 4,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    let source_cursor = source_page.page.older_cursor.expect("source older cursor");

    let scope = MemoryArchiveScope::subject(source.memory_space_id(), source.subject_id()).unwrap();
    let exported = source
        .export_memory_space(MemorySpaceExportRequest {
            scope: scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        })
        .unwrap();
    for namespace in [
        "conversation_catalog_heads",
        "conversation_catalog_states",
        "conversation_message_index",
    ] {
        assert!(exported.archive.contains_json_namespace(namespace));
    }
    assert!(!exported
        .archive
        .contains_json_namespace("conversation_transcript_query_keyring_private"));
    let expected_root = exported.archive.root().clone();

    let target_store = empty_store_platform(profile);
    let target = test_runtime_with_scope_and_subject(
        target_store,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    target
        .import_memory_space(MemorySpaceImportRequest {
            scope: scope.clone(),
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            archive: exported.archive,
        })
        .unwrap();

    let restored_search = target
        .search_transcripts(MemoryTranscriptSearchRequest {
            range: None,
            scope: MemoryTranscriptSearchScope::ExactConversation {
                channel_id: "llm.gateway".to_string(),
                conversation_id: "conversation-a".to_string(),
            },
            query_text: "cobalt".to_string(),
            sort: TranscriptSearchSort::ObservedAtDescending,
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            limit: 16,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(restored_search.page.hits.len(), 9);
    let restored_timeline = target
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: 4,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(restored_timeline.page.turns.len(), 4);
    assert!(target
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: 4,
            cursor: Some(source_cursor),
            view: TranscriptReplayView::HostUi,
        })
        .is_err());
    let reexported = target
        .export_memory_space(MemorySpaceExportRequest {
            scope,
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        })
        .unwrap();
    assert_eq!(reexported.archive.root(), &expected_root);
}

#[test]
fn private_garden_self_work_records_private_garden_derived_refs_without_raw_content() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut http = StaticHttpClient;
    let llm = StaticLlmClient::summary_response(
        r#"{"writes":[{"path":"journal/qingchuan.md","content":"Keep a private note that the current exchange made the name Qingchuan salient."}]}"#,
    );
    let request = admit_soul_turn(
        &runtime,
        finalize_request("叫我青川，后续称呼要自然一些", "我会记住这个称呼。"),
    );
    let turn_id = request.turn.turn_id.clone();

    let report = runtime
        .finalize_turn_with_inline_governance(Some(&mut http), Some(&llm), request)
        .unwrap();

    assert!(report.private_garden_self_work.executed);
    assert_eq!(report.private_garden_self_work.writes, 1);

    let garden_documents = || {
        platform
            .export_replay_snapshot()
            .unwrap()
            .json
            .remove("private_garden")
            .unwrap_or_default()
    };
    let before = garden_documents();
    assert_eq!(before.len(), 1);
    let (before_key, before_val) = before.iter().next().unwrap();
    assert!(before_val.to_string().contains("Keep a private note"));
    let lifecycle = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "chat-a".to_string(),
            turn_id: Some(turn_id.clone()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "review_private_garden_source".to_string(),
        })
        .unwrap();

    assert!(
        garden_documents().is_empty(),
        "a mask must also remove the private document from the store"
    );
    let private_ref = lifecycle
        .transcript
        .derived_memory_refs
        .iter()
        .find(|derived| derived.plane == DerivedMemoryPlane::PrivateGarden)
        .expect("private garden self-work should be linked to transcript evidence");
    assert_eq!(&private_ref.store_key, before_key);
    assert_eq!(
        private_ref.store_key,
        report.private_garden_self_work.manifest[0].store_key
    );
    assert!(!private_ref.store_key.contains("qingchuan.md"));
    assert_eq!(private_ref.source.turn_id, turn_id);
    assert!(private_ref.source.message_id.is_none());
    assert_eq!(
        private_ref.source.authority,
        Some(MemoryEvidenceAuthority::PrivateGardenInternal)
    );
    assert!(!format!("{private_ref:?}").contains("Keep a private note"));
}

#[test]
fn runtime_exposes_manual_transcript_commit_and_export_surface() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let request = finalize_request("只提交 transcript", "已提交。");

    let commit = runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: request.turn,
            host_refs: vec![host_ref()],
        })
        .unwrap();
    assert!(commit.session_commit.committed);
    assert_eq!(commit.key.memory_space_id, runtime.memory_space_id());

    let export = runtime
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
        })
        .unwrap();

    assert_eq!(export.slice.view, TranscriptReplayView::Export);
    assert_eq!(export.slice.turns.len(), 1);
    assert_eq!(export.slice.turns[0].host_refs[0].business_ref_id, "T-42");
}

#[test]
fn lifecycle_report_sanitizes_host_refs_for_operator_view() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let request = finalize_request("提交带 host refs 的 transcript", "已提交。");
    let turn_id = request.turn.turn_id.clone();
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: request.turn,
            host_refs: vec![
                host_ref_with_visibility("internal", HostRefVisibility::Internal),
                host_ref_with_visibility("model", HostRefVisibility::ModelContext),
                host_ref_with_visibility("operator", HostRefVisibility::OperatorAudit),
                host_ref_with_visibility("host", HostRefVisibility::HostUi),
                host_ref_with_visibility("export", HostRefVisibility::Export),
            ],
        })
        .unwrap();

    let lifecycle = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: Some(turn_id),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "operator_review_host_refs".to_string(),
        })
        .unwrap();
    let ids = lifecycle
        .transcript
        .affected_host_refs
        .iter()
        .map(|host_ref| host_ref.business_ref_id.as_str())
        .collect::<Vec<_>>();

    assert_eq!(ids, vec!["operator", "host", "export"]);
    assert!(lifecycle
        .transcript
        .affected_host_refs
        .iter()
        .all(|host_ref| host_ref.label.is_none()));
    assert_eq!(lifecycle.transcript.redacted_host_refs, 2);
    assert!(lifecycle
        .transcript
        .host_ref_redactions
        .iter()
        .any(|item| item.reason == TranscriptRedactionReason::HostRefVisibility));
    assert!(lifecycle
        .transcript
        .host_ref_redactions
        .iter()
        .any(|item| item.reason == TranscriptRedactionReason::HostRefLabel));
}

#[test]
fn runtime_replay_and_export_transcript_support_cursor_pages() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("第一页", "已记录第一页。"),
        )
        .unwrap();
    runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request("第二页内容", "已记录第二页。"),
        )
        .unwrap();

    let first = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 1,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(first.slice.turns.len(), 1);
    assert!(first.has_more);
    let next_cursor = first.next_cursor.clone().expect("next replay cursor");

    let second = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 1,
            cursor: Some(next_cursor),
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(second.slice.turns.len(), 1);
    assert!(!second.has_more);
    assert!(second.next_cursor.is_none());

    let export = runtime
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 1,
            cursor: None,
        })
        .unwrap();
    assert_eq!(export.slice.view, TranscriptReplayView::Export);
    assert!(export.has_more);
    let cursor = export.next_cursor.expect("next export cursor");
    let resume = |cursor: &str| {
        runtime.export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            limit: 1,
            cursor: Some(cursor.into()),
        })
    };
    assert!(runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            limit: 1,
            view: TranscriptReplayView::Export,
            cursor: Some(cursor.clone()),
        })
        .is_err());
    let mut third = finalize_request("第三页", "已记录第三页。");
    third.turn.turn_id = "cursor-append-third".into();
    runtime
        .finalize_turn_with_inline_governance(None, None, third)
        .unwrap();
    let end = resume(&cursor).unwrap();
    assert_eq!(end.slice.turns.len(), 1);
    assert_eq!(end.slice.turns[0].sequence, 2);
    assert!(!end.has_more);
    runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: "llm.gateway".into(),
            conversation_id: "conversation-a".into(),
            turn_id: Some(first.slice.turns[0].turn_id.clone()),
            transition: TranscriptLifecycleTransition::Mask,
            reason: "withdraw a previously exported page".into(),
        })
        .unwrap();
    assert_eq!(
        resume(&cursor).unwrap_err().stage(),
        "conversation_transcript_query_cursor_stale"
    );
}

#[test]
fn desktop_embedded_timeline_starts_with_latest_eight_without_host_ui_specific_api() {
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    assert_eq!(
        runtime
            .runtime_budget()
            .transcript_governance_budget
            .transcript_page_size,
        8
    );
    for index in 1..=17 {
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: indexed_transcript_turn(index),
                host_refs: Vec::new(),
            })
            .unwrap();
    }

    let latest = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: usize::MAX,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(
        latest
            .page
            .turns
            .iter()
            .map(|turn| turn.sequence)
            .collect::<Vec<_>>(),
        (10..=17).collect::<Vec<_>>()
    );
    assert!(latest.page.has_older);
    let older_cursor = latest
        .page
        .older_cursor
        .clone()
        .expect("latest page must issue an opaque older cursor");

    let reopened_runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let reopened_page = reopened_runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: latest.page.key.channel_id.clone(),
            conversation_id: latest.page.key.conversation_id.clone(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: usize::MAX,
            cursor: Some(older_cursor.clone()),
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(
        reopened_page
            .page
            .turns
            .iter()
            .map(|turn| turn.sequence)
            .collect::<Vec<_>>(),
        (2..=9).collect::<Vec<_>>()
    );
    let wrong_view = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: latest.page.key.channel_id.clone(),
            conversation_id: latest.page.key.conversation_id.clone(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: usize::MAX,
            cursor: Some(older_cursor.clone()),
            view: TranscriptReplayView::OperatorAudit,
        })
        .unwrap_err();
    assert!(wrong_view.to_string().contains("cursor"));
    let wrong_limit = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: latest.page.key.channel_id.clone(),
            conversation_id: latest.page.key.conversation_id.clone(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: 7,
            cursor: Some(older_cursor.clone()),
            view: TranscriptReplayView::HostUi,
        })
        .unwrap_err();
    assert!(wrong_limit.to_string().contains("cursor"));
    let mut tampered = older_cursor.into_encoded();
    let replacement = if tampered.ends_with('0') { '1' } else { '0' };
    tampered.pop();
    tampered.push(replacement);
    let tampered = TranscriptQueryCursor::try_from_encoded(tampered).unwrap();
    let tamper_error = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: latest.page.key.channel_id.clone(),
            conversation_id: latest.page.key.conversation_id.clone(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: usize::MAX,
            cursor: Some(tampered),
            view: TranscriptReplayView::HostUi,
        })
        .unwrap_err();
    assert!(tamper_error.to_string().contains("cursor"));

    let middle = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: latest.page.key.channel_id.clone(),
            conversation_id: latest.page.key.conversation_id.clone(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: usize::MAX,
            cursor: latest.page.older_cursor,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(
        middle
            .page
            .turns
            .iter()
            .map(|turn| turn.sequence)
            .collect::<Vec<_>>(),
        (2..=9).collect::<Vec<_>>()
    );
    assert!(middle.page.has_older);

    let oldest = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: middle.page.key.channel_id.clone(),
            conversation_id: middle.page.key.conversation_id.clone(),
            anchor: TranscriptTimelineAnchor::Latest,
            limit: usize::MAX,
            cursor: middle.page.older_cursor,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(
        oldest
            .page
            .turns
            .iter()
            .map(|turn| turn.sequence)
            .collect::<Vec<_>>(),
        vec![1]
    );
    assert!(!oldest.page.has_older);
    assert!(oldest.page.older_cursor.is_none());

    let forward = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 1,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(forward.slice.turns[0].sequence, 1);
}

#[test]
fn transcript_search_cursor_pages_are_stable_without_overlap_or_omission() {
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    for index in 1..=17 {
        let mut turn = indexed_transcript_turn(index);
        turn.input_messages[0].content = format!("cobalt searchable turn {index}");
        turn.input_messages[0].observed_at = 10_000 + index as u64;
        turn.assistant_messages[0].message.content = "ordinary answer".to_string();
        turn.assistant_messages[0].message.observed_at = 10_000 + index as u64;
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn,
                host_refs: Vec::new(),
            })
            .unwrap();
    }
    let key =
        ConversationKey::new(runtime.memory_space_id(), "llm.gateway", "conversation-a").unwrap();
    let mut cursor = None;
    let mut turn_ids = Vec::new();
    loop {
        let page = runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                range: None,
                scope: MemoryTranscriptSearchScope::ExactConversation {
                    channel_id: key.channel_id.clone(),
                    conversation_id: key.conversation_id.clone(),
                },
                query_text: "cobalt".to_string(),
                sort: TranscriptSearchSort::ObservedAtDescending,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 8,
                cursor,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
            .page;
        turn_ids.extend(page.hits.iter().map(|hit| hit.locator.turn_id.clone()));
        if !page.has_more {
            assert!(page.next_cursor.is_none());
            break;
        }
        cursor = Some(
            page.next_cursor
                .expect("has_more requires an opaque cursor"),
        );
    }
    assert_eq!(turn_ids.len(), 17);
    let unique = turn_ids.iter().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(unique.len(), 17);
}

#[test]
fn manual_transcript_commit_is_idempotent_by_transcript_turn_even_if_session_shadow_was_cleared() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let request = finalize_request("幂等提交", "已提交。");
    let turn = request.turn.clone();
    runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: request.turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    runtime
        .replay_harness()
        .session_store()
        .clear("chat-a")
        .unwrap();

    let second = runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn,
            host_refs: Vec::new(),
        })
        .unwrap();

    assert!(!second.session_commit.committed);
    assert_eq!(
        second.session_commit.skipped_reason.as_deref(),
        Some("conversation_transcript_turn_already_committed")
    );
    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(replay.slice.turns.len(), 1);
}

#[test]
fn manual_transcript_commit_does_not_adopt_same_text_from_session_shadow() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let request = finalize_request("旧 session 已有", "回填 transcript。");
    let turn = request.turn.clone();
    let session_store = runtime.replay_harness().session_store();
    assert!(session_store
        .append("chat-a", "user", &turn.input_messages[0].content)
        .is_err());
    assert!(session_store
        .append(
            "chat-a",
            "assistant",
            &turn.assistant_messages[0].message.content,
        )
        .is_err());

    let commit = runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn,
            host_refs: Vec::new(),
        })
        .unwrap();

    assert!(commit.session_commit.committed);
    assert_eq!(commit.session_commit.committed_messages.len(), 2);
    assert!(commit
        .transcript_commit
        .as_ref()
        .is_some_and(|report| report.committed));
    assert_eq!(
        platform
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(replay.slice.turns.len(), 1);
    assert_eq!(
        replay.slice.turns[0].input_messages[0].content.as_deref(),
        Some("旧 session 已有")
    );
}

#[test]
fn finalize_turn_preserves_new_evidence_despite_same_text_in_session_shadow() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let request = finalize_request("finalize 回填", "回填 transcript。");
    let turn = request.turn.clone();
    let session_store = runtime.replay_harness().session_store();
    assert!(session_store
        .append("chat-a", "user", &turn.input_messages[0].content)
        .is_err());
    assert!(session_store
        .append(
            "chat-a",
            "assistant",
            &turn.assistant_messages[0].message.content,
        )
        .is_err());

    let report = runtime
        .finalize_turn_with_inline_governance(None, None, request)
        .unwrap();

    assert!(report.session_commit.committed);
    assert_eq!(report.session_commit.committed_messages.len(), 2);
    assert!(report
        .transcript_commit
        .as_ref()
        .is_some_and(|transcript| transcript.committed));
    assert!(report.lifecycle_report.changed);
    assert_eq!(
        report.semantic_governance.skipped_reason.as_deref(),
        Some("maintenance_http_unavailable")
    );

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(
        replay.slice.turns[0].input_messages[0].content.as_deref(),
        Some("finalize 回填")
    );
}

#[test]
fn shared_chat_keeps_subject_transcripts_separate_from_another_subjects_session_fixture() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    register_chat_subjects(&platform);
    let owner_runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let other_runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-other",
    );
    let owner_turn = finalize_request("subject owner session", "owner response").turn;
    let session_store = owner_runtime.replay_harness().session_store();
    assert!(session_store
        .append("chat-a", "user", &owner_turn.input_messages[0].content)
        .is_err());
    assert!(session_store
        .append(
            "chat-a",
            "assistant",
            &owner_turn.assistant_messages[0].message.content,
        )
        .is_err());

    let mut other_turn = finalize_request("other subject evidence", "other subject response").turn;
    other_turn.subject = "subject-other".to_string();
    let committed = other_runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: other_turn,
            host_refs: Vec::new(),
        })
        .expect("each subject owns its independent transcript in the shared chat");
    assert_eq!(committed.session_commit.before_count, 0);
    assert_eq!(committed.session_commit.after_count, 2);
    let replay = |runtime: &bm_sdk::MemoryRuntime| {
        runtime
            .replay_transcript(MemoryTranscriptReplayRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: "llm.gateway".into(),
                conversation_id: "conversation-a".into(),
                limit: 10,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap()
            .slice
    };
    let other_replay = replay(&other_runtime);
    assert_eq!(other_replay.turns.len(), 1);
    assert_eq!(
        other_replay.turns[0].input_messages[0].content.as_deref(),
        Some("other subject evidence")
    );
    assert!(replay(&owner_runtime).turns.is_empty());
    assert_eq!(
        owner_runtime
            .replay_harness()
            .session_store()
            .message_count("chat-a")
            .unwrap(),
        0
    );

    let owner_backfill = owner_runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: owner_turn,
            host_refs: Vec::new(),
        })
        .expect("owner can commit its own input under the same chat and turn IDs");
    assert!(owner_backfill
        .transcript_commit
        .as_ref()
        .is_some_and(|report| report.committed));
    assert_eq!(
        replay(&owner_runtime).turns[0].input_messages[0]
            .content
            .as_deref(),
        Some("subject owner session")
    );
    assert_eq!(
        replay(&other_runtime).turns[0].input_messages[0]
            .content
            .as_deref(),
        Some("other subject evidence")
    );
}

#[test]
fn runtime_transcript_requests_reject_other_memory_space() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );

    let replay_err = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: "space:other".to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap_err();
    assert!(replay_err.to_string().contains("memory_space_id"));

    let export_err = runtime
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: "space:other".to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            limit: 10,
            cursor: None,
        })
        .unwrap_err();
    assert!(export_err.to_string().contains("memory_space_id"));

    let lifecycle_err = runtime
        .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
            memory_space_id: "space:other".to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            turn_id: None,
            transition: TranscriptLifecycleTransition::Archive,
            reason: "cross_space_probe".to_string(),
        })
        .unwrap_err();
    assert!(lifecycle_err.to_string().contains("memory_space_id"));
}

#[test]
fn transcript_query_surfaces_fail_closed_cross_subject_and_runtime_owns_memory_space() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    register_chat_subjects(&platform);
    let owner_runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    owner_runtime
        .commit_transcript(MemoryTranscriptCommitRequest {
            turn: finalize_request("scope cobalt evidence", "owner response").turn,
            host_refs: Vec::new(),
        })
        .unwrap();
    let other_runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-other",
    );
    let memory_space_id = other_runtime.memory_space_id().to_string();
    let key =
        ConversationKey::new(memory_space_id.clone(), "llm.gateway", "conversation-a").unwrap();

    let catalog = other_runtime
        .list_conversations(MemoryConversationListRequest {
            channel_id: None,
            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(catalog.page.conversations.is_empty());

    let search = other_runtime
        .search_transcripts(MemoryTranscriptSearchRequest {
            range: None,
            scope: MemoryTranscriptSearchScope::MountedSubject { channel_id: None },
            query_text: "cobalt".to_string(),
            sort: TranscriptSearchSort::RelevanceThenObservedAt,
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(search.page.hits.is_empty());

    assert!(other_runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: key.channel_id,
            conversation_id: key.conversation_id,
            anchor: TranscriptTimelineAnchor::Latest,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .is_err());
}

#[test]
fn masked_and_raw_deleted_turns_are_exact_zero_across_query_surfaces() {
    for transition in [
        TranscriptLifecycleTransition::Mask,
        TranscriptLifecycleTransition::DeleteRaw,
    ] {
        let profile = support::host_test_profile();
        let platform = empty_store_platform(profile);
        let runtime = test_runtime_with_scope_and_subject(
            platform,
            profile,
            "llm.gateway",
            "chat-a",
            "subject-default",
        );
        let commit = runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: finalize_request("privacy cobalt evidence", "ordinary response").turn,
                host_refs: Vec::new(),
            })
            .unwrap();
        let turn_id = commit.transcript_commit.unwrap().turn_id;
        let key = ConversationKey::new(runtime.memory_space_id(), "llm.gateway", "conversation-a")
            .unwrap();
        let positive = runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                range: None,
                scope: MemoryTranscriptSearchScope::ExactConversation {
                    channel_id: key.channel_id.clone(),
                    conversation_id: key.conversation_id.clone(),
                },
                query_text: "cobalt".to_string(),
                sort: TranscriptSearchSort::RelevanceThenObservedAt,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert_eq!(positive.page.hits.len(), 1);
        let observed_at = positive.page.hits[0].locator.observed_at;
        let range = TranscriptUtcRange {
            start_inclusive: observed_at,
            end_exclusive: observed_at + 1,
        };
        let positive_activity = runtime
            .query_transcript_activity(MemoryTranscriptActivityRequest {
                channel_id: key.channel_id.clone(),
                conversation_id: key.conversation_id.clone(),
                ranges: vec![range],
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert!(positive_activity.activity.buckets[0].visible_message_count > 0);

        runtime
            .request_transcript_lifecycle(MemoryTranscriptLifecycleRequest {
                memory_space_id: runtime.memory_space_id().to_string(),
                channel_id: "llm.gateway".to_string(),
                conversation_id: "conversation-a".to_string(),
                turn_id: Some(turn_id),
                transition,
                reason: "query_privacy_exact_zero".to_string(),
            })
            .unwrap();

        let catalog = runtime
            .list_conversations(MemoryConversationListRequest {
                channel_id: None,
                lifecycle: TranscriptCatalogLifecycle::ActiveAndArchived,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert!(catalog.page.conversations.is_empty());
        let latest_error = |conversation_id: &str| {
            runtime
                .query_transcript_timeline(MemoryTranscriptTimelineRequest {
                    channel_id: key.channel_id.clone(),
                    conversation_id: conversation_id.into(),
                    anchor: TranscriptTimelineAnchor::Latest,
                    limit: 8,
                    cursor: None,
                    view: TranscriptReplayView::HostUi,
                })
                .unwrap_err()
        };
        let hidden = latest_error(&key.conversation_id);
        assert!(matches!(hidden, bm_core::Error::NotFound { .. }));
        assert_eq!(
            hidden.to_string(),
            latest_error("absent-conversation").to_string()
        );
        let search = runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                range: None,
                scope: MemoryTranscriptSearchScope::ExactConversation {
                    channel_id: key.channel_id.clone(),
                    conversation_id: key.conversation_id.clone(),
                },
                query_text: "cobalt".to_string(),
                sort: TranscriptSearchSort::RelevanceThenObservedAt,
                lifecycle: TranscriptSearchLifecycle::ActiveAndArchived,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert!(search.page.hits.is_empty());
        let activity = runtime
            .query_transcript_activity(MemoryTranscriptActivityRequest {
                channel_id: key.channel_id,
                conversation_id: key.conversation_id,
                ranges: vec![range],
                lifecycle: TranscriptSearchLifecycle::ActiveAndArchived,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert_eq!(activity.activity.buckets[0].visible_message_count, 0);
        assert!(activity.activity.buckets[0].first_visible_anchor.is_none());
        assert!(activity.activity.buckets[0].last_visible_anchor.is_none());
    }
}

#[test]
fn private_authority_messages_are_exact_zero_before_runtime_query_hydration() {
    for authority in [
        MemoryEvidenceAuthority::PrivateGardenInternal,
        MemoryEvidenceAuthority::SoulGovernance,
        MemoryEvidenceAuthority::OperatorDiagnostic,
    ] {
        let profile = support::host_test_profile();
        let platform = empty_store_platform(profile);
        let runtime = test_runtime_with_scope_and_subject(
            platform,
            profile,
            "llm.gateway",
            "chat-a",
            "subject-default",
        );
        let mut request = finalize_request("private cobalt authority", "public amber sentinel");
        request.turn.input_messages[0].authority = authority;
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn: request.turn,
                host_refs: Vec::new(),
            })
            .unwrap();

        let private = runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                range: None,
                scope: MemoryTranscriptSearchScope::ExactConversation {
                    channel_id: "llm.gateway".to_string(),
                    conversation_id: "conversation-a".to_string(),
                },
                query_text: "cobalt".to_string(),
                sort: TranscriptSearchSort::ObservedAtDescending,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert!(private.page.hits.is_empty(), "authority={authority:?}");
        assert!(!private.page.has_more, "authority={authority:?}");
        assert!(
            private.page.next_cursor.is_none(),
            "authority={authority:?}"
        );

        let public = runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                range: None,
                scope: MemoryTranscriptSearchScope::ExactConversation {
                    channel_id: "llm.gateway".to_string(),
                    conversation_id: "conversation-a".to_string(),
                },
                query_text: "amber".to_string(),
                sort: TranscriptSearchSort::ObservedAtDescending,
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                limit: 8,
                cursor: None,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert_eq!(public.page.hits.len(), 1, "authority={authority:?}");
        let observed_at = public.page.hits[0].locator.observed_at;
        let activity = runtime
            .query_transcript_activity(MemoryTranscriptActivityRequest {
                channel_id: "llm.gateway".to_string(),
                conversation_id: "conversation-a".to_string(),
                ranges: vec![TranscriptUtcRange::new(
                    observed_at.saturating_sub(1),
                    observed_at.saturating_add(1),
                )
                .unwrap()],
                lifecycle: TranscriptSearchLifecycle::ActiveOnly,
                view: TranscriptReplayView::HostUi,
            })
            .unwrap();
        assert_eq!(
            activity.activity.buckets[0].visible_message_count, 1,
            "authority={authority:?}"
        );
    }
}

#[test]
fn search_hit_and_utc_half_open_activity_jump_into_the_same_timeline() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut before = indexed_transcript_turn(1);
    before.input_messages[0].content = "before boundary".to_string();
    before.input_messages[0].observed_at = 86_399;
    before.assistant_messages[0].message.observed_at = 86_399;
    let mut at = indexed_transcript_turn(2);
    at.input_messages[0].content = "calendar cobalt jump".to_string();
    at.input_messages[0].observed_at = 86_400;
    at.assistant_messages[0].message.observed_at = 86_400;
    for turn in [before, at] {
        runtime
            .commit_transcript(MemoryTranscriptCommitRequest {
                turn,
                host_refs: Vec::new(),
            })
            .unwrap();
    }
    let key =
        ConversationKey::new(runtime.memory_space_id(), "llm.gateway", "conversation-a").unwrap();
    let search = runtime
        .search_transcripts(MemoryTranscriptSearchRequest {
            range: None,
            scope: MemoryTranscriptSearchScope::ExactConversation {
                channel_id: key.channel_id.clone(),
                conversation_id: key.conversation_id.clone(),
            },
            query_text: "cobalt".to_string(),
            sort: TranscriptSearchSort::ObservedAtDescending,
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(search.page.hits.len(), 1);
    assert!(!search.page.hits[0].excerpt.highlights.is_empty());
    let timeline = runtime
        .query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: key.channel_id.clone(),
            conversation_id: key.conversation_id.clone(),
            anchor: TranscriptTimelineAnchor::Around(search.page.hits[0].anchor.clone()),
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(timeline
        .page
        .turns
        .iter()
        .any(|turn| turn.turn_id == search.page.hits[0].locator.turn_id));

    let activity = runtime
        .query_transcript_activity(MemoryTranscriptActivityRequest {
            channel_id: key.channel_id,
            conversation_id: key.conversation_id,
            ranges: vec![
                TranscriptUtcRange {
                    start_inclusive: 86_399,
                    end_exclusive: 86_400,
                },
                TranscriptUtcRange {
                    start_inclusive: 86_400,
                    end_exclusive: 86_401,
                },
            ],
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(activity.activity.buckets[0].visible_message_count, 2);
    assert_eq!(activity.activity.buckets[1].visible_message_count, 2);
    assert_eq!(
        activity.activity.buckets[1]
            .first_visible_anchor
            .as_ref()
            .unwrap()
            .locator
            .observed_at,
        86_400
    );
}

#[test]
fn compact_profiles_fail_closed_for_indexed_query_without_hiding_catalog() {
    struct FirmwareHeap;
    impl bm_sdk::RuntimeResourceProbe for FirmwareHeap {
        fn probe(&self, now: u64) -> bm_sdk::Result<bm_sdk::RuntimeResourceObservation> {
            let mut sample = bm_sdk::RuntimeResourceObservation::unavailable(
                now,
                bm_sdk::RuntimeResourceUnavailableReason::ProbeNotConfigured,
            );
            sample.unavailable_reason = None;
            sample.pressure = PressureLevel::Normal;
            sample.internal_heap_free_bytes = Some(224 * 1024);
            sample.internal_heap_minimum_free_bytes = Some(160 * 1024);
            sample.internal_heap_largest_block_bytes = Some(128 * 1024);
            Ok(sample)
        }
    }
    let profile = ProfileId::EspEmbeddedSdk;
    let platform = bm_sdk::MemoryStoreHandle::open_with_firmware_resource_probe(
        bm_sdk::StoreBackendConfig::in_memory(profile).unwrap(),
        std::sync::Arc::new(FirmwareHeap),
    )
    .unwrap();
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let catalog = runtime
        .list_conversations(MemoryConversationListRequest {
            channel_id: None,
            lifecycle: TranscriptCatalogLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(catalog.page.conversations.is_empty());

    let search_error = runtime
        .search_transcripts(MemoryTranscriptSearchRequest {
            range: None,
            scope: MemoryTranscriptSearchScope::MountedSubject { channel_id: None },
            query_text: "cobalt".to_string(),
            sort: TranscriptSearchSort::RelevanceThenObservedAt,
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap_err();
    assert_eq!(
        search_error.class(),
        Some(bm_core::ErrorClass::CapabilityUnavailable),
        "{search_error}"
    );
    assert!(
        search_error.to_string().contains("query.transcript.search"),
        "{search_error}"
    );

    let activity_error = runtime
        .query_transcript_activity(MemoryTranscriptActivityRequest {
            channel_id: "llm.gateway".to_string(),
            conversation_id: "conversation-a".to_string(),
            ranges: vec![TranscriptUtcRange {
                start_inclusive: 1,
                end_exclusive: 2,
            }],
            lifecycle: TranscriptSearchLifecycle::ActiveOnly,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap_err();
    assert_eq!(
        activity_error.class(),
        Some(bm_core::ErrorClass::CapabilityUnavailable),
        "{activity_error}"
    );
    assert!(
        activity_error
            .to_string()
            .contains("query.transcript.activity"),
        "{activity_error}"
    );
}

fn admit_soul_turn(
    runtime: &bm_sdk::MemoryRuntime,
    mut request: MemoryTurnFinalizeRequest,
) -> MemoryTurnFinalizeRequest {
    request.turn.conversation.channel = runtime.scope().channel.clone();
    request.turn.conversation.chat_id = runtime.scope().chat_id.clone();
    request.turn.conversation.conversation_id = Some(
        runtime
            .scope()
            .conversation_id
            .clone()
            .unwrap_or_else(|| runtime.scope().chat_id.clone()),
    );
    let projection = runtime
        .project(bm_sdk::MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Turn {
                turn_id: request.turn.turn_id.clone(),
            },
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            user_query: request.turn.input_messages[0].content.clone(),
            system_max_len: 16000,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            structured_query_facets: vec![],
            tool_registry_refs: vec![],
        })
        .expect("public turn-bound projection");
    request.learning.selection_receipt = Some(
        projection
            .report()
            .selection_receipt()
            .expect("signed turn admission")
            .clone(),
    );
    assert!(request
        .learning
        .selection_receipt
        .as_ref()
        .unwrap()
        .soul_source_admission
        .is_some());
    request
}

#[cfg(feature = "sqlite-store")]
#[path = "conversation_transcript_runtime_contract/garden.rs"]
mod garden;
