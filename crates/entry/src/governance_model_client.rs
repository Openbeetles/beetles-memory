use crate::EntryGovernanceModelAuthMode;
use crate::{EntryGovernanceModelProbePlan, EntryGovernanceModelProtocol};

pub(crate) const ANTHROPIC_VERSION_HEADER: (&str, &str) = ("anthropic-version", "2023-06-01");

enum GovernanceAuthHeaderValue<'a> {
    Borrowed(&'a str),
    Owned(Vec<u8>),
}

impl Drop for GovernanceAuthHeaderValue<'_> {
    fn drop(&mut self) {
        if let Self::Owned(bytes) = self {
            bytes.fill(0);
        }
    }
}

pub(crate) struct GovernanceAuthHeader<'a> {
    name: &'static str,
    value: GovernanceAuthHeaderValue<'a>,
}

impl<'a> GovernanceAuthHeader<'a> {
    pub(crate) fn for_protocol(protocol: EntryGovernanceModelProtocol, secret: &'a str) -> Self {
        match protocol {
            EntryGovernanceModelProtocol::AnthropicMessages => Self {
                name: "x-api-key",
                value: GovernanceAuthHeaderValue::Borrowed(secret),
            },
            EntryGovernanceModelProtocol::OpenAiCompatible
            | EntryGovernanceModelProtocol::OpenAiResponses
            | EntryGovernanceModelProtocol::OllamaNative => {
                let mut value = Vec::with_capacity("Bearer ".len() + secret.len());
                value.extend_from_slice(b"Bearer ");
                value.extend_from_slice(secret.as_bytes());
                Self {
                    name: "authorization",
                    value: GovernanceAuthHeaderValue::Owned(value),
                }
            }
        }
    }

    pub(crate) fn as_header(&self) -> (&'static str, &str) {
        let value = match &self.value {
            GovernanceAuthHeaderValue::Borrowed(secret) => secret,
            GovernanceAuthHeaderValue::Owned(bytes) => {
                std::str::from_utf8(bytes).expect("bearer header built from UTF-8 secret")
            }
        };
        (self.name, value)
    }
}

pub trait GovernanceModelConnectionProbe: Send + Sync {
    fn probe(
        &self,
        plan: &EntryGovernanceModelProbePlan,
    ) -> bm_sdk::Result<GovernanceModelConnectionReport>;
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GovernanceModelConnectionReport {
    pub status: String,
    pub protocol: EntryGovernanceModelProtocol,
    pub model: String,
    pub credential_used: bool,
    pub response_bytes: usize,
    pub duration_ms: u64,
    pub reason: String,
}

/// Host-injectable HTTP client factory for background governance learning and connection probes.
///
/// Implementations must disable automatic HTTP redirects (to prevent leaking
/// credentials or bodies across origins), disable implicit environment proxies,
/// enforce request timeouts and `response_max_bytes` budgets, and redact
/// credentials or sensitive headers from returned `bm_sdk::Error` values.
pub trait GovernanceLlmHttpClientFactory: Send + Sync {
    fn build_for_endpoint(
        &self,
        endpoint: &str,
        request_timeout_ms: u64,
        response_max_bytes: usize,
    ) -> bm_sdk::Result<Box<dyn bm_sdk::LlmHttpClient>>;
}

pub struct HttpClientGovernanceModelConnectionProbe {
    http_client_factory: std::sync::Arc<dyn GovernanceLlmHttpClientFactory>,
}

impl HttpClientGovernanceModelConnectionProbe {
    pub fn new(http_client_factory: std::sync::Arc<dyn GovernanceLlmHttpClientFactory>) -> Self {
        Self {
            http_client_factory,
        }
    }
}

impl GovernanceModelConnectionProbe for HttpClientGovernanceModelConnectionProbe {
    fn probe(
        &self,
        plan: &EntryGovernanceModelProbePlan,
    ) -> bm_sdk::Result<GovernanceModelConnectionReport> {
        let started = std::time::Instant::now();
        if plan.response_max_bytes == 0 {
            return Err(bm_sdk::Error::invalid_input(
                "governance_model_http",
                "response byte budget must be greater than zero",
            ));
        }
        let target = crate::endpoint_url::ParsedEndpointUrl::parse(&plan.url)?;
        let _ = exact_origin(&target)?;
        let mut http = self.http_client_factory.build_for_endpoint(
            target.as_str(),
            plan.request_timeout_ms,
            plan.response_max_bytes,
        )?;
        let token = match &plan.auth_mode {
            EntryGovernanceModelAuthMode::CredentialEnv { credential_env } => {
                let token = std::env::var(credential_env)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        bm_sdk::Error::config(
                            "governance_model_probe",
                            format!("credential environment variable is unset: {credential_env}"),
                        )
                    })?;
                Some(token)
            }
            EntryGovernanceModelAuthMode::LocalUnauthenticated => None,
        };
        let auth_header = token
            .as_deref()
            .map(|token| GovernanceAuthHeader::for_protocol(plan.protocol, token));
        let mut headers = vec![("content-type", "application/json")];
        if plan.protocol == EntryGovernanceModelProtocol::AnthropicMessages {
            headers.push(ANTHROPIC_VERSION_HEADER);
        }
        if let Some(auth_header) = auth_header.as_ref() {
            headers.push(auth_header.as_header());
        }
        let (status, response) =
            bm_sdk::LlmHttpClient::do_post(http.as_mut(), target.as_str(), &headers, &plan.body)?;
        let bytes = response.as_ref();
        if bytes.len() > plan.response_max_bytes {
            return Err(bm_sdk::Error::config(
                "governance_model_http_budget",
                format!(
                    "governance model response exceeded {} byte budget",
                    plan.response_max_bytes
                ),
            ));
        }
        if !(200..300).contains(&status) {
            return Err(bm_sdk::Error::http("governance_model_probe", status));
        }
        let value: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|error| bm_sdk::Error::config("governance_model_probe", error.to_string()))?;
        if plan.protocol == EntryGovernanceModelProtocol::OpenAiResponses {
            if let Some(reason) = openai_responses_error_reason(&value) {
                return Err(bm_sdk::Error::config("governance_model_probe", reason));
            }
        }
        let has_content = match plan.protocol {
            EntryGovernanceModelProtocol::OpenAiCompatible => value
                .get("choices")
                .and_then(serde_json::Value::as_array)
                .and_then(|choices| choices.first())
                .and_then(|choice| choice.get("message"))
                .and_then(|message| message.get("content"))
                .and_then(serde_json::Value::as_str)
                .is_some(),
            EntryGovernanceModelProtocol::OpenAiResponses => {
                extract_openai_responses_text(&value).is_some()
            }
            EntryGovernanceModelProtocol::OllamaNative => value
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(serde_json::Value::as_str)
                .is_some(),
            EntryGovernanceModelProtocol::AnthropicMessages => {
                extract_anthropic_text(&value).is_some()
            }
        };
        if !has_content {
            return Err(bm_sdk::Error::config(
                "governance_model_probe",
                "model probe response does not match the configured protocol",
            ));
        }
        Ok(GovernanceModelConnectionReport {
            status: "ready".to_string(),
            protocol: plan.protocol,
            model: plan.model.clone(),
            credential_used: token.is_some(),
            response_bytes: bytes.len(),
            duration_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            reason: "model_protocol_probe_succeeded".to_string(),
        })
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
fn validate_governance_proxy_url(raw: &str) -> bm_sdk::Result<String> {
    let parsed =
        crate::endpoint_url::ParsedEndpointUrl::parse_with_stage(raw, "governance_model_http")?;
    if parsed.path() != "/" {
        return Err(bm_sdk::Error::invalid_input(
            "governance_model_http",
            "proxy URL must not contain a non-root path",
        ));
    }
    parsed.exact_origin()?;
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

#[cfg(feature = "governance-model-client-reqwest")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReqwestGovernanceLlmHttpClientFactory {
    proxy_url: Option<String>,
}

#[cfg(feature = "governance-model-client-reqwest")]
impl ReqwestGovernanceLlmHttpClientFactory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_proxy_url(proxy_url: impl AsRef<str>) -> bm_sdk::Result<Self> {
        let proxy_url = validate_governance_proxy_url(proxy_url.as_ref())?;
        Ok(Self {
            proxy_url: Some(proxy_url),
        })
    }

    pub fn proxy_url(&self) -> Option<&str> {
        self.proxy_url.as_deref()
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
impl GovernanceLlmHttpClientFactory for ReqwestGovernanceLlmHttpClientFactory {
    fn build_for_endpoint(
        &self,
        endpoint: &str,
        request_timeout_ms: u64,
        response_max_bytes: usize,
    ) -> bm_sdk::Result<Box<dyn bm_sdk::LlmHttpClient>> {
        Ok(Box::new(
            ReqwestGovernanceLlmHttpClient::for_endpoint_with_optional_proxy(
                endpoint,
                self.proxy_url.as_deref(),
                request_timeout_ms,
                response_max_bytes,
            )?,
        ))
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
#[derive(Clone)]
pub struct ReqwestGovernanceModelConnectionProbe {
    factory: std::sync::Arc<dyn GovernanceLlmHttpClientFactory>,
}

#[cfg(feature = "governance-model-client-reqwest")]
impl Default for ReqwestGovernanceModelConnectionProbe {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
impl ReqwestGovernanceModelConnectionProbe {
    pub fn new() -> Self {
        Self {
            factory: std::sync::Arc::new(ReqwestGovernanceLlmHttpClientFactory::new()),
        }
    }

    pub fn with_proxy_url(proxy_url: impl AsRef<str>) -> bm_sdk::Result<Self> {
        Ok(Self {
            factory: std::sync::Arc::new(ReqwestGovernanceLlmHttpClientFactory::with_proxy_url(
                proxy_url,
            )?),
        })
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
impl GovernanceModelConnectionProbe for ReqwestGovernanceModelConnectionProbe {
    fn probe(
        &self,
        plan: &EntryGovernanceModelProbePlan,
    ) -> bm_sdk::Result<GovernanceModelConnectionReport> {
        HttpClientGovernanceModelConnectionProbe::new(std::sync::Arc::clone(&self.factory))
            .probe(plan)
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
fn ensure_rustls_crypto_provider() -> bm_sdk::Result<()> {
    #[cfg(all(feature = "tls-ring", not(feature = "tls-aws-lc")))]
    {
        let _ = rustls::crypto::ring::default_provider().install_default();
        return Ok(());
    }
    #[cfg(feature = "tls-aws-lc")]
    {
        return Ok(());
    }
    #[cfg(not(any(feature = "tls-ring", feature = "tls-aws-lc")))]
    {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            return Err(bm_sdk::Error::config(
                "governance_model_http",
                "no rustls crypto provider is installed; enable `tls-ring` or `tls-aws-lc`, or install a process default rustls::crypto::CryptoProvider",
            ));
        }
        Ok(())
    }
}

#[cfg(feature = "governance-model-client-reqwest")]
pub(crate) fn direct_http_client_builder(
    request_timeout_ms: u64,
) -> bm_sdk::Result<reqwest::blocking::ClientBuilder> {
    ensure_rustls_crypto_provider()?;
    Ok(reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_millis(request_timeout_ms))
        .redirect(reqwest::redirect::Policy::none())
        .tls_backend_rustls()
        .no_proxy())
}

#[cfg(feature = "governance-model-client-reqwest")]
pub struct ReqwestGovernanceLlmHttpClient {
    client: reqwest::blocking::Client,
    response_max_bytes: usize,
    expected_origin: Option<(String, String, u16)>,
}

#[cfg(feature = "governance-model-client-reqwest")]
impl ReqwestGovernanceLlmHttpClient {
    pub fn new(request_timeout_ms: u64, response_max_bytes: usize) -> bm_sdk::Result<Self> {
        Self::build(request_timeout_ms, response_max_bytes, None, None)
    }

    pub fn for_endpoint(
        endpoint: &str,
        request_timeout_ms: u64,
        response_max_bytes: usize,
    ) -> bm_sdk::Result<Self> {
        Self::for_endpoint_with_optional_proxy(
            endpoint,
            None,
            request_timeout_ms,
            response_max_bytes,
        )
    }

    pub fn for_endpoint_with_proxy(
        endpoint: &str,
        proxy_url: &str,
        request_timeout_ms: u64,
        response_max_bytes: usize,
    ) -> bm_sdk::Result<Self> {
        let proxy_url = validate_governance_proxy_url(proxy_url)?;
        Self::for_endpoint_with_optional_proxy(
            endpoint,
            Some(&proxy_url),
            request_timeout_ms,
            response_max_bytes,
        )
    }

    fn for_endpoint_with_optional_proxy(
        endpoint: &str,
        proxy_url: Option<&str>,
        request_timeout_ms: u64,
        response_max_bytes: usize,
    ) -> bm_sdk::Result<Self> {
        let endpoint = crate::endpoint_url::ParsedEndpointUrl::parse(endpoint)?;
        let expected_origin = exact_origin(&endpoint)?;
        Self::build(
            request_timeout_ms,
            response_max_bytes,
            Some(expected_origin),
            proxy_url.filter(|_| !endpoint.is_loopback()),
        )
    }

    fn build(
        request_timeout_ms: u64,
        response_max_bytes: usize,
        expected_origin: Option<(String, String, u16)>,
        proxy_url: Option<&str>,
    ) -> bm_sdk::Result<Self> {
        if response_max_bytes == 0 {
            return Err(bm_sdk::Error::invalid_input(
                "governance_model_http",
                "response byte budget must be greater than zero",
            ));
        }
        let mut builder = direct_http_client_builder(request_timeout_ms)?;
        if let Some(proxy_url) = proxy_url {
            let proxy = reqwest::Proxy::all(proxy_url).map_err(|error| {
                bm_sdk::Error::config("governance_model_http", error.to_string())
            })?;
            builder = builder.proxy(proxy);
        }
        let client = builder
            .build()
            .map_err(|error| bm_sdk::Error::config("governance_model_http", error.to_string()))?;
        Ok(Self {
            client,
            response_max_bytes,
            expected_origin,
        })
    }
}

pub(crate) fn exact_origin(
    url: &crate::endpoint_url::ParsedEndpointUrl,
) -> bm_sdk::Result<(String, String, u16)> {
    url.exact_origin()
}

#[cfg(feature = "governance-model-client-reqwest")]
impl bm_sdk::LlmHttpClient for ReqwestGovernanceLlmHttpClient {
    fn do_post(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> bm_sdk::Result<(u16, bm_sdk::ResponseBody)> {
        use std::io::Read as _;

        let target = crate::endpoint_url::ParsedEndpointUrl::parse(url)?;
        let target_origin = exact_origin(&target)?;
        if self
            .expected_origin
            .as_ref()
            .is_some_and(|expected| expected != &target_origin)
        {
            return Err(bm_sdk::Error::conflict(
                "governance_model_http",
                "governance request origin differs from the immutable binding",
            ));
        }

        let mut request = self.client.post(target.as_str()).body(body.to_vec());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.send().map_err(|error| bm_sdk::Error::Other {
            source: Box::new(error.without_url()),
            stage: "governance_model_http",
        })?;
        let status = response.status().as_u16();
        if response
            .content_length()
            .is_some_and(|length| length > self.response_max_bytes as u64)
        {
            return Err(bm_sdk::Error::config(
                "governance_model_http_budget",
                "model response exceeds the configured byte budget",
            ));
        }
        let mut bytes = Vec::new();
        response
            .take((self.response_max_bytes as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| bm_sdk::Error::io("governance_model_http_read", error))?;
        if bytes.len() > self.response_max_bytes {
            return Err(bm_sdk::Error::config(
                "governance_model_http_budget",
                "model response exceeds the configured byte budget",
            ));
        }
        Ok((status, bm_sdk::ResponseBody::Heap(bytes)))
    }
}

#[derive(Clone)]
pub struct ConfiguredGovernanceLlmClient {
    binding: crate::EntryGovernanceModelExecutionBinding,
}

impl ConfiguredGovernanceLlmClient {
    pub fn new(binding: crate::EntryGovernanceModelExecutionBinding) -> Self {
        Self { binding }
    }

    pub fn binding(&self) -> &crate::EntryGovernanceModelExecutionBinding {
        &self.binding
    }
}

impl bm_sdk::LlmClient for ConfiguredGovernanceLlmClient {
    fn chat(
        &self,
        http: &mut dyn bm_sdk::LlmHttpClient,
        system: &str,
        messages: &[bm_sdk::Message],
        _tools: Option<&[bm_sdk::ToolSpec]>,
        _tool_choice: bm_sdk::ToolChoicePolicy,
    ) -> bm_sdk::Result<bm_sdk::LlmResponse> {
        let input_chars = system.chars().count().saturating_add(
            messages
                .iter()
                .map(|message| message.content.chars().count())
                .sum::<usize>(),
        );
        if input_chars > self.binding.max_input_tokens {
            return Err(bm_sdk::Error::invalid_input(
                "governance_model_llm_input",
                "governance model input exceeds the configured token ceiling",
            ));
        }
        let mut request_messages = Vec::with_capacity(messages.len().saturating_add(1));
        if !system.trim().is_empty() {
            request_messages.push(serde_json::json!({"role": "system", "content": system}));
        }
        request_messages.extend(messages.iter().map(|message| {
            serde_json::json!({
                "role": message.role.as_ref(),
                "content": message.content,
            })
        }));
        let (url, body) = match self.binding.protocol {
            EntryGovernanceModelProtocol::OpenAiCompatible => (
                format!(
                    "{}/chat/completions",
                    self.binding.endpoint.trim_end_matches('/')
                ),
                serde_json::json!({
                    "model": self.binding.model,
                    "messages": request_messages,
                    "stream": false,
                    "max_tokens": self.binding.max_output_tokens,
                }),
            ),
            EntryGovernanceModelProtocol::OpenAiResponses => {
                let input = messages
                    .iter()
                    .map(|message| {
                        serde_json::json!({
                            "role": message.role.as_ref(),
                            "content": message.content,
                        })
                    })
                    .collect::<Vec<_>>();
                let mut payload = serde_json::json!({
                    "model": self.binding.model,
                    "input": input,
                    "stream": false,
                    "store": false,
                    "max_output_tokens": self.binding.max_output_tokens,
                });
                if !system.trim().is_empty() {
                    payload["instructions"] = serde_json::Value::String(system.to_string());
                }
                (
                    crate::governance_model::openai_responses_url(&self.binding.endpoint),
                    payload,
                )
            }
            EntryGovernanceModelProtocol::OllamaNative => (
                format!("{}/chat", self.binding.endpoint.trim_end_matches('/')),
                serde_json::json!({
                    "model": self.binding.model,
                    "messages": request_messages,
                    "stream": false,
                    "think": false,
                    "options": {"num_predict": self.binding.max_output_tokens},
                }),
            ),
            EntryGovernanceModelProtocol::AnthropicMessages => {
                let anthropic_messages = messages
                    .iter()
                    .map(|message| {
                        serde_json::json!({
                            "role": message.role.as_ref(),
                            "content": message.content,
                        })
                    })
                    .collect::<Vec<_>>();
                let mut payload = serde_json::json!({
                    "model": self.binding.model,
                    "messages": anthropic_messages,
                    "stream": false,
                    "max_tokens": self.binding.max_output_tokens,
                });
                if !system.trim().is_empty() {
                    payload["system"] = serde_json::Value::String(system.to_string());
                }
                (
                    format!("{}/messages", self.binding.endpoint.trim_end_matches('/')),
                    payload,
                )
            }
        };
        let token = match &self.binding.auth_mode {
            EntryGovernanceModelAuthMode::CredentialEnv { credential_env } => Some(
                std::env::var(credential_env)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| {
                        bm_sdk::Error::config(
                            "governance_model_credential",
                            "credential environment variable is unset",
                        )
                    })?,
            ),
            EntryGovernanceModelAuthMode::LocalUnauthenticated => None,
        };
        let auth_header = token
            .as_deref()
            .map(|token| GovernanceAuthHeader::for_protocol(self.binding.protocol, token));
        let mut headers = vec![("content-type", "application/json")];
        if self.binding.protocol == EntryGovernanceModelProtocol::AnthropicMessages {
            headers.push(ANTHROPIC_VERSION_HEADER);
        }
        if let Some(auth_header) = auth_header.as_ref() {
            headers.push(auth_header.as_header());
        }
        let body = serde_json::to_vec(&body).map_err(|error| {
            bm_sdk::Error::config("governance_model_request", error.to_string())
        })?;
        let (status, response) = http.do_post(&url, &headers, &body)?;
        if !(200..300).contains(&status) {
            return Err(bm_sdk::Error::http("governance_model_llm", status));
        }
        let value: serde_json::Value = serde_json::from_slice(response.as_ref()).map_err(|_| {
            bm_sdk::Error::malformed_model_output(
                "governance_model_response",
                "response_json_invalid",
            )
        })?;
        let (content, stop_reason) = match self.binding.protocol {
            EntryGovernanceModelProtocol::OpenAiCompatible => {
                let choice = value
                    .get("choices")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|choices| choices.first())
                    .ok_or_else(|| {
                        bm_sdk::Error::malformed_model_output(
                            "governance_model_response",
                            "openai_choices_missing",
                        )
                    })?;
                let content = choice
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        bm_sdk::Error::malformed_model_output(
                            "governance_model_response",
                            "openai_content_missing",
                        )
                    })?;
                let stop_reason = match choice
                    .get("finish_reason")
                    .and_then(serde_json::Value::as_str)
                {
                    Some("tool_calls") => bm_sdk::StopReason::ToolUse,
                    Some("length") => bm_sdk::StopReason::MaxTokens,
                    Some("stop") | None => bm_sdk::StopReason::EndTurn,
                    Some(_) => bm_sdk::StopReason::Other,
                };
                (content.to_string(), stop_reason)
            }
            EntryGovernanceModelProtocol::OpenAiResponses => {
                if let Some(reason) = openai_responses_error_reason(&value) {
                    return Err(bm_sdk::Error::Other {
                        source: Box::new(std::io::Error::other(reason)),
                        stage: "governance_model_response",
                    });
                }
                let content = extract_openai_responses_text(&value).ok_or_else(|| {
                    bm_sdk::Error::malformed_model_output(
                        "governance_model_response",
                        "openai_responses_content_missing",
                    )
                })?;
                let stop_reason = match value.get("status").and_then(serde_json::Value::as_str) {
                    Some("completed") | None => bm_sdk::StopReason::EndTurn,
                    Some("incomplete") => {
                        let reason = value
                            .get("incomplete_details")
                            .and_then(|details| details.get("reason"))
                            .and_then(serde_json::Value::as_str);
                        if reason == Some("max_output_tokens") {
                            bm_sdk::StopReason::MaxTokens
                        } else {
                            bm_sdk::StopReason::Other
                        }
                    }
                    Some(_) => bm_sdk::StopReason::Other,
                };
                (content, stop_reason)
            }
            EntryGovernanceModelProtocol::OllamaNative => {
                let content = value
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        bm_sdk::Error::malformed_model_output(
                            "governance_model_response",
                            "ollama_content_missing",
                        )
                    })?;
                let stop_reason = match value.get("done_reason").and_then(serde_json::Value::as_str)
                {
                    Some("length") => bm_sdk::StopReason::MaxTokens,
                    Some("stop") | None => bm_sdk::StopReason::EndTurn,
                    Some(_) => bm_sdk::StopReason::Other,
                };
                (content.to_string(), stop_reason)
            }
            EntryGovernanceModelProtocol::AnthropicMessages => {
                let content = extract_anthropic_text(&value).ok_or_else(|| {
                    bm_sdk::Error::malformed_model_output(
                        "governance_model_response",
                        "anthropic_content_missing",
                    )
                })?;
                let stop_reason = match value.get("stop_reason").and_then(serde_json::Value::as_str)
                {
                    Some("tool_use") => bm_sdk::StopReason::ToolUse,
                    Some("max_tokens") => bm_sdk::StopReason::MaxTokens,
                    Some("end_turn") | Some("stop_sequence") | None => bm_sdk::StopReason::EndTurn,
                    Some(_) => bm_sdk::StopReason::Other,
                };
                (content.to_string(), stop_reason)
            }
        };
        Ok(bm_sdk::LlmResponse {
            content,
            stop_reason,
            tool_calls: None,
        })
    }
}

fn openai_responses_error_reason(value: &serde_json::Value) -> Option<String> {
    let status_failed = value.get("status").and_then(serde_json::Value::as_str) == Some("failed");
    let error_obj = value.get("error").filter(|error| !error.is_null());
    if !status_failed && error_obj.is_none() {
        return None;
    }
    let code = error_obj
        .and_then(|error| error.get("code").or_else(|| error.get("type")))
        .and_then(serde_json::Value::as_str)
        .filter(|code| {
            !code.is_empty()
                && code.len() <= 64
                && code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        });
    Some(match code {
        Some(code) => format!("openai_responses_failed:{code}"),
        None => "openai_responses_failed".to_string(),
    })
}

fn extract_openai_responses_text(value: &serde_json::Value) -> Option<String> {
    if let Some(output) = value.get("output").and_then(serde_json::Value::as_array) {
        let mut joined = String::new();
        for item in output {
            if item.get("type").and_then(serde_json::Value::as_str) != Some("message") {
                continue;
            }
            let Some(parts) = item.get("content").and_then(serde_json::Value::as_array) else {
                continue;
            };
            for part in parts {
                if part.get("type").and_then(serde_json::Value::as_str) == Some("output_text") {
                    if let Some(text) = part.get("text").and_then(serde_json::Value::as_str) {
                        joined.push_str(text);
                    }
                }
            }
        }
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    value
        .get("output_text")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

fn extract_anthropic_text(value: &serde_json::Value) -> Option<&str> {
    value
        .get("content")
        .and_then(serde_json::Value::as_array)?
        .iter()
        .find(|block| block.get("type").and_then(serde_json::Value::as_str) == Some("text"))
        .and_then(|block| block.get("text"))
        .and_then(serde_json::Value::as_str)
}

#[cfg(all(test, feature = "governance-model-client-std"))]
mod proxy_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    use super::{GovernanceLlmHttpClientFactory, ReqwestGovernanceLlmHttpClientFactory};

    #[test]
    fn proxy_requires_https_off_loopback_and_bypasses_local_models() {
        assert!(ReqwestGovernanceLlmHttpClientFactory::with_proxy_url(
            "http://proxy.example.test:8443"
        )
        .is_err());
        assert!(ReqwestGovernanceLlmHttpClientFactory::with_proxy_url(
            "https://proxy.example.test:8443"
        )
        .is_ok());

        let proxy = TcpListener::bind("127.0.0.1:0").expect("fixture proxy listener");
        let proxy_url = format!("http://{}", proxy.local_addr().expect("proxy address"));
        let target = TcpListener::bind("127.0.0.1:0").expect("fixture model listener");
        let endpoint = format!(
            "http://{}/api/chat",
            target.local_addr().expect("model address")
        );
        let server = std::thread::spawn(move || {
            let (mut stream, _) = target.accept().expect("direct request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("fixture read timeout");
            let mut request = BufReader::new(&stream);
            let mut line = String::new();
            request.read_line(&mut line).expect("request line");
            assert_eq!(line, "POST /api/chat HTTP/1.1\r\n");
            loop {
                line.clear();
                if request.read_line(&mut line).expect("request header") == 0 || line == "\r\n" {
                    break;
                }
            }
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .expect("fixture response");
        });
        let factory = ReqwestGovernanceLlmHttpClientFactory::with_proxy_url(proxy_url)
            .expect("local proxy config");
        let mut client = factory
            .build_for_endpoint(&endpoint, 2_000, 1_024)
            .expect("http client");
        let (status, _) = client.do_post(&endpoint, &[], b"").expect("direct result");
        assert_eq!(status, 204);
        server.join().expect("model fixture finished");

        proxy
            .set_nonblocking(true)
            .expect("nonblocking proxy fixture");
        assert_eq!(
            proxy.accept().expect_err("no proxy connection").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
