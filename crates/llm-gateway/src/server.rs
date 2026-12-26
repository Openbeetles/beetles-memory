use std::collections::BTreeMap;
use std::io::Write;

use bm_entry::{
    ensure_loopback_host, is_json_content_type, is_loopback_origin, read_authorized_http_request,
    EntryAcceptedTcpStream, EntryHttpAuthorization, EntryHttpIngressError,
    EntryHttpIngressErrorKind, EntryHttpIngressLimits, EntryOperationCapability,
};
use serde_json::json;

use crate::{
    ollama::{handle_ollama_request_in_budget_lease, required_ollama_capabilities},
    openai::{handle_openai_request_in_budget_lease, required_openai_capabilities},
    GatewayConfig, GatewayError, GatewayErrorKey, GatewayRequestBudgetContext, GatewayRuntime,
    GatewayScopeRequest, OllamaGatewayBody, OllamaGatewayMethod, OllamaGatewayRequest,
    OllamaNativeUpstream, OpenAiCompatibleUpstream, OpenAiGatewayBody, OpenAiGatewayMethod,
    OpenAiGatewayRequest, Result,
};

pub(crate) trait StreamingDeliveryBody {
    fn next_chunk_unrecorded(&mut self) -> Result<Option<String>>;
    fn record_delivered_chunk(&mut self, chunk: &str);
}

pub struct GatewayHttpRequestBindings<'a> {
    openai_upstream: &'a mut dyn OpenAiCompatibleUpstream,
    ollama_upstream: &'a mut dyn OllamaNativeUpstream,
}

impl<'a> GatewayHttpRequestBindings<'a> {
    pub fn new(
        openai_upstream: &'a mut dyn OpenAiCompatibleUpstream,
        ollama_upstream: &'a mut dyn OllamaNativeUpstream,
    ) -> Self {
        Self {
            openai_upstream,
            ollama_upstream,
        }
    }
}

pub fn serve_llm_gateway_http_accepted_stream(
    gateway: &GatewayRuntime,
    openai_upstream: &mut dyn OpenAiCompatibleUpstream,
    ollama_upstream: &mut dyn OllamaNativeUpstream,
    stream: &mut EntryAcceptedTcpStream,
) -> Result<()> {
    let context = match gateway.begin_request() {
        Ok(context) => context,
        Err(error) => return write_error_rejection_and_close(stream, &error),
    };
    match gateway.execute_with_request_context(&context, || {
        let bindings = GatewayHttpRequestBindings::new(openai_upstream, ollama_upstream);
        serve_llm_gateway_http_stream_in_budget_lease(gateway, &context, bindings, stream)
    }) {
        Ok(()) => Ok(()),
        Err(error) => write_error_rejection_and_close(stream, &error),
    }
}

pub fn serve_llm_gateway_http_accepted_stream_in_request(
    gateway: &GatewayRuntime,
    context: &GatewayRequestBudgetContext,
    bindings: GatewayHttpRequestBindings<'_>,
    stream: &mut EntryAcceptedTcpStream,
) -> Result<()> {
    gateway.execute_with_request_context(context, || {
        serve_llm_gateway_http_stream_in_budget_lease(gateway, context, bindings, stream)
    })
}

fn serve_llm_gateway_http_stream_in_budget_lease(
    gateway: &GatewayRuntime,
    context: &GatewayRequestBudgetContext,
    bindings: GatewayHttpRequestBindings<'_>,
    stream: &mut EntryAcceptedTcpStream,
) -> Result<()> {
    let config = gateway.config();
    let GatewayHttpRequestBindings {
        openai_upstream,
        ollama_upstream,
    } = bindings;
    let request = match read_http_gateway_request(stream, context, config) {
        Ok(request) => request,
        Err(error) => return write_error_rejection_and_close(stream, &error),
    };
    if request.path.starts_with("/v1/") {
        let request = match request.into_openai_request() {
            Ok(request) => request,
            Err(error) => return write_error_rejection_and_close(stream, &error),
        };
        return match handle_openai_request_in_budget_lease(
            gateway,
            context,
            config,
            request,
            openai_upstream,
        ) {
            Ok(response) => write_openai_http_response(stream, response),
            Err(error) => write_error_rejection_and_close(stream, &error),
        };
    }
    if request.path.starts_with("/api/") {
        let request = request.into_ollama_request();
        return match handle_ollama_request_in_budget_lease(
            gateway,
            context,
            config,
            request,
            ollama_upstream,
        ) {
            Ok(response) => write_ollama_http_response(stream, response),
            Err(error) => write_error_rejection_and_close(stream, &error),
        };
    }
    write_error_rejection_and_close(
        stream,
        &GatewayError::invalid_request("unsupported LLM gateway route"),
    )
}

pub fn serve_openai_http_accepted_stream(
    gateway: &GatewayRuntime,
    upstream: &mut dyn OpenAiCompatibleUpstream,
    stream: &mut EntryAcceptedTcpStream,
) -> Result<()> {
    let context = match gateway.begin_request() {
        Ok(context) => context,
        Err(error) => return write_error_rejection_and_close(stream, &error),
    };
    match gateway.execute_with_request_context(&context, || {
        serve_openai_http_stream_in_budget_lease(gateway, &context, upstream, stream)
    }) {
        Ok(()) => Ok(()),
        Err(error) => write_error_rejection_and_close(stream, &error),
    }
}

fn serve_openai_http_stream_in_budget_lease(
    gateway: &GatewayRuntime,
    context: &GatewayRequestBudgetContext,
    upstream: &mut dyn OpenAiCompatibleUpstream,
    stream: &mut EntryAcceptedTcpStream,
) -> Result<()> {
    let config = gateway.config();
    let request = match read_http_gateway_request(stream, context, config)
        .and_then(|request| request.into_openai_request())
    {
        Ok(request) => request,
        Err(error) => return write_error_rejection_and_close(stream, &error),
    };
    match handle_openai_request_in_budget_lease(gateway, context, config, request, upstream) {
        Ok(response) => write_openai_http_response(stream, response),
        Err(error) => write_error_rejection_and_close(stream, &error),
    }
}

pub fn serve_ollama_http_accepted_stream(
    gateway: &GatewayRuntime,
    upstream: &mut dyn OllamaNativeUpstream,
    stream: &mut EntryAcceptedTcpStream,
) -> Result<()> {
    let context = match gateway.begin_request() {
        Ok(context) => context,
        Err(error) => return write_error_rejection_and_close(stream, &error),
    };
    match gateway.execute_with_request_context(&context, || {
        serve_ollama_http_stream_in_budget_lease(gateway, &context, upstream, stream)
    }) {
        Ok(()) => Ok(()),
        Err(error) => write_error_rejection_and_close(stream, &error),
    }
}

fn serve_ollama_http_stream_in_budget_lease(
    gateway: &GatewayRuntime,
    context: &GatewayRequestBudgetContext,
    upstream: &mut dyn OllamaNativeUpstream,
    stream: &mut EntryAcceptedTcpStream,
) -> Result<()> {
    let config = gateway.config();
    let request = match read_http_gateway_request(stream, context, config) {
        Ok(request) => request.into_ollama_request(),
        Err(error) => return write_error_rejection_and_close(stream, &error),
    };
    match handle_ollama_request_in_budget_lease(gateway, context, config, request, upstream) {
        Ok(response) => write_ollama_http_response(stream, response),
        Err(error) => write_error_rejection_and_close(stream, &error),
    }
}

#[derive(Clone, Copy)]
enum HttpGatewayMethod {
    Get,
    Post,
    Delete,
}

struct HttpGatewayRequest {
    method: HttpGatewayMethod,
    path: String,
    headers: BTreeMap<String, String>,
    body: Option<serde_json::Value>,
    scope: GatewayScopeRequest,
    provider_name: Option<String>,
}

impl HttpGatewayRequest {
    fn into_openai_request(self) -> Result<OpenAiGatewayRequest> {
        let method = match self.method {
            HttpGatewayMethod::Get => OpenAiGatewayMethod::Get,
            HttpGatewayMethod::Post => OpenAiGatewayMethod::Post,
            HttpGatewayMethod::Delete => {
                return Err(GatewayError::invalid_request(
                    "unsupported OpenAI HTTP method",
                ));
            }
        };
        Ok(OpenAiGatewayRequest {
            method,
            path: self.path,
            headers: self.headers,
            body: self.body,
            scope: self.scope,
            provider_name: self.provider_name,
            client_profile: "openai_http".to_string(),
        })
    }

    fn into_ollama_request(self) -> OllamaGatewayRequest {
        OllamaGatewayRequest {
            method: match self.method {
                HttpGatewayMethod::Get => OllamaGatewayMethod::Get,
                HttpGatewayMethod::Post => OllamaGatewayMethod::Post,
                HttpGatewayMethod::Delete => OllamaGatewayMethod::Delete,
            },
            path: self.path,
            headers: self.headers,
            body: self.body,
            scope: self.scope,
            provider_name: self.provider_name,
            client_profile: "ollama_http".to_string(),
        }
    }
}

fn read_http_gateway_request(
    stream: &mut EntryAcceptedTcpStream,
    context: &GatewayRequestBudgetContext,
    config: &GatewayConfig,
) -> Result<HttpGatewayRequest> {
    let adapter_budget = context.report().adapter_budget;
    let ingress = read_authorized_http_request(
        stream,
        EntryHttpIngressLimits::new(
            adapter_budget.http_header_max_bytes,
            adapter_budget.http_body_max_bytes,
        )
        .map_err(|error| GatewayError::invalid_request(error.to_string()))?,
        |accepted, head| {
            let auth = config.entry.auth.authenticate_accepted_tcp_stream(
                accepted,
                head.header("authorization"),
                "llm-gateway-loopback",
            );
            let mut required = vec![EntryOperationCapability::LlmGatewayProtocol];
            required.extend(required_route_capabilities(head.method(), head.target()));
            let authorization = EntryHttpAuthorization::require_all(auth, required)?;
            if config.server.is_loopback_bind() || !config.entry.auth.requires_auth() {
                ensure_loopback_host(head)?;
            }
            if let Some(origin) = head.header("origin") {
                let trimmed = origin.trim_matches([' ', '\t']);
                if !is_loopback_origin(trimmed)
                    || !config
                        .server
                        .allowed_origins
                        .iter()
                        .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
                {
                    return Err(EntryHttpIngressError::forbidden(
                        "gateway Origin is not allowed",
                    ));
                }
            }
            match head.method() {
                "POST" => {
                    if head.header("content-length").is_none() {
                        return Err(EntryHttpIngressError::invalid_request(
                            "POST requires HTTP content-length",
                        ));
                    }
                    if !head
                        .header("content-type")
                        .is_some_and(is_json_content_type)
                    {
                        return Err(EntryHttpIngressError::invalid_request(
                            "POST requires content-type application/json",
                        ));
                    }
                }
                "GET" | "DELETE" => {
                    if head.content_length() != 0 {
                        return Err(EntryHttpIngressError::invalid_request(
                            "GET and DELETE require zero HTTP content-length",
                        ));
                    }
                }
                _ => {
                    return Err(EntryHttpIngressError::invalid_request(
                        "unsupported HTTP method",
                    ));
                }
            }
            Ok(authorization)
        },
    )
    .map_err(|error| match error.kind() {
        EntryHttpIngressErrorKind::Forbidden => {
            let message = error.required_capability().map_or_else(
                || error.to_string(),
                |capability| {
                    format!(
                        "gateway principal lacks required capability: {}",
                        capability.as_str()
                    )
                },
            );
            GatewayError::forbidden(message)
        }
        EntryHttpIngressErrorKind::Unauthorized => GatewayError::unauthorized(format!(
            "gateway auth rejected request: {}",
            error.message()
        )),
        _ if error.message() == "invalid HTTP method" => {
            GatewayError::invalid_request("unsupported HTTP method")
        }
        _ if error.message() == "missing HTTP request target" => {
            GatewayError::invalid_request("missing HTTP path")
        }
        _ => GatewayError::invalid_request(error.to_string()),
    })?;
    let (head, body_bytes, auth) = ingress.into_parts();
    let method = match head.method() {
        "GET" => HttpGatewayMethod::Get,
        "POST" => HttpGatewayMethod::Post,
        "DELETE" => HttpGatewayMethod::Delete,
        _ => return Err(GatewayError::invalid_request("unsupported HTTP method")),
    };
    let path = head.target().to_string();
    let headers = head.headers().clone();
    let body = if body_bytes.is_empty() {
        None
    } else {
        Some(
            serde_json::from_slice(&body_bytes)
                .map_err(|error| GatewayError::invalid_request(error.to_string()))?,
        )
    };
    let scope = GatewayScopeRequest {
        auth,
        headers: headers.clone(),
        workspace_root_digest: headers.get("x-bm-workspace-digest").cloned(),
        client_conversation_hint: headers.get("x-bm-conversation-id").cloned(),
        request_id_hint: headers.get("x-request-id").cloned(),
        body_conversation_hint: body.as_ref().and_then(extract_body_conversation_hint),
        model_alias: None,
    };
    let provider_name = headers.get("x-bm-provider").cloned();
    Ok(HttpGatewayRequest {
        method,
        path,
        headers,
        body,
        scope,
        provider_name,
    })
}

fn required_route_capabilities(method: &str, path: &str) -> &'static [EntryOperationCapability] {
    if path.starts_with("/v1/") {
        let method = match method {
            "GET" => OpenAiGatewayMethod::Get,
            "POST" => OpenAiGatewayMethod::Post,
            _ => return &[],
        };
        return required_openai_capabilities(method, path);
    }
    let method = match method {
        "GET" => OllamaGatewayMethod::Get,
        "POST" => OllamaGatewayMethod::Post,
        "DELETE" => OllamaGatewayMethod::Delete,
        _ => return &[],
    };
    required_ollama_capabilities(method, path)
}

fn extract_body_conversation_hint(body: &serde_json::Value) -> Option<String> {
    let object = body.as_object()?;
    [
        "conversation_id",
        "conversationId",
        "chat_id",
        "chatId",
        "session_id",
        "sessionId",
    ]
    .into_iter()
    .find_map(|key| {
        object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

fn write_openai_http_response(
    stream: &mut impl Write,
    mut response: crate::OpenAiGatewayResponse,
) -> Result<()> {
    let status_code = response.status_code;
    match &mut response.body {
        OpenAiGatewayBody::Json(body) => write_json_http_response(stream, status_code, body),
        OpenAiGatewayBody::Sse(body) => {
            if write_streaming_http_response(stream, status_code, "text/event-stream", body) {
                response.finish_deferred_maintenance();
            } else {
                response.finish_deferred_maintenance_interrupted();
            }
            Ok(())
        }
    }
}

fn write_ollama_http_response(
    stream: &mut impl Write,
    mut response: crate::OllamaGatewayResponse,
) -> Result<()> {
    let status_code = response.status_code;
    match &mut response.body {
        OllamaGatewayBody::Json(body) => write_json_http_response(stream, status_code, body),
        OllamaGatewayBody::Ndjson(body) => {
            if write_streaming_http_response(stream, status_code, "application/x-ndjson", body) {
                response.finish_deferred_maintenance();
            } else {
                response.finish_deferred_maintenance_interrupted();
            }
            Ok(())
        }
    }
}

fn write_json_http_response(
    stream: &mut impl Write,
    status_code: u16,
    body: &serde_json::Value,
) -> Result<()> {
    write_http_json_frame(stream, status_code, &body.to_string())
}

fn write_streaming_http_response(
    stream: &mut impl Write,
    status_code: u16,
    content_type: &str,
    body: &mut impl StreamingDeliveryBody,
) -> bool {
    if bm_entry::write_http_streaming_head(stream, status_code, content_type).is_err() {
        let _ = stream.flush();
        return false;
    }
    loop {
        match body.next_chunk_unrecorded() {
            Ok(Some(chunk)) => {
                if stream.write_all(chunk.as_bytes()).is_err() || stream.flush().is_err() {
                    let _ = stream.flush();
                    return false;
                }
                body.record_delivered_chunk(&chunk);
            }
            Ok(None) => return true,
            Err(_) => {
                // Headers have already been committed onto the socket; do not return Err or the
                // outer handler would append a second HTTP/1.1 502 frame into the active stream.
                let _ = stream.flush();
                return false;
            }
        }
    }
}

fn write_error_rejection_and_close(
    stream: &mut EntryAcceptedTcpStream,
    error: &GatewayError,
) -> Result<()> {
    let status_code = error_status_code(error);
    let body = json!({
        "error": {
            "type": error.key().as_str(),
            "message": error.message(),
        }
    })
    .to_string();
    // Once bytes may have been committed onto the wire, do not return Err so outer
    // error handlers never append a second HTTP/1.1 frame onto the connection.
    let _ = bm_entry::write_http_rejection_and_close(
        stream,
        bm_entry::EntryHttpResponse::json(status_code, body.as_bytes()),
    );
    Ok(())
}

#[cfg(test)]
fn write_error_response(stream: &mut impl Write, error: &GatewayError) -> Result<()> {
    let status_code = error_status_code(error);
    let body = json!({
        "error": {
            "type": error.key().as_str(),
            "message": error.message(),
        }
    })
    .to_string();
    write_http_json_frame(stream, status_code, &body)
}

fn write_http_json_frame(stream: &mut impl Write, status_code: u16, body: &str) -> Result<()> {
    // Once bytes may have been committed onto the wire, do not return Err so outer
    // error handlers never append a second HTTP/1.1 502 frame onto the connection.
    let _ = bm_entry::write_http_response(
        stream,
        bm_entry::EntryHttpResponse::json(status_code, body.as_bytes()),
    );
    Ok(())
}

pub(crate) fn error_status_code(error: &GatewayError) -> u16 {
    if error.key() == GatewayErrorKey::InvalidRequest
        && error.message().contains("runtime adapter budget")
    {
        return 413;
    }
    match error.key() {
        GatewayErrorKey::InvalidConfig => 500,
        GatewayErrorKey::CapacityExceeded => 503,
        GatewayErrorKey::ConversationTurnInProgress => 409,
        GatewayErrorKey::InvalidRequest => 400,
        GatewayErrorKey::Unauthorized => 401,
        GatewayErrorKey::Forbidden => 403,
        GatewayErrorKey::ProviderUnavailable | GatewayErrorKey::UpstreamUnavailable => 502,
        GatewayErrorKey::ScopeResolutionFailed
        | GatewayErrorKey::ProjectionFailed
        | GatewayErrorKey::RuntimeUnavailable => 422,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_accepts_application_json_content_type_with_parameters() {
        assert!(is_json_content_type("application/json"));
        assert!(is_json_content_type("application/json; charset=utf-8"));
        assert!(is_json_content_type(" Application/JSON ; Charset=UTF-8 "));
        assert!(!is_json_content_type("text/plain"));
        assert!(!is_json_content_type("application/json-patch+json"));
    }

    #[test]
    fn streaming_failure_after_headers_does_not_append_second_http_status_line() {
        struct FailingBody {
            step: usize,
            recorded: Vec<String>,
        }
        impl StreamingDeliveryBody for FailingBody {
            fn next_chunk_unrecorded(&mut self) -> Result<Option<String>> {
                self.step += 1;
                if self.step == 1 {
                    Ok(Some("data: {\"id\":\"1\"}\n\n".to_string()))
                } else {
                    Err(GatewayError::upstream_unavailable(
                        "stream broke mid-flight",
                    ))
                }
            }

            fn record_delivered_chunk(&mut self, chunk: &str) {
                self.recorded.push(chunk.to_string());
            }
        }

        let mut body = FailingBody {
            step: 0,
            recorded: Vec::new(),
        };
        let mut wire = Vec::new();
        let completed =
            write_streaming_http_response(&mut wire, 200, "text/event-stream", &mut body);
        assert!(!completed);
        assert_eq!(body.recorded, vec!["data: {\"id\":\"1\"}\n\n".to_string()]);
        let rendered = String::from_utf8(wire).expect("utf8 wire bytes");
        assert!(rendered.starts_with("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n"));
        assert!(rendered.contains("data: {\"id\":\"1\"}\n\n"));
        assert_eq!(rendered.matches("HTTP/1.1 ").count(), 1);
    }

    #[test]
    fn json_response_flush_failure_does_not_append_second_http_status_line() {
        struct FailOnFlushWriter {
            buf: Vec<u8>,
        }
        impl Write for FailOnFlushWriter {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "flush timed out",
                ))
            }
        }

        let mut writer = FailOnFlushWriter { buf: Vec::new() };
        if let Err(error) = write_json_http_response(&mut writer, 200, &json!({ "ok": true })) {
            let _ = write_error_response(&mut writer, &error);
        }
        let rendered = String::from_utf8(writer.buf).expect("utf8 wire bytes");
        assert!(rendered.starts_with("HTTP/1.1 200 OK\r\n"));
        assert_eq!(rendered.matches("HTTP/1.1 ").count(), 1);
    }

    #[test]
    fn broken_pipe_on_second_chunk_does_not_record_undelivered_chunk_and_409_uses_conflict() {
        struct TwoChunkBody {
            step: usize,
            recorded: Vec<String>,
        }
        impl StreamingDeliveryBody for TwoChunkBody {
            fn next_chunk_unrecorded(&mut self) -> Result<Option<String>> {
                self.step += 1;
                match self.step {
                    1 => Ok(Some("chunk-1\n".to_string())),
                    2 => Ok(Some("chunk-2-undelivered\n".to_string())),
                    _ => Ok(None),
                }
            }

            fn record_delivered_chunk(&mut self, chunk: &str) {
                self.recorded.push(chunk.to_string());
            }
        }
        struct BrokenPipeOnSecondChunk {
            writes: usize,
        }
        impl Write for BrokenPipeOnSecondChunk {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                if self.writes >= 3 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "client disconnected",
                    ));
                }
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut body = TwoChunkBody {
            step: 0,
            recorded: Vec::new(),
        };
        let mut writer = BrokenPipeOnSecondChunk { writes: 0 };
        let completed =
            write_streaming_http_response(&mut writer, 200, "application/x-ndjson", &mut body);
        assert!(!completed);
        assert_eq!(body.recorded, vec!["chunk-1\n".to_string()]);

        let mut err_wire = Vec::new();
        write_error_response(
            &mut err_wire,
            &GatewayError::conversation_turn_in_progress("busy"),
        )
        .expect("write 409 error");
        let rendered = String::from_utf8(err_wire).expect("utf8 409");
        assert!(
            rendered.starts_with("HTTP/1.1 409 Conflict\r\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains(r#""type":"conversation_turn_in_progress""#),
            "{rendered}"
        );
    }
}
