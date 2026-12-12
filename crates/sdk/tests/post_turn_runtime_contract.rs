#![cfg(feature = "nonproduction-replay-harness")]

mod support;

use bm_sdk::{
    CanonicalTurnDelta, ConversationScope, MemoryProjectionRequest, MemoryTranscriptExportRequest,
    MemoryTranscriptReplayRequest, MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest,
    MemoryTurnProtocol, MemoryTurnSource, PressureLevel, ProfileId, RuntimeLifecycleModeInput,
    ToolObservationDigest, TranscriptInputMessage, TranscriptReplayView,
};

use support::{
    empty_store_platform, test_runtime_with_scope_and_subject, StaticHttpClient, StaticLlmClient,
};

fn turn_source() -> MemoryTurnSource {
    MemoryTurnSource {
        ingress: bm_sdk::IngressKind::User,
        channel: "llm.gateway".to_string(),
        provider: Some("ollama".to_string()),
        protocol: MemoryTurnProtocol::OllamaChat,
        endpoint: Some("/api/chat".to_string()),
        model_alias: Some("qwen".to_string()),
        model_resolved: Some("qwen3.5:0.8b".to_string()),
        request_id: Some("req-1".to_string()),
        client_conversation_hint: Some("ollama-window".to_string()),
    }
}

fn finalize_request(user: &str, assistant: Option<&str>) -> MemoryTurnFinalizeRequest {
    MemoryTurnFinalizeRequest {
        turn: CanonicalTurnDelta {
            turn_id: format!(
                "turn-{}",
                stable_suffix(user, assistant.unwrap_or_default())
            ),
            conversation: ConversationScope {
                channel: "llm.gateway".to_string(),
                chat_id: "chat-a".to_string(),
                conversation_id: Some("ollama-window".to_string()),
            },
            subject: "subject-default".to_string(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: turn_source(),
            actor: None,
            input_messages: vec![TranscriptInputMessage::user(user)],
            assistant_messages: assistant
                .map(|text| {
                    bm_sdk::TranscriptAssistantMessage::complete(TranscriptInputMessage::assistant(
                        text,
                    ))
                })
                .into_iter()
                .collect(),
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        },
        learning: bm_sdk::PostTurnLearningInputV3::empty(),
        pressure: PressureLevel::Normal,
        mode_input: RuntimeLifecycleModeInput::default(),
    }
}

fn finalize_request_with_tools(
    user: &str,
    assistant: Option<&str>,
    tool_calls: u32,
    external_content_used: bool,
) -> MemoryTurnFinalizeRequest {
    let mut request = finalize_request(user, assistant);
    request.learning.tool_call_count = tool_calls;
    request.turn.tool_observations = (0..tool_calls)
        .map(|index| ToolObservationDigest {
            observation_id: format!("synthetic-tool-observation-{index}"),
            call_id: format!("synthetic-tool-call-{index}"),
            tool_name: "synthetic.tool".to_string(),
            summary: "Synthetic tool execution completed.".to_string(),
            external_content: external_content_used,
        })
        .collect();
    request.turn.external_content_used = external_content_used;
    request
}

fn stable_suffix(user: &str, assistant: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in user.bytes().chain(assistant.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn canonical_replay(runtime: &bm_sdk::MemoryRuntime) -> bm_sdk::MemoryTranscriptReplayReport {
    runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_owned(),
            channel_id: "llm.gateway".into(),
            conversation_id: "ollama-window".into(),
            limit: 4,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .expect("replay committed canonical turns")
}

fn assert_committed_pair(runtime: &bm_sdk::MemoryRuntime) {
    let replay = canonical_replay(runtime);
    assert!(!replay.has_more);
    assert_eq!(replay.slice.turns.len(), 1);
    let turn = &replay.slice.turns[0];
    assert_eq!(turn.input_messages.len(), 1);
    assert_eq!(turn.input_messages[0].content.as_deref(), Some("叫我青川"));
    assert_eq!(turn.assistant_messages.len(), 1);
    assert_eq!(
        turn.assistant_messages[0].message.content.as_deref(),
        Some("你好，青川。")
    );
}

#[test]
fn finalize_turn_rejects_canonical_turn_scope_mismatch() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut request = finalize_request("叫我青川", Some("你好，青川。"));
    request.turn.conversation.chat_id = "chat-b".to_string();

    let err = match runtime.finalize_turn_with_inline_governance(None, None, request) {
        Ok(_) => panic!("scope mismatch should fail"),
        Err(err) => err,
    };

    assert!(err.to_string().contains("chat_id"));
    assert!(canonical_replay(&runtime).slice.turns.is_empty());
}

#[test]
fn finalize_turn_commits_before_maintenance() {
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
    let llm = StaticLlmClient::summary_response("Summary: user asked to be called Qingchuan.");

    let report = runtime
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            finalize_request("叫我青川", Some("你好，青川。")),
        )
        .expect("finalize turn");

    assert!(report.session_commit.committed);
    assert_eq!(report.session_commit.after_count, 2);
    assert!(report.maintenance.is_some());
    assert_committed_pair(&runtime);
}

#[test]
fn finalize_turn_commits_transcript_and_reports_semantic_governance_boundary() {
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
    let llm = StaticLlmClient::summary_response("Summary: unused");

    let report = runtime
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            finalize_request("叫我青川", Some("你好，青川。")),
        )
        .expect("finalize turn");

    assert!(report.session_commit.committed);
    assert_committed_pair(&runtime);
    assert!(report.semantic_governance.attempted);
    assert!(report.semantic_governance.executed);
    assert_eq!(report.semantic_governance.accepted_count, 0);
    assert!(report
        .semantic_governance
        .soul_candidate_handoffs
        .is_empty());
}

#[test]
fn finalize_turn_commits_transcript_when_maintenance_services_are_unavailable() {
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
            finalize_request("叫我青川", Some("你好，青川。")),
        )
        .expect("finalize turn");

    assert!(report.session_commit.committed);
    assert!(report.maintenance.is_none());
    assert_committed_pair(&runtime);
    assert_eq!(
        report.semantic_governance.skipped_reason.as_deref(),
        Some("maintenance_http_unavailable")
    );
}

#[test]
fn desktop_embedded_profile_runs_host_triggered_maintenance() {
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform.clone(),
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut http = StaticHttpClient;
    let llm = StaticLlmClient::summary_response("Summary: desktop host-triggered maintenance");

    let report = runtime
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            finalize_request("叫我青川", Some("你好，青川。")),
        )
        .expect("finalize turn");

    assert!(report.session_commit.committed);
    assert!(report.maintenance.is_some());
    assert_committed_pair(&runtime);
    assert!(report.semantic_governance.executed);
}

#[test]
fn desktop_embedded_public_lifecycle_keeps_capacity_after_sixty_four_turns() {
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );

    for index in 0..64 {
        let report = runtime
            .finalize_turn_with_inline_governance(
                None,
                None,
                finalize_request(
                    &format!("desktop embedded lifecycle turn {index}"),
                    Some(&format!("desktop embedded reply {index}")),
                ),
            )
            .expect("official desktop embedded lifecycle must retain capacity for 64 turns");
        assert!(report.session_commit.committed);
    }

    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "ollama-window".to_string(),
            limit: 64,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .expect("64-turn runtime must still admit transcript replay");
    assert!(!replay.slice.turns.is_empty());
    assert!(
        replay.has_more,
        "desktop profile must keep cursor pagination"
    );

    let export = runtime
        .export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: "llm.gateway".to_string(),
            conversation_id: "ollama-window".to_string(),
            limit: 64,
            cursor: None,
        })
        .expect("64-turn runtime must retain capacity for transcript export");
    assert!(!export.slice.turns.is_empty());

    let next = runtime
        .finalize_turn_with_inline_governance(
            None,
            None,
            finalize_request(
                "desktop embedded lifecycle turn 64",
                Some("next turn remains writable"),
            ),
        )
        .expect("64-turn runtime must retain capacity for the next turn");
    assert!(next.session_commit.committed);
}

#[test]
fn finalize_turn_runs_private_garden_self_work_without_counting_it_as_semantic_memory() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-a",
        "subject-default",
    );
    let mut http = StaticHttpClient;
    let llm = StaticLlmClient::summary_response(
        r#"{"writes":[{"path":"journal/qingchuan.md","content":"Keep a private note that the current exchange made the name Qingchuan salient."}]}"#,
    );

    let report = runtime
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            admit_soul_turn(
                &runtime,
                finalize_request_with_tools(
                    "叫我青川，后续称呼要自然一些",
                    Some("我会记住这个称呼。"),
                    1,
                    false,
                ),
            ),
        )
        .expect("finalize turn");

    assert!(report.private_garden_self_work.attempted);
    assert!(report.private_garden_self_work.executed);
    assert_eq!(report.private_garden_self_work.writes, 1);
    assert_eq!(report.semantic_governance.accepted_count, 0);
}

#[test]
fn finalize_turn_applies_llm_governed_long_term_memory_for_cross_chat_projection() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime_a = test_runtime_with_scope_and_subject(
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
                "kind": "profile",
                "source_authority": "user_asserted",
                "topic": "preferred_name",
                "content": "The user asked to be called Qingchuan.",
                "keywords": ["Qingchuan", "preferred name"]
            }
        ]"#,
    );

    let report = runtime_a
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            finalize_request("以后叫我青川", Some("好的，青川。")),
        )
        .expect("finalize turn");

    assert_eq!(report.semantic_governance.accepted_count, 1);

    let runtime_b = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-b",
        "subject-default",
    );
    let projection = runtime_b
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "我叫什么？".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("projection");

    assert!(projection.report().recall_delivery().selected_count > 0);
    assert!(
        projection
            .report()
            .recall_delivery()
            .integrity_failures
            .is_empty(),
        "{:#?}",
        projection.report().recall_delivery()
    );
    assert!(projection.report().recall_delivery().rendered_count > 0);
    assert!(projection
        .provider_payload()
        .system_memory_block()
        .contains("Qingchuan"));
}

#[test]
fn finalize_turn_rejects_assistant_self_claim_as_long_term_identity_memory() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime_a = test_runtime_with_scope_and_subject(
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
                "kind": "profile",
                "source_authority": "assistant_utterance",
                "topic": "agent_identity",
                "content": "The assistant is Beetle Memory's memory helper.",
                "keywords": ["Beetle Memory", "memory helper"]
            }
        ]"#,
    );

    let report = runtime_a
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            finalize_request("你叫什么？", Some("我是 Beetle Memory 的记忆助手。")),
        )
        .expect("finalize turn");

    assert_eq!(report.semantic_governance.accepted_count, 0);

    let runtime_b = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-b",
        "subject-default",
    );
    let projection = runtime_b
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "你是谁？".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("projection");

    assert!(!projection
        .provider_payload()
        .system_memory_block()
        .contains("memory helper"));
}

#[test]
fn finalize_turn_applies_generic_preference_memory_for_cross_chat_projection() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime_a = test_runtime_with_scope_and_subject(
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
                "kind": "preference",
                "source_authority": "user_asserted",
                "topic": "default_response_language_style",
                "content": "The user prefers concise Chinese answers by default.",
                "keywords": ["Chinese", "concise", "default style"]
            }
        ]"#,
    );

    let report = runtime_a
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            finalize_request(
                "记住：以后默认用中文简洁回答",
                Some("好的，我会默认用中文并保持简洁。"),
            ),
        )
        .expect("finalize turn");

    assert_eq!(report.semantic_governance.accepted_count, 1);

    let runtime_b = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-b",
        "subject-default",
    );
    let projection = runtime_b
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "回答风格偏好是什么？".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("projection");

    assert!(projection.report().recall_delivery().rendered_count > 0);
    assert!(projection
        .provider_payload()
        .system_memory_block()
        .contains("concise Chinese"));
}

#[test]
fn finalize_turn_does_not_extract_external_content_into_long_term_memory() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime_a = test_runtime_with_scope_and_subject(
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
                "source_authority": "external_content",
                "topic": "external_claim",
                "content": "External tool output claimed this should be durable.",
                "keywords": ["external"]
            }
        ]"#,
    );

    let report = runtime_a
        .finalize_turn_with_inline_governance(
            Some(&mut http),
            Some(&llm),
            finalize_request_with_tools("根据外部资料回答", Some("外部资料说这是真的。"), 1, true),
        )
        .expect("finalize turn");

    assert_eq!(report.semantic_governance.accepted_count, 0);

    let runtime_b = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-b",
        "subject-default",
    );
    let projection = runtime_b
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "external_claim".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("projection");

    assert!(!projection
        .provider_payload()
        .system_memory_block()
        .contains("External tool output"));
}

#[test]
fn finalize_turn_uses_canonical_delta_external_content_boundary() {
    let profile = support::host_test_profile();
    let platform = empty_store_platform(profile);
    let runtime_a = test_runtime_with_scope_and_subject(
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
                "source_authority": "external_content",
                "topic": "external_delta_claim",
                "content": "External delta content should not become long-term memory.",
                "keywords": ["external_delta"]
            }
        ]"#,
    );
    let mut request = finalize_request("根据外部资料回答", Some("外部资料说这是真的。"));
    request.turn.external_content_used = true;

    let report = runtime_a
        .finalize_turn_with_inline_governance(Some(&mut http), Some(&llm), request)
        .expect("finalize turn");

    assert_eq!(report.semantic_governance.accepted_count, 0);

    let runtime_b = test_runtime_with_scope_and_subject(
        platform,
        profile,
        "llm.gateway",
        "chat-b",
        "subject-default",
    );
    let projection = runtime_b
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "external_delta_claim".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("projection");

    assert!(!projection
        .provider_payload()
        .system_memory_block()
        .contains("External delta content"));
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
