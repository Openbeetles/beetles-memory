use bm_entry::EntryRuntimeBaseConfig;
use bm_llm_gateway::{
    handle_openai_request, GatewayConfig, GatewayErrorKey, GatewayProjectionAuditStatus,
    GatewayRuntime, GatewayScopeRequest, GatewayScopeResolver, OpenAiCompatibleUpstream,
    OpenAiGatewayBody, OpenAiGatewayRequest, OpenAiUpstreamRequest, OpenAiUpstreamResponse,
};
use bm_sdk::{
    LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryCapabilityPolicy,
    MemoryEvidenceAuthority, MemoryPrivacyClass, MemoryRecallRequest,
    MemoryRecallTemporalOperation, MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy,
    MemoryWriteCandidate, MemoryWriteRequest,
};
use serde_json::{json, Value};

mod support;

fn gateway_config() -> GatewayConfig {
    let mut config = GatewayConfig::default_for_local_dev();
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    config.entry = EntryRuntimeBaseConfig {
        capability,
        ..config.entry.clone()
    };
    config
}

fn scope_request() -> GatewayScopeRequest {
    GatewayScopeRequest {
        workspace_root_digest: Some("workspace-digest".to_string()),
        client_conversation_hint: Some("thread-7".to_string()),
        model_alias: Some("local".to_string()),
        ..GatewayScopeRequest::new(support::gateway_bearer_auth("owner-token"))
    }
}

fn seed_gateway_memory(
    gateway: &GatewayRuntime,
    config: &GatewayConfig,
    scope: &GatewayScopeRequest,
) {
    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(scope)
        .expect("scope");
    let runtime = gateway
        .runtime_for_scope(resolved.entry_scope)
        .expect("runtime");
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Project,
        topic: "llm gateway".to_string(),
    };
    let write = runtime
        .runtime()
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "gateway-boundary".to_string(),
                authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "llm gateway".to_string(),
                    body: "Gateway answers keep the hardware boundary explicit.".to_string(),
                    keywords: vec![
                        "gateway".to_string(),
                        "hardware".to_string(),
                        "boundary".to_string(),
                    ],
                },
                evidence_refs: vec!["thread-7:gateway-boundary".to_string()],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::RuntimeGate,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "OpenAI projection fixture".to_string(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .expect("seed gateway memory");
    assert!(write.accepted, "{write:#?}");
    assert_eq!(write.changed, 1, "{write:#?}");
    let recall = runtime
        .runtime()
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            query: "How should the gateway answer?".to_string(),
            limit: 4,
            structured_query_facets: Vec::new(),
            tool_registry_refs: Vec::new(),
        })
        .expect("recall seeded gateway memory");
    assert!(
        recall
            .delivery_report
            .rendered_capsules
            .iter()
            .any(|capsule| capsule
                .content
                .contains("Gateway answers keep the hardware boundary explicit.")),
        "{:#?}",
        recall.delivery_report
    );
}

#[derive(Default)]
struct MockOpenAiUpstream {
    model_calls: usize,
    chat_calls: Vec<OpenAiUpstreamRequest>,
    response: Option<OpenAiUpstreamResponse>,
}

impl MockOpenAiUpstream {
    fn with_response(response: OpenAiUpstreamResponse) -> Self {
        Self {
            response: Some(response),
            ..Self::default()
        }
    }
}

impl OpenAiCompatibleUpstream for MockOpenAiUpstream {
    fn models(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        self.model_calls += 1;
        Ok(OpenAiUpstreamResponse::json(
            200,
            json!({ "data": [{ "id": "qwen-local" }] }),
        ))
    }

    fn chat_completion(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
        request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        self.chat_calls.push(request);
        Ok(self.response.take().unwrap_or_else(|| {
            OpenAiUpstreamResponse::json(
                200,
                json!({
                    "id": "chatcmpl-local",
                    "choices": [{
                        "message": { "role": "assistant", "content": "ok" },
                        "finish_reason": "stop"
                    }]
                }),
            )
        }))
    }
}

#[test]
fn models_endpoint_proxies_openai_provider_models_without_projection() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();

    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::get("/v1/models", scope_request()),
        &mut upstream,
    )
    .expect("models response");

    assert_eq!(upstream.model_calls, 1);
    assert_eq!(response.status_code, 200);
    assert_eq!(response.body.json()["data"][0]["id"], "qwen-local");
    assert!(response
        .audit
        .stages
        .iter()
        .all(|stage| stage.stage != bm_llm_gateway::GatewayAuditStage::Projection));
}

#[test]
fn chat_non_streaming_injects_memory_and_preserves_openai_payload_shape() {
    let mut config = gateway_config();
    config
        .providers
        .get_mut(&config.default_provider)
        .expect("default provider")
        .max_prompt_chars = Some(16_384);
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let scope = scope_request();
    seed_gateway_memory(&gateway, &config, &scope);
    let mut upstream = MockOpenAiUpstream::default();

    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope,
            json!({
                "model": "local",
                "messages": [{
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "How should the gateway answer?" },
                        { "type": "image_url", "image_url": { "url": "file://diagram.png" } }
                    ]
                }],
                "tools": [{ "type": "function", "function": { "name": "lookup" } }],
                "tool_choice": "auto",
                "response_format": { "type": "json_object" },
                "vendor_option": { "keep": true }
            }),
        ),
        &mut upstream,
    )
    .expect("chat response");

    assert_eq!(response.status_code, 200);
    assert_eq!(upstream.chat_calls.len(), 1);
    let sent = &upstream.chat_calls[0];
    assert!(!sent.stream);
    assert_eq!(sent.extracted_user_text, "How should the gateway answer?");
    assert!(sent.body["tools"].is_array());
    assert_eq!(sent.body["tool_choice"], "auto");
    assert_eq!(sent.body["response_format"]["type"], "json_object");
    assert_eq!(sent.body["vendor_option"]["keep"], true);
    assert_eq!(
        sent.body["messages"][1]["content"][1]["image_url"]["url"],
        "file://diagram.png"
    );
    assert_eq!(sent.body["messages"][0]["role"], "system");
    assert!(sent.body["messages"][0]["content"]
        .as_str()
        .expect("memory system content")
        .contains("<beetle-memory-projection version=\"1\">"));
    let provider_system = sent.body["messages"][0]["content"]
        .as_str()
        .expect("provider system projection");
    assert!(
        provider_system.contains("Gateway answers keep the hardware boundary explicit."),
        "{provider_system}"
    );
    assert_eq!(
        response.body.json()["choices"][0]["message"]["content"],
        "ok"
    );
    assert_eq!(
        response.audit.projection_record.status,
        GatewayProjectionAuditStatus::NotRecorded
    );
    assert_eq!(
        response.audit.projection_record.reason,
        "raw_projection_recording_disabled"
    );
    assert!(response
        .audit
        .notes
        .contains(&"gateway_host_tools_no_cold_route".to_string()));
    assert!(response.audit.projection_record.projection_chars > 0);
    assert!(response.audit.projection_record.block.is_none());
    let audit_json = serde_json::to_string(&response.audit).expect("safe gateway audit");
    assert!(!audit_json.contains("Gateway answers keep the hardware boundary explicit."));
}

#[test]
fn chat_full_history_uses_latest_user_message_as_projection_query() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let scope = scope_request();
    let mut upstream = MockOpenAiUpstream::default();

    handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope,
            json!({
                "model": "local",
                "messages": [
                    { "role": "user", "content": "call me Qingchuan" },
                    { "role": "assistant", "content": "ok" },
                    { "role": "user", "content": "I like cold brew" }
                ]
            }),
        ),
        &mut upstream,
    )
    .expect("chat response");

    assert_eq!(upstream.chat_calls.len(), 1);
    assert_eq!(
        upstream.chat_calls[0].extracted_user_text,
        "I like cold brew"
    );
}

#[test]
fn chat_streaming_passes_through_sse_chunks_without_json_buffering() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let scope = scope_request();
    let mut upstream = MockOpenAiUpstream::with_response(OpenAiUpstreamResponse::sse(
        200,
        vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n".to_string(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n".to_string(),
            "data: [DONE]\n\n".to_string(),
        ],
    ));

    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope,
            json!({
                "model": "local",
                "stream": true,
                "messages": [{ "role": "user", "content": "stream this" }]
            }),
        ),
        &mut upstream,
    )
    .expect("stream response");

    assert!(upstream.chat_calls[0].stream);
    assert!(response.body.is_sse());
    assert_eq!(
        response.body.sse_chunks(),
        &[
            "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n".to_string(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n".to_string(),
            "data: [DONE]\n\n".to_string()
        ]
    );
}

#[test]
fn projection_failure_is_fail_closed_and_does_not_call_upstream() {
    let mut config = gateway_config();
    config.entry.capability.projection_enabled = false;
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();

    let error = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_request(),
            json!({
                "model": "local",
                "messages": [{ "role": "user", "content": "do not call upstream" }]
            }),
        ),
        &mut upstream,
    )
    .expect_err("projection failure must stop request");

    assert_eq!(error.key(), GatewayErrorKey::ProjectionFailed);
    assert!(upstream.chat_calls.is_empty());
}

trait OpenAiGatewayBodyAssertions {
    fn json(&self) -> &Value;
    fn sse_chunks(&self) -> &[String];
}

impl OpenAiGatewayBodyAssertions for OpenAiGatewayBody {
    fn json(&self) -> &Value {
        match self {
            OpenAiGatewayBody::Json(value) => value,
            OpenAiGatewayBody::Sse(_) => panic!("expected json body"),
        }
    }

    fn sse_chunks(&self) -> &[String] {
        self.buffered_sse_chunks()
            .expect("expected buffered sse body")
    }
}
#[test]
fn repeated_turn_window_preserves_new_user_even_after_empty_assistant_boundary() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).unwrap();
    let scope = scope_request();
    let mut upstream = MockOpenAiUpstream::default();
    let windows = vec![
        json!([{"role":"user","content":"repeat-cobalt"}]),
        json!([
            {"role":"user","content":"repeat-cobalt"},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":"repeat-cobalt"}
        ]),
        json!([
            {"role":"user","content":"already-answered-history"},
            {"role":"assistant","content":null,"tool_calls":[{"id":"call-a","type":"function","function":{"name":"lookup","arguments":"{}"}}]},
            {"role":"tool","content":"tool output","tool_call_id":"call-a"},
            {"role":"user","content":"repeat-cobalt"}
        ]),
        json!([
            {"role":"user","content":"history"},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":"repeat-cobalt"},
            {"role":"user","content":"repeat-cobalt"}
        ]),
    ];
    for window in windows {
        handle_openai_request(
            &gateway,
            OpenAiGatewayRequest::post_json(
                "/v1/chat/completions",
                scope.clone(),
                json!({"model":"local","stream":false,"messages":window}),
            ),
            &mut upstream,
        )
        .unwrap();
    }
    let resolved = bm_llm_gateway::GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope)
        .unwrap();
    let entry = gateway.runtime_for_scope(resolved.entry_scope).unwrap();
    let runtime = entry.runtime();
    for view in [
        bm_sdk::TranscriptReplayView::HostUi,
        bm_sdk::TranscriptReplayView::ModelContext,
    ] {
        let replay = runtime
            .replay_transcript(bm_sdk::MemoryTranscriptReplayRequest {
                memory_space_id: runtime.memory_space_id().into(),
                channel_id: runtime.scope().channel.clone(),
                conversation_id: runtime
                    .scope()
                    .conversation_id
                    .clone()
                    .unwrap_or_else(|| runtime.scope().chat_id.clone()),
                limit: 8,
                cursor: None,
                view,
            })
            .unwrap();
        assert_eq!(replay.slice.turns.len(), 4);
        let mut ids = std::collections::BTreeSet::new();
        for (index, turn) in replay.slice.turns.iter().enumerate() {
            assert_eq!(turn.input_messages.len(), if index == 3 { 2 } else { 1 });
            for message in &turn.input_messages {
                assert_eq!(message.content.as_deref(), Some("repeat-cobalt"));
                assert!(ids.insert(message.message_id.clone()));
            }
            assert_eq!(
                turn.assistant_messages
                    .first()
                    .unwrap()
                    .message
                    .content
                    .as_deref(),
                Some("ok")
            );
        }
    }
}

#[cfg(all(
    feature = "client-reqwest-no-tls-provider",
    any(feature = "tls-ring", feature = "tls-aws-lc")
))]
#[test]
fn partial_soul_projection_reaches_loopback_http_once_without_payload_drift() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    struct CapturingUpstream {
        inner: bm_llm_gateway::ReqwestOpenAiCompatibleUpstream,
        submitted: Option<Value>,
    }
    impl OpenAiCompatibleUpstream for CapturingUpstream {
        fn bind_response_budget(
            &mut self,
            budget: bm_llm_gateway::GatewayUpstreamResponseBudget,
        ) -> bm_llm_gateway::Result<()> {
            self.inner.bind_response_budget(budget)
        }
        fn models(
            &mut self,
            provider: &bm_llm_gateway::GatewayProviderConfig,
        ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
            self.inner.models(provider)
        }
        fn chat_completion(
            &mut self,
            provider: &bm_llm_gateway::GatewayProviderConfig,
            request: OpenAiUpstreamRequest,
        ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
            assert!(self.submitted.is_none(), "one upstream request per turn");
            self.submitted = Some(request.body.clone());
            self.inner.chat_completion(provider, request)
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("synthetic provider");
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let capture = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("loopback request not received: {error}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = Vec::new();
        let (header_end, length) = loop {
            let mut chunk = [0u8; 4096];
            let n = stream.read(&mut chunk).expect("request bytes");
            assert!(n > 0);
            bytes.extend_from_slice(&chunk[..n]);
            if let Some(index) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                let header = std::str::from_utf8(&bytes[..index]).unwrap();
                let length: usize = header
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .expect("content length");
                break (index + 4, length);
            }
            assert!(bytes.len() < 64 * 1024);
        };
        while bytes.len() < header_end + length {
            let mut chunk = [0u8; 4096];
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&chunk[..n]);
        }
        let body: Value = serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
        let response = r#"{"choices":[{"message":{"role":"assistant","content":"synthetic response"},"finish_reason":"stop"}]}"#;
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
        body
    });
    let mut config = gateway_config();
    let provider = config.providers.get_mut(&config.default_provider).unwrap();
    provider.base_url = format!("http://{address}/v1");
    provider.max_prompt_chars = Some(32768);
    let gateway = GatewayRuntime::open(config.clone()).unwrap();
    let scope = scope_request();
    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope)
        .unwrap();
    let entry = gateway.runtime_for_scope(resolved.entry_scope).unwrap();
    entry
        .runtime()
        .provision_subject_soul(bm_sdk::SubjectSoulProvisionIntentV1::Founding {
            operation_id: "wire-partial-charter".into(),
            human_actor_subject_id: bm_sdk::primary_human_subject_id(
                &entry.runtime().identity().owner_id,
            ),
            charter: Box::new(
                bm_sdk::SubjectSoulFoundingCharterSeedV1 {
                    character_tendencies: vec!["wire-charter-marker".into()],
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(1_700_000_000),
        })
        .unwrap();
    let mut upstream = CapturingUpstream {
        inner: bm_llm_gateway::ReqwestOpenAiCompatibleUpstream::new_with_timeout(
            Duration::from_secs(5),
        )
        .unwrap(),
        submitted: None,
    };
    let result = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope,
            json!({
                "model": "local", "messages": [{"role": "user", "content": "How do you approach this task?"}]
            }),
        ),
        &mut upstream,
    );
    let wire = capture.join().expect("capture thread");
    let result = result.expect("loopback provider response");
    assert_eq!(result.status_code, 200);
    assert_eq!(
        Some(&wire),
        upstream.submitted.as_ref(),
        "the official client must preserve the SDK-bearing request"
    );
    let messages = wire["messages"].as_array().unwrap();
    let system = messages
        .iter()
        .filter(|m| m["role"] == "system")
        .map(|m| m["content"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        system
            .matches("<beetle-memory-projection version=\"1\">")
            .count(),
        1
    );
    assert!(system.contains("wire-charter-marker"));
    assert!(!system.contains("Reply stance: ## Self-Authored Core"));
    assert!(!serde_json::to_string(&result.audit)
        .unwrap()
        .contains("wire-charter-marker"));
}
