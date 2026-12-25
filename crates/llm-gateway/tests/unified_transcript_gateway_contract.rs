use std::collections::VecDeque;
use std::sync::{Arc, Barrier};

use bm_entry::EntryRuntimeBaseConfig;
use bm_llm_gateway::{
    handle_ollama_request, handle_openai_request, GatewayAuditOutcome, GatewayAuditStage,
    GatewayConfig, GatewayErrorKey, GatewayProviderConfig, GatewayRuntime, GatewayScopeRequest,
    GatewayScopeResolver, OllamaGatewayRequest, OllamaNativeUpstream, OllamaUpstreamRequest,
    OllamaUpstreamResponse, OpenAiCompatibleUpstream, OpenAiGatewayBody, OpenAiGatewayRequest,
    OpenAiUpstreamRequest, OpenAiUpstreamResponse,
};
use bm_sdk::{
    ConversationKey, MemoryCapabilityPolicy, MemoryRuntime, TextBodyRef, TranscriptItemPayload,
    TranscriptReplayView, TurnPhase, TurnTerminalStatus,
};
use serde_json::{json, Value};

mod support;

fn openai_config(stateful_responses: bool) -> GatewayConfig {
    let mut config = GatewayConfig::default_for_local_dev();
    if let Some(provider) = config.providers.get_mut(&config.default_provider) {
        provider.openai_responses_supported = true;
        provider.openai_stateful_responses_supported = stateful_responses;
    }
    config
}

fn ollama_config() -> GatewayConfig {
    let mut config = GatewayConfig::default_for_local_dev();
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    config.entry = EntryRuntimeBaseConfig {
        capability,
        ..config.entry.clone()
    };
    let mut provider = GatewayProviderConfig::ollama_native("http://127.0.0.1:11434/api");
    provider
        .model_aliases
        .push(("local".to_string(), "qwen2.5:7b".to_string()));
    config.providers.clear();
    config.providers.insert("ollama".to_string(), provider);
    config.default_provider = "ollama".to_string();
    config
}

fn scope_for(conversation_id: &str) -> GatewayScopeRequest {
    GatewayScopeRequest {
        workspace_root_digest: Some("workspace-digest".to_string()),
        client_conversation_hint: Some(conversation_id.to_string()),
        model_alias: Some("local".to_string()),
        ..GatewayScopeRequest::new(support::gateway_bearer_auth("owner-token"))
    }
}

fn anonymous_scope() -> GatewayScopeRequest {
    GatewayScopeRequest {
        workspace_root_digest: Some("workspace-digest".to_string()),
        model_alias: Some("local".to_string()),
        ..GatewayScopeRequest::new(support::gateway_bearer_auth("owner-token"))
    }
}

fn runtime_and_key(
    gateway: &GatewayRuntime,
    config: &GatewayConfig,
    scope_req: &GatewayScopeRequest,
) -> (Arc<bm_entry::EntryRuntime>, ConversationKey) {
    let resolved = GatewayScopeResolver::new(config.scope.clone())
        .resolve(scope_req)
        .expect("resolve scope");
    let entry = gateway
        .runtime_for_scope(resolved.entry_scope)
        .expect("entry runtime");
    let rt = entry.runtime();
    let scope = rt.scope();
    let key = ConversationKey::new(
        rt.memory_space_id().to_string(),
        scope.channel.clone(),
        scope
            .conversation_id
            .clone()
            .unwrap_or_else(|| scope.chat_id.clone()),
    )
    .expect("conversation key");
    (entry, key)
}

fn read_text_ref(
    rt: &MemoryRuntime,
    key: &ConversationKey,
    turn_id: &str,
    item_id: &str,
    body: &TextBodyRef,
) -> String {
    match body {
        TextBodyRef::Inline { text } => text.clone(),
        TextBodyRef::BlobBacked { blob_key, .. } => {
            let blob = rt
                .read_transcript_blob(&bm_sdk::ReadTranscriptBlobQuery {
                    key: key.clone(),
                    turn_id: turn_id.to_string(),
                    item_id: item_id.to_string(),
                    slot: bm_sdk::TranscriptBlobSlot::TextBody,
                    blob_key: blob_key.clone(),
                    view: TranscriptReplayView::HostUi,
                    offset: 0,
                    max_bytes: None,
                })
                .expect("read transcript blob");
            String::from_utf8(blob.bytes).expect("utf-8 blob")
        }
    }
}

struct QueuedOpenAiUpstream {
    chat_responses: VecDeque<OpenAiUpstreamResponse>,
    responses_api: VecDeque<OpenAiUpstreamResponse>,
}

impl QueuedOpenAiUpstream {
    fn chat(items: Vec<OpenAiUpstreamResponse>) -> Self {
        Self {
            chat_responses: items.into(),
            responses_api: VecDeque::new(),
        }
    }

    fn responses(items: Vec<OpenAiUpstreamResponse>) -> Self {
        Self {
            chat_responses: VecDeque::new(),
            responses_api: items.into(),
        }
    }
}

impl OpenAiCompatibleUpstream for QueuedOpenAiUpstream {
    fn models(
        &mut self,
        _provider: &GatewayProviderConfig,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        Ok(OpenAiUpstreamResponse::json(
            200,
            json!({ "data": [{ "id": "qwen-local" }] }),
        ))
    }

    fn chat_completion(
        &mut self,
        _provider: &GatewayProviderConfig,
        _request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        Ok(self
            .chat_responses
            .pop_front()
            .expect("queued openai chat response"))
    }

    fn responses(
        &mut self,
        _provider: &GatewayProviderConfig,
        _request: OpenAiUpstreamRequest,
    ) -> bm_llm_gateway::Result<OpenAiUpstreamResponse> {
        Ok(self
            .responses_api
            .pop_front()
            .expect("queued openai responses api response"))
    }
}

struct QueuedOllamaUpstream {
    chat_responses: VecDeque<OllamaUpstreamResponse>,
    generate_responses: VecDeque<OllamaUpstreamResponse>,
}

impl QueuedOllamaUpstream {
    fn new(chat: Vec<OllamaUpstreamResponse>, generate: Vec<OllamaUpstreamResponse>) -> Self {
        Self {
            chat_responses: chat.into(),
            generate_responses: generate.into(),
        }
    }
}

impl OllamaNativeUpstream for QueuedOllamaUpstream {
    fn tags(
        &mut self,
        _provider: &GatewayProviderConfig,
    ) -> bm_llm_gateway::Result<OllamaUpstreamResponse> {
        Ok(OllamaUpstreamResponse::json(200, json!({ "models": [] })))
    }

    fn version(
        &mut self,
        _provider: &GatewayProviderConfig,
    ) -> bm_llm_gateway::Result<OllamaUpstreamResponse> {
        Ok(OllamaUpstreamResponse::json(
            200,
            json!({ "version": "0.12.6" }),
        ))
    }

    fn chat(
        &mut self,
        _provider: &GatewayProviderConfig,
        _request: OllamaUpstreamRequest,
    ) -> bm_llm_gateway::Result<OllamaUpstreamResponse> {
        Ok(self
            .chat_responses
            .pop_front()
            .expect("queued ollama chat response"))
    }

    fn generate(
        &mut self,
        _provider: &GatewayProviderConfig,
        _request: OllamaUpstreamRequest,
    ) -> bm_llm_gateway::Result<OllamaUpstreamResponse> {
        Ok(self
            .generate_responses
            .pop_front()
            .expect("queued ollama generate response"))
    }

    fn embed(
        &mut self,
        _provider: &GatewayProviderConfig,
        _body: Value,
    ) -> bm_llm_gateway::Result<OllamaUpstreamResponse> {
        Ok(OllamaUpstreamResponse::json(
            200,
            json!({ "embeddings": [] }),
        ))
    }

    fn embeddings(
        &mut self,
        _provider: &GatewayProviderConfig,
        _body: Value,
    ) -> bm_llm_gateway::Result<OllamaUpstreamResponse> {
        Ok(OllamaUpstreamResponse::json(
            200,
            json!({ "embedding": [] }),
        ))
    }

    fn show(
        &mut self,
        _provider: &GatewayProviderConfig,
        _body: Value,
    ) -> bm_llm_gateway::Result<OllamaUpstreamResponse> {
        Ok(OllamaUpstreamResponse::json(200, json!({})))
    }
}

#[test]
fn openai_chat_multi_step_pure_tool_calls_loop_dedup_and_tamper_conflict() {
    let config = openai_config(false);
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = QueuedOpenAiUpstream::chat(vec![
        OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "chatcmpl-step-1",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_rel_1",
                            "type": "function",
                            "function": {
                                "name": "lookup_release",
                                "arguments": "{\"channel\":\"stable\"}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }),
        ),
        OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "chatcmpl-step-2",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_rel_2",
                            "type": "function",
                            "function": {
                                "name": "verify_checksum",
                                "arguments": "{\"version\":\"0.16.0\"}"
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }),
        ),
        OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "chatcmpl-step-3",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": "Release 0.16.0 is verified."
                    },
                    "finish_reason": "stop"
                }]
            }),
        ),
    ]);

    let scope = scope_for("conv-openai-loop");
    // Step 1: user prompt + pure tool_calls keeps turn Open.
    let step1 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope.clone(),
            json!({
                "model": "local",
                "messages": [{ "role": "user", "content": "check stable release" }]
            }),
        ),
        &mut upstream,
    )
    .expect("step 1");
    assert_eq!(step1.status_code, 200);
    assert!(step1.audit.stages.iter().any(|s| {
        s.stage == GatewayAuditStage::Maintenance && s.outcome == GatewayAuditOutcome::Skipped
    }));

    let (entry, key) = runtime_and_key(&gateway, &config, &scope);
    let meta1 = entry
        .runtime()
        .read_conversation_meta(&key)
        .expect("meta1")
        .expect("meta exists");
    let turn_id = meta1.active_turn_id.expect("turn remains open");
    let view1 = entry
        .runtime()
        .read_turn_items_page(&key, &turn_id, None, 32, TranscriptReplayView::HostUi)
        .expect("view1");
    assert_eq!(view1.header.turn_phase, TurnPhase::Open);
    assert_eq!(view1.items_page.items.len(), 2);
    assert!(matches!(
        view1.items_page.items[0].payload,
        TranscriptItemPayload::UserMessage(_)
    ));
    assert!(matches!(
        view1.items_page.items[1].payload,
        TranscriptItemPayload::ToolCall(_)
    ));

    // Step 2: tool result attaches to same Open turn and model requests a second tool.
    let step2 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope.clone(),
            json!({
                "model": "local",
                "messages": [
                    { "role": "user", "content": "check stable release" },
                    { "role": "assistant", "content": null, "tool_calls": [{ "id": "call_rel_1", "type": "function", "function": { "name": "lookup_release", "arguments": "{}" } }] },
                    { "role": "tool", "tool_call_id": "call_rel_1", "name": "lookup_release", "content": "0.16.0" }
                ]
            }),
        ),
        &mut upstream,
    )
    .expect("step 2");
    assert_eq!(step2.status_code, 200);

    // Tampered duplicate tool result for call_rel_1 must fail with InvalidRequest before upstream.
    let tamper_err = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope.clone(),
            json!({
                "model": "local",
                "messages": [
                    { "role": "user", "content": "check stable release" },
                    { "role": "assistant", "content": null },
                    { "role": "tool", "tool_call_id": "call_rel_1", "name": "lookup_release", "content": "TAMPERED-9.9.9" }
                ]
            }),
        ),
        &mut upstream,
    )
    .expect_err("tampered tool result must be rejected");
    assert_eq!(tamper_err.key(), GatewayErrorKey::InvalidRequest);

    // Step 3: idempotent repeat of call_rel_1 + new call_rel_2 -> final answer closes turn.
    let step3 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope.clone(),
            json!({
                "model": "local",
                "messages": [
                    { "role": "user", "content": "check stable release" },
                    { "role": "assistant", "content": null },
                    { "role": "tool", "tool_call_id": "call_rel_1", "name": "lookup_release", "content": "0.16.0" },
                    { "role": "tool", "tool_call_id": "call_rel_2", "name": "verify_checksum", "content": "sha256-ok" }
                ]
            }),
        ),
        &mut upstream,
    )
    .expect("step 3");
    assert_eq!(step3.status_code, 200);
    assert!(step3.audit.stages.iter().any(|s| {
        s.stage == GatewayAuditStage::Maintenance && s.outcome == GatewayAuditOutcome::Queued
    }));

    let meta_final = entry
        .runtime()
        .read_conversation_meta(&key)
        .expect("meta final")
        .expect("meta exists");
    assert_eq!(meta_final.active_turn_id, None);
    let view_final = entry
        .runtime()
        .read_turn_items_page(&key, &turn_id, None, 32, TranscriptReplayView::HostUi)
        .expect("view final");
    assert_eq!(
        view_final.header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::Completed)
    );
    let kinds: Vec<&str> = view_final
        .items_page
        .items
        .iter()
        .map(|it| it.payload.kind_label())
        .collect();
    // call_rel_1 was NOT duplicated when repeated with identical content.
    assert_eq!(
        kinds,
        vec![
            "user_message",
            "tool_call",
            "tool_result",
            "tool_call",
            "tool_result",
            "assistant_message"
        ]
    );
}

#[test]
fn ollama_chat_streaming_tool_loop_and_generate_single_shot_isolation() {
    let config = ollama_config();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = QueuedOllamaUpstream::new(
        vec![
            OllamaUpstreamResponse::ndjson(
                200,
                vec![
                    "{\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"id\":\"ol_1\",\"function\":{\"name\":\"get_temp\",\"arguments\":{\"city\":\"SZ\"}}}]},\"done\":false}\n".to_string(),
                    "{\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true}\n".to_string(),
                ],
            ),
            OllamaUpstreamResponse::json(
                200,
                json!({
                    "model": "qwen2.5:7b",
                    "message": { "role": "assistant", "content": "Shenzhen is 26C." },
                    "done": true
                }),
            ),
        ],
        vec![OllamaUpstreamResponse::json(
            200,
            json!({ "model": "qwen2.5:7b", "response": "single shot reply", "done": true }),
        )],
    );

    let scope = scope_for("conv-ollama-loop");
    let mut step1 = handle_ollama_request(
        &gateway,
        OllamaGatewayRequest::post_json(
            "/api/chat",
            scope.clone(),
            json!({
                "model": "local",
                "stream": true,
                "messages": [{ "role": "user", "content": "weather in Shenzhen?" }]
            }),
        ),
        &mut upstream,
    )
    .expect("ollama step1");
    if let bm_llm_gateway::OllamaGatewayBody::Ndjson(body) = &mut step1.body {
        while body.next_chunk().expect("chunk").is_some() {}
    }
    step1.finish_deferred_maintenance();
    assert!(step1.audit.stages.iter().any(|s| {
        s.stage == GatewayAuditStage::Maintenance && s.outcome == GatewayAuditOutcome::Skipped
    }));

    let (entry, key) = runtime_and_key(&gateway, &config, &scope);
    let open_turn_id = entry
        .runtime()
        .read_conversation_meta(&key)
        .expect("meta")
        .expect("exists")
        .active_turn_id
        .expect("open ollama turn");

    // Step 2 completes the Ollama chat turn.
    let step2 = handle_ollama_request(
        &gateway,
        OllamaGatewayRequest::post_json(
            "/api/chat",
            scope.clone(),
            json!({
                "model": "local",
                "stream": false,
                "messages": [
                    { "role": "user", "content": "weather in Shenzhen?" },
                    { "role": "assistant", "content": "" },
                    { "role": "tool", "tool_call_id": "ol_1", "name": "get_temp", "content": "26C" }
                ]
            }),
        ),
        &mut upstream,
    )
    .expect("ollama step2");
    assert_eq!(step2.status_code, 200);
    let settled = entry
        .runtime()
        .read_turn_items_page(&key, &open_turn_id, None, 32, TranscriptReplayView::HostUi)
        .expect("settled ollama turn");
    assert_eq!(
        settled.header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::Completed)
    );
    assert_eq!(settled.items_page.items.len(), 4);

    // /api/generate uses SingleShotOnly and creates its own settled turn cleanly.
    let gen_resp = handle_ollama_request(
        &gateway,
        OllamaGatewayRequest::post_json(
            "/api/generate",
            scope.clone(),
            json!({ "model": "local", "stream": false, "prompt": "one-shot prompt" }),
        ),
        &mut upstream,
    )
    .expect("ollama generate");
    assert_eq!(gen_resp.status_code, 200);
    let meta_after = entry
        .runtime()
        .read_conversation_meta(&key)
        .expect("meta")
        .expect("exists");
    assert_eq!(meta_after.active_turn_id, None);
}

#[test]
fn openai_responses_previous_response_id_continues_same_turn() {
    let config = openai_config(true);
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let mut upstream = QueuedOpenAiUpstream::responses(vec![
        OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "resp_chain_1",
                "status": "completed",
                "output": [{
                    "type": "function_call",
                    "call_id": "fc_1",
                    "name": "read_status",
                    "arguments": "{}"
                }]
            }),
        ),
        OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "resp_chain_2",
                "status": "completed",
                "output_text": "All systems healthy."
            }),
        ),
    ]);

    let scope = scope_for("conv-responses-chain");
    let step1 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/responses",
            scope.clone(),
            json!({ "model": "local", "input": "inspect status" }),
        ),
        &mut upstream,
    )
    .expect("responses step1");
    assert_eq!(step1.status_code, 200);

    let (entry, key) = runtime_and_key(&gateway, &config, &scope);
    let (mapped_key, turn_id) = entry
        .runtime()
        .lookup_gateway_response_turn("resp_chain_1")
        .expect("lookup")
        .expect("mapping recorded");
    assert_eq!(mapped_key, key);

    let step2 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/responses",
            scope.clone(),
            json!({
                "model": "local",
                "previous_response_id": "resp_chain_1",
                "input": [{
                    "type": "function_call_output",
                    "call_id": "fc_1",
                    "output": "{\"ok\":true}"
                }]
            }),
        ),
        &mut upstream,
    )
    .expect("responses step2");
    assert_eq!(step2.status_code, 200);

    let view = entry
        .runtime()
        .read_turn_items_page(&key, &turn_id, None, 32, TranscriptReplayView::HostUi)
        .expect("turn view");
    assert_eq!(
        view.header.turn_phase,
        TurnPhase::Settled(TurnTerminalStatus::Completed)
    );
    let kinds: Vec<&str> = view
        .items_page
        .items
        .iter()
        .map(|it| it.payload.kind_label())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "user_message",
            "tool_call",
            "tool_result",
            "assistant_message"
        ]
    );
}

#[test]
fn upstream_http_error_and_dropped_streams_settle_without_zombie_open_turns() {
    let config = openai_config(false);
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");

    // 1. Upstream HTTP 500 settles UpstreamFailed immediately and returns 500.
    let scope_err = scope_for("conv-http-500");
    let mut upstream_500 = QueuedOpenAiUpstream::chat(vec![OpenAiUpstreamResponse::json(
        500,
        json!({ "error": { "message": "upstream boom" } }),
    )]);
    let resp_500 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope_err.clone(),
            json!({ "model": "local", "messages": [{ "role": "user", "content": "trigger 500" }] }),
        ),
        &mut upstream_500,
    )
    .expect("500 passthrough");
    assert_eq!(resp_500.status_code, 500);
    let (entry_err, key_err) = runtime_and_key(&gateway, &config, &scope_err);
    let meta_err = entry_err
        .runtime()
        .read_conversation_meta(&key_err)
        .expect("meta")
        .expect("exists");
    assert_eq!(meta_err.active_turn_id, None);
    assert_eq!(meta_err.last_settled_turn_seq, 1);

    // 2. Dropped OpenAI SSE stream settles IncompleteStream via RAII Drop.
    let scope_drop = scope_for("conv-sse-drop");
    let mut upstream_drop = QueuedOpenAiUpstream::chat(vec![OpenAiUpstreamResponse::sse(
        200,
        vec!["data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".to_string()],
    )]);
    {
        let mut resp = handle_openai_request(
            &gateway,
            OpenAiGatewayRequest::post_json(
                "/v1/chat/completions",
                scope_drop.clone(),
                json!({
                    "model": "local",
                    "stream": true,
                    "messages": [{ "role": "user", "content": "disconnect mid-stream" }]
                }),
            ),
            &mut upstream_drop,
        )
        .expect("sse response");
        if let OpenAiGatewayBody::Sse(body) = &mut resp.body {
            let _ = body.next_chunk().expect("first chunk");
        }
        // Intentionally drop without calling finish_deferred_maintenance().
    }
    let (entry_drop, key_drop) = runtime_and_key(&gateway, &config, &scope_drop);
    let meta_drop = entry_drop
        .runtime()
        .read_conversation_meta(&key_drop)
        .expect("meta")
        .expect("exists");
    assert_eq!(
        meta_drop.active_turn_id, None,
        "RAII Drop must close Open turn"
    );
    assert_eq!(meta_drop.last_settled_turn_seq, 1);

    // 3. Dropped Ollama NDJSON stream settles IncompleteStream via RAII Drop.
    let ol_cfg = ollama_config();
    let ol_gw = GatewayRuntime::open(ol_cfg.clone()).expect("ollama gateway");
    let scope_ol_drop = scope_for("conv-ollama-drop");
    let mut ol_up = QueuedOllamaUpstream::new(
        vec![OllamaUpstreamResponse::ndjson(
            200,
            vec![
                "{\"message\":{\"role\":\"assistant\",\"content\":\"half\"},\"done\":false}\n"
                    .to_string(),
            ],
        )],
        Vec::new(),
    );
    {
        let _resp = handle_ollama_request(
            &ol_gw,
            OllamaGatewayRequest::post_json(
                "/api/chat",
                scope_ol_drop.clone(),
                json!({
                    "model": "local",
                    "stream": true,
                    "messages": [{ "role": "user", "content": "drop ollama stream" }]
                }),
            ),
            &mut ol_up,
        )
        .expect("ollama stream");
    }
    let (ol_entry, ol_key) = runtime_and_key(&ol_gw, &ol_cfg, &scope_ol_drop);
    let ol_meta = ol_entry
        .runtime()
        .read_conversation_meta(&ol_key)
        .expect("ol meta")
        .expect("exists");
    assert_eq!(ol_meta.active_turn_id, None);
    assert_eq!(ol_meta.last_settled_turn_seq, 1);
}

#[test]
fn choices_zero_only_cot_stripped_and_large_reply_stored_without_4k_truncation() {
    let config = openai_config(false);
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let visible_payload = "A".repeat(10 * 1024);
    let raw_content = format!("<think>hidden chain of thought</think>{visible_payload}");
    let mut upstream = QueuedOpenAiUpstream::chat(vec![OpenAiUpstreamResponse::json(
        200,
        json!({
            "id": "chatcmpl-big",
            "choices": [
                {
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "reasoning_content": "NEVER STORE THIS REASONING",
                        "content": raw_content
                    },
                    "finish_reason": "stop"
                },
                {
                    "index": 1,
                    "message": {
                        "role": "assistant",
                        "content": "CHOICE_ONE_MUST_BE_IGNORED"
                    },
                    "finish_reason": "stop"
                }
            ]
        }),
    )]);

    let scope = scope_for("conv-large-choice0");
    let resp = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope.clone(),
            json!({ "model": "local", "messages": [{ "role": "user", "content": "write long text" }] }),
        ),
        &mut upstream,
    )
    .expect("big reply");
    assert_eq!(resp.status_code, 200);

    let (entry, key) = runtime_and_key(&gateway, &config, &scope);
    let rt = entry.runtime();
    let replay = rt
        .replay_transcript(bm_sdk::MemoryTranscriptReplayRequest {
            memory_space_id: rt.memory_space_id().to_string(),
            channel_id: key.channel_id.clone(),
            conversation_id: key.conversation_id.clone(),
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .expect("replay");
    let turn_id = replay.slice.turns[0].turn_id.clone();
    let view = rt
        .read_turn_items_page(&key, &turn_id, None, 16, TranscriptReplayView::HostUi)
        .expect("read v32 turn");
    let assistant_text = view
        .items_page
        .items
        .iter()
        .find_map(|item| match &item.payload {
            TranscriptItemPayload::AssistantMessage(body) => {
                Some(read_text_ref(rt, &key, &turn_id, &item.item_id, &body.text))
            }
            _ => None,
        })
        .expect("assistant message stored");
    assert_eq!(assistant_text.len(), 10 * 1024);
    assert_eq!(assistant_text, visible_payload);
    assert!(!assistant_text.contains("hidden chain of thought"));
    assert!(!assistant_text.contains("NEVER STORE THIS REASONING"));
    assert!(!assistant_text.contains("CHOICE_ONE_MUST_BE_IGNORED"));
}

#[test]
fn anonymous_requests_isolated_and_concurrent_same_conversation_serializes_cleanly() {
    let config = openai_config(false);
    let gateway = Arc::new(GatewayRuntime::open(config.clone()).expect("gateway"));

    // Anonymous requests without conversation hint must not hijack each other's Open turn.
    let mut up_anon = QueuedOpenAiUpstream::chat(vec![
        OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "anon-1",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "f", "arguments": "{}" } }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }),
        ),
        OpenAiUpstreamResponse::json(
            200,
            json!({
                "id": "anon-2",
                "choices": [{
                    "message": { "role": "assistant", "content": "independent" },
                    "finish_reason": "stop"
                }]
            }),
        ),
    ]);
    let r1 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            anonymous_scope(),
            json!({ "model": "local", "messages": [{ "role": "user", "content": "anon 1" }] }),
        ),
        &mut up_anon,
    )
    .expect("anon 1");
    let r2 = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            anonymous_scope(),
            json!({
                "model": "local",
                "messages": [
                    { "role": "user", "content": "anon 1" },
                    { "role": "assistant", "content": null },
                    { "role": "tool", "tool_call_id": "c1", "name": "f", "content": "hijack" }
                ]
            }),
        ),
        &mut up_anon,
    )
    .expect("anon 2");
    assert_eq!(r1.status_code, 200);
    assert_eq!(r2.status_code, 200);
    assert_ne!(
        r1.audit.scope.entry_scope.scope.chat_id,
        r2.audit.scope.entry_scope.scope.chat_id
    );

    // Two concurrent threads targeting the same explicit conversation serialize cleanly.
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for idx in 0..2 {
        let gw = Arc::clone(&gateway);
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let mut up = QueuedOpenAiUpstream::chat(vec![OpenAiUpstreamResponse::json(
                200,
                json!({
                    "id": format!("conc-{idx}"),
                    "choices": [{
                        "message": { "role": "assistant", "content": format!("reply {idx}") },
                        "finish_reason": "stop"
                    }]
                }),
            )]);
            b.wait();
            handle_openai_request(
                &gw,
                OpenAiGatewayRequest::post_json(
                    "/v1/chat/completions",
                    scope_for("conv-concurrent"),
                    json!({
                        "model": "local",
                        "messages": [{ "role": "user", "content": format!("prompt {idx}") }]
                    }),
                ),
                &mut up,
            )
            .expect("concurrent chat response")
        }));
    }
    for handle in handles {
        let resp = handle.join().expect("join thread");
        assert_eq!(resp.status_code, 200);
    }
    let (entry, key) = runtime_and_key(&gateway, &config, &scope_for("conv-concurrent"));
    let meta = entry
        .runtime()
        .read_conversation_meta(&key)
        .expect("meta")
        .expect("exists");
    assert_eq!(meta.active_turn_id, None);
    assert_eq!(meta.last_settled_turn_seq, 2);
}

#[test]
fn user_think_tags_are_preserved_anonymous_tool_calls_never_leak_open_and_blob_reads_chunk() {
    let config = openai_config(false);
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");

    // 1. User message containing `<think>` MUST be stored verbatim while assistant CoT is stripped,
    //    and large assistant reply (48 KiB) must be readable via chunked `offset` + `max_bytes`.
    let scope = scope_for("conv-think-and-chunk");
    let user_prompt = "请解释 <think>标签</think> 在推理模型里是如何工作的";
    let large_visible = "Z".repeat(48 * 1024);
    let mut upstream = QueuedOpenAiUpstream::chat(vec![OpenAiUpstreamResponse::json(
        200,
        json!({
            "id": "chatcmpl-think",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": format!("<think>secret cot</think>{large_visible}")
                },
                "finish_reason": "stop"
            }]
        }),
    )]);
    let resp = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope.clone(),
            json!({
                "model": "local",
                "messages": [{ "role": "user", "content": user_prompt }]
            }),
        ),
        &mut upstream,
    )
    .expect("chat response");
    assert_eq!(resp.status_code, 200);

    let (entry, key) = runtime_and_key(&gateway, &config, &scope);
    let timeline = entry
        .runtime()
        .query_transcript_timeline(bm_sdk::MemoryTranscriptTimelineRequest {
            channel_id: key.channel_id.clone(),
            conversation_id: key.conversation_id.clone(),
            anchor: bm_sdk::TranscriptTimelineAnchor::Latest,
            limit: 4,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .expect("timeline");
    let turn_id = &timeline.page.turns[0].turn_id;
    let turn_view = entry
        .runtime()
        .read_turn_items_page(&key, turn_id, None, 16, TranscriptReplayView::HostUi)
        .expect("turn items");
    let user_item = turn_view
        .items_page
        .items
        .iter()
        .find(|i| matches!(i.payload, TranscriptItemPayload::UserMessage(_)))
        .expect("user item");
    assert_eq!(
        match &user_item.payload {
            TranscriptItemPayload::UserMessage(b) => b.text.preview_str(),
            _ => unreachable!(),
        },
        user_prompt,
        "user prompt with <think> must NEVER be stripped"
    );

    let asst_item = turn_view
        .items_page
        .items
        .iter()
        .find(|i| matches!(i.payload, TranscriptItemPayload::AssistantMessage(_)))
        .expect("assistant item");
    let blob_key = match &asst_item.payload {
        TranscriptItemPayload::AssistantMessage(b) => match &b.text {
            bm_sdk::TextBodyRef::BlobBacked { blob_key, .. } => blob_key.clone(),
            other => panic!("expected BlobBacked for 48 KiB reply, got {other:?}"),
        },
        _ => unreachable!(),
    };
    let mut reconstructed = Vec::new();
    let mut offset = 0u64;
    let mut chunks_read = 0usize;
    loop {
        let chunk = entry
            .runtime()
            .read_transcript_blob(&bm_sdk::ReadTranscriptBlobQuery {
                key: key.clone(),
                turn_id: turn_id.clone(),
                item_id: asst_item.item_id.clone(),
                slot: bm_sdk::TranscriptBlobSlot::TextBody,
                blob_key: blob_key.clone(),
                view: TranscriptReplayView::HostUi,
                offset,
                max_bytes: Some(16 * 1024),
            })
            .expect("chunked blob read");
        assert_eq!(chunk.offset, offset);
        assert_eq!(chunk.byte_len, large_visible.len() as u64);
        reconstructed.extend_from_slice(&chunk.bytes);
        offset += chunk.bytes.len() as u64;
        chunks_read += 1;
        if !chunk.has_more {
            break;
        }
    }
    assert_eq!(chunks_read, 3);
    assert_eq!(reconstructed, large_visible.as_bytes());

    // 2. Anonymous scope (no explicit conversation_id / previous_response_id) returning tool_calls
    //    MUST settle immediately and NEVER leave an orphaned Open turn behind.
    let mut anon_scope = anonymous_scope();
    anon_scope.request_id_hint = Some("req-anon-tc-1".to_string());
    let mut anon_upstream = QueuedOpenAiUpstream::chat(vec![OpenAiUpstreamResponse::json(
        200,
        json!({
            "id": "chatcmpl-anon-tc",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_anon_1",
                        "type": "function",
                        "function": { "name": "lookup", "arguments": "{\"k\":1}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        }),
    )]);
    let anon_resp = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            anon_scope.clone(),
            json!({
                "model": "local",
                "messages": [{ "role": "user", "content": "anonymous tool call" }]
            }),
        ),
        &mut anon_upstream,
    )
    .expect("anon response");
    assert_eq!(anon_resp.status_code, 200);
    let (anon_entry, anon_key) = runtime_and_key(&gateway, &config, &anon_scope);
    let anon_meta = anon_entry
        .runtime()
        .read_conversation_meta(&anon_key)
        .expect("anon meta")
        .expect("exists");
    assert_eq!(
        anon_meta.active_turn_id, None,
        "anonymous scope MUST NOT leak an orphaned Open turn"
    );
    assert_eq!(anon_meta.last_settled_turn_seq, 1);
}

#[test]
fn gateway_bounds_70_short_tool_calls_sanitizes_control_chars_and_dedups_call_ids() {
    let config = GatewayConfig::default_for_local_dev();
    let gateway = GatewayRuntime::open(config.clone()).expect("gateway");
    let max_batch = gateway
        .runtime_budget()
        .transcript_governance_budget
        .max_items_per_append_batch;

    let mut calls = Vec::new();
    calls.push(json!({
        "id": "call_dup\n",
        "type": "function",
        "function": { "name": "look\tup", "arguments": "{\"i\":0}" }
    }));
    calls.push(json!({
        "id": "call_dup",
        "type": "function",
        "function": { "name": "lookup", "arguments": "{\"i\":1}" }
    }));
    for idx in 0..70usize {
        calls.push(json!({
            "id": format!("call_{idx}"),
            "type": "function",
            "function": { "name": "lookup", "arguments": format!("{{\"i\":{idx}}}") }
        }));
    }

    let mut upstream = QueuedOpenAiUpstream::chat(vec![OpenAiUpstreamResponse::json(
        200,
        json!({
            "id": "chatcmpl-70-tools",
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "running batch",
                    "tool_calls": calls
                },
                "finish_reason": "tool_calls"
            }]
        }),
    )]);
    let scope = scope_for("conv-70-tools");
    let resp = handle_openai_request(
        &gateway,
        OpenAiGatewayRequest::post_json(
            "/v1/chat/completions",
            scope.clone(),
            json!({
                "model": "local",
                "messages": [{ "role": "user", "content": "run 70 tools" }]
            }),
        ),
        &mut upstream,
    )
    .expect("70 tool_calls response");
    assert_eq!(resp.status_code, 200);

    let (entry, key) = runtime_and_key(&gateway, &config, &scope);
    let meta = entry
        .runtime()
        .read_conversation_meta(&key)
        .expect("meta")
        .expect("meta exists");
    let open_turn_id = meta
        .active_turn_id
        .expect("explicit continuable tool turn remains cleanly open");
    let page = entry
        .runtime()
        .read_turn_items_page(
            &key,
            &open_turn_id,
            None,
            256,
            bm_sdk::TranscriptReplayView::HostUi,
        )
        .expect("items page");
    let tool_call_ids: Vec<String> = page
        .items_page
        .items
        .iter()
        .filter_map(|item| match &item.payload {
            bm_sdk::TranscriptItemPayload::ToolCall(tc) => Some(tc.call_id.clone()),
            _ => None,
        })
        .collect();
    assert!(!tool_call_ids.is_empty());
    assert!(
        tool_call_ids.len() < max_batch,
        "tool_calls ({}) must stay strictly below max_items_per_append_batch ({})",
        tool_call_ids.len(),
        max_batch
    );
    assert_eq!(
        tool_call_ids.iter().filter(|id| *id == "call_dup").count(),
        1,
        "sanitized duplicate call_ids must be deduplicated"
    );
}
