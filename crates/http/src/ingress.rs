use std::io::Write;
use std::net::{SocketAddr, TcpListener};

use bm_adapter::{AdapterErrorKey, AdapterRuntimeServices};
use bm_entry::{
    ensure_loopback_host, ensure_loopback_origin, is_json_content_type,
    read_authorized_http_request, EntryAcceptedTcpStream, EntryAuthDecision,
    EntryHttpAuthorization, EntryHttpIngressError, EntryHttpIngressErrorKind,
    EntryHttpIngressLimits, EntryHttpRequestHead, EntryLocalTransport, EntryOperationCapability,
    EntryRuntime,
};
use serde_json::json;

use crate::{
    acquire_runtime_budget_lease, bind_http_response_budget, console_route_matches_suffix,
    console_typed_error_response, handle_http_in_process_request_with_budget_lease,
    is_console_error_mapped_path, is_known_console_path, json_response, not_found,
    route_pattern_matches, route_specs, split_query_path, HttpConnectionTimeouts,
    HttpConsoleServices, HttpMethod, HttpRuntimeRequest, HttpRuntimeResponse,
};

pub(crate) fn resolve_in_process_http_auth(
    runtime: &EntryRuntime,
    request: &HttpRuntimeRequest,
) -> EntryAuthDecision {
    if runtime.uses_local_default_scope_policy() {
        runtime.authenticate_local_transport(EntryLocalTransport::InProcess, "http-in-process")
    } else {
        runtime.authenticate_remote_bearer(request.authorization.as_deref())
    }
}

fn rejected_json(status_code: u16, error_key: &str, reason: &str) -> HttpRuntimeResponse {
    json_response(
        status_code,
        json!({
            "status": "rejected",
            "error_key": error_key,
            "reason": reason,
        }),
    )
}

pub(crate) fn unauthorized_http_response(auth: &EntryAuthDecision) -> HttpRuntimeResponse {
    rejected_json(
        401,
        AdapterErrorKey::Unauthorized.as_str(),
        auth.rejection_reason().unwrap_or("unauthenticated"),
    )
}

pub(crate) fn forbidden_capability_response(
    capability: EntryOperationCapability,
) -> HttpRuntimeResponse {
    rejected_json(
        403,
        AdapterErrorKey::Forbidden.as_str(),
        &format!(
            "principal lacks required capability: {}",
            capability.as_str()
        ),
    )
}

pub(crate) fn forbidden_origin_response(reason: &str) -> HttpRuntimeResponse {
    rejected_json(403, AdapterErrorKey::Forbidden.as_str(), reason)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClassifiedHttpRoute {
    method: HttpMethod,
    required_capability: EntryOperationCapability,
}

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

pub fn validate_http_listener_security(
    runtime: &EntryRuntime,
    listener: &TcpListener,
) -> bm_sdk::Result<()> {
    let local_addr = listener
        .local_addr()
        .map_err(|error| bm_sdk::Error::config("http_listener_addr", error.to_string()))?;
    validate_http_bind_security(runtime, local_addr)
}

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
        |accepted, head| authorize_http_ingress(runtime, accepted, head),
    );
    let ingress = match ingress {
        Ok(ingress) => ingress,
        Err(error) => match error.kind() {
            EntryHttpIngressErrorKind::Unauthorized => {
                let auth = error.auth_decision().ok_or_else(|| {
                    bm_sdk::Error::config("http_auth", "missing ingress auth decision")
                })?;
                let response =
                    bind_http_response_budget(unauthorized_http_response(auth), budget_report)?;
                return write_http_rejection_response(stream, response);
            }
            EntryHttpIngressErrorKind::Forbidden => {
                let body = if let Some(capability) = error.required_capability() {
                    forbidden_capability_response(capability)
                } else {
                    forbidden_origin_response(error.message())
                };
                let response = bind_http_response_budget(body, budget_report)?;
                return write_http_rejection_response(stream, response);
            }
            EntryHttpIngressErrorKind::NotFound => {
                let response =
                    bind_http_response_budget(not_found(error.message()), budget_report)?;
                return write_http_rejection_response(stream, response);
            }
            EntryHttpIngressErrorKind::MethodNotAllowed => {
                let response = bind_http_response_budget(
                    rejected_json(405, "UnsupportedOperation", error.message()),
                    budget_report,
                )?;
                return write_http_rejection_response(stream, response);
            }
            EntryHttpIngressErrorKind::UnsupportedMediaType => {
                let response = bind_http_response_budget(
                    rejected_json(415, "InvalidInput", error.message()),
                    budget_report,
                )?;
                return write_http_rejection_response(stream, response);
            }
            EntryHttpIngressErrorKind::BadRequest => {
                let response = bind_http_response_budget(
                    rejected_json(400, "InvalidInput", error.message()),
                    budget_report,
                )?;
                return write_http_rejection_response(stream, response);
            }
            EntryHttpIngressErrorKind::InvalidRequest
            | EntryHttpIngressErrorKind::PayloadTooLarge
            | EntryHttpIngressErrorKind::Io => return Err(map_http_ingress_error(error)),
        },
    };
    let (request, auth) = http_runtime_request_from_ingress(ingress)?;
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

fn authorize_http_ingress(
    runtime: &EntryRuntime,
    accepted: &EntryAcceptedTcpStream,
    head: &EntryHttpRequestHead,
) -> Result<EntryHttpAuthorization, EntryHttpIngressError> {
    // 1. Host (local no-auth DNS rebinding guard) & Origin check (403)
    if runtime.uses_local_default_scope_policy() {
        ensure_loopback_host(head)?;
    }
    ensure_loopback_origin(head)?;
    // 2. Authentication BEFORE route classification (401, prevents unauthenticated route enumeration)
    let auth = runtime.authenticate_accepted_tcp_stream(
        accepted,
        head.header("authorization"),
        "http-loopback",
    );
    let _ = EntryHttpAuthorization::require_all(auth.clone(), [])?;
    // 3. Shared route classification (404 / 405, including OPTIONS / HEAD)
    let route = classify_http_route(head.method(), head.target())?;
    // 4. Capability authorization (403)
    let authorization = EntryHttpAuthorization::require(auth, route.required_capability)?;
    // 5. Media type check for body-bearing methods (415)
    if matches!(
        route.method,
        HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch
    ) && !head
        .header("content-type")
        .is_some_and(is_json_content_type)
    {
        return Err(EntryHttpIngressError::unsupported_media_type(
            "request body requires application/json content-type",
        ));
    }
    // 6. Content-length framing rules (InvalidRequest -> stage "http_body")
    if matches!(
        route.method,
        HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch
    ) && head.header("content-length").is_none()
    {
        return Err(EntryHttpIngressError::invalid_request(
            "content-length is required for request bodies",
        ));
    }
    if matches!(route.method, HttpMethod::Get | HttpMethod::Delete) && head.content_length() != 0 {
        return Err(EntryHttpIngressError::invalid_request(
            "GET and DELETE requests must not carry a body",
        ));
    }
    Ok(authorization)
}

fn classify_http_route(
    method_str: &str,
    target: &str,
) -> Result<ClassifiedHttpRoute, EntryHttpIngressError> {
    let (route_path, _) = split_query_path(target);
    if route_path.starts_with("/console/") {
        return classify_console_route(method_str, route_path);
    }
    if route_path == "/agent-tool-registries" || route_path.starts_with("/agent-tool-registries/") {
        return classify_agent_tool_registry_route(method_str, route_path);
    }
    let parsed_method = parse_http_method(method_str).ok();
    if let Some(method) = parsed_method {
        if let Some(route) = route_specs()
            .iter()
            .find(|route| route.method == method && route.path == route_path)
        {
            return Ok(ClassifiedHttpRoute {
                method,
                required_capability: EntryOperationCapability::for_adapter_operation(
                    route.operation,
                ),
            });
        }
    }
    if route_specs().iter().any(|route| route.path == route_path) {
        return Err(EntryHttpIngressError::method_not_allowed(
            "HTTP method is not allowed for route",
        ));
    }
    Err(EntryHttpIngressError::not_found("HTTP route not found"))
}

fn classify_console_route(
    method_str: &str,
    route_path: &str,
) -> Result<ClassifiedHttpRoute, EntryHttpIngressError> {
    let parsed_method = parse_http_method(method_str).ok();
    let allowed = match (parsed_method, route_path) {
        (
            Some(HttpMethod::Get),
            "/console/overview"
            | "/console/capabilities"
            | "/console/workbench/api-map"
            | "/console/workbench/report"
            | "/console/transports"
            | "/console/llm-gateway"
            | "/console/governance-model"
            | "/console/ollama-transparent/status"
            | "/console/devices"
            | "/console/session"
            | "/console/skills",
        ) => Some((HttpMethod::Get, EntryOperationCapability::ConsoleRead)),
        (
            Some(HttpMethod::Patch),
            "/console/governance-model" | "/console/skills/enabled" | "/console/skills",
        ) => Some((HttpMethod::Patch, EntryOperationCapability::ConsoleWrite)),
        (Some(HttpMethod::Patch), path)
            if route_pattern_matches("/console/transports/{id}", path)
                || route_pattern_matches("/console/devices/{id}", path) =>
        {
            Some((HttpMethod::Patch, EntryOperationCapability::ConsoleWrite))
        }
        (
            Some(HttpMethod::Post),
            "/console/governance-model/test-connection"
            | "/console/ollama-transparent/preflight"
            | "/console/ollama-transparent/enable"
            | "/console/ollama-transparent/disable"
            | "/console/ollama-transparent/open-app"
            | "/console/skills/detail"
            | "/console/skills/retire"
            | "/console/devices",
        ) => Some((HttpMethod::Post, EntryOperationCapability::ConsoleWrite)),
        (Some(HttpMethod::Post), path)
            if console_route_matches_suffix("/console/llm-gateway/smoke-checks/", "/run", path)
                || console_route_matches_suffix("/console/devices/", "/rotate-key", path) =>
        {
            Some((HttpMethod::Post, EntryOperationCapability::ConsoleWrite))
        }
        _ => None,
    };
    if let Some((method, required_capability)) = allowed {
        return Ok(ClassifiedHttpRoute {
            method,
            required_capability,
        });
    }
    if is_known_console_path(route_path) {
        return Err(EntryHttpIngressError::method_not_allowed(
            "console method is not allowed for route",
        ));
    }
    Err(EntryHttpIngressError::not_found("console route not found"))
}

fn classify_agent_tool_registry_route(
    method_str: &str,
    route_path: &str,
) -> Result<ClassifiedHttpRoute, EntryHttpIngressError> {
    let parsed_method = parse_http_method(method_str).ok();
    match (parsed_method, route_path) {
        (Some(HttpMethod::Get), "/agent-tool-registries") => Ok(ClassifiedHttpRoute {
            method: HttpMethod::Get,
            required_capability: EntryOperationCapability::ConsoleRead,
        }),
        (Some(HttpMethod::Get), path)
            if route_pattern_matches("/agent-tool-registries/{id}", path) =>
        {
            Ok(ClassifiedHttpRoute {
                method: HttpMethod::Get,
                required_capability: EntryOperationCapability::ConsoleRead,
            })
        }
        (Some(HttpMethod::Put), path)
            if route_pattern_matches("/agent-tool-registries/{id}", path) =>
        {
            Ok(ClassifiedHttpRoute {
                method: HttpMethod::Put,
                required_capability: EntryOperationCapability::ConsoleWrite,
            })
        }
        (Some(HttpMethod::Delete), path)
            if route_pattern_matches("/agent-tool-registries/{id}", path) =>
        {
            Ok(ClassifiedHttpRoute {
                method: HttpMethod::Delete,
                required_capability: EntryOperationCapability::ConsoleWrite,
            })
        }
        _ if route_path == "/agent-tool-registries"
            || route_pattern_matches("/agent-tool-registries/{id}", route_path) =>
        {
            Err(EntryHttpIngressError::method_not_allowed(
                "agent tool registry method is not allowed for route",
            ))
        }
        _ => Err(EntryHttpIngressError::not_found(
            "agent tool registry route not found",
        )),
    }
}

fn map_http_ingress_error(error: EntryHttpIngressError) -> bm_sdk::Error {
    let stage = if error.kind() == EntryHttpIngressErrorKind::PayloadTooLarge
        || error.message().contains("content-length")
        || error.message().contains("HTTP body")
        || error.message().contains("must not carry a body")
    {
        "http_body"
    } else {
        "http_headers"
    };
    bm_sdk::Error::config(stage, error.to_string())
}

fn http_runtime_request_from_ingress(
    ingress: bm_entry::EntryAuthorizedHttpRequest,
) -> bm_sdk::Result<(HttpRuntimeRequest, EntryAuthDecision)> {
    let (head, body_bytes, auth) = ingress.into_parts();
    let method = parse_http_method(head.method())?;
    let headers = head.headers();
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
