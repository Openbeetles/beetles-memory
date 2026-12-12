use bm_llm_gateway::{
    handle_openai_request, serve_openai_http_accepted_stream, GatewayAuditOutcome,
    GatewayAuditStage, GatewayConfig, GatewayRuntime, GatewayScopeRequest, GatewayScopeResolver,
    OpenAiCompatibleUpstream, OpenAiGatewayBody, OpenAiGatewayRequest, OpenAiUpstreamRequest,
    OpenAiUpstreamResponse,
};
use bm_sdk::{
    MemoryRuntime, MemoryTranscriptReplayReport, MemoryTranscriptReplayRequest,
    TranscriptReplayView,
};
use serde_json::json;

mod support;

const FIXTURE_CONVERSATION_ID: &str = "thread-7";

fn replay_model_context(runtime: &MemoryRuntime) -> MemoryTranscriptReplayReport {
    let scope = runtime.scope();
    runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id: scope.channel.clone(),
            conversation_id: FIXTURE_CONVERSATION_ID.to_string(),
            limit: 32,
            cursor: None,
            view: TranscriptReplayView::ModelContext,
        })
        .expect("model-context transcript replay")
}

fn gateway_config() -> GatewayConfig {
    GatewayConfig::default_for_local_dev()
}

fn scope_request() -> GatewayScopeRequest {
    GatewayScopeRequest {
        workspace_root_digest: Some("workspace-digest".to_string()),
        client_conversation_hint: Some(FIXTURE_CONVERSATION_ID.to_string()),
        model_alias: Some("local".to_string()),
        ..GatewayScopeRequest::new(support::gateway_bearer_auth("owner-token"))
    }
}

#[derive(Default)]
struct MockOpenAiUpstream {
    response: Option<OpenAiUpstreamResponse>,
}

impl MockOpenAiUpstream {
    fn with_response(response: OpenAiUpstreamResponse) -> Self {
        Self {
            response: Some(response),
        }
    }
}

impl OpenAiCompatibleUpstream for MockOpenAiUpstream {
    fn models(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        Ok(OpenAiUpstreamResponse::json(
            200,
            json!({ "data": [{ "id": "qwen-local" }] }),
        ))
    }

    fn responses(
        &mut self,
        _: &bm_llm_gateway::GatewayProviderConfig,
        request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        assert!(request.stream);
        Ok(self.response.take().unwrap())
    }

    fn chat_completion(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
        _request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        Ok(self.response.take().unwrap_or_else(|| {
            OpenAiUpstreamResponse::json(
                200,
                json!({
                    "id": "chatcmpl-local",
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": "I will verify artifacts first.",
                            "tool_calls": [{
                                "id": "call_1",
                                "type": "function",
                                "function": {
                                    "name": "lookup",
                                    "arguments": "{\"query\":\"release\"}"
                                }
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }]
                }),
            )
        }))
    }
}

#[test]
fn non_streaming_response_queues_post_reply_governance() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();
    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_request(),
            json!({
                "model": "local",
                "messages": [{
                    "role": "user",
                    "name": "reviewer-agent",
                    "content": "remember release guard with speaker metadata"
                }]
            }),
        ),
        &mut upstream,
    )
    .expect("chat response");

    assert_eq!(response.status_code, 200);
    assert!(response.audit.stages.iter().any(|stage| {
        stage.stage == GatewayAuditStage::Maintenance
            && stage.outcome == GatewayAuditOutcome::Queued
    }));
}

#[test]
fn non_streaming_response_finalizes_turn_into_session_store() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();
    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_request(),
            json!({
                "model": "local",
                "messages": [{
                    "role": "user",
                    "name": "reviewer-agent",
                    "content": "remember release guard with speaker metadata"
                }]
            }),
        ),
        &mut upstream,
    )
    .expect("chat response");

    assert_eq!(response.status_code, 200);

    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope_request())
        .expect("scope");
    let runtime = gateway
        .runtime_for_scope(resolved.entry_scope)
        .expect("scoped runtime");
    let replay = replay_model_context(runtime.runtime());
    assert_eq!(
        replay.slice.turns.len(),
        1,
        "tool proposal must not reject the turn"
    );
    #[cfg(feature = "nonproduction-replay-harness")]
    {
        let snapshot = runtime
            .runtime()
            .replay_harness()
            .export_store_snapshot()
            .unwrap();
        let turns = snapshot
            .json_docs
            .iter()
            .filter(|doc| {
                doc.namespace == "conversation_transcript" && doc.value.get("turn_id").is_some()
            })
            .collect::<Vec<_>>();
        assert_eq!(turns.len(), 1);
        let evidence = &turns[0].value["learning_evidence"];
        assert_eq!(evidence["tool_call_count"], 0);
        for field in [
            "runtime_skill_feedback",
            "agent_skill_feedback",
            "task_learning_feedback",
            "agent_tool_feedback",
        ] {
            assert_eq!(evidence[field], json!([]), "{field}");
        }
        assert_eq!(turns[0].value["external_content_used"], false);
        assert!(turns[0].value.get("tool_observations").is_none());
    }
    let user_message = replay
        .slice
        .turns
        .iter()
        .flat_map(|turn| turn.input_messages.iter())
        .find(|message| {
            message.content.as_deref() == Some("remember release guard with speaker metadata")
        })
        .unwrap_or_else(|| {
            panic!(
                "user message persisted; turns={:?}",
                replay
                    .slice
                    .turns
                    .iter()
                    .flat_map(|turn| turn.input_messages.iter())
                    .map(|message| (&message.role, &message.actor, &message.content))
                    .collect::<Vec<_>>()
            )
        });
    assert!(user_message.message_id.starts_with("msg_"));
    assert_eq!(user_message.role, "user");
    assert_eq!(user_message.actor.speaker_id, "reviewer-agent");
    assert_eq!(user_message.actor.speaker_kind, "human");
    assert!(replay
        .slice
        .turns
        .iter()
        .flat_map(|turn| turn.assistant_messages.iter().map(|entry| &entry.message))
        .any(|message| message.content.as_deref() == Some("I will verify artifacts first.")));
}

#[test]
fn identical_requests_without_client_request_id_receive_distinct_execution_turns() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");

    for _ in 0..2 {
        let mut upstream = MockOpenAiUpstream::default();
        let response = handle_openai_request(
            &gateway,
            OpenAiGatewayRequest::post_json(
                "/v1/chat/completions",
                scope_request(),
                json!({
                    "model": "local",
                    "messages": [{
                        "role": "user",
                        "content": "repeat the exact same real request"
                    }]
                }),
            ),
            &mut upstream,
        )
        .expect("chat response");
        assert_eq!(response.status_code, 200);
    }

    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope_request())
        .expect("scope");
    let runtime = gateway
        .runtime_for_scope(resolved.entry_scope)
        .expect("scoped runtime");
    let replay = replay_model_context(runtime.runtime());
    let turn_ids = replay
        .slice
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(turn_ids.len(), 2, "{:#?}", replay.slice.turns);
    assert_ne!(turn_ids[0], turn_ids[1], "{turn_ids:?}");
    assert!(turn_ids
        .iter()
        .all(|turn_id| turn_id.starts_with("gateway-request-sha256:")));
}

#[test]
fn canonical_gateway_finalize_reports_queued_without_request_time_maintenance_services() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();
    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_request(),
            json!({
                "model": "local",
                "messages": [{ "role": "user", "content": "remember release guard" }]
            }),
        ),
        &mut upstream,
    )
    .expect("chat response");

    assert_eq!(response.status_code, 200);
    assert_eq!(
        response.body.into_json().expect("json body")["choices"][0]["message"]["content"],
        "I will verify artifacts first."
    );
    assert!(response.audit.stages.iter().any(|stage| {
        stage.stage == GatewayAuditStage::Maintenance
            && stage.outcome == GatewayAuditOutcome::Queued
    }));

    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope_request())
        .expect("scope");
    let runtime = gateway
        .runtime_for_scope(resolved.entry_scope)
        .expect("scoped runtime");
    let replay = replay_model_context(runtime.runtime());
    assert!(replay
        .slice
        .turns
        .iter()
        .flat_map(|turn| turn.input_messages.iter())
        .any(|message| message.content.as_deref() == Some("remember release guard")));
    assert!(replay
        .slice
        .turns
        .iter()
        .flat_map(|turn| turn.assistant_messages.iter().map(|entry| &entry.message))
        .any(|message| message.content.as_deref() == Some("I will verify artifacts first.")));
}

#[test]
fn maintenance_hidden_still_queues_durable_intent_without_blocking_turn_commit() {
    let mut config = gateway_config();
    config.entry.capability.maintenance_enabled = false;
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();
    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_request(),
            json!({
                "model": "local",
                "messages": [{ "role": "user", "content": "remember release guard" }]
            }),
        ),
        &mut upstream,
    )
    .expect("chat response");

    assert_eq!(response.status_code, 200);
    assert_eq!(
        response.body.into_json().expect("json body")["choices"][0]["message"]["content"],
        "I will verify artifacts first."
    );
    assert!(response.audit.stages.iter().any(|stage| {
        stage.stage == GatewayAuditStage::Maintenance
            && stage.outcome == GatewayAuditOutcome::Queued
    }));

    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope_request())
        .expect("scope");
    let runtime = gateway
        .runtime_for_scope(resolved.entry_scope)
        .expect("scoped runtime");
    let replay = replay_model_context(runtime.runtime());
    assert!(replay
        .slice
        .turns
        .iter()
        .flat_map(|turn| turn.input_messages.iter())
        .any(|message| message.content.as_deref() == Some("remember release guard")));
}

#[test]
fn streaming_response_records_maintenance_after_body_is_drained() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::with_response(OpenAiUpstreamResponse::sse(
        200,
        vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n".to_string(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n".to_string(),
            "data: [DONE]\n\n".to_string(),
        ],
    ));
    let mut response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_request(),
            json!({
                "model": "local",
                "stream": true,
                "messages": [{ "role": "user", "content": "stream this" }]
            }),
        ),
        &mut upstream,
    )
    .expect("stream response");

    assert!(response
        .audit
        .stages
        .iter()
        .all(|stage| stage.stage != GatewayAuditStage::Maintenance));
    match &mut response.body {
        OpenAiGatewayBody::Sse(body) => while body.next_chunk().expect("sse chunk").is_some() {},
        OpenAiGatewayBody::Json(_) => panic!("expected sse body"),
    }
    response.finish_deferred_maintenance();

    assert!(response.audit.stages.iter().any(|stage| {
        stage.stage == GatewayAuditStage::Maintenance
            && stage.outcome == GatewayAuditOutcome::Queued
    }));
}

#[test]
fn streaming_response_without_done_does_not_commit_partial_assistant() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::with_response(OpenAiUpstreamResponse::sse(
        200,
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_string()],
    ));
    let mut response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_request(),
            json!({
                "model": "local",
                "stream": true,
                "messages": [{ "role": "user", "content": "stream this" }]
            }),
        ),
        &mut upstream,
    )
    .expect("stream response");

    match &mut response.body {
        OpenAiGatewayBody::Sse(body) => while body.next_chunk().expect("sse chunk").is_some() {},
        OpenAiGatewayBody::Json(_) => panic!("expected sse body"),
    }
    response.finish_deferred_maintenance();

    assert!(response.audit.stages.iter().any(|stage| {
        stage.stage == GatewayAuditStage::Maintenance
            && stage.outcome == GatewayAuditOutcome::Skipped
    }));

    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope_request())
        .expect("scope");
    let runtime = gateway
        .runtime_for_scope(resolved.entry_scope)
        .expect("scoped runtime");
    let replay = replay_model_context(runtime.runtime());
    assert!(replay.slice.turns.is_empty());
}

#[test]
fn streaming_response_finishes_maintenance_after_sse_done_without_rewriting_chunks() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let body = json!({
        "model": "local",
        "stream": true,
        "messages": [{ "role": "user", "content": "stream this" }]
    })
    .to_string();
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-BM-Conversation-ID: thread-7\r\n\r\n{}",
        body.len(),
        body
    );
    let (mut stream, client) = support::accepted_request(request);
    let mut upstream = MockOpenAiUpstream::with_response(OpenAiUpstreamResponse::sse(
        200,
        vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n".to_string(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n".to_string(),
            "data: [DONE]\n\n".to_string(),
        ],
    ));
    serve_openai_http_accepted_stream(&gateway, &mut upstream, &mut stream)
        .expect("serve openai request");

    drop(stream);
    let response = support::finish_request(client);
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(response.contains("content-type: text/event-stream\r\n"));
    assert!(!response.contains("content-length:"));
    assert!(response.contains("data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n"));
    assert!(response.contains("data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n"));
    assert!(response.contains("data: [DONE]\n\n"));
}

#[test]
fn responses_http_stream_commits_only_completed_output_once() {
    struct Interrupted(std::vec::IntoIter<String>);
    impl bm_llm_gateway::OpenAiSseStream for Interrupted {
        fn next_chunk(&mut self) -> bm_llm_gateway::Result<Option<String>> {
            self.0.next().map(Some).ok_or_else(|| {
                bm_llm_gateway::GatewayError::upstream_unavailable("transport interrupted")
            })
        }
    }
    use bm_sdk::MemoryTurnDeliveryStatus::{Delivered, UpstreamFailed};
    const DONE: &str = "data: {\"type\":\"response.completed\"}";
    for (terminal, suffix, expected) in [
        (
            r#"data: {"type":"response.completed","response":{"status":"completed","output_text":"你好"}}"#,
            &["\n\n"][..],
            Some(Delivered),
        ),
        (DONE, &["\n\n"], Some(Delivered)),
        (DONE, &["\r\r"], Some(Delivered)),
        (DONE, &["\r", "\n\r", "\n"], Some(Delivered)),
        (
            DONE,
            &["\n\ndata: {\"type\":\"response.failed\"}"],
            Some(Delivered),
        ),
        (DONE, &[], None),
        (DONE, &["\n"], None),
        (DONE, &["\r", "\n"], None),
        (DONE, &["\n \n"], None),
        (DONE, &["\n\t\n"], None),
        (
            r#"data: {"type":"response.failed"}"#,
            &["\n\n"],
            Some(UpstreamFailed),
        ),
        (r#"data: {"type":"response.incomplete"}"#, &["\n\n"], None),
        (r#"data: {"type":"error"}"#, &["\n\n"], Some(UpstreamFailed)),
        ("data: [DONE]", &["\n\n"], None),
        ("", &[], None),
        ("disconnect", &[], None),
    ] {
        let mut config = gateway_config();
        config.entry.auth = bm_entry::EntryAuthConfig::required_bearer_principal(
            "gateway-test-token",
            bm_entry::EntryBearerPrincipal::new(
                "gateway-test-principal",
                "owner-token",
                bm_entry::EntryOperationCapability::all().iter().copied(),
            ),
        );
        let gateway = GatewayRuntime::open(config.clone()).unwrap();
        let body = json!({"model":"local","stream":true,"input":"stream this"}).to_string();
        let request = format!(
            "POST /v1/responses HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer gateway-test-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-BM-Conversation-ID: thread-7\r\nX-BM-Workspace-Digest: workspace-digest\r\n\r\n{body}", body.len()
        );
        let (mut stream, client) = support::accepted_request(request);
        let mut chunks = vec![
            "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"你".to_string(),
            "\"}\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"好\"}\n\n".to_string(),
        ];
        if !terminal.is_empty() && terminal != "disconnect" {
            chunks.push(terminal.to_owned());
            chunks.extend(suffix.iter().map(|part| part.to_string()));
        }
        let wire = chunks.concat();
        let mut upstream = MockOpenAiUpstream::with_response(if terminal == "disconnect" {
            OpenAiUpstreamResponse::Sse {
                status_code: 200,
                body: bm_llm_gateway::OpenAiSseBody::streaming(Box::new(Interrupted(
                    chunks.into_iter(),
                ))),
            }
        } else {
            OpenAiUpstreamResponse::sse(200, chunks)
        });
        serve_openai_http_accepted_stream(&gateway, &mut upstream, &mut stream).unwrap();
        drop(stream);
        let response = support::finish_request(client);
        assert!(response.ends_with(&wire), "{response}");
        let resolved = GatewayScopeResolver::new(config.scope)
            .resolve(&scope_request())
            .unwrap();
        let entry = gateway.runtime_for_scope(resolved.entry_scope).unwrap();
        let replay = replay_model_context(entry.runtime());
        let jobs = entry.runtime().deferred_governance_report().unwrap();
        assert_eq!(
            jobs.total,
            usize::from(expected.is_some()),
            "{terminal} {suffix:?}"
        );
        assert_eq!(
            replay.slice.turns.len(),
            jobs.total,
            "{terminal} {suffix:?}"
        );
        if expected == Some(UpstreamFailed) {
            let turn = &replay.slice.turns[0];
            assert_eq!(
                turn.delivery_status,
                bm_sdk::MemoryTurnDeliveryStatus::UpstreamFailed
            );
            assert!(turn.assistant_messages.is_empty());
            assert_eq!(
                turn.input_messages[0].content.as_deref(),
                Some("stream this")
            );
        }
        if expected == Some(Delivered) {
            assert_eq!(
                replay.slice.turns[0].delivery_status,
                bm_sdk::MemoryTurnDeliveryStatus::Delivered
            );
            let assistant = &replay.slice.turns[0].assistant_messages;
            assert_eq!(assistant.len(), 1);
            assert_eq!(assistant[0].message.content.as_deref(), Some("你好"));
        }
    }
}

#[test]
fn responses_learning_follows_canonical_user_only_and_incomplete_rules() {
    for (event, expected) in [
        ("response.completed", GatewayAuditOutcome::Queued),
        ("response.failed", GatewayAuditOutcome::Queued),
        ("response.incomplete", GatewayAuditOutcome::Skipped),
    ] {
        let gateway = GatewayRuntime::open(gateway_config()).unwrap();
        let mut upstream = MockOpenAiUpstream::with_response(OpenAiUpstreamResponse::sse(
            200,
            vec![
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n".into(),
                format!("data: {{\"type\":\"{event}\"}}\n\n"),
            ],
        ));
        let mut response = handle_openai_request(
            &gateway,
            OpenAiGatewayRequest::post_json(
                "/v1/responses",
                scope_request(),
                json!({"model":"local","stream":true,"input":"stream this"}),
            ),
            &mut upstream,
        )
        .unwrap();
        let OpenAiGatewayBody::Sse(body) = &mut response.body else {
            panic!("expected SSE")
        };
        while body.next_chunk().unwrap().is_some() {}
        response.finish_deferred_maintenance();
        assert!(
            response.audit.stages.iter().any(|stage| {
                stage.stage == GatewayAuditStage::Maintenance && stage.outcome == expected
            }),
            "{event}: {:?}",
            response.audit.stages
        );
    }
}
