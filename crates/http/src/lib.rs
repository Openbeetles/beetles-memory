//! HTTP adapter contracts for Beetle Memory.

#[cfg(all(
    feature = "server-std",
    any(
        feature = "profile-esp-standalone-memory",
        feature = "profile-esp-embedded-sdk"
    )
))]
compile_error!("bm-http server-std is forbidden for ESP profiles; use bm-sdk or a compact client transport instead.");

use bm_adapter::{AdapterErrorKey, AdapterOperation, TransportKind};

#[cfg(feature = "server-std")]
use bm_adapter::{
    decode_json_adapter_command, AdapterRequestIdentityOwner, AdapterResponse,
    AdapterRuntimeServices, AdapterSdkReport, TransportMode,
};
#[cfg(feature = "server-std")]
use bm_entry::{
    ensure_loopback_origin, percent_decode_path_segment, percent_decode_query,
    read_authorized_http_request, EntryAcceptedTcpStream, EntryAuthDecision,
    EntryConsoleDeviceCreate, EntryConsoleDeviceUpdate, EntryConsoleRuntimeSkillEdit,
    EntryConsoleSkillSetEnabled, EntryConsoleTransportUpdate, EntryHttpAuthorization,
    EntryHttpIngressErrorKind, EntryHttpIngressLimits, EntryHttpRequestHead, EntryLocalTransport,
    EntryOperationCapability, EntryRuntime, EntryRuntimeBudgetLease, EntryTransportContext,
    GovernanceModelConnectionProbe,
};
#[cfg(feature = "server-std")]
use bm_ollama_transparent::{
    DisableOllamaTransparentRequest, EnableOllamaTransparentRequest, OllamaTransparentController,
};
#[cfg(feature = "server-std")]
use bm_sdk::{AgentToolRegistrySnapshot, RuntimeBudgetReport, RuntimeSkillOwnerLocator};
#[cfg(feature = "server-std")]
use serde_json::json;
#[cfg(feature = "server-std")]
use std::io::Write;
#[cfg(feature = "server-std")]
use std::net::{SocketAddr, TcpListener};
#[cfg(feature = "server-std")]
use std::path::PathBuf;
#[cfg(feature = "server-std")]
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Put,
    Post,
    Patch,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteBodyMode {
    None,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteAuth {
    TokenOrLoopback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteSpec {
    pub method: HttpMethod,
    pub path: &'static str,
    pub transport: TransportKind,
    pub operation: AdapterOperation,
    pub body: RouteBodyMode,
    pub auth: RouteAuth,
    pub profile_gate_required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleRouteSpec {
    pub method: HttpMethod,
    pub path: &'static str,
    pub auth: RouteAuth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentToolRegistryRouteSpec {
    pub method: HttpMethod,
    pub path: &'static str,
    pub body: RouteBodyMode,
    pub auth: RouteAuth,
    pub profile_gate_required: bool,
}

#[cfg(feature = "server-std")]
const CONSOLE_CAPABILITY_SCHEMA: &str = "beetle-memory.console.capabilities.v1";

const ROUTES: &[RouteSpec] = &[
    RouteSpec {
        method: HttpMethod::Get,
        path: "/memory/profile/capabilities",
        transport: TransportKind::Http,
        operation: AdapterOperation::Capabilities,
        body: RouteBodyMode::None,
        auth: RouteAuth::TokenOrLoopback,
        profile_gate_required: true,
    },
    memory_post("/memory/write", AdapterOperation::Write),
    memory_post("/memory/finalize-turn", AdapterOperation::FinalizeTurn),
    memory_post("/memory/recall", AdapterOperation::Recall),
    memory_post("/memory/project", AdapterOperation::Project),
    memory_post("/memory/maintain", AdapterOperation::Maintain),
    memory_post("/memory/inspect", AdapterOperation::Inspect),
    memory_post("/memory/recover", AdapterOperation::Recover),
    memory_post("/memory/replay", AdapterOperation::Replay),
    memory_post("/memory/long-term/list", AdapterOperation::LongTermList),
    memory_post("/memory/long-term/detail", AdapterOperation::LongTermDetail),
    memory_post("/memory/long-term/mutate", AdapterOperation::LongTermMutate),
    memory_post(
        "/memory/long-term/policy/list",
        AdapterOperation::LongTermPolicyList,
    ),
    memory_post(
        "/memory/long-term/policy/detail",
        AdapterOperation::LongTermPolicyDetail,
    ),
    memory_post("/memory/long-term/policy", AdapterOperation::LongTermPolicy),
    memory_post(
        "/memory/evidence-documents/list",
        AdapterOperation::EvidenceDocumentList,
    ),
    memory_post(
        "/memory/evidence-documents/replace-logical",
        AdapterOperation::EvidenceDocumentReplaceLogical,
    ),
    memory_post(
        "/memory/transcript/attrs",
        AdapterOperation::TranscriptAttrWrite,
    ),
    memory_post(
        "/memory/conversations/list",
        AdapterOperation::ListConversations,
    ),
    memory_post(
        "/memory/conversations/create",
        AdapterOperation::CreateConversation,
    ),
    memory_post(
        "/memory/conversations/update",
        AdapterOperation::UpdateConversationMeta,
    ),
    memory_post(
        "/memory/transcript/timeline",
        AdapterOperation::QueryTranscriptTimeline,
    ),
    memory_post(
        "/memory/transcript/search",
        AdapterOperation::SearchTranscripts,
    ),
    memory_post(
        "/memory/transcript/compact",
        AdapterOperation::CompactConversation,
    ),
    memory_post(
        "/memory/transcript/export",
        AdapterOperation::ExportTranscript,
    ),
    memory_post(
        "/memory/transcript/turns/begin",
        AdapterOperation::BeginTurn,
    ),
    memory_post(
        "/memory/transcript/turns/append",
        AdapterOperation::AppendTurnItems,
    ),
    memory_post(
        "/memory/transcript/turns/finish",
        AdapterOperation::FinishTurn,
    ),
    memory_post(
        "/memory/transcript/turns/milestone",
        AdapterOperation::RecordWorkMilestone,
    ),
    memory_post(
        "/memory/transcript/turns/items",
        AdapterOperation::ReadTurnItemsPage,
    ),
    memory_post(
        "/memory/transcript/blobs/read",
        AdapterOperation::ReadTranscriptBlob,
    ),
];

const CONSOLE_ROUTES: &[ConsoleRouteSpec] = &[
    console_get("/console/overview"),
    console_get("/console/capabilities"),
    console_get("/console/workbench/api-map"),
    console_get("/console/workbench/report"),
    console_get("/console/skills"),
    console_post("/console/skills/detail"),
    console_patch("/console/skills"),
    console_patch("/console/skills/enabled"),
    console_post("/console/skills/retire"),
    console_get("/console/llm-gateway"),
    console_get("/console/governance-model"),
    console_patch("/console/governance-model"),
    console_post("/console/governance-model/test-connection"),
    console_post("/console/llm-gateway/smoke-checks/{id}/run"),
    console_get("/console/ollama-transparent/status"),
    console_post("/console/ollama-transparent/preflight"),
    console_post("/console/ollama-transparent/enable"),
    console_post("/console/ollama-transparent/disable"),
    console_post("/console/ollama-transparent/open-app"),
    console_get("/console/transports"),
    console_patch("/console/transports/{id}"),
    console_get("/console/devices"),
    console_post("/console/devices"),
    console_patch("/console/devices/{id}"),
    console_post("/console/devices/{id}/rotate-key"),
    console_get("/console/session"),
];

const AGENT_TOOL_REGISTRY_ROUTES: &[AgentToolRegistryRouteSpec] = &[
    agent_tool_registry_get("/agent-tool-registries"),
    agent_tool_registry_get("/agent-tool-registries/{id}"),
    agent_tool_registry_put("/agent-tool-registries/{id}"),
    agent_tool_registry_delete("/agent-tool-registries/{id}"),
];

const fn memory_post(path: &'static str, operation: AdapterOperation) -> RouteSpec {
    RouteSpec {
        method: HttpMethod::Post,
        path,
        transport: TransportKind::Http,
        operation,
        body: RouteBodyMode::Json,
        auth: RouteAuth::TokenOrLoopback,
        profile_gate_required: true,
    }
}

pub const fn route_specs() -> &'static [RouteSpec] {
    ROUTES
}

const fn console_get(path: &'static str) -> ConsoleRouteSpec {
    ConsoleRouteSpec {
        method: HttpMethod::Get,
        path,
        auth: RouteAuth::TokenOrLoopback,
    }
}

const fn console_post(path: &'static str) -> ConsoleRouteSpec {
    ConsoleRouteSpec {
        method: HttpMethod::Post,
        path,
        auth: RouteAuth::TokenOrLoopback,
    }
}

const fn console_patch(path: &'static str) -> ConsoleRouteSpec {
    ConsoleRouteSpec {
        method: HttpMethod::Patch,
        path,
        auth: RouteAuth::TokenOrLoopback,
    }
}

pub const fn console_route_specs() -> &'static [ConsoleRouteSpec] {
    CONSOLE_ROUTES
}

const fn agent_tool_registry_get(path: &'static str) -> AgentToolRegistryRouteSpec {
    AgentToolRegistryRouteSpec {
        method: HttpMethod::Get,
        path,
        body: RouteBodyMode::None,
        auth: RouteAuth::TokenOrLoopback,
        profile_gate_required: true,
    }
}

const fn agent_tool_registry_put(path: &'static str) -> AgentToolRegistryRouteSpec {
    AgentToolRegistryRouteSpec {
        method: HttpMethod::Put,
        path,
        body: RouteBodyMode::Json,
        auth: RouteAuth::TokenOrLoopback,
        profile_gate_required: true,
    }
}

const fn agent_tool_registry_delete(path: &'static str) -> AgentToolRegistryRouteSpec {
    AgentToolRegistryRouteSpec {
        method: HttpMethod::Delete,
        path,
        body: RouteBodyMode::None,
        auth: RouteAuth::TokenOrLoopback,
        profile_gate_required: true,
    }
}

pub const fn agent_tool_registry_route_specs() -> &'static [AgentToolRegistryRouteSpec] {
    AGENT_TOOL_REGISTRY_ROUTES
}

pub const fn invalid_json_error() -> AdapterErrorKey {
    AdapterErrorKey::InvalidJson
}

pub const fn unauthorized_error() -> AdapterErrorKey {
    AdapterErrorKey::Unauthorized
}

pub const fn forbidden_error() -> AdapterErrorKey {
    AdapterErrorKey::Forbidden
}

pub const fn duplicate_idempotency_error() -> AdapterErrorKey {
    AdapterErrorKey::Duplicated
}

pub const fn payload_too_large_error() -> AdapterErrorKey {
    AdapterErrorKey::PayloadTooLarge
}

#[cfg(feature = "server-std")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRuntimeRequest {
    pub method: HttpMethod,
    pub path: String,
    pub body: String,
    pub request_id: String,
    pub idempotency_key: String,
    pub audit_id: String,
    pub authorization: Option<String>,
}

#[cfg(feature = "server-std")]
impl HttpRuntimeRequest {
    pub fn get(path: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Get,
            path: path.into(),
            body: String::new(),
            request_id: String::new(),
            idempotency_key: String::new(),
            audit_id: String::new(),
            authorization: None,
        }
    }

    pub fn post_json(path: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Post,
            path: path.into(),
            body: body.into(),
            request_id: String::new(),
            idempotency_key: String::new(),
            audit_id: String::new(),
            authorization: None,
        }
    }

    pub fn put_json(path: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Put,
            path: path.into(),
            body: body.into(),
            request_id: String::new(),
            idempotency_key: String::new(),
            audit_id: String::new(),
            authorization: None,
        }
    }

    pub fn patch_json(path: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Patch,
            path: path.into(),
            body: body.into(),
            request_id: String::new(),
            idempotency_key: String::new(),
            audit_id: String::new(),
            authorization: None,
        }
    }

    pub fn delete(path: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Delete,
            path: path.into(),
            body: String::new(),
            request_id: String::new(),
            idempotency_key: String::new(),
            audit_id: String::new(),
            authorization: None,
        }
    }

    pub fn with_bearer_token(mut self, token: impl AsRef<str>) -> Self {
        self.authorization = Some(format!("Bearer {}", token.as_ref()));
        self
    }

    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = key.into();
        self
    }
}

#[cfg(feature = "server-std")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpConnectionTimeouts {
    pub read: Duration,
    pub write: Duration,
}

#[cfg(feature = "server-std")]
impl HttpConnectionTimeouts {
    pub fn new(read: Duration, write: Duration) -> bm_sdk::Result<Self> {
        if read.is_zero() || write.is_zero() {
            return Err(bm_sdk::Error::config(
                "http_listener_timeout",
                "HTTP read and write timeouts must be greater than zero",
            ));
        }
        Ok(Self { read, write })
    }
}

#[cfg(feature = "server-std")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRuntimeResponse {
    pub status_code: u16,
    pub body: String,
    pub budget_report_id: String,
}

#[cfg(feature = "server-std")]
fn acquire_runtime_budget_lease(runtime: &EntryRuntime) -> bm_sdk::Result<EntryRuntimeBudgetLease> {
    runtime.acquire_budget_lease()
}

#[cfg(feature = "server-std")]
fn bind_http_response_budget(
    mut response: HttpRuntimeResponse,
    report: &RuntimeBudgetReport,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    if response.body.len() > report.adapter_budget.http_body_max_bytes {
        return Err(bm_sdk::Error::config(
            "http_response_body",
            "HTTP response exceeds pinned runtime adapter budget",
        ));
    }
    response.budget_report_id.clone_from(&report.report_id);
    Ok(response)
}

#[cfg(feature = "server-std")]
#[derive(Clone, Copy, Default)]
pub struct HttpConsoleServices<'a> {
    pub ollama_transparent: Option<&'a dyn OllamaTransparentController>,
    pub governance_model_probe: Option<&'a dyn GovernanceModelConnectionProbe>,
    pub memory_event_store_paths: &'a [PathBuf],
}

#[cfg(feature = "server-std")]
impl<'a> HttpConsoleServices<'a> {
    pub const fn none() -> Self {
        Self {
            ollama_transparent: None,
            governance_model_probe: None,
            memory_event_store_paths: &[],
        }
    }

    pub const fn with_ollama_transparent(
        ollama_transparent: &'a dyn OllamaTransparentController,
    ) -> Self {
        Self {
            ollama_transparent: Some(ollama_transparent),
            governance_model_probe: None,
            memory_event_store_paths: &[],
        }
    }

    pub const fn with_memory_event_store_paths(
        mut self,
        memory_event_store_paths: &'a [PathBuf],
    ) -> Self {
        self.memory_event_store_paths = memory_event_store_paths;
        self
    }

    pub const fn with_governance_model_probe(
        mut self,
        governance_model_probe: &'a dyn GovernanceModelConnectionProbe,
    ) -> Self {
        self.governance_model_probe = Some(governance_model_probe);
        self
    }
}

#[cfg(feature = "server-std")]
pub fn handle_http_in_process_request(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    handle_http_in_process_request_with_console_services(
        runtime,
        request,
        AdapterRuntimeServices::none(),
        HttpConsoleServices::none(),
    )
}

#[cfg(feature = "server-std")]
pub fn handle_http_in_process_request_with_services(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
    services: AdapterRuntimeServices<'_>,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    handle_http_in_process_request_with_console_services(
        runtime,
        request,
        services,
        HttpConsoleServices::none(),
    )
}

#[cfg(feature = "server-std")]
pub fn handle_http_in_process_request_with_console(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
    console_services: HttpConsoleServices<'_>,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    handle_http_in_process_request_with_console_services(
        runtime,
        request,
        AdapterRuntimeServices::none(),
        console_services,
    )
}

#[cfg(feature = "server-std")]
pub fn handle_http_in_process_request_with_console_services(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
    services: AdapterRuntimeServices<'_>,
    console_services: HttpConsoleServices<'_>,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    let lease = acquire_runtime_budget_lease(runtime)?;
    let auth = resolve_in_process_http_auth(runtime, &request);
    let response = runtime.execute_with_budget_lease(&lease, || {
        handle_http_in_process_request_with_budget_lease(
            runtime,
            request,
            services,
            console_services,
            &lease,
            auth,
        )
    })?;
    bind_http_response_budget(response, lease.report())
}

#[cfg(feature = "server-std")]
fn handle_http_in_process_request_with_budget_lease(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
    services: AdapterRuntimeServices<'_>,
    console_services: HttpConsoleServices<'_>,
    lease: &EntryRuntimeBudgetLease,
    auth: EntryAuthDecision,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    let budget_report = lease.report();
    if request.body.len() > budget_report.adapter_budget.http_body_max_bytes {
        return Err(bm_sdk::Error::config(
            "http_body",
            "HTTP body exceeds runtime adapter budget",
        ));
    }
    if !auth.is_authenticated() {
        return Ok(unauthorized_http_response(&auth));
    }
    let principal = auth.principal_id();
    if principal.is_empty() {
        return Ok(unauthorized_http_response(&auth));
    }
    let request_identity =
        AdapterRequestIdentityOwner::new(TransportKind::Http, "bm-http-runtime", principal)
            .issue(
                (!request.idempotency_key.trim().is_empty())
                    .then_some(request.idempotency_key.as_str()),
            )
            .map_err(|error| bm_sdk::Error::config("http_request_identity", error.to_string()))?;
    if request.path.starts_with("/console/") {
        let required = if request.method == HttpMethod::Get {
            EntryOperationCapability::ConsoleRead
        } else {
            EntryOperationCapability::ConsoleWrite
        };
        if !auth.allows(required) {
            return Ok(forbidden_capability_response(required));
        }
        return handle_console_request(runtime, request, console_services);
    }
    let (route_path, _) = split_query_path(&request.path);
    if route_path == "/agent-tool-registries" || route_path.starts_with("/agent-tool-registries/") {
        let required = if request.method == HttpMethod::Get {
            EntryOperationCapability::ConsoleRead
        } else {
            EntryOperationCapability::ConsoleWrite
        };
        if !auth.allows(required) {
            return Ok(forbidden_capability_response(required));
        }
        let route_path = route_path.to_string();
        return handle_agent_tool_registry_request(runtime, request, route_path);
    }
    let route = route_specs()
        .iter()
        .find(|route| route.method == request.method && route.path == request.path)
        .copied()
        .ok_or_else(|| bm_sdk::Error::config("http_runtime", "unknown route"))?;
    let command = decode_json_adapter_command(route.operation, &request.body)?;
    let response = runtime.handle_with_budget_lease_and_services(
        EntryTransportContext::new(
            request_identity.request_id,
            route.transport,
            TransportMode::Server,
            route.operation,
            "http-runtime",
            "http_client",
            request_identity.mutation_operation_id.unwrap_or_default(),
            request_identity.audit_id,
            auth,
        ),
        command,
        services,
        lease,
    )?;
    if response.budget_report != *budget_report {
        return Err(bm_sdk::Error::config(
            "http_runtime_budget",
            "entry_response_budget_lease_identity_mismatch",
        ));
    }
    render_http_response(response.adapter)
}

#[cfg(feature = "server-std")]
fn resolve_in_process_http_auth(
    runtime: &EntryRuntime,
    request: &HttpRuntimeRequest,
) -> EntryAuthDecision {
    if runtime.uses_local_default_scope_policy() {
        runtime.authenticate_local_transport(EntryLocalTransport::InProcess, "http-in-process")
    } else {
        runtime.authenticate_remote_bearer(request.authorization.as_deref())
    }
}

#[cfg(feature = "server-std")]
fn unauthorized_http_response(auth: &EntryAuthDecision) -> HttpRuntimeResponse {
    json_response(
        401,
        json!({
            "status": "rejected",
            "error_key": AdapterErrorKey::Unauthorized.as_str(),
            "reason": auth.rejection_reason().unwrap_or("unauthenticated"),
        }),
    )
}

#[cfg(feature = "server-std")]
fn forbidden_capability_response(capability: EntryOperationCapability) -> HttpRuntimeResponse {
    json_response(
        403,
        json!({
            "status": "rejected",
            "error_key": AdapterErrorKey::Forbidden.as_str(),
            "reason": format!("principal lacks required capability: {}", capability.as_str()),
        }),
    )
}

#[cfg(feature = "server-std")]
fn forbidden_origin_response(reason: &str) -> HttpRuntimeResponse {
    json_response(
        403,
        json!({
            "status": "rejected",
            "error_key": AdapterErrorKey::Forbidden.as_str(),
            "reason": reason,
        }),
    )
}

#[cfg(feature = "server-std")]
pub fn serve_http_listener_once(
    runtime: &EntryRuntime,
    listener: &TcpListener,
    timeouts: HttpConnectionTimeouts,
) -> bm_sdk::Result<()> {
    serve_http_listener_once_with_console_services(
        runtime,
        listener,
        timeouts,
        HttpConsoleServices::none(),
    )
}

#[cfg(feature = "server-std")]
pub fn serve_http_listener_once_with_console_services(
    runtime: &EntryRuntime,
    listener: &TcpListener,
    timeouts: HttpConnectionTimeouts,
    console_services: HttpConsoleServices<'_>,
) -> bm_sdk::Result<()> {
    validate_http_listener_security(runtime, listener)?;
    let mut stream = EntryAcceptedTcpStream::accept(listener)
        .map_err(|err| bm_sdk::Error::config("http_listener_accept", err.to_string()))?;
    configure_http_stream_timeouts(&stream, timeouts)?;
    serve_http_accepted_stream(runtime, &mut stream, console_services)
}

#[cfg(feature = "server-std")]
pub fn validate_http_listener_security(
    runtime: &EntryRuntime,
    listener: &TcpListener,
) -> bm_sdk::Result<()> {
    let local_addr = listener
        .local_addr()
        .map_err(|error| bm_sdk::Error::config("http_listener_addr", error.to_string()))?;
    validate_http_bind_security(runtime, local_addr)
}

#[cfg(feature = "server-std")]
pub fn validate_http_bind_security(
    runtime: &EntryRuntime,
    local_addr: SocketAddr,
) -> bm_sdk::Result<()> {
    if !local_addr.ip().is_loopback() && !runtime.has_bearer_verifier() {
        return Err(bm_sdk::Error::config(
            "http_listener_auth",
            "non-loopback HTTP bind requires a configured bearer verifier",
        ));
    }
    Ok(())
}

#[cfg(feature = "server-std")]
fn configure_http_stream_timeouts(
    stream: &EntryAcceptedTcpStream,
    timeouts: HttpConnectionTimeouts,
) -> bm_sdk::Result<()> {
    stream
        .set_read_timeout(Some(timeouts.read))
        .map_err(|error| bm_sdk::Error::config("http_read_timeout", error.to_string()))?;
    stream
        .set_write_timeout(Some(timeouts.write))
        .map_err(|error| bm_sdk::Error::config("http_write_timeout", error.to_string()))
}

#[cfg(feature = "server-std")]
pub fn serve_http_accepted_stream(
    runtime: &EntryRuntime,
    stream: &mut EntryAcceptedTcpStream,
    console_services: HttpConsoleServices<'_>,
) -> bm_sdk::Result<()> {
    let lease = acquire_runtime_budget_lease(runtime)?;
    let budget_report = lease.report();
    let ingress = read_authorized_http_request(
        stream,
        EntryHttpIngressLimits::new(
            budget_report.adapter_budget.http_header_max_bytes,
            budget_report.adapter_budget.http_body_max_bytes,
        )
        .map_err(|error| bm_sdk::Error::config("http_ingress", error.to_string()))?,
        |accepted, head| {
            ensure_loopback_origin(head)?;
            let required = http_head_required_capability(head)?;
            let auth = runtime.authenticate_accepted_tcp_stream(
                accepted,
                head.header("authorization"),
                "http-loopback",
            );
            EntryHttpAuthorization::require(auth, required)
        },
    );
    let ingress = match ingress {
        Ok(ingress) => ingress,
        Err(error) if error.kind() == EntryHttpIngressErrorKind::Unauthorized => {
            let auth = error.auth_decision().ok_or_else(|| {
                bm_sdk::Error::config("http_auth", "missing ingress auth decision")
            })?;
            let response =
                bind_http_response_budget(unauthorized_http_response(auth), budget_report)?;
            return write_http_rejection_response(stream, response);
        }
        Err(error) if error.kind() == EntryHttpIngressErrorKind::Forbidden => {
            let body = if let Some(capability) = error.required_capability() {
                forbidden_capability_response(capability)
            } else {
                forbidden_origin_response(error.message())
            };
            let response = bind_http_response_budget(body, budget_report)?;
            return write_http_rejection_response(stream, response);
        }
        Err(error) => return Err(map_http_ingress_error(error)),
    };
    let request = http_runtime_request_from_ingress(ingress)?;
    let auth = request.1;
    let request = request.0;
    let is_console_mapped = is_console_error_mapped_path(&request.path);
    let response = runtime.execute_with_budget_lease(&lease, || {
        handle_http_in_process_request_with_budget_lease(
            runtime,
            request,
            AdapterRuntimeServices::none(),
            console_services,
            &lease,
            auth,
        )
    });
    let response = match response {
        Ok(response) => response,
        Err(error) if is_console_mapped => console_typed_error_response(error)?,
        Err(error) => return Err(error),
    };
    let response = bind_http_response_budget(response, budget_report)?;
    write_http_response(stream, response)
}

#[cfg(feature = "server-std")]
fn map_http_ingress_error(error: bm_entry::EntryHttpIngressError) -> bm_sdk::Error {
    let stage = if error.kind() == EntryHttpIngressErrorKind::PayloadTooLarge
        || error.message().contains("content-length")
        || error.message().contains("HTTP body")
    {
        "http_body"
    } else {
        "http_headers"
    };
    bm_sdk::Error::config(stage, error.to_string())
}

#[cfg(feature = "server-std")]
fn http_runtime_request_from_ingress(
    ingress: bm_entry::EntryAuthorizedHttpRequest,
) -> bm_sdk::Result<(HttpRuntimeRequest, EntryAuthDecision)> {
    let (head, body_bytes, auth) = ingress.into_parts();
    let method = parse_http_method(head.method())?;
    let headers = head.headers();
    let content_length = head.content_length();
    if matches!(
        method,
        HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch
    ) && !headers.contains_key("content-length")
    {
        return Err(bm_sdk::Error::config(
            "http_body",
            "content-length is required for request bodies",
        ));
    }
    if matches!(method, HttpMethod::Get | HttpMethod::Delete) && content_length != 0 {
        return Err(bm_sdk::Error::config(
            "http_body",
            "GET and DELETE requests must not carry a body",
        ));
    }
    if matches!(
        method,
        HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch
    ) && headers
        .get("content-type")
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        != Some("application/json")
    {
        return Err(bm_sdk::Error::config(
            "http_headers",
            "request body requires application/json content-type",
        ));
    }

    let body = String::from_utf8(body_bytes)
        .map_err(|err| bm_sdk::Error::config("http_body", err.to_string()))?;

    Ok((
        HttpRuntimeRequest {
            method,
            path: head.target().to_string(),
            body,
            request_id: String::new(),
            idempotency_key: headers
                .get("x-idempotency-key")
                .cloned()
                .unwrap_or_default(),
            audit_id: String::new(),
            authorization: headers.get("authorization").cloned(),
        },
        auth,
    ))
}

#[cfg(feature = "server-std")]
fn parse_http_method(method: &str) -> bm_sdk::Result<HttpMethod> {
    match method {
        "GET" => Ok(HttpMethod::Get),
        "PUT" => Ok(HttpMethod::Put),
        "POST" => Ok(HttpMethod::Post),
        "PATCH" => Ok(HttpMethod::Patch),
        "DELETE" => Ok(HttpMethod::Delete),
        other => Err(bm_sdk::Error::config(
            "http_headers",
            format!("unsupported HTTP method: {other}"),
        )),
    }
}

#[cfg(feature = "server-std")]
fn http_head_required_capability(
    head: &EntryHttpRequestHead,
) -> Result<EntryOperationCapability, bm_entry::EntryHttpIngressError> {
    let method = parse_http_method(head.method())
        .map_err(|error| bm_entry::EntryHttpIngressError::invalid_request(error.to_string()))?;
    let (route_path, _) = split_query_path(head.target());
    if route_path.starts_with("/console/") {
        return Ok(if method == HttpMethod::Get {
            EntryOperationCapability::ConsoleRead
        } else {
            EntryOperationCapability::ConsoleWrite
        });
    }
    if route_path == "/agent-tool-registries" || route_path.starts_with("/agent-tool-registries/") {
        return Ok(if method == HttpMethod::Get {
            EntryOperationCapability::ConsoleRead
        } else {
            EntryOperationCapability::ConsoleWrite
        });
    }
    route_specs()
        .iter()
        .find(|route| route.method == method && route.path == head.target())
        .map(|route| EntryOperationCapability::for_adapter_operation(route.operation))
        .ok_or_else(|| bm_entry::EntryHttpIngressError::invalid_request("unknown HTTP route"))
}

#[cfg(feature = "server-std")]
fn write_http_response(
    stream: &mut impl Write,
    response: HttpRuntimeResponse,
) -> bm_sdk::Result<()> {
    bm_entry::write_http_response(
        stream,
        bm_entry::EntryHttpResponse::json(response.status_code, response.body.as_bytes())
            .with_budget_report_id(Some(response.budget_report_id.as_str())),
    )
    .map_err(|err| bm_sdk::Error::config("http_write", err.to_string()))
}

#[cfg(feature = "server-std")]
fn write_http_rejection_response(
    stream: &mut EntryAcceptedTcpStream,
    response: HttpRuntimeResponse,
) -> bm_sdk::Result<()> {
    bm_entry::write_http_rejection_and_close(
        stream,
        bm_entry::EntryHttpResponse::json(response.status_code, response.body.as_bytes())
            .with_budget_report_id(Some(response.budget_report_id.as_str())),
    )
    .map_err(|error| bm_sdk::Error::config("http_rejection_close", error.to_string()))
}

#[cfg(feature = "server-std")]
fn handle_agent_tool_registry_request(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
    route_path: String,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    match (request.method, route_path.as_str()) {
        (HttpMethod::Get, "/agent-tool-registries") => {
            let registries = runtime.agent_tool_registries();
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "registries": registries,
                    "report": runtime.agent_tool_registry_report()?,
                }),
            ))
        }
        (HttpMethod::Get, path) if route_pattern_matches("/agent-tool-registries/{id}", path) => {
            let registry_id =
                percent_decode_path_segment(trim_suffix_path(path, "/agent-tool-registries/"));
            match runtime.agent_tool_registry(&registry_id) {
                Some(registry) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "registry": registry,
                        "report": runtime.agent_tool_registry_report()?,
                    }),
                )),
                None => Ok(not_found("agent tool registry not found")),
            }
        }
        (HttpMethod::Put, path) if route_pattern_matches("/agent-tool-registries/{id}", path) => {
            let registry_id =
                percent_decode_path_segment(trim_suffix_path(path, "/agent-tool-registries/"));
            let registry: AgentToolRegistrySnapshot = parse_console_json(&request.body)?;
            if registry.registry_id != registry_id {
                return Ok(json_response(
                    422,
                    json!({
                        "status": "rejected",
                        "error_key": "RuntimeRejected",
                        "reason": "agent tool registry path id does not match payload registry_id",
                    }),
                ));
            }
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "registry": registry,
                    "report": runtime.upsert_agent_tool_registry(registry)?,
                }),
            ))
        }
        (HttpMethod::Delete, path)
            if route_pattern_matches("/agent-tool-registries/{id}", path) =>
        {
            let registry_id =
                percent_decode_path_segment(trim_suffix_path(path, "/agent-tool-registries/"));
            match runtime.delete_agent_tool_registry(&registry_id)? {
                Some(report) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "deleted": registry_id,
                        "report": report,
                    }),
                )),
                None => Ok(not_found("agent tool registry not found")),
            }
        }
        _ if route_path == "/agent-tool-registries"
            || route_pattern_matches("/agent-tool-registries/{id}", &route_path) =>
        {
            Ok(json_response(
                405,
                json!({
                    "status": "rejected",
                    "error_key": "UnsupportedOperation",
                    "reason": "agent tool registry method is not allowed for route",
                }),
            ))
        }
        _ => Ok(not_found("agent tool registry route not found")),
    }
}

#[cfg(feature = "server-std")]
fn handle_console_request(
    runtime: &EntryRuntime,
    request: HttpRuntimeRequest,
    services: HttpConsoleServices<'_>,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    let (route_path, query_string) = split_query_path(&request.path);
    match (request.method, route_path) {
        (HttpMethod::Get, "/console/overview") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "overview": runtime.console_overview_with_event_store_paths(
                    services.memory_event_store_paths,
                )?,
            }),
        )),
        (HttpMethod::Get, "/console/capabilities") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "capabilities": console_capabilities(services),
            }),
        )),
        (HttpMethod::Get, "/console/workbench/api-map") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "workbench": runtime.console_workbench_api_map(),
            }),
        )),
        (HttpMethod::Get, "/console/workbench/report") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "workbenchReport": runtime.console_workbench_report(),
            }),
        )),
        (HttpMethod::Get, "/console/transports") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "transports": runtime.console_transports(),
            }),
        )),
        (HttpMethod::Get, "/console/llm-gateway") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "llmGateway": runtime.console_llm_gateway(),
            }),
        )),
        (HttpMethod::Get, "/console/governance-model") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "governanceModel": runtime.console_governance_model(),
            }),
        )),
        (HttpMethod::Patch, "/console/governance-model") => {
            let payload: bm_entry::EntryGovernanceModelConfigUpdate =
                parse_console_json(&request.body)?;
            match runtime.console_update_governance_model(payload) {
                Ok(binding) => Ok(json_response(
                    200,
                    json!({"status": "accepted", "governanceModel": binding}),
                )),
                Err(error) => governance_model_config_error_response(error),
            }
        }
        (HttpMethod::Post, "/console/governance-model/test-connection") => {
            let probe = services.governance_model_probe.ok_or_else(|| {
                bm_sdk::Error::config(
                    "governance_model_probe",
                    "governance model connection probe is unavailable",
                )
            })?;
            let plan = runtime.console_governance_model_probe_plan()?;
            let report = probe.probe(&plan)?;
            Ok(json_response(
                200,
                json!({"status": "accepted", "result": report}),
            ))
        }
        (HttpMethod::Get, "/console/ollama-transparent/status") => {
            let controller = require_ollama_transparent_controller(services)?;
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "ollamaTransparent": controller.status().map_err(map_transparent_error)?,
                }),
            ))
        }
        (HttpMethod::Post, "/console/ollama-transparent/preflight") => {
            let controller = require_ollama_transparent_controller(services)?;
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "preflight": controller.preflight().map_err(map_transparent_error)?,
                }),
            ))
        }
        (HttpMethod::Post, "/console/ollama-transparent/enable") => {
            let controller = require_ollama_transparent_controller(services)?;
            let payload: EnableOllamaTransparentRequest = parse_console_json(&request.body)?;
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "transition": controller.enable(payload).map_err(map_transparent_error)?,
                }),
            ))
        }
        (HttpMethod::Post, "/console/ollama-transparent/disable") => {
            let controller = require_ollama_transparent_controller(services)?;
            let payload: DisableOllamaTransparentRequest = parse_console_json(&request.body)?;
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "transition": controller.disable(payload).map_err(map_transparent_error)?,
                }),
            ))
        }
        (HttpMethod::Post, "/console/ollama-transparent/open-app") => {
            let controller = require_ollama_transparent_controller(services)?;
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "action": controller.open_app().map_err(map_transparent_error)?,
                }),
            ))
        }
        (HttpMethod::Post, path)
            if path.starts_with("/console/llm-gateway/smoke-checks/") && path.ends_with("/run") =>
        {
            let raw_id = trim_suffix_path(path, "/console/llm-gateway/smoke-checks/")
                .strip_suffix("/run")
                .unwrap_or("")
                .trim_matches('/');
            let id = percent_decode_path_segment(raw_id);
            if id.is_empty() {
                return Ok(not_found("console llm gateway smoke check not found"));
            }
            match runtime.console_run_llm_gateway_smoke_check(&id) {
                Some(result) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "result": result,
                    }),
                )),
                None => Ok(not_found("console llm gateway smoke check not found")),
            }
        }
        (HttpMethod::Get, "/console/devices") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "devices": runtime.console_devices(),
            }),
        )),
        (HttpMethod::Get, "/console/session") => Ok(json_response(
            200,
            json!({
                "status": "accepted",
                "session": runtime.console_session(),
            }),
        )),
        (HttpMethod::Get, "/console/skills") => {
            let skills = runtime.console_skills(query_param(query_string, "query"))?;
            Ok(json_response(
                200,
                json!({
                    "status": "accepted",
                    "skills": skills,
                }),
            ))
        }
        (HttpMethod::Post, "/console/skills/detail") => {
            let locator: RuntimeSkillOwnerLocator = parse_console_json(&request.body)?;
            match runtime.console_skill_detail(locator) {
                Ok(skill) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "skill": skill,
                    }),
                )),
                Err(error) => console_typed_error_response(error),
            }
        }
        (HttpMethod::Patch, "/console/skills/enabled") => {
            let payload: EntryConsoleSkillSetEnabled = parse_console_json(&request.body)?;
            match runtime.console_set_skill_enabled(payload) {
                Ok(mutation) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "mutation": mutation,
                    }),
                )),
                Err(error) => console_typed_error_response(error),
            }
        }
        (HttpMethod::Patch, "/console/skills") => {
            let payload: EntryConsoleRuntimeSkillEdit = parse_console_json(&request.body)?;
            match runtime.console_edit_runtime_skill(payload) {
                Ok(mutation) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "mutation": mutation,
                    }),
                )),
                Err(error) => console_typed_error_response(error),
            }
        }
        (HttpMethod::Post, "/console/skills/retire") => {
            let locator: RuntimeSkillOwnerLocator = parse_console_json(&request.body)?;
            match runtime.console_retire_skill(locator) {
                Ok(mutation) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "mutation": mutation,
                    }),
                )),
                Err(error) => console_typed_error_response(error),
            }
        }
        (HttpMethod::Post, "/console/devices") => {
            let payload: EntryConsoleDeviceCreate = parse_console_json(&request.body)?;
            match runtime.console_add_device(payload) {
                Ok(report) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "device": report.device,
                        "appKeyOnce": report.app_key_once,
                    }),
                )),
                Err("cryptographic random generator unavailable") => Ok(json_response(
                    500,
                    json!({
                        "status": "rejected",
                        "error_key": "RuntimeRejected",
                        "reason": "console device key generation failed",
                    }),
                )),
                Err(reason) => Ok(json_response(
                    422,
                    json!({
                        "status": "rejected",
                        "error_key": "RuntimeRejected",
                        "reason": reason,
                    }),
                )),
            }
        }
        (HttpMethod::Patch, path) if path.starts_with("/console/transports/") => {
            let id = percent_decode_path_segment(trim_suffix_path(path, "/console/transports/"));
            let payload: EntryConsoleTransportUpdate = parse_console_json(&request.body)?;
            match runtime.console_update_transport(&id, payload) {
                Ok(transport) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "transport": transport,
                    }),
                )),
                Err(error) => console_typed_error_response(error),
            }
        }
        (HttpMethod::Patch, path) if path.starts_with("/console/devices/") => {
            let device_id =
                percent_decode_path_segment(trim_suffix_path(path, "/console/devices/"));
            let payload: EntryConsoleDeviceUpdate = parse_console_json(&request.body)?;
            match runtime.console_update_device(&device_id, payload) {
                Ok(device) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "device": device,
                    }),
                )),
                Err(error) if error.class() == Some(bm_sdk::ErrorClass::NotFound) => {
                    Ok(not_found("console device not found"))
                }
                Err(error) => console_typed_error_response(error),
            }
        }
        (HttpMethod::Post, path)
            if path.starts_with("/console/devices/") && path.ends_with("/rotate-key") =>
        {
            let raw_device_id = path
                .strip_prefix("/console/devices/")
                .and_then(|value| value.strip_suffix("/rotate-key"))
                .map(|value| value.trim_matches('/'))
                .unwrap_or_default();
            let device_id = percent_decode_path_segment(raw_device_id);
            match runtime.console_rotate_device_key(&device_id) {
                Ok(Some(report)) => Ok(json_response(
                    200,
                    json!({
                        "status": "accepted",
                        "device": report.device,
                        "appKeyOnce": report.app_key_once,
                    }),
                )),
                Ok(None) => Ok(not_found("console device not found")),
                Err(_) => Ok(json_response(
                    500,
                    json!({
                        "status": "rejected",
                        "error_key": "RuntimeRejected",
                        "reason": "console device key generation failed",
                    }),
                )),
            }
        }
        _ if is_known_console_path(route_path) => Ok(json_response(
            405,
            json!({
                "status": "rejected",
                "error_key": "UnsupportedOperation",
                "reason": "console method is not allowed for route",
            }),
        )),
        _ => Ok(not_found("console route not found")),
    }
}

#[cfg(feature = "server-std")]
fn parse_console_json<T: serde::de::DeserializeOwned>(body: &str) -> bm_sdk::Result<T> {
    serde_json::from_str(body)
        .map_err(|error| bm_sdk::Error::invalid_input("console_json", error.to_string()))
}

#[cfg(feature = "server-std")]
pub fn is_console_error_mapped_path(path: &str) -> bool {
    let (route_path, _) = split_query_path(path);
    route_path.starts_with("/console/")
        || route_path == "/agent-tool-registries"
        || route_path.starts_with("/agent-tool-registries/")
}

#[cfg(feature = "server-std")]
fn console_capabilities(services: HttpConsoleServices<'_>) -> serde_json::Value {
    let ollama_transparent_app_visible = services.ollama_transparent.is_some();
    json!({
        "schema": CONSOLE_CAPABILITY_SCHEMA,
        "features": {
            "ollamaTransparentApp": {
                "id": "ollamaTransparentApp",
                "visible": ollama_transparent_app_visible,
                "available": ollama_transparent_app_visible,
                "owner": if ollama_transparent_app_visible { "desktop-shell" } else { "unsupported-shell" },
                "reason": if ollama_transparent_app_visible { serde_json::Value::Null } else { json!("DesktopShellOnly") },
                "routes": if ollama_transparent_app_visible {
                    json!({
                        "status": "/console/ollama-transparent/status",
                        "enable": "/console/ollama-transparent/enable",
                        "disable": "/console/ollama-transparent/disable",
                        "openApp": "/console/ollama-transparent/open-app"
                    })
                } else {
                    json!({})
                }
            }
        }
    })
}

#[cfg(feature = "server-std")]
fn require_ollama_transparent_controller(
    services: HttpConsoleServices<'_>,
) -> bm_sdk::Result<&dyn OllamaTransparentController> {
    services.ollama_transparent.ok_or_else(|| {
        bm_sdk::Error::config(
            "console_ollama_transparent",
            "ollama transparent controller is not configured",
        )
    })
}

#[cfg(feature = "server-std")]
fn map_transparent_error(error: bm_ollama_transparent::OllamaTransparentError) -> bm_sdk::Error {
    bm_sdk::Error::config(
        "console_ollama_transparent",
        format!("{}: {}", error.key().as_str(), error.message()),
    )
}

#[cfg(feature = "server-std")]
fn route_pattern_matches(pattern: &str, path: &str) -> bool {
    if pattern == path {
        return true;
    }
    let Some(prefix) = pattern.strip_suffix("/{id}") else {
        return false;
    };
    let Some(id) = path
        .strip_prefix(prefix)
        .and_then(|value| value.strip_prefix('/'))
    else {
        return false;
    };
    !id.trim().is_empty() && !id.contains('/')
}

#[cfg(feature = "server-std")]
fn trim_suffix_path<'a>(path: &'a str, prefix: &str) -> &'a str {
    path.strip_prefix(prefix).unwrap_or(path).trim_matches('/')
}

#[cfg(feature = "server-std")]
fn split_query_path(path: &str) -> (&str, Option<&str>) {
    path.split_once('?')
        .map(|(route, query)| (route, Some(query)))
        .unwrap_or((path, None))
}

#[cfg(feature = "server-std")]
fn query_param(query_string: Option<&str>, key: &str) -> Option<String> {
    let query_string = query_string?;
    query_string.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name != key {
            return None;
        }
        let decoded = percent_decode_query(value);
        (!decoded.trim().is_empty()).then_some(decoded)
    })
}

#[cfg(feature = "server-std")]
fn is_known_console_path(path: &str) -> bool {
    matches!(
        path,
        "/console/overview"
            | "/console/capabilities"
            | "/console/workbench/api-map"
            | "/console/workbench/report"
            | "/console/skills"
            | "/console/llm-gateway"
            | "/console/ollama-transparent/status"
            | "/console/ollama-transparent/preflight"
            | "/console/ollama-transparent/enable"
            | "/console/ollama-transparent/disable"
            | "/console/ollama-transparent/open-app"
            | "/console/transports"
            | "/console/devices"
            | "/console/session"
            | "/console/governance-model"
            | "/console/governance-model/test-connection"
    ) || path.starts_with("/console/skills/")
        || path.starts_with("/console/llm-gateway/smoke-checks/")
        || path.starts_with("/console/transports/")
        || path.starts_with("/console/devices/")
}

#[cfg(feature = "server-std")]
fn not_found(reason: &str) -> HttpRuntimeResponse {
    json_response(
        404,
        json!({
            "status": "rejected",
            "error_key": "NotFound",
            "reason": reason,
        }),
    )
}

#[cfg(feature = "server-std")]
pub fn console_error_to_http_response(error: bm_sdk::Error) -> HttpRuntimeResponse {
    if let bm_sdk::Error::CapabilityUnavailable {
        capability, reason, ..
    } = &error
    {
        let (status_code, error_key) = match reason {
            bm_sdk::CapabilityUnavailableReason::ForbiddenByPrivacyPolicy
            | bm_sdk::CapabilityUnavailableReason::PermissionDenied => (403, "Forbidden"),
            bm_sdk::CapabilityUnavailableReason::ForbiddenByProfile
            | bm_sdk::CapabilityUnavailableReason::UncompiledFeature
            | bm_sdk::CapabilityUnavailableReason::DisabledByPolicy => {
                (422, "UnsupportedOperation")
            }
        };
        return json_response(
            status_code,
            json!({
                "status": "rejected",
                "error_key": error_key,
                "capability": capability,
                "reason": reason.as_str(),
            }),
        );
    }
    match error.class() {
        Some(bm_sdk::ErrorClass::InvalidInput) if error.stage() == "console_json" => json_response(
            400,
            json!({
                "status": "rejected",
                "error_key": AdapterErrorKey::InvalidJson.as_str(),
                "reason": "invalid JSON request body",
            }),
        ),
        Some(bm_sdk::ErrorClass::InvalidInput) if error.stage() == "console_transport" => {
            let msg = error.to_string();
            let reason = if msg.contains("at least one of enabled or endpoint is required") {
                "at least one of enabled or endpoint is required"
            } else {
                "invalid console transport endpoint"
            };
            json_response(
                400,
                json!({
                    "status": "rejected",
                    "error_key": "InvalidInput",
                    "reason": reason,
                }),
            )
        }
        Some(bm_sdk::ErrorClass::NotFound) if error.stage() == "console_transport" => {
            not_found("console transport not found")
        }
        _ if error.stage() == "console_transport_readonly" => json_response(
            422,
            json!({
                "status": "rejected",
                "error_key": "UnsupportedOperation",
                "reason": "console transport is not editable",
            }),
        ),
        Some(bm_sdk::ErrorClass::InvalidInput) if error.stage() == "console_device" => {
            json_response(
                422,
                json!({
                    "status": "rejected",
                    "error_key": "InvalidInput",
                    "reason": error.to_string(),
                }),
            )
        }
        Some(bm_sdk::ErrorClass::InvalidInput) if error.stage() == "entry_governance_model" => {
            json_response(
                422,
                json!({
                    "status": "rejected",
                    "error_key": "InvalidGovernanceModelConfig",
                    "reason": error.to_string(),
                }),
            )
        }
        Some(bm_sdk::ErrorClass::InvalidInput) => json_response(
            422,
            json!({
                "status": "rejected",
                "error_key": "RuntimeRejected",
            }),
        ),
        Some(bm_sdk::ErrorClass::NotFound) => json_response(
            404,
            json!({
                "status": "rejected",
                "error_key": "RuntimeRejected",
            }),
        ),
        Some(bm_sdk::ErrorClass::Conflict) => json_response(
            409,
            json!({
                "status": "rejected",
                "error_key": "RuntimeRejected",
            }),
        ),
        _ if error.stage() == "console_ollama_transparent" => {
            let msg = error.to_string();
            let (status_code, error_key, reason) =
                if msg.contains("ollama transparent controller is not configured") {
                    (
                        422,
                        "UnsupportedOperation",
                        "ollama_transparent_controller_unavailable",
                    )
                } else if msg.contains("invalid_config:") {
                    (422, "InvalidInput", "invalid_config")
                } else if msg.contains("preflight_rejected:") {
                    (422, "PreflightRejected", "preflight_rejected")
                } else if msg.contains("unsupported:") {
                    (422, "UnsupportedOperation", "unsupported")
                } else if msg.contains("transition_lease_failed:") {
                    (409, "TransitionLeaseFailed", "transition_lease_failed")
                } else if msg.contains("port_inspection_failed:") {
                    (500, "PortInspectionFailed", "port_inspection_failed")
                } else if msg.contains("runner_install_failed:") {
                    (500, "RunnerInstallFailed", "runner_install_failed")
                } else if msg.contains("process_action_failed:") {
                    let sub_reason = if msg.contains("managed_upstream") {
                        "process_action_failed:managed_upstream_api"
                    } else if msg.contains("public_front") {
                        "process_action_failed:public_front_api"
                    } else {
                        "process_action_failed"
                    };
                    (502, "ProcessActionFailed", sub_reason)
                } else {
                    (500, "RuntimeRejected", "ollama_transparent_failed")
                };
            json_response(
                status_code,
                json!({
                    "status": "rejected",
                    "error_key": error_key,
                    "reason": reason,
                }),
            )
        }
        _ if error.stage() == "agent_tool_registry" => {
            let msg = error.to_string();
            if msg.contains("agent_tool_registry_forbidden_by_profile") {
                json_response(
                    422,
                    json!({
                        "status": "rejected",
                        "error_key": "UnsupportedOperation",
                        "reason": "agent_tool_registry_forbidden_by_profile",
                    }),
                )
            } else {
                let reason = [
                    "agent_tool_registry_fingerprint_mismatch",
                    "agent_tool_registry_id_noncanonical",
                    "agent_tool_registry_scope_noncanonical",
                    "agent_tool_id_noncanonical",
                    "agent_tool_id_duplicate",
                    "agent_tool_schema_fingerprint_noncanonical",
                ]
                .into_iter()
                .find(|code| msg.contains(code))
                .unwrap_or("invalid agent tool registry");
                json_response(
                    422,
                    json!({
                        "status": "rejected",
                        "error_key": "RuntimeRejected",
                        "reason": reason,
                    }),
                )
            }
        }
        _ if error.stage() == "entry_governance_model" => {
            let msg = error.to_string();
            let safe_reason = if msg.contains("is not configured") {
                "memory governance model is not configured"
            } else if msg.contains("is disabled") {
                "memory governance model is disabled"
            } else {
                "memory governance model is not ready"
            };
            json_response(
                422,
                json!({
                    "status": "rejected",
                    "error_key": "GovernanceModelNotReady",
                    "reason": safe_reason,
                }),
            )
        }
        _ if matches!(
            error.stage(),
            "governance_model_probe"
                | "governance_model_http"
                | "governance_model_http_read"
                | "governance_model_http_budget"
                | "governance_model_response"
                | "governance_model_credential"
        ) =>
        {
            json_response(
                502,
                json!({
                    "status": "rejected",
                    "error_key": "GovernanceModelProbeFailed",
                    "reason": format!("governance model probe failed ({})", error.stage()),
                }),
            )
        }
        _ => json_response(
            500,
            json!({
                "status": "rejected",
                "error_key": "RuntimeRejected",
            }),
        ),
    }
}

#[cfg(feature = "server-std")]
fn console_typed_error_response(error: bm_sdk::Error) -> bm_sdk::Result<HttpRuntimeResponse> {
    Ok(console_error_to_http_response(error))
}

#[cfg(feature = "server-std")]
fn governance_model_config_error_response(
    error: bm_sdk::Error,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    if error.class() == Some(bm_sdk::ErrorClass::InvalidInput) {
        return Ok(json_response(
            422,
            json!({
                "status": "rejected",
                "error_key": "InvalidGovernanceModelConfig",
                "reason": error.to_string(),
            }),
        ));
    }
    console_typed_error_response(error)
}

#[cfg(feature = "server-std")]
fn json_response(status_code: u16, body: serde_json::Value) -> HttpRuntimeResponse {
    HttpRuntimeResponse {
        status_code,
        body: body.to_string(),
        budget_report_id: String::new(),
    }
}

#[cfg(feature = "server-std")]
fn render_http_response(
    response: AdapterResponse<AdapterSdkReport>,
) -> bm_sdk::Result<HttpRuntimeResponse> {
    Ok(match response {
        AdapterResponse::Accepted {
            report, receipt, ..
        } => HttpRuntimeResponse {
            status_code: 200,
            body: report.render_accepted_json(receipt.as_ref())?.to_string(),
            budget_report_id: String::new(),
        },
        AdapterResponse::Rejected {
            error_key, reason, ..
        } => HttpRuntimeResponse {
            status_code: match error_key {
                AdapterErrorKey::Unauthorized => 401,
                AdapterErrorKey::Forbidden => 403,
                AdapterErrorKey::PayloadTooLarge => 413,
                AdapterErrorKey::InvalidJson => 400,
                AdapterErrorKey::Duplicated | AdapterErrorKey::MutationOperationConflict => 409,
                AdapterErrorKey::OperationMismatch
                | AdapterErrorKey::RuntimeBindingMismatch
                | AdapterErrorKey::MutationOperationIdRequired
                | AdapterErrorKey::UnsupportedOperation
                | AdapterErrorKey::RuntimeRejected => 422,
            },
            body: json!({
                "status": "rejected",
                "error_key": error_key.as_str(),
                "reason": reason,
            })
            .to_string(),
            budget_report_id: String::new(),
        },
        AdapterResponse::Queued { queue, .. } => HttpRuntimeResponse {
            status_code: 202,
            body: json!({ "status": "queued", "queue": queue }).to_string(),
            budget_report_id: String::new(),
        },
        AdapterResponse::Replayed {
            mutation_operation_id,
            receipt,
            ..
        } => HttpRuntimeResponse {
            status_code: 200,
            body: json!({ "status": "replayed", "mutation_operation_id": mutation_operation_id, "receipt": receipt }).to_string(),
            budget_report_id: String::new(),
        },
    })
}

#[cfg(all(test, feature = "server-std"))]
mod tests {
    use super::query_param;

    #[test]
    fn query_param_decodes_percent_encoding_plus_and_utf8() {
        assert_eq!(
            query_param(Some("query=hello+world%20foo%2Fbar"), "query").as_deref(),
            Some("hello world foo/bar")
        );
        assert_eq!(
            query_param(Some("query=%E4%B8%AD%E6%96%87+%E8%AE%B0%E5%BF%86"), "query").as_deref(),
            Some("中文 记忆")
        );
        assert_eq!(
            query_param(Some("query=%ZZtrailing%"), "query").as_deref(),
            Some("%ZZtrailing%")
        );
        assert_eq!(query_param(Some("query=%20%20"), "query"), None);
        assert_eq!(query_param(Some("query=+++"), "query"), None);
        assert_eq!(
            query_param(Some("other=1&query=ok"), "query").as_deref(),
            Some("ok")
        );
    }
}
