use std::collections::BTreeMap;

use bm_entry::EntryOperationCapability;
use bm_sdk::{
    ConversationScope, MemoryProjectionRequest, MemoryTurnProtocol, MemoryTurnSource,
    ProceduralProjectionBindingV1, ProviderModelContextLimit, RuntimeLifecycleModeInput,
    TranscriptInputMessage,
};
use serde_json::{Map, Value};

use crate::agent_tools::request_scoped_agent_tool_registry;
#[cfg(feature = "client-reqwest-no-tls-provider")]
use crate::budget_io::{bounded_json_request, read_bounded_json, BoundedStreamReader};
use crate::budget_io::{validate_json, StreamBudgetTracker, StreamProtocol};
use crate::maintenance::{
    canonical_gateway_turn_id, ensure_gateway_request_id, BoundedText, GatewayInputTranscript,
};
use crate::ollama_passthrough::{
    classify_ollama_route, ollama_passthrough_audit_id, ollama_passthrough_prefers_stream,
    OllamaKnownEndpoint, OllamaPassthroughRequest, OllamaRouteAction, OllamaRouteDecision,
};
use crate::ollama_privacy::{
    force_ollama_think_false, strip_ollama_thinking, strip_ollama_thinking_from_ndjson_chunk,
};
use crate::projection::render_model_facing_projection;
use crate::provider::select_provider_for_kind;
use crate::turn_lifecycle::{
    extract_chat_trailing_tool_results, GatewayActiveTurnSession, GatewayModelStepOutput,
    GatewayToolCallOutput, GatewayTurnBeginInput, GatewayTurnProtocolMode,
};
use crate::{
    GatewayAuditOutcome, GatewayAuditReport, GatewayAuditStage, GatewayConfig, GatewayError,
    GatewayProviderConfig, GatewayProviderKind, GatewayRequestBudgetContext, GatewayRuntime,
    GatewayScopeRequest, GatewayScopeResolver, GatewayUpstreamResponseBudget, Result,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OllamaGatewayMethod {
    Get,
    Post,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OllamaGatewayRequest {
    pub method: OllamaGatewayMethod,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Value>,
    pub scope: GatewayScopeRequest,
    pub provider_name: Option<String>,
    pub client_profile: String,
}

impl OllamaGatewayRequest {
    pub fn get(path: impl Into<String>, scope: GatewayScopeRequest) -> Self {
        Self {
            method: OllamaGatewayMethod::Get,
            path: path.into(),
            headers: BTreeMap::new(),
            body: None,
            scope,
            provider_name: None,
            client_profile: "ollama_native".to_string(),
        }
    }

    pub fn post_json(path: impl Into<String>, scope: GatewayScopeRequest, body: Value) -> Self {
        Self {
            method: OllamaGatewayMethod::Post,
            path: path.into(),
            headers: BTreeMap::new(),
            body: Some(body),
            scope,
            provider_name: None,
            client_profile: "ollama_native".to_string(),
        }
    }
}

#[derive(Debug)]
pub struct OllamaGatewayResponse {
    pub status_code: u16,
    pub body: OllamaGatewayBody,
    pub audit: GatewayAuditReport,
}

impl OllamaGatewayResponse {
    pub fn finish_deferred_maintenance(&mut self) {
        if let Some(outcome) = self.body.finish_deferred_maintenance() {
            self.audit
                .record_stage(GatewayAuditStage::Maintenance, outcome);
        }
    }

    pub(crate) fn finish_deferred_maintenance_interrupted(&mut self) {
        if let Some(outcome) = self.body.finish_deferred_maintenance_interrupted() {
            self.audit
                .record_stage(GatewayAuditStage::Maintenance, outcome);
        }
    }

    fn prepare_post_reply_session(
        &mut self,
        session: GatewayActiveTurnSession,
        endpoint: OllamaCompletionEndpoint,
    ) {
        if self.status_code >= 400 {
            let outcome = session.settle_upstream_failure();
            self.audit
                .record_stage(GatewayAuditStage::Maintenance, outcome.into());
            return;
        }
        match &mut self.body {
            OllamaGatewayBody::Json(body) => {
                let outcome = run_ollama_json_session(session, endpoint, body);
                self.audit
                    .record_stage(GatewayAuditStage::Maintenance, outcome.into());
            }
            OllamaGatewayBody::Ndjson(body) => {
                let placeholder = OllamaNdjsonBody::buffered(Vec::new());
                let owned = std::mem::replace(body, placeholder);
                *body = owned.with_deferred_maintenance(session, endpoint);
            }
        }
    }

    fn apply_thinking_response_policy(&mut self) -> bool {
        match &mut self.body {
            OllamaGatewayBody::Json(body) => strip_ollama_thinking(body),
            OllamaGatewayBody::Ndjson(body) => {
                let placeholder = OllamaNdjsonBody::buffered(Vec::new());
                let owned = std::mem::replace(body, placeholder);
                *body = owned.with_thinking_stripped();
                true
            }
        }
    }

    fn enable_stream_privacy_sanitizer(&mut self) {
        if let OllamaGatewayBody::Ndjson(body) = &mut self.body {
            let placeholder = OllamaNdjsonBody::buffered(Vec::new());
            let owned = std::mem::replace(body, placeholder);
            *body = owned.with_thinking_stripped();
        }
    }
}

pub enum OllamaGatewayBody {
    Json(Value),
    Ndjson(OllamaNdjsonBody),
}

impl std::fmt::Debug for OllamaGatewayBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(value) => f.debug_tuple("Json").field(value).finish(),
            Self::Ndjson(_) => f.write_str("Ndjson(<stream>)"),
        }
    }
}

impl OllamaGatewayBody {
    pub const fn is_ndjson(&self) -> bool {
        matches!(self, Self::Ndjson(_))
    }

    pub fn buffered_ndjson_chunks(&self) -> Option<&[String]> {
        match self {
            Self::Json(_) => None,
            Self::Ndjson(body) => body.buffered_chunks(),
        }
    }

    pub fn into_json(self) -> Option<Value> {
        match self {
            Self::Json(value) => Some(value),
            Self::Ndjson(_) => None,
        }
    }

    fn finish_deferred_maintenance(&mut self) -> Option<GatewayAuditOutcome> {
        match self {
            Self::Json(_) => None,
            Self::Ndjson(body) => body
                .finish_deferred_maintenance()
                .map(GatewayAuditOutcome::from),
        }
    }

    fn finish_deferred_maintenance_interrupted(&mut self) -> Option<GatewayAuditOutcome> {
        match self {
            Self::Json(_) => None,
            Self::Ndjson(body) => body
                .finish_deferred_maintenance_interrupted()
                .map(GatewayAuditOutcome::from),
        }
    }
}

pub trait OllamaNdjsonStream: Send {
    fn next_chunk(&mut self) -> Result<Option<String>>;
}

pub struct OllamaNdjsonBody {
    source: OllamaNdjsonSource,
    deferred_maintenance: Option<Box<OllamaDeferredMaintenance>>,
    strip_thinking: bool,
    budget_tracker: Option<StreamBudgetTracker>,
    request_context: Option<GatewayRequestBudgetContext>,
}

enum OllamaNdjsonSource {
    Buffered { chunks: Vec<String>, offset: usize },
    Streaming(Box<dyn OllamaNdjsonStream>),
}

impl OllamaNdjsonBody {
    pub fn buffered(chunks: Vec<String>) -> Self {
        Self {
            source: OllamaNdjsonSource::Buffered { chunks, offset: 0 },
            deferred_maintenance: None,
            strip_thinking: false,
            budget_tracker: None,
            request_context: None,
        }
    }

    pub fn streaming(stream: Box<dyn OllamaNdjsonStream>) -> Self {
        Self {
            source: OllamaNdjsonSource::Streaming(stream),
            deferred_maintenance: None,
            strip_thinking: false,
            budget_tracker: None,
            request_context: None,
        }
    }

    fn with_request_budget(mut self, context: GatewayRequestBudgetContext) -> Self {
        self.budget_tracker = Some(StreamBudgetTracker::new(
            context.response_budget().clone(),
            StreamProtocol::Ndjson,
        ));
        self.request_context = Some(context);
        self
    }

    fn with_thinking_stripped(mut self) -> Self {
        self.strip_thinking = true;
        self
    }

    fn with_deferred_maintenance(
        mut self,
        session: GatewayActiveTurnSession,
        endpoint: OllamaCompletionEndpoint,
    ) -> Self {
        self.deferred_maintenance =
            Some(Box::new(OllamaDeferredMaintenance::new(session, endpoint)));
        self
    }

    pub fn buffered_chunks(&self) -> Option<&[String]> {
        match &self.source {
            OllamaNdjsonSource::Buffered { chunks, offset } => Some(&chunks[*offset..]),
            OllamaNdjsonSource::Streaming(_) => None,
        }
    }

    pub(crate) fn next_chunk_unrecorded(&mut self) -> Result<Option<String>> {
        let mut chunk = match &mut self.source {
            OllamaNdjsonSource::Buffered { chunks, offset } => {
                if let Some(chunk) = chunks.get(*offset).cloned() {
                    *offset += 1;
                    Some(chunk)
                } else {
                    None
                }
            }
            OllamaNdjsonSource::Streaming(stream) => stream.next_chunk()?,
        };
        if let Some(raw_chunk) = chunk.as_deref() {
            if let Some(tracker) = &mut self.budget_tracker {
                tracker.observe_chunk(raw_chunk)?;
            }
        }
        if self.strip_thinking {
            if let Some(raw_chunk) = chunk.take() {
                chunk = Some(strip_ollama_thinking_from_ndjson_chunk(&raw_chunk).0);
            }
        }
        Ok(chunk)
    }

    pub(crate) fn record_delivered_chunk(&mut self, chunk: &str) {
        if let Some(maintenance) = &mut self.deferred_maintenance {
            maintenance.observe_ndjson_chunk(chunk);
        }
    }

    pub fn next_chunk(&mut self) -> Result<Option<String>> {
        let chunk = self.next_chunk_unrecorded()?;
        if let Some(chunk) = chunk.as_deref() {
            self.record_delivered_chunk(chunk);
        }
        Ok(chunk)
    }

    pub fn collect_chunks(mut self) -> Result<Vec<String>> {
        let mut chunks = Vec::new();
        while let Some(chunk) = self.next_chunk()? {
            chunks.push(chunk);
        }
        Ok(chunks)
    }

    fn finish_deferred_maintenance(
        &mut self,
    ) -> Option<crate::maintenance::GatewayMaintenanceRunOutcome> {
        self.deferred_maintenance
            .take()
            .map(|maintenance| maintenance.finish())
    }

    fn finish_deferred_maintenance_interrupted(
        &mut self,
    ) -> Option<crate::maintenance::GatewayMaintenanceRunOutcome> {
        self.deferred_maintenance
            .take()
            .map(|maintenance| maintenance.finish_interrupted())
    }
}

impl crate::server::StreamingDeliveryBody for OllamaNdjsonBody {
    fn next_chunk_unrecorded(&mut self) -> Result<Option<String>> {
        OllamaNdjsonBody::next_chunk_unrecorded(self)
    }

    fn record_delivered_chunk(&mut self, chunk: &str) {
        OllamaNdjsonBody::record_delivered_chunk(self, chunk)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OllamaUpstreamRequest {
    pub endpoint: String,
    pub body: Value,
    pub stream: bool,
    pub model: String,
    pub extracted_user_text: String,
}

pub enum OllamaUpstreamResponse {
    Json {
        status_code: u16,
        body: Value,
    },
    Ndjson {
        status_code: u16,
        body: OllamaNdjsonBody,
    },
}

impl OllamaUpstreamResponse {
    pub fn json(status_code: u16, body: Value) -> Self {
        Self::Json { status_code, body }
    }

    pub fn ndjson(status_code: u16, chunks: Vec<String>) -> Self {
        Self::Ndjson {
            status_code,
            body: OllamaNdjsonBody::buffered(chunks),
        }
    }
}

pub trait OllamaNativeUpstream {
    fn bind_response_budget(&mut self, _budget: GatewayUpstreamResponseBudget) -> Result<()> {
        Ok(())
    }

    fn passthrough(
        &mut self,
        provider: &GatewayProviderConfig,
        request: OllamaPassthroughRequest,
    ) -> Result<OllamaUpstreamResponse> {
        match (
            request.method,
            request
                .path
                .split_once('?')
                .map(|(path, _)| path)
                .unwrap_or(&request.path),
        ) {
            (OllamaGatewayMethod::Get, "/api/tags") => self.tags(provider),
            (OllamaGatewayMethod::Get, "/api/version") => self.version(provider),
            (OllamaGatewayMethod::Post, "/api/embed") => {
                self.embed(provider, request.body.unwrap_or(Value::Null))
            }
            (OllamaGatewayMethod::Post, "/api/embeddings") => {
                self.embeddings(provider, request.body.unwrap_or(Value::Null))
            }
            (OllamaGatewayMethod::Post, "/api/show") => {
                self.show(provider, request.body.unwrap_or(Value::Null))
            }
            _ => Err(GatewayError::invalid_request(
                "unsupported Ollama passthrough route for upstream",
            )),
        }
    }

    fn tags(&mut self, provider: &GatewayProviderConfig) -> Result<OllamaUpstreamResponse> {
        self.passthrough(
            provider,
            OllamaPassthroughRequest {
                method: OllamaGatewayMethod::Get,
                path: "/api/tags".to_string(),
                headers: BTreeMap::new(),
                body: None,
            },
        )
    }

    fn version(&mut self, provider: &GatewayProviderConfig) -> Result<OllamaUpstreamResponse> {
        self.passthrough(
            provider,
            OllamaPassthroughRequest {
                method: OllamaGatewayMethod::Get,
                path: "/api/version".to_string(),
                headers: BTreeMap::new(),
                body: None,
            },
        )
    }

    fn chat(
        &mut self,
        provider: &GatewayProviderConfig,
        request: OllamaUpstreamRequest,
    ) -> Result<OllamaUpstreamResponse>;

    fn generate(
        &mut self,
        provider: &GatewayProviderConfig,
        request: OllamaUpstreamRequest,
    ) -> Result<OllamaUpstreamResponse>;

    fn embed(
        &mut self,
        provider: &GatewayProviderConfig,
        body: Value,
    ) -> Result<OllamaUpstreamResponse> {
        self.passthrough(
            provider,
            OllamaPassthroughRequest {
                method: OllamaGatewayMethod::Post,
                path: "/api/embed".to_string(),
                headers: BTreeMap::new(),
                body: Some(body),
            },
        )
    }

    fn embeddings(
        &mut self,
        provider: &GatewayProviderConfig,
        body: Value,
    ) -> Result<OllamaUpstreamResponse> {
        self.passthrough(
            provider,
            OllamaPassthroughRequest {
                method: OllamaGatewayMethod::Post,
                path: "/api/embeddings".to_string(),
                headers: BTreeMap::new(),
                body: Some(body),
            },
        )
    }

    fn show(
        &mut self,
        provider: &GatewayProviderConfig,
        body: Value,
    ) -> Result<OllamaUpstreamResponse> {
        self.passthrough(
            provider,
            OllamaPassthroughRequest {
                method: OllamaGatewayMethod::Post,
                path: "/api/show".to_string(),
                headers: BTreeMap::new(),
                body: Some(body),
            },
        )
    }
}

pub fn handle_ollama_request(
    gateway: &GatewayRuntime,
    request: OllamaGatewayRequest,
    upstream: &mut dyn OllamaNativeUpstream,
) -> Result<OllamaGatewayResponse> {
    let context = gateway.begin_request()?;
    gateway.execute_with_request_context(&context, || {
        handle_ollama_request_in_budget_lease(
            gateway,
            &context,
            gateway.config(),
            request,
            upstream,
        )
    })
}

pub(crate) fn handle_ollama_request_in_budget_lease(
    gateway: &GatewayRuntime,
    context: &GatewayRequestBudgetContext,
    config: &GatewayConfig,
    request: OllamaGatewayRequest,
    upstream: &mut dyn OllamaNativeUpstream,
) -> Result<OllamaGatewayResponse> {
    upstream.bind_response_budget(context.response_budget().clone())?;
    let provider = select_provider_for_kind(
        config,
        request.provider_name.as_deref(),
        GatewayProviderKind::OllamaNative,
        "ollama-native",
    )?;

    let route = classify_ollama_route(request.method, &request.path);
    let required_capabilities = required_ollama_capabilities(request.method, &request.path);
    request.scope.require_capabilities(required_capabilities)?;
    match (route.action, route.known_endpoint) {
        (OllamaRouteAction::Intercept, Some(OllamaKnownEndpoint::Chat)) => {
            handle_chat(gateway, context, config, request, provider, upstream)
        }
        (OllamaRouteAction::Intercept, Some(OllamaKnownEndpoint::Generate)) => {
            handle_generate(gateway, context, config, request, provider, upstream)
        }
        (OllamaRouteAction::Passthrough, _) => {
            handle_passthrough(context, config, request, provider, upstream, route)
        }
        _ => Err(GatewayError::invalid_request(
            "unsupported Ollama gateway route",
        )),
    }
}

pub(crate) fn required_ollama_capabilities(
    method: OllamaGatewayMethod,
    path: &str,
) -> &'static [EntryOperationCapability] {
    let route = classify_ollama_route(method, path);
    match (route.action, route.known_endpoint) {
        (
            OllamaRouteAction::Intercept,
            Some(OllamaKnownEndpoint::Chat | OllamaKnownEndpoint::Generate),
        ) => crate::maintenance::TURN_CAPABILITIES,
        _ => &[],
    }
}

fn handle_passthrough(
    context: &GatewayRequestBudgetContext,
    config: &GatewayConfig,
    request: OllamaGatewayRequest,
    provider: &GatewayProviderConfig,
    upstream: &mut dyn OllamaNativeUpstream,
    route: OllamaRouteDecision,
) -> Result<OllamaGatewayResponse> {
    let audit_id = ollama_passthrough_audit_id(route.known_endpoint);
    let model = request.body.as_ref().map(model_alias).unwrap_or("none");
    let mut audit = audit_for_passthrough(config, &request, audit_id, model)?;
    if route.known_endpoint.is_none() {
        audit.record_note("ollama_passthrough_unknown_api_endpoint");
    }
    let request = OllamaPassthroughRequest {
        method: request.method,
        path: request.path,
        headers: request.headers,
        body: request.body,
    };
    let response = upstream.passthrough(provider, request).map_err(|error| {
        audit.record_stage(GatewayAuditStage::Upstream, GatewayAuditOutcome::Failed);
        GatewayError::upstream_unavailable(error.to_string())
    })?;
    audit.record_stage(GatewayAuditStage::Upstream, GatewayAuditOutcome::Succeeded);
    let mut response = upstream_response_to_gateway(context, response, audit)?;
    if ollama_passthrough_prefers_stream(route.known_endpoint) {
        response.enable_stream_privacy_sanitizer();
    }
    Ok(response)
}

fn handle_chat(
    gateway: &GatewayRuntime,
    context: &GatewayRequestBudgetContext,
    config: &GatewayConfig,
    mut request: OllamaGatewayRequest,
    provider: &GatewayProviderConfig,
    upstream: &mut dyn OllamaNativeUpstream,
) -> Result<OllamaGatewayResponse> {
    let body = required_body(&mut request, "chat body is required")?;
    let body_object = body
        .as_object()
        .ok_or_else(|| GatewayError::invalid_request("chat body must be an object"))?;
    let model_alias = body_object
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::invalid_request("chat model is required"))?;
    if request.scope.model_alias.is_none() {
        request.scope.model_alias = Some(model_alias.to_string());
    }
    ensure_gateway_request_id(&mut request.scope.request_id_hint)?;

    let scope = GatewayScopeResolver::new(config.scope.clone()).resolve(&request.scope)?;
    let mut audit = GatewayAuditReport::new(
        "ollama-chat",
        "/api/chat",
        request.client_profile,
        model_alias,
        scope.clone(),
    );
    let runtime = gateway.runtime_for_scope_in_request(context, scope.entry_scope.clone())?;
    let input_transcript = extract_chat_input_transcript(body_object.get("messages"))?;
    let extracted_user_text = input_transcript.latest_user_text.clone();
    let external_content_used = chat_uses_external_content(body_object.get("messages"))
        || body_object.get("tools").is_some();
    let provider_limit = provider_model_context_limit(provider, model_alias);
    let runtime_budget = context.report();
    let model = provider_model_name(provider, model_alias);
    let runtime_scope = runtime.runtime().scope();
    let conversation = ConversationScope {
        channel: runtime_scope.channel.clone(),
        chat_id: runtime_scope.chat_id.clone(),
        conversation_id: runtime_scope.conversation_id.clone(),
    };
    let turn_source = MemoryTurnSource {
        ingress: bm_sdk::IngressKind::User,
        channel: scope.channel.clone(),
        provider: Some(provider.kind.as_str().to_string()),
        protocol: MemoryTurnProtocol::OllamaChat,
        endpoint: Some("/api/chat".to_string()),
        model_alias: Some(model_alias.to_string()),
        model_resolved: Some(model.clone()),
        request_id: request.scope.request_id_hint.clone(),
        client_conversation_hint: request.scope.client_conversation_hint.clone(),
    };
    let turn_id = canonical_gateway_turn_id(&conversation, &turn_source)?;
    let tool_registry_refs = if let Some(registry) =
        request_scoped_agent_tool_registry("ollama-compatible", body_object.get("tools"))
    {
        audit.record_note("gateway_host_tools_no_cold_route");
        let registry_ref = registry.registry_ref();
        runtime
            .runtime()
            .upsert_agent_tool_registry(registry)
            .map_err(|error| GatewayError::projection_failed(error.to_string()))?;
        vec![registry_ref]
    } else {
        Vec::new()
    };
    let projection = runtime
        .runtime()
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: turn_id.clone(),
            },
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: extracted_user_text.clone(),
            system_max_len: runtime_budget
                .projection_render_chars_for_request(usize::MAX, Some(&provider_limit)),
            recent_messages_limit: runtime_budget
                .projection_source_budget
                .recent_messages_limit,
            pressure: config.projection.pressure,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs,
        })
        .map_err(|error| {
            audit.record_stage(GatewayAuditStage::Projection, GatewayAuditOutcome::Failed);
            GatewayError::projection_failed(error.to_string())
        })?;
    audit.record_stage(
        GatewayAuditStage::Projection,
        GatewayAuditOutcome::Succeeded,
    );
    audit.record_projection(&config.audit, projection.report())?;

    let stream = body_object
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut upstream_body = build_upstream_chat_body(
        &body,
        projection.provider_payload().system_memory_block(),
        &model,
    )?;
    if force_ollama_think_false(&mut upstream_body) {
        audit.record_note("ollama_thinking_request_forced_false");
    }
    let trailing_tool_results = extract_chat_trailing_tool_results(body_object.get("messages"));
    let request_id = request
        .scope
        .request_id_hint
        .clone()
        .unwrap_or_else(|| turn_id.clone());
    let turn_session = GatewayActiveTurnSession::begin_or_continue(
        gateway,
        GatewayTurnBeginInput {
            runtime,
            conversation,
            has_explicit_conversation_scope: scope.has_explicit_conversation_scope,
            previous_response_id: None,
            turn_source,
            default_turn_id: turn_id,
            request_id,
            input_messages: input_transcript.messages,
            trailing_tool_results,
            external_content_used,
            selection_receipt: projection.report().selection_receipt().cloned(),
            reply_max_bytes: context
                .report()
                .transcript_governance_budget
                .transcript_message_max_bytes,
            transcript_budget: context.report().transcript_governance_budget,
            mode: GatewayTurnProtocolMode::ContinuationCapable,
        },
    )?;
    let upstream_request = OllamaUpstreamRequest {
        endpoint: "/chat".to_string(),
        body: upstream_body,
        stream,
        model,
        extracted_user_text,
    };
    let response = match upstream.chat(provider, upstream_request) {
        Ok(response) => response,
        Err(error) => {
            let _ = turn_session.settle_upstream_failure();
            audit.record_stage(GatewayAuditStage::Upstream, GatewayAuditOutcome::Failed);
            return Err(GatewayError::upstream_unavailable(error.to_string()));
        }
    };
    audit.record_stage(GatewayAuditStage::Upstream, GatewayAuditOutcome::Succeeded);
    let mut response = upstream_response_to_gateway(context, response, audit)?;
    if response.apply_thinking_response_policy() {
        response
            .audit
            .record_note("ollama_thinking_response_stripped");
    }
    response.prepare_post_reply_session(turn_session, OllamaCompletionEndpoint::Chat);
    Ok(response)
}

fn handle_generate(
    gateway: &GatewayRuntime,
    context: &GatewayRequestBudgetContext,
    config: &GatewayConfig,
    mut request: OllamaGatewayRequest,
    provider: &GatewayProviderConfig,
    upstream: &mut dyn OllamaNativeUpstream,
) -> Result<OllamaGatewayResponse> {
    let body = required_body(&mut request, "generate body is required")?;
    let body_object = body
        .as_object()
        .ok_or_else(|| GatewayError::invalid_request("generate body must be an object"))?;
    let model_alias = body_object
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::invalid_request("generate model is required"))?;
    if request.scope.model_alias.is_none() {
        request.scope.model_alias = Some(model_alias.to_string());
    }
    ensure_gateway_request_id(&mut request.scope.request_id_hint)?;

    let scope = GatewayScopeResolver::new(config.scope.clone()).resolve(&request.scope)?;
    let mut audit = GatewayAuditReport::new(
        "ollama-generate",
        "/api/generate",
        request.client_profile,
        model_alias,
        scope.clone(),
    );
    let runtime = gateway.runtime_for_scope_in_request(context, scope.entry_scope.clone())?;
    let extracted_user_text = body_object
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let input_transcript = input_transcript_from_user_text(&extracted_user_text);
    let external_content_used = body_object
        .get("images")
        .and_then(Value::as_array)
        .map(|images| !images.is_empty())
        .unwrap_or(false);
    let provider_limit = provider_model_context_limit(provider, model_alias);
    let runtime_budget = context.report();
    let model = provider_model_name(provider, model_alias);
    let runtime_scope = runtime.runtime().scope();
    let conversation = ConversationScope {
        channel: runtime_scope.channel.clone(),
        chat_id: runtime_scope.chat_id.clone(),
        conversation_id: runtime_scope.conversation_id.clone(),
    };
    let turn_source = MemoryTurnSource {
        ingress: bm_sdk::IngressKind::User,
        channel: scope.channel.clone(),
        provider: Some(provider.kind.as_str().to_string()),
        protocol: MemoryTurnProtocol::OllamaGenerate,
        endpoint: Some("/api/generate".to_string()),
        model_alias: Some(model_alias.to_string()),
        model_resolved: Some(model.clone()),
        request_id: request.scope.request_id_hint.clone(),
        client_conversation_hint: request.scope.client_conversation_hint.clone(),
    };
    let turn_id = canonical_gateway_turn_id(&conversation, &turn_source)?;
    let tool_registry_refs = if let Some(registry) =
        request_scoped_agent_tool_registry("ollama-compatible", body_object.get("tools"))
    {
        audit.record_note("gateway_host_tools_no_cold_route");
        let registry_ref = registry.registry_ref();
        runtime
            .runtime()
            .upsert_agent_tool_registry(registry)
            .map_err(|error| GatewayError::projection_failed(error.to_string()))?;
        vec![registry_ref]
    } else {
        Vec::new()
    };
    let projection = runtime
        .runtime()
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Turn {
                turn_id: turn_id.clone(),
            },
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: extracted_user_text.clone(),
            system_max_len: runtime_budget
                .projection_render_chars_for_request(usize::MAX, Some(&provider_limit)),
            recent_messages_limit: runtime_budget
                .projection_source_budget
                .recent_messages_limit,
            pressure: config.projection.pressure,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs,
        })
        .map_err(|error| {
            audit.record_stage(GatewayAuditStage::Projection, GatewayAuditOutcome::Failed);
            GatewayError::projection_failed(error.to_string())
        })?;
    audit.record_stage(
        GatewayAuditStage::Projection,
        GatewayAuditOutcome::Succeeded,
    );
    audit.record_projection(&config.audit, projection.report())?;

    let stream = body_object
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let (mut upstream_body, used_prompt_prefix_fallback) = build_upstream_generate_body(
        &body,
        projection.provider_payload().system_memory_block(),
        &model,
        provider,
    )?;
    if force_ollama_think_false(&mut upstream_body) {
        audit.record_note("ollama_thinking_request_forced_false");
    }
    if used_prompt_prefix_fallback {
        audit.record_note("ollama_generate_prompt_prefix_fallback");
    }
    let request_id = request
        .scope
        .request_id_hint
        .clone()
        .unwrap_or_else(|| turn_id.clone());
    let turn_session = GatewayActiveTurnSession::begin_or_continue(
        gateway,
        GatewayTurnBeginInput {
            runtime,
            conversation,
            has_explicit_conversation_scope: scope.has_explicit_conversation_scope,
            previous_response_id: None,
            turn_source,
            default_turn_id: turn_id,
            request_id,
            input_messages: input_transcript.messages,
            trailing_tool_results: Vec::new(),
            external_content_used,
            selection_receipt: projection.report().selection_receipt().cloned(),
            reply_max_bytes: context
                .report()
                .transcript_governance_budget
                .transcript_message_max_bytes,
            transcript_budget: context.report().transcript_governance_budget,
            mode: GatewayTurnProtocolMode::SingleShotOnly,
        },
    )?;
    let upstream_request = OllamaUpstreamRequest {
        endpoint: "/generate".to_string(),
        body: upstream_body,
        stream,
        model,
        extracted_user_text,
    };
    let response = match upstream.generate(provider, upstream_request) {
        Ok(response) => response,
        Err(error) => {
            let _ = turn_session.settle_upstream_failure();
            audit.record_stage(GatewayAuditStage::Upstream, GatewayAuditOutcome::Failed);
            return Err(GatewayError::upstream_unavailable(error.to_string()));
        }
    };
    audit.record_stage(GatewayAuditStage::Upstream, GatewayAuditOutcome::Succeeded);
    let mut response = upstream_response_to_gateway(context, response, audit)?;
    if response.apply_thinking_response_policy() {
        response
            .audit
            .record_note("ollama_thinking_response_stripped");
    }
    response.prepare_post_reply_session(turn_session, OllamaCompletionEndpoint::Generate);
    Ok(response)
}

fn required_body(request: &mut OllamaGatewayRequest, message: &str) -> Result<Value> {
    request
        .body
        .take()
        .ok_or_else(|| GatewayError::invalid_request(message))
}

fn audit_for_passthrough(
    config: &GatewayConfig,
    request: &OllamaGatewayRequest,
    audit_id: &str,
    model_alias: &str,
) -> Result<GatewayAuditReport> {
    let scope = GatewayScopeResolver::new(config.scope.clone()).resolve(&request.scope)?;
    Ok(GatewayAuditReport::new(
        audit_id,
        request.path.clone(),
        request.client_profile.clone(),
        model_alias,
        scope,
    ))
}

fn model_alias(body: &Value) -> &str {
    body.get("model").and_then(Value::as_str).unwrap_or("none")
}

fn upstream_response_to_gateway(
    context: &GatewayRequestBudgetContext,
    response: OllamaUpstreamResponse,
    audit: GatewayAuditReport,
) -> Result<OllamaGatewayResponse> {
    let response = match response {
        OllamaUpstreamResponse::Json { status_code, body } => {
            validate_json(&body, context.response_budget())?;
            OllamaGatewayResponse {
                status_code,
                body: OllamaGatewayBody::Json(body),
                audit,
            }
        }
        OllamaUpstreamResponse::Ndjson { status_code, body } => OllamaGatewayResponse {
            status_code,
            body: OllamaGatewayBody::Ndjson(body.with_request_budget(context.clone())),
            audit,
        },
    };
    Ok(response)
}

fn provider_model_name(provider: &GatewayProviderConfig, model_alias: &str) -> String {
    provider
        .model_aliases
        .iter()
        .find_map(|(alias, model)| (alias == model_alias).then(|| model.clone()))
        .unwrap_or_else(|| model_alias.to_string())
}

fn provider_model_context_limit(
    provider: &GatewayProviderConfig,
    model_alias: &str,
) -> ProviderModelContextLimit {
    ProviderModelContextLimit {
        provider: Some(provider.base_url.clone()),
        model: Some(provider_model_name(provider, model_alias)),
        max_context_tokens: None,
        max_prompt_chars: provider.max_prompt_chars,
    }
}

fn build_upstream_chat_body(
    original_body: &Value,
    memory_block: &str,
    model: &str,
) -> Result<Value> {
    let mut object = original_body
        .as_object()
        .cloned()
        .ok_or_else(|| GatewayError::invalid_request("chat body must be an object"))?;
    object.insert("model".to_string(), Value::String(model.to_string()));
    let mut messages = object
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| GatewayError::invalid_request("chat messages must be an array"))?
        .clone();
    if !memory_block.trim().is_empty() {
        inject_memory_into_messages(&mut messages, memory_block);
        object.insert("messages".to_string(), Value::Array(messages));
    }
    Ok(Value::Object(object))
}

fn inject_memory_into_messages(messages: &mut Vec<Value>, memory_block: &str) {
    let Some(memory_text) = render_model_facing_projection(memory_block) else {
        return;
    };
    for message in messages.iter_mut() {
        let Some(object) = message.as_object_mut() else {
            continue;
        };
        if object.get("role").and_then(Value::as_str) != Some("system") {
            continue;
        }
        let Some(content) = object.get("content").and_then(Value::as_str) else {
            break;
        };
        let content = if content.trim().is_empty() {
            memory_text
        } else {
            format!("{content}\n\n{memory_text}")
        };
        object.insert("content".to_string(), Value::String(content));
        return;
    }

    let mut memory_message = Map::new();
    memory_message.insert("role".to_string(), Value::String("system".to_string()));
    memory_message.insert("content".to_string(), Value::String(memory_text));
    messages.insert(0, Value::Object(memory_message));
}

fn build_upstream_generate_body(
    original_body: &Value,
    memory_block: &str,
    model: &str,
    provider: &GatewayProviderConfig,
) -> Result<(Value, bool)> {
    let mut object = original_body
        .as_object()
        .cloned()
        .ok_or_else(|| GatewayError::invalid_request("generate body must be an object"))?;
    object.insert("model".to_string(), Value::String(model.to_string()));
    if memory_block.trim().is_empty() {
        return Ok((Value::Object(object), false));
    }

    let Some(memory_text) = render_model_facing_projection(memory_block) else {
        return Ok((Value::Object(object), false));
    };
    if provider.ollama_generate_system_supported {
        let system = object
            .get("system")
            .and_then(Value::as_str)
            .map(|existing| {
                if existing.trim().is_empty() {
                    memory_text.clone()
                } else {
                    format!("{existing}\n\n{memory_text}")
                }
            })
            .unwrap_or_else(|| memory_text.clone());
        object.insert("system".to_string(), Value::String(system));
        return Ok((Value::Object(object), false));
    }

    let existing_system = object
        .remove("system")
        .and_then(|value| match value {
            Value::String(text) => Some(text),
            _ => None,
        })
        .unwrap_or_default();
    let prompt = object
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut prompt_parts = Vec::new();
    if !existing_system.trim().is_empty() {
        prompt_parts.push(existing_system.trim().to_string());
    }
    prompt_parts.push(memory_text);
    if !prompt.trim().is_empty() {
        prompt_parts.push(prompt.trim().to_string());
    }
    object.insert(
        "prompt".to_string(),
        Value::String(prompt_parts.join("\n\n")),
    );
    Ok((Value::Object(object), true))
}

fn extract_chat_input_transcript(messages: Option<&Value>) -> Result<GatewayInputTranscript> {
    let messages = messages
        .and_then(Value::as_array)
        .ok_or_else(|| GatewayError::invalid_request("chat messages must be an array"))?;
    let mut transcript = GatewayInputTranscript::default();
    for message in messages {
        let Some(role) = message.get("role").and_then(Value::as_str) else {
            continue;
        };
        let content = message
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if content.is_empty() && !role.eq_ignore_ascii_case("assistant") {
            continue;
        }
        if role.eq_ignore_ascii_case("user") {
            transcript.latest_user_text = content.clone();
            transcript
                .messages
                .push(transcript_message_with_gateway_speaker(
                    TranscriptInputMessage::user(content),
                    message,
                    role,
                ));
        } else if role.eq_ignore_ascii_case("assistant") {
            transcript
                .messages
                .push(transcript_message_with_gateway_speaker(
                    TranscriptInputMessage::assistant(content),
                    message,
                    role,
                ));
        }
    }
    Ok(GatewayInputTranscript::from_protocol_window(
        &transcript.messages,
    ))
}

fn transcript_message_with_gateway_speaker(
    message: TranscriptInputMessage,
    raw: &Value,
    role: &str,
) -> TranscriptInputMessage {
    let Some(speaker_id) = raw
        .get("speaker_id")
        .or_else(|| raw.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return message;
    };
    let speaker_kind = raw
        .get("speaker_kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default_gateway_speaker_kind(role));
    message.with_speaker(speaker_id, speaker_kind)
}

fn default_gateway_speaker_kind(role: &str) -> &'static str {
    if role.eq_ignore_ascii_case("user") {
        "human"
    } else if role.eq_ignore_ascii_case("assistant") {
        "llm_agent"
    } else {
        "external"
    }
}

fn input_transcript_from_user_text(text: &str) -> GatewayInputTranscript {
    let latest_user_text = text.trim().to_string();
    let messages = if latest_user_text.is_empty() {
        Vec::new()
    } else {
        vec![TranscriptInputMessage::user(latest_user_text.clone())]
    };
    GatewayInputTranscript {
        latest_user_text,
        messages,
    }
}

fn chat_uses_external_content(messages: Option<&Value>) -> bool {
    let Some(messages) = messages.and_then(Value::as_array) else {
        return false;
    };
    messages.iter().any(|message| {
        matches!(message.get("role").and_then(Value::as_str), Some("tool"))
            || message
                .get("images")
                .and_then(Value::as_array)
                .map(|images| !images.is_empty())
                .unwrap_or(false)
    })
}

#[derive(Clone, Copy)]
enum OllamaCompletionEndpoint {
    Chat,
    Generate,
}

struct OllamaDeferredMaintenance {
    session: Option<GatewayActiveTurnSession>,
    endpoint: OllamaCompletionEndpoint,
    accumulator: OllamaReplyAccumulator,
}

impl OllamaDeferredMaintenance {
    fn new(session: GatewayActiveTurnSession, endpoint: OllamaCompletionEndpoint) -> Self {
        let max_bytes = session.reply_max_bytes().max(1);
        let max_tool_calls = session.max_tool_calls();
        let tool_payload_max_bytes = session.tool_payload_max_bytes();
        let step_seed = ollama_call_step_seed(session.request_id());
        Self {
            session: Some(session),
            endpoint,
            accumulator: OllamaReplyAccumulator::new(
                max_bytes,
                max_tool_calls,
                tool_payload_max_bytes,
                step_seed,
            ),
        }
    }

    fn observe_ndjson_chunk(&mut self, chunk: &str) {
        self.accumulator.observe_ndjson_chunk(chunk, self.endpoint);
    }

    fn finish(mut self) -> crate::maintenance::GatewayMaintenanceRunOutcome {
        let Some(session) = self.session.take() else {
            return crate::maintenance::GatewayMaintenanceRunOutcome::Skipped;
        };
        let (output, saw_done) = self.accumulator.take_step_output(self.endpoint);
        session.apply_model_output(output, saw_done)
    }

    fn finish_interrupted(mut self) -> crate::maintenance::GatewayMaintenanceRunOutcome {
        let Some(session) = self.session.take() else {
            return crate::maintenance::GatewayMaintenanceRunOutcome::Skipped;
        };
        let (mut output, _) = self.accumulator.take_step_output(self.endpoint);
        output.terminal_status = Some(bm_sdk::TurnTerminalStatus::IncompleteStream);
        session.apply_model_output(output, false)
    }
}

impl Drop for OllamaDeferredMaintenance {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            let (mut output, _) = self.accumulator.take_step_output(self.endpoint);
            output.terminal_status = Some(bm_sdk::TurnTerminalStatus::IncompleteStream);
            let _ = session.apply_model_output(output, false);
        }
    }
}

fn ollama_call_step_seed(request_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(request_id.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        hash[0], hash[1], hash[2], hash[3]
    )
}

fn run_ollama_json_session(
    session: GatewayActiveTurnSession,
    endpoint: OllamaCompletionEndpoint,
    body: &Value,
) -> crate::maintenance::GatewayMaintenanceRunOutcome {
    let max_bytes = session.reply_max_bytes().max(1);
    let step_seed = ollama_call_step_seed(session.request_id());
    let mut accumulator = OllamaReplyAccumulator::new(
        max_bytes,
        session.max_tool_calls(),
        session.tool_payload_max_bytes(),
        step_seed,
    );
    accumulator.observe_json_response(body, endpoint);
    let (output, saw_done) = accumulator.take_step_output(endpoint);
    session.apply_model_output(output, saw_done)
}

struct OllamaReplyAccumulator {
    reply: BoundedText,
    ndjson_buffer: String,
    saw_done: bool,
    step_seed: String,
    max_tool_calls: usize,
    tool_payload_max_bytes: usize,
    tool_calls: Vec<GatewayToolCallOutput>,
}

impl OllamaReplyAccumulator {
    fn new(
        max_bytes: usize,
        max_tool_calls: usize,
        tool_payload_max_bytes: usize,
        step_seed: String,
    ) -> Self {
        Self {
            reply: BoundedText::new(max_bytes, max_bytes),
            ndjson_buffer: String::new(),
            saw_done: false,
            step_seed,
            max_tool_calls,
            tool_payload_max_bytes,
            tool_calls: Vec::new(),
        }
    }

    fn observe_json_response(&mut self, body: &Value, endpoint: OllamaCompletionEndpoint) {
        if body.get("done").and_then(Value::as_bool).unwrap_or(false) {
            self.saw_done = true;
        }
        match endpoint {
            OllamaCompletionEndpoint::Chat => {
                if let Some(message) = body.get("message") {
                    self.observe_chat_message(message);
                }
            }
            OllamaCompletionEndpoint::Generate => {
                if let Some(response) = body.get("response").and_then(Value::as_str) {
                    self.reply.push_str(response);
                }
            }
        }
    }

    fn observe_ndjson_chunk(&mut self, chunk: &str, endpoint: OllamaCompletionEndpoint) {
        self.ndjson_buffer.push_str(chunk);
        while let Some(line_end) = self.ndjson_buffer.find('\n') {
            let line = self.ndjson_buffer[..line_end]
                .trim_end_matches('\r')
                .to_string();
            self.ndjson_buffer.drain(..=line_end);
            self.observe_ndjson_line(&line, endpoint);
        }
    }

    fn observe_ndjson_line(&mut self, line: &str, endpoint: OllamaCompletionEndpoint) {
        if line.trim().is_empty() {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        self.observe_json_response(&value, endpoint);
    }

    fn observe_chat_message(&mut self, message: &Value) {
        if let Some(content) = message.get("content").and_then(Value::as_str) {
            self.reply.push_str(content);
        }
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                if self.tool_calls.len() >= self.max_tool_calls {
                    break;
                }
                let func = call.get("function");
                let name = func
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .map(crate::maintenance::sanitize_tool_call_ident)
                    .unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let call_id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .map(crate::maintenance::sanitize_tool_call_ident)
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| {
                        format!(
                            "ollama-call-{}-{}",
                            self.step_seed,
                            self.tool_calls.len() + 1
                        )
                    });
                let raw_args = func
                    .and_then(|f| f.get("arguments"))
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "{}".to_string());
                let bounded_args =
                    BoundedText::truncate_to_string(&raw_args, self.tool_payload_max_bytes);
                let arguments_json = if bounded_args.is_empty() {
                    "{}".to_string()
                } else {
                    bounded_args
                };
                self.tool_calls.push(GatewayToolCallOutput {
                    call_id,
                    tool_name: name,
                    arguments_json,
                });
            }
        }
    }

    fn take_step_output(
        &mut self,
        endpoint: OllamaCompletionEndpoint,
    ) -> (GatewayModelStepOutput, bool) {
        if !self.ndjson_buffer.trim().is_empty() {
            let line = std::mem::take(&mut self.ndjson_buffer);
            self.observe_ndjson_line(&line, endpoint);
        }
        let mut seen_call_ids = std::collections::BTreeSet::new();
        let tool_calls: Vec<GatewayToolCallOutput> = std::mem::take(&mut self.tool_calls)
            .into_iter()
            .filter(|tc| {
                !tc.call_id.is_empty()
                    && !tc.tool_name.is_empty()
                    && seen_call_ids.insert(tc.call_id.clone())
            })
            .collect();
        let finish_reason = if !tool_calls.is_empty() {
            Some("tool_calls".to_string())
        } else {
            None
        };
        let reply = self.reply.take_string();
        let saw_done = self.saw_done;
        (
            GatewayModelStepOutput {
                assistant_text: reply,
                tool_calls,
                response_id: None,
                finish_reason,
                terminal_status: if saw_done {
                    Some(bm_sdk::TurnTerminalStatus::Completed)
                } else {
                    Some(bm_sdk::TurnTerminalStatus::IncompleteStream)
                },
            },
            saw_done,
        )
    }
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
pub struct ReqwestOllamaNativeUpstream {
    client: reqwest::blocking::Client,
    response_budget: Option<GatewayUpstreamResponseBudget>,
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
impl ReqwestOllamaNativeUpstream {
    pub fn new() -> Result<Self> {
        Self::new_with_timeout(std::time::Duration::from_secs(600))
    }

    pub fn from_shared_client(client: reqwest::blocking::Client) -> Self {
        Self {
            client,
            response_budget: None,
        }
    }

    pub fn new_with_timeout(timeout: std::time::Duration) -> Result<Self> {
        Ok(Self::from_shared_client(
            crate::ReqwestOpenAiCompatibleUpstream::build_shared_client(timeout)?,
        ))
    }
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
impl OllamaNativeUpstream for ReqwestOllamaNativeUpstream {
    fn bind_response_budget(&mut self, budget: GatewayUpstreamResponseBudget) -> Result<()> {
        self.response_budget = Some(budget);
        Ok(())
    }

    fn passthrough(
        &mut self,
        provider: &GatewayProviderConfig,
        request: OllamaPassthroughRequest,
    ) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let method = match request.method {
            OllamaGatewayMethod::Get => reqwest::Method::GET,
            OllamaGatewayMethod::Post => reqwest::Method::POST,
            OllamaGatewayMethod::Delete => reqwest::Method::DELETE,
        };
        let endpoint = request.endpoint_suffix().to_string();
        let prefer_stream = ollama_passthrough_prefers_stream(
            classify_ollama_route(request.method, &request.path).known_endpoint,
        );
        let mut builder = self.authorized_request(provider, method, &endpoint)?;
        if let Some(body) = request.body {
            builder = bounded_json_request(builder, &body, &budget)?;
        }
        let response = builder
            .send()
            .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if prefer_stream || content_type.contains("ndjson") {
            let status_code = response.status().as_u16();
            return Ok(OllamaUpstreamResponse::Ndjson {
                status_code,
                body: OllamaNdjsonBody::streaming(Box::new(ReqwestLineNdjsonStream::new(
                    response, budget,
                ))),
            });
        }
        ollama_response_to_json(response, &budget)
    }

    fn tags(&mut self, provider: &GatewayProviderConfig) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let response = self
            .authorized_request(provider, reqwest::Method::GET, "/tags")?
            .send()
            .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        ollama_response_to_json(response, &budget)
    }

    fn version(&mut self, provider: &GatewayProviderConfig) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let response = self
            .authorized_request(provider, reqwest::Method::GET, "/version")?
            .send()
            .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        ollama_response_to_json(response, &budget)
    }

    fn chat(
        &mut self,
        provider: &GatewayProviderConfig,
        request: OllamaUpstreamRequest,
    ) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let response = bounded_json_request(
            self.authorized_request(provider, reqwest::Method::POST, request.endpoint.as_str())?,
            &request.body,
            &budget,
        )?
        .send()
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        let status_code = response.status().as_u16();
        let is_ndjson = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("ndjson"));
        if request.stream && (status_code < 400 || is_ndjson) {
            return Ok(OllamaUpstreamResponse::Ndjson {
                status_code,
                body: OllamaNdjsonBody::streaming(Box::new(ReqwestLineNdjsonStream::new(
                    response, budget,
                ))),
            });
        }
        ollama_response_to_json(response, &budget)
    }

    fn generate(
        &mut self,
        provider: &GatewayProviderConfig,
        request: OllamaUpstreamRequest,
    ) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let response = bounded_json_request(
            self.authorized_request(provider, reqwest::Method::POST, request.endpoint.as_str())?,
            &request.body,
            &budget,
        )?
        .send()
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        let status_code = response.status().as_u16();
        let is_ndjson = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("ndjson"));
        if request.stream && (status_code < 400 || is_ndjson) {
            return Ok(OllamaUpstreamResponse::Ndjson {
                status_code,
                body: OllamaNdjsonBody::streaming(Box::new(ReqwestLineNdjsonStream::new(
                    response, budget,
                ))),
            });
        }
        ollama_response_to_json(response, &budget)
    }

    fn embed(
        &mut self,
        provider: &GatewayProviderConfig,
        body: Value,
    ) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let response = bounded_json_request(
            self.authorized_request(provider, reqwest::Method::POST, "/embed")?,
            &body,
            &budget,
        )?
        .send()
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        ollama_response_to_json(response, &budget)
    }

    fn embeddings(
        &mut self,
        provider: &GatewayProviderConfig,
        body: Value,
    ) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let response = bounded_json_request(
            self.authorized_request(provider, reqwest::Method::POST, "/embeddings")?,
            &body,
            &budget,
        )?
        .send()
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        ollama_response_to_json(response, &budget)
    }

    fn show(
        &mut self,
        provider: &GatewayProviderConfig,
        body: Value,
    ) -> Result<OllamaUpstreamResponse> {
        let budget = self.response_budget()?.clone();
        let response = bounded_json_request(
            self.authorized_request(provider, reqwest::Method::POST, "/show")?,
            &body,
            &budget,
        )?
        .send()
        .map_err(|error| GatewayError::upstream_unavailable(error.to_string()))?;
        ollama_response_to_json(response, &budget)
    }
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
impl ReqwestOllamaNativeUpstream {
    fn response_budget(&self) -> Result<&GatewayUpstreamResponseBudget> {
        self.response_budget.as_ref().ok_or_else(|| {
            GatewayError::runtime_unavailable("Ollama upstream request budget is not bound")
        })
    }

    fn authorized_request(
        &self,
        provider: &GatewayProviderConfig,
        method: reqwest::Method,
        endpoint: &str,
    ) -> Result<reqwest::blocking::RequestBuilder> {
        let url = format!("{}{}", provider.base_url.trim_end_matches('/'), endpoint);
        let mut builder = self.client.request(method, url);
        if let Some(env_name) = provider.secret_env_name() {
            let token = std::env::var(env_name).map_err(|_| {
                GatewayError::invalid_config(format!("provider api key env is unset: {env_name}"))
            })?;
            builder = builder.bearer_auth(token);
        }
        Ok(builder)
    }
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
fn ollama_response_to_json(
    response: reqwest::blocking::Response,
    budget: &GatewayUpstreamResponseBudget,
) -> Result<OllamaUpstreamResponse> {
    let status_code = response.status().as_u16();
    let body = read_bounded_json(response, budget)?;
    Ok(OllamaUpstreamResponse::Json { status_code, body })
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
struct ReqwestLineNdjsonStream {
    reader: BoundedStreamReader<reqwest::blocking::Response>,
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
impl ReqwestLineNdjsonStream {
    fn new(response: reqwest::blocking::Response, budget: GatewayUpstreamResponseBudget) -> Self {
        Self {
            reader: BoundedStreamReader::new(response, budget),
        }
    }
}

#[cfg(feature = "client-reqwest-no-tls-provider")]
impl OllamaNdjsonStream for ReqwestLineNdjsonStream {
    fn next_chunk(&mut self) -> Result<Option<String>> {
        self.reader.next_ndjson_line()
    }
}
