use bm_entry::EntryRuntimeBaseConfig;
use bm_llm_gateway::{
    handle_openai_request, probe_openai_provider_capabilities, GatewayConfig, GatewayErrorKey,
    GatewayProjectionAuditStatus, GatewayRuntime, GatewayScopeRequest, OpenAiCompatibleUpstream,
    OpenAiGatewayBody, OpenAiGatewayRequest, OpenAiUpstreamRequest, OpenAiUpstreamResponse,
};
use bm_sdk::MemoryCapabilityPolicy;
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

#[derive(Default)]
struct MockOpenAiUpstream {
    model_calls: usize,
    models_body: Option<Value>,
    response_calls: Vec<OpenAiUpstreamRequest>,
    embedding_calls: Vec<OpenAiUpstreamRequest>,
}

impl OpenAiCompatibleUpstream for MockOpenAiUpstream {
    fn models(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        self.model_calls += 1;
        Ok(OpenAiUpstreamResponse::json(
            200,
            self.models_body.take().unwrap_or_else(
                || json!({ "data": [{ "id": "qwen-local" }, { "id": "embed-local" }] }),
            ),
        ))
    }

    fn chat_completion(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
        _request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        panic!("chat completion must not be called by this contract")
    }

    fn responses(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
        request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        self.response_calls.push(request);
        Ok(OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "resp-local",
                "output": [{
                    "type": "message",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "ok" }]
                }],
                "output_text": "ok"
            }),
        ))
    }

    fn embeddings(
        &mut self,
        _provider: &bm_llm_gateway::GatewayProviderConfig,
        request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        self.embedding_calls.push(request);
        Ok(OpenAiUpstreamResponse::json(
            200,
            json!({ "data": [{ "embedding": [0.1, 0.2], "index": 0 }] }),
        ))
    }
}

#[test]
fn responses_stateless_injects_memory_into_instructions_and_preserves_payload() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let scope = scope_request();
    let mut upstream = MockOpenAiUpstream::default();

    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/responses",
            scope,
            json!({
                "model": "local",
                "instructions": "Keep the answer short.",
                "input": [{
                    "role": "user",
                    "content": [
                        { "type": "input_text", "text": "How should Responses answer?" },
                        { "type": "input_image", "image_url": "file://diagram.png" }
                    ]
                }],
                "tools": [{ "type": "function", "name": "lookup" }],
                "metadata": { "keep": true }
            }),
        ),
        &mut upstream,
    )
    .expect("responses response");

    assert_eq!(response.status_code, 200);
    assert_eq!(upstream.response_calls.len(), 1);
    let sent = &upstream.response_calls[0];
    assert_eq!(sent.endpoint, "/responses");
    assert_eq!(sent.model, "local");
    assert_eq!(sent.extracted_user_text, "How should Responses answer?");
    assert!(!sent.stream);
    assert_eq!(sent.body["metadata"]["keep"], true);
    assert_eq!(
        sent.body["input"][0]["content"][1]["image_url"],
        "file://diagram.png"
    );
    let instructions = sent.body["instructions"]
        .as_str()
        .expect("instructions string");
    assert!(instructions.contains("Keep the answer short."));
    assert!(instructions.contains("<beetle-memory-projection version=\"1\">"));
    assert_eq!(
        response.audit.projection_record.status,
        GatewayProjectionAuditStatus::NotRecorded
    );
    assert_eq!(
        response.audit.projection_record.reason,
        "raw_projection_recording_disabled"
    );
    assert!(response.audit.projection_record.projection_chars > 0);
    assert!(response.audit.projection_record.block.is_none());
    assert_eq!(response.body.json()["output_text"], "ok");
}

#[test]
fn responses_previous_response_id_is_capability_error_without_upstream_call() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();

    let error = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/responses",
            scope_request(),
            json!({
                "model": "local",
                "previous_response_id": "resp_123",
                "input": "continue the stateful response"
            }),
        ),
        &mut upstream,
    )
    .expect_err("stateful responses must be blocked unless provider supports them");

    assert_eq!(error.key(), GatewayErrorKey::ProviderUnavailable);
    assert!(upstream.response_calls.is_empty());
}

#[test]
fn embeddings_passthrough_does_not_project_or_maintain() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = MockOpenAiUpstream::default();

    let response = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/embeddings",
            scope_request(),
            json!({
                "model": "embed-local",
                "input": ["alpha", "beta"],
                "encoding_format": "float"
            }),
        ),
        &mut upstream,
    )
    .expect("embeddings response");

    assert_eq!(upstream.embedding_calls.len(), 1);
    let sent = &upstream.embedding_calls[0];
    assert_eq!(sent.endpoint, "/embeddings");
    assert_eq!(sent.model, "embed-local");
    assert_eq!(sent.body["input"][0], "alpha");
    assert_eq!(response.body.json()["data"][0]["embedding"][1], 0.2);
    assert!(response
        .audit
        .stages
        .iter()
        .all(|stage| stage.stage != bm_llm_gateway::GatewayAuditStage::Projection));
}

#[test]
fn provider_probe_reports_per_model_openai_capabilities() {
    let config = gateway_config();
    let mut upstream = MockOpenAiUpstream::default();

    let report = probe_openai_provider_capabilities(&config, Some("local"), &mut upstream)
        .expect("capability report");

    assert_eq!(upstream.model_calls, 1);
    assert_eq!(report.provider_name, "local");
    assert!(report.chat_completions);
    assert!(report.responses);
    assert!(!report.stateful_responses);
    assert!(report.embeddings);
    assert!(report.streaming);
    assert_eq!(report.models.len(), 2);
    assert_eq!(report.models[0].model, "qwen-local");
    assert!(report.models[0].responses);
    assert!(report.models[1].embeddings);
}

trait OpenAiGatewayBodyAssertions {
    fn json(&self) -> &Value;
}

impl OpenAiGatewayBodyAssertions for OpenAiGatewayBody {
    fn json(&self) -> &Value {
        match self {
            OpenAiGatewayBody::Json(value) => value,
            OpenAiGatewayBody::Sse(_) => panic!("expected json body"),
        }
    }
}

#[test]
fn repeated_turn_window_preserves_new_user_even_after_empty_assistant_boundary() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).unwrap();
    let scope = scope_request();
    let mut upstream = MockOpenAiUpstream::default();
    let windows = vec![
        json!("repeat-cobalt"),
        json!([
            {"role":"user","content":"repeat-cobalt"},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":[{"type":"input_text","text":"repeat-cobalt"}]}
        ]),
        json!([
            {"role":"user","content":"already-answered-history"},
            {"type":"function_call","call_id":"call-a","name":"lookup","arguments":"{}"},
            {"type":"function_call_output","call_id":"call-a","output":"tool output"},
            {"role":"user","content":"repeat-cobalt"}
        ]),
        json!([
            {"role":"user","content":"history"},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":"repeat-cobalt"},
            {"role":"user","content":"repeat-cobalt"}
        ]),
        json!([
            {"role":"user","content":"already-answered-history"},
            {"type":"function_call","call_id":"call-b","name":"lookup","arguments":"{}"},
            {"type":"function_call_output","call_id":"call-b","output":"tool output"}
        ]),
    ];
    for window in windows {
        handle_openai_request(
            &gateway,
            OpenAiGatewayRequest::post_json(
                "/v1/responses",
                scope.clone(),
                json!({"model":"local","stream":false,"input":window}),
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
        assert_eq!(replay.slice.turns.len(), 5);
        let mut ids = std::collections::BTreeSet::new();
        for (index, turn) in replay.slice.turns.iter().enumerate() {
            assert_eq!(turn.input_messages.len(), [1, 1, 1, 2, 0][index]);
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

#[test]
fn probe_openai_provider_capabilities_rejects_non_2xx_json_upstream_error() {
    struct UnauthorizedModelsUpstream;
    impl OpenAiCompatibleUpstream for UnauthorizedModelsUpstream {
        fn models(
            &mut self,
            _provider: &bm_llm_gateway::GatewayProviderConfig,
        ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
            Ok(OpenAiUpstreamResponse::json(
                401,
                json!({ "error": { "message": "invalid api key" } }),
            ))
        }
        fn chat_completion(
            &mut self,
            _: &bm_llm_gateway::GatewayProviderConfig,
            _: OpenAiUpstreamRequest,
        ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
            unreachable!()
        }
        fn responses(
            &mut self,
            _: &bm_llm_gateway::GatewayProviderConfig,
            _: OpenAiUpstreamRequest,
        ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
            unreachable!()
        }
        fn embeddings(
            &mut self,
            _: &bm_llm_gateway::GatewayProviderConfig,
            _: OpenAiUpstreamRequest,
        ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
            unreachable!()
        }
    }

    let config = gateway_config();
    let err = bm_llm_gateway::probe_openai_provider_capabilities(
        &config,
        Some("local"),
        &mut UnauthorizedModelsUpstream,
    )
    .expect_err("HTTP 401 JSON from upstream /models must not report empty-models success");
    assert!(
        err.to_string().contains("HTTP 401"),
        "unexpected error: {err}"
    );
}

#[test]
fn models_probe_distinguishes_empty_catalog_from_malformed_success() {
    let config = gateway_config();
    let probe = |body| {
        let mut upstream = MockOpenAiUpstream {
            models_body: Some(body),
            ..Default::default()
        };
        probe_openai_provider_capabilities(&config, Some("local"), &mut upstream)
    };
    for invalid in [
        json!({}),
        json!({"data":null}),
        json!({"data":[{"id":1}]}),
        json!({"data":[{"id":"  "}]}),
        json!({"data":[{"id":"valid"},{}]}),
    ] {
        assert_eq!(
            probe(invalid).unwrap_err().key(),
            GatewayErrorKey::UpstreamUnavailable
        );
    }
    assert!(probe(json!({"data":[]})).unwrap().models.is_empty());
}

#[test]
fn duplicate_upstream_response_id_settles_turns_without_overwriting_existing_binding() {
    let config = gateway_config();
    let gateway = GatewayRuntime::open(config.clone()).unwrap();
    let scope = scope_request();
    let mut upstream = MockOpenAiUpstream::default();

    for prompt in ["first-turn-msg", "second-turn-msg"] {
        let response = handle_openai_request(
            &gateway,
            OpenAiGatewayRequest::post_json(
                "/v1/responses",
                scope.clone(),
                json!({"model": "local", "stream": false, "input": prompt}),
            ),
            &mut upstream,
        )
        .unwrap();
        assert_eq!(response.status_code, 200);
    }

    let resolved = bm_llm_gateway::GatewayScopeResolver::new(config.scope.clone())
        .resolve(&scope)
        .unwrap();
    let entry = gateway.runtime_for_scope(resolved.entry_scope).unwrap();
    let runtime = entry.runtime();
    let conversation_id = runtime
        .scope()
        .conversation_id
        .clone()
        .unwrap_or_else(|| runtime.scope().chat_id.clone());
    let key = bm_sdk::ConversationKey::new(
        runtime.memory_space_id(),
        runtime.scope().channel.clone(),
        conversation_id.clone(),
    )
    .unwrap();

    let replay = runtime
        .replay_transcript(bm_sdk::MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: runtime.scope().channel.clone(),
            conversation_id,
            limit: 8,
            cursor: None,
            view: bm_sdk::TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert_eq!(replay.slice.turns.len(), 2);
    assert_eq!(
        replay.slice.turns[0].input_messages[0].content.as_deref(),
        Some("first-turn-msg")
    );
    assert_eq!(
        replay.slice.turns[1].input_messages[0].content.as_deref(),
        Some("second-turn-msg")
    );

    let meta = runtime
        .read_conversation_meta(&key)
        .unwrap()
        .expect("conversation meta must exist");
    assert!(
        meta.active_turn_id.is_none(),
        "duplicate response_id must never leave a zombie open turn"
    );

    assert_eq!(
        runtime.lookup_gateway_response_turn("resp-local").unwrap(),
        Some((key, replay.slice.turns[0].turn_id.clone())),
        "existing response_id binding must remain immutable on the first turn"
    );
}
