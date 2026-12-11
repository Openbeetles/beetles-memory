use super::{
    MemoryLearningServiceBuilder, MemoryLearningWorkerLimits, ResolvedGovernanceCredential,
};

#[test]
fn idle_autonomy_tick_is_opt_in_by_default_and_configurable() {
    let defaults = MemoryLearningWorkerLimits::default();
    assert!(!defaults.idle_autonomy_tick_enabled);
    let _setter_signature: fn(MemoryLearningServiceBuilder, bool) -> MemoryLearningServiceBuilder =
        MemoryLearningServiceBuilder::idle_autonomy_tick_enabled;
}

#[test]
fn resolved_governance_credential_secret_validates_inputs_and_matches_bearer_alias() {
    assert!(ResolvedGovernanceCredential::secret("", 1, "sk-test").is_err());
    assert!(ResolvedGovernanceCredential::secret("   ", 1, "sk-test").is_err());
    assert!(ResolvedGovernanceCredential::secret("ref-1", 0, "sk-test").is_err());
    assert!(ResolvedGovernanceCredential::secret("ref-1", 1, "").is_err());

    let from_secret =
        ResolvedGovernanceCredential::secret("ref-1", 7, "sk-test").expect("secret credential");
    let from_bearer =
        ResolvedGovernanceCredential::bearer("ref-1", 7, "sk-test").expect("bearer alias");
    assert_eq!(from_secret.generation(), 7);
    assert_eq!(from_bearer.generation(), 7);
    assert_eq!(from_secret.reference_safe_id, from_bearer.reference_safe_id);
    assert_eq!(from_secret.secret, from_bearer.secret);
}

mod http_client_tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use bm_sdk::{
        GovernanceExecutionPort as _, ImmutableGovernanceExecutionBinding, LlmClient as _,
        LlmHttpClient as _, Message, PostTurnGovernanceProviderProtocolV1, ResponseBody,
        ToolChoicePolicy,
    };

    use super::super::{
        CredentialInjectingHttpClient, GovernanceCredentialRequest, GovernanceCredentialResolver,
        GovernanceProviderBinding, OfficialLearningExecutionPort, ResolvedGovernanceCredential,
        DEFAULT_RESPONSE_MAX_BYTES,
    };
    use crate::{
        ConfiguredGovernanceLlmClient, EntryGovernanceModelAuthMode, EntryGovernanceModelProbePlan,
        EntryGovernanceModelProtocol, GovernanceLlmHttpClientFactory,
        GovernanceModelConnectionProbe as _, HttpClientGovernanceModelConnectionProbe,
    };

    fn origin(url: &str) -> (String, String, u16) {
        let parsed = crate::endpoint_url::ParsedEndpointUrl::parse(url).expect("parse origin url");
        crate::governance_model_client::exact_origin(&parsed).expect("exact origin")
    }

    #[derive(Default)]
    struct RecordingHttpClient {
        calls: Vec<(String, Vec<(String, String)>, Vec<u8>)>,
        response_body: Vec<u8>,
    }

    impl bm_sdk::LlmHttpClient for RecordingHttpClient {
        fn do_post(
            &mut self,
            url: &str,
            headers: &[(&str, &str)],
            body: &[u8],
        ) -> bm_sdk::Result<(u16, ResponseBody)> {
            self.calls.push((
                url.to_string(),
                headers
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
                body.to_vec(),
            ));
            Ok((200, ResponseBody::Heap(self.response_body.clone())))
        }

        fn do_post_streaming(
            &mut self,
            url: &str,
            headers: &[(&str, &str)],
            body: &[u8],
            _max_response_bytes: Option<usize>,
            on_chunk: &mut dyn FnMut(&[u8]) -> bm_sdk::Result<()>,
        ) -> bm_sdk::Result<u16> {
            self.calls.push((
                url.to_string(),
                headers
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
                body.to_vec(),
            ));
            on_chunk(&self.response_body)?;
            Ok(200)
        }
    }

    fn active_flags() -> (Arc<AtomicBool>, Arc<AtomicBool>) {
        (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(true)),
        )
    }

    fn header_values<'a>(headers: &'a [(String, String)], name: &str) -> Vec<&'a str> {
        headers
            .iter()
            .filter(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    #[test]
    fn anthropic_credential_injecting_http_client_emits_x_api_key_without_bearer() {
        let mut inner = RecordingHttpClient {
            response_body: b"ok".to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let credential =
            ResolvedGovernanceCredential::secret("ref-anthropic", 3, "sk-ant-synthetic")
                .expect("credential");
        let mut client = CredentialInjectingHttpClient {
            inner: &mut inner,
            expected_origin: origin("https://api.anthropic.com/v1"),
            protocol: PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
            credential: Some(credential),
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };

        let base_headers = [
            ("content-type", "application/json"),
            ("anthropic-version", "2023-06-01"),
        ];
        client
            .do_post(
                "https://api.anthropic.com/v1/messages",
                &base_headers,
                b"{}",
            )
            .expect("do_post");
        let mut streamed = Vec::new();
        client
            .do_post_streaming(
                "https://api.anthropic.com/v1/messages",
                &base_headers,
                b"{}",
                Some(1024),
                &mut |chunk| {
                    streamed.extend_from_slice(chunk);
                    Ok(())
                },
            )
            .expect("do_post_streaming");
        assert_eq!(streamed, b"ok");
        assert_eq!(inner.calls.len(), 2);

        for (_, headers, _) in &inner.calls {
            assert_eq!(
                header_values(headers, "content-type"),
                vec!["application/json"]
            );
            assert_eq!(
                header_values(headers, "anthropic-version"),
                vec!["2023-06-01"]
            );
            assert_eq!(
                header_values(headers, "x-api-key"),
                vec!["sk-ant-synthetic"]
            );
            assert!(header_values(headers, "authorization").is_empty());
            assert!(
                headers.iter().all(|(_, value)| !value.contains("Bearer ")),
                "Anthropic request must never contain a Bearer token: {headers:?}"
            );
        }
    }

    #[test]
    fn openai_and_ollama_credential_injecting_http_client_emit_bearer_authorization() {
        for (protocol, secret, expected_bearer) in [
            (
                PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
                "sk-openai-synthetic",
                "Bearer sk-openai-synthetic",
            ),
            (
                PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
                "sk-responses-synthetic",
                "Bearer sk-responses-synthetic",
            ),
            (
                PostTurnGovernanceProviderProtocolV1::OllamaNative,
                "ollama-synthetic",
                "Bearer ollama-synthetic",
            ),
        ] {
            let mut inner = RecordingHttpClient {
                response_body: b"ok".to_vec(),
                ..RecordingHttpClient::default()
            };
            let (stop, attachment_active) = active_flags();
            let credential =
                ResolvedGovernanceCredential::secret("ref-bearer", 2, secret).expect("credential");
            let mut client = CredentialInjectingHttpClient {
                inner: &mut inner,
                expected_origin: origin("https://example.com/v1"),
                protocol,
                credential: Some(credential),
                response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
                stop,
                attachment_active,
            };

            let base_headers = [("content-type", "application/json")];
            client
                .do_post(
                    "https://example.com/v1/chat/completions",
                    &base_headers,
                    b"{}",
                )
                .expect("do_post");
            client
                .do_post_streaming(
                    "https://example.com/v1/chat/completions",
                    &base_headers,
                    b"{}",
                    Some(1024),
                    &mut |_| Ok(()),
                )
                .expect("do_post_streaming");

            assert_eq!(inner.calls.len(), 2);
            for (_, headers, _) in &inner.calls {
                assert_eq!(
                    header_values(headers, "content-type"),
                    vec!["application/json"]
                );
                assert_eq!(
                    header_values(headers, "authorization"),
                    vec![expected_bearer]
                );
                assert!(header_values(headers, "x-api-key").is_empty());
            }
        }
    }

    #[test]
    fn credential_injecting_http_client_omits_auth_header_when_credential_is_none() {
        let mut inner = RecordingHttpClient {
            response_body: b"ok".to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut client = CredentialInjectingHttpClient {
            inner: &mut inner,
            expected_origin: origin("http://127.0.0.1:8080/v1"),
            protocol: PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
            credential: None,
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };

        client
            .do_post(
                "http://127.0.0.1:8080/v1/messages",
                &[("content-type", "application/json")],
                b"{}",
            )
            .expect("do_post without credential");
        assert_eq!(inner.calls.len(), 1);
        let (_, headers, _) = &inner.calls[0];
        assert!(header_values(headers, "x-api-key").is_empty());
        assert!(header_values(headers, "authorization").is_empty());
    }

    #[test]
    fn configured_governance_llm_client_with_injected_credential_emits_exact_protocol_headers() {
        let anthropic_binding = ImmutableGovernanceExecutionBinding {
            binding_id: "binding-anthropic".to_string(),
            binding_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
            endpoint: "https://api.anthropic.com/v1".to_string(),
            model_id: "claude-sonnet-4-5".to_string(),
            credential_reference: Some("ANTHROPIC_API_KEY".to_string()),
            request_timeout_ms: 5000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
            canonical_digest: "sha256:synthetic-anthropic".to_string(),
        };
        let llm = ConfiguredGovernanceLlmClient::new(
            GovernanceProviderBinding::llm_binding(&anthropic_binding).expect("llm binding"),
        );
        let mut inner = RecordingHttpClient {
            response_body:
                br#"{"content":[{"type":"text","text":"anthropic-ok"}],"stop_reason":"end_turn"}"#
                    .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut authorized_http = CredentialInjectingHttpClient {
            inner: &mut inner,
            expected_origin: origin(&anthropic_binding.endpoint),
            protocol: anthropic_binding.protocol,
            credential: Some(
                ResolvedGovernanceCredential::secret("ref-ant", 1, "sk-ant-synthetic")
                    .expect("credential"),
            ),
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };
        let reply = llm
            .chat(
                &mut authorized_http,
                "system",
                &[Message {
                    role: "user".into(),
                    content: "hello".to_string(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect("anthropic chat");
        assert_eq!(reply.content, "anthropic-ok");
        assert_eq!(inner.calls.len(), 1);
        assert_eq!(inner.calls[0].0, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            header_values(&inner.calls[0].1, "content-type"),
            vec!["application/json"]
        );
        assert_eq!(
            header_values(&inner.calls[0].1, "anthropic-version"),
            vec!["2023-06-01"]
        );
        assert_eq!(
            header_values(&inner.calls[0].1, "x-api-key"),
            vec!["sk-ant-synthetic"]
        );
        assert!(header_values(&inner.calls[0].1, "authorization").is_empty());

        let openai_binding = ImmutableGovernanceExecutionBinding {
            binding_id: "binding-openai".to_string(),
            binding_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://api.openai.com/v1".to_string(),
            model_id: "gpt-4o-mini".to_string(),
            credential_reference: Some("OPENAI_API_KEY".to_string()),
            request_timeout_ms: 5000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
            canonical_digest: "sha256:synthetic-openai".to_string(),
        };
        let llm = ConfiguredGovernanceLlmClient::new(
            GovernanceProviderBinding::llm_binding(&openai_binding).expect("llm binding"),
        );
        let mut inner = RecordingHttpClient {
            response_body:
                br#"{"choices":[{"message":{"content":"openai-ok"},"finish_reason":"stop"}]}"#
                    .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut authorized_http = CredentialInjectingHttpClient {
            inner: &mut inner,
            expected_origin: origin(&openai_binding.endpoint),
            protocol: openai_binding.protocol,
            credential: Some(
                ResolvedGovernanceCredential::secret("ref-oai", 1, "sk-openai-synthetic")
                    .expect("credential"),
            ),
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };
        let reply = llm
            .chat(
                &mut authorized_http,
                "system",
                &[Message {
                    role: "user".into(),
                    content: "hello".to_string(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect("openai chat");
        assert_eq!(reply.content, "openai-ok");
        assert_eq!(inner.calls.len(), 1);
        assert_eq!(
            inner.calls[0].0,
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            header_values(&inner.calls[0].1, "content-type"),
            vec!["application/json"]
        );
        assert_eq!(
            header_values(&inner.calls[0].1, "authorization"),
            vec!["Bearer sk-openai-synthetic"]
        );
        assert!(header_values(&inner.calls[0].1, "x-api-key").is_empty());
        assert!(header_values(&inner.calls[0].1, "anthropic-version").is_empty());
    }

    struct FixedHttpClientFactory {
        response_body: Vec<u8>,
    }

    impl GovernanceLlmHttpClientFactory for FixedHttpClientFactory {
        fn build_for_endpoint(
            &self,
            _endpoint: &str,
            _request_timeout_ms: u64,
            _response_max_bytes: usize,
        ) -> bm_sdk::Result<Box<dyn bm_sdk::LlmHttpClient>> {
            Ok(Box::new(RecordingHttpClient {
                response_body: self.response_body.clone(),
                ..RecordingHttpClient::default()
            }))
        }
    }

    struct UnusedCredentialResolver;

    impl GovernanceCredentialResolver for UnusedCredentialResolver {
        fn resolve(
            &self,
            _request: &GovernanceCredentialRequest,
        ) -> bm_sdk::Result<ResolvedGovernanceCredential> {
            unreachable!("custom factory test should not invoke credential resolver")
        }
    }

    #[test]
    fn custom_http_client_factory_enables_execution_and_probe_and_rejects_origin_drift() {
        let mut inner = RecordingHttpClient {
            response_body: b"ok".to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut pinned = CredentialInjectingHttpClient {
            inner: &mut inner,
            expected_origin: origin("https://api.example.com/v1"),
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            credential: Some(
                ResolvedGovernanceCredential::secret("ref-pin", 1, "sk-pin").expect("cred"),
            ),
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };
        let err = pinned
            .do_post(
                "https://evil.example.net/v1/chat/completions",
                &[("content-type", "application/json")],
                b"{}",
            )
            .expect_err("credential injector must reject cross-origin URLs");
        assert_eq!(err.stage(), "governance_model_http");
        assert!(inner.calls.is_empty());

        let (stop, attachment_active) = active_flags();
        let factory = Arc::new(FixedHttpClientFactory {
            response_body:
                br#"{"choices":[{"message":{"content":"probe-ok"},"finish_reason":"stop"}]}"#
                    .to_vec(),
        });
        let port = OfficialLearningExecutionPort {
            credential_resolver: Arc::new(UnusedCredentialResolver),
            http_client_factory: Some(factory.clone()),
            stop,
            attachment_active,
        };
        assert!(port.execution_available());

        let probe = HttpClientGovernanceModelConnectionProbe::new(factory);
        let report = probe
            .probe(&EntryGovernanceModelProbePlan {
                url: "https://api.example.com/v1/chat/completions".to_string(),
                protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
                model: "gpt-4o-mini".to_string(),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 2_000,
                response_max_bytes: 64 * 1024,
                body: b"{}".to_vec(),
            })
            .expect("probe succeeds with custom injected factory");
        assert_eq!(report.status, "ready");
        assert_eq!(report.reason, "model_protocol_probe_succeeded");
    }

    #[test]
    fn exact_origin_and_custom_factory_enforce_ipv6_loopback_and_byte_budgets() {
        let ipv6_loopback =
            crate::endpoint_url::ParsedEndpointUrl::parse("http://[::1]:11434/api/chat")
                .expect("ipv6 loopback");
        assert_eq!(
            crate::governance_model_client::exact_origin(&ipv6_loopback).expect("allow [::1]"),
            ("http".to_string(), "[::1]".to_string(), 11434)
        );
        let remote_plain = crate::endpoint_url::ParsedEndpointUrl::parse("http://example.com/v1")
            .expect("remote plain");
        assert_eq!(
            crate::governance_model_client::exact_origin(&remote_plain)
                .expect_err("reject remote http")
                .stage(),
            "governance_model_http"
        );

        let factory = Arc::new(FixedHttpClientFactory {
            response_body: vec![b'x'; 32],
        });
        let probe = HttpClientGovernanceModelConnectionProbe::new(factory);
        let zero_budget_err = probe
            .probe(&EntryGovernanceModelProbePlan {
                url: "https://api.example.com/v1/chat/completions".to_string(),
                protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
                model: "gpt-4o-mini".to_string(),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 2_000,
                response_max_bytes: 0,
                body: b"{}".to_vec(),
            })
            .expect_err("zero budget must fail closed");
        assert_eq!(zero_budget_err.stage(), "governance_model_http");

        let over_budget_err = probe
            .probe(&EntryGovernanceModelProbePlan {
                url: "https://api.example.com/v1/chat/completions".to_string(),
                protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
                model: "gpt-4o-mini".to_string(),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 2_000,
                response_max_bytes: 8,
                body: b"{}".to_vec(),
            })
            .expect_err("oversized probe response must fail closed");
        assert_eq!(over_budget_err.stage(), "governance_model_http_budget");

        let mut inner = RecordingHttpClient {
            response_body: vec![b'x'; 16],
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut bounded = CredentialInjectingHttpClient {
            inner: &mut inner,
            expected_origin: origin("https://api.example.com/v1"),
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            credential: None,
            response_max_bytes: 8,
            stop,
            attachment_active,
        };
        let injector_budget_err = bounded
            .do_post(
                "https://api.example.com/v1/chat/completions",
                &[("content-type", "application/json")],
                b"{}",
            )
            .expect_err("oversized injector response must fail closed");
        assert_eq!(injector_budget_err.stage(), "governance_model_http_budget");
    }

    #[cfg(all(
        feature = "governance-model-client-reqwest",
        any(feature = "tls-ring", feature = "tls-aws-lc")
    ))]
    #[test]
    fn reqwest_governance_client_and_factory_initialize_with_selected_provider() {
        let direct = crate::ReqwestGovernanceLlmHttpClient::for_endpoint(
            "https://api.example.com/v1",
            2_000,
            1024,
        );
        assert!(direct.is_ok());

        let factory = crate::ReqwestGovernanceLlmHttpClientFactory::new();
        let built = crate::GovernanceLlmHttpClientFactory::build_for_endpoint(
            &factory,
            "https://api.example.com/v1",
            2_000,
            1024,
        );
        assert!(built.is_ok());

        let proxied_factory =
            crate::ReqwestGovernanceLlmHttpClientFactory::with_proxy_url("http://127.0.0.1:7890")
                .expect("valid loopback http proxy url");
        assert_eq!(proxied_factory.proxy_url(), Some("http://127.0.0.1:7890"));
        assert!(crate::GovernanceLlmHttpClientFactory::build_for_endpoint(
            &proxied_factory,
            "https://api.example.com/v1",
            2_000,
            1024,
        )
        .is_ok());

        let https_proxy = crate::ReqwestGovernanceLlmHttpClient::for_endpoint_with_proxy(
            "https://api.example.com/v1",
            "https://proxy.example.com:8443/",
            2_000,
            1024,
        );
        assert!(https_proxy.is_ok());

        for bad_proxy in [
            "",
            "socks5://127.0.0.1:1080",
            "http://user:pass@127.0.0.1:7890",
            "http://127.0.0.1:7890/prefix",
            "http://127.0.0.1:7890?a=1",
            "http://127.0.0.1:7890#frag",
            "http://127.0.0.1:7890\n",
        ] {
            let err = crate::ReqwestGovernanceLlmHttpClientFactory::with_proxy_url(bad_proxy)
                .expect_err("invalid proxy url must fail validation");
            assert_eq!(err.stage(), "governance_model_http");
        }
    }

    #[cfg(all(
        feature = "governance-model-client-reqwest",
        not(any(feature = "tls-ring", feature = "tls-aws-lc"))
    ))]
    #[test]
    fn reqwest_governance_client_fails_cleanly_without_rustls_provider() {
        let err = match crate::ReqwestGovernanceLlmHttpClient::for_endpoint(
            "https://api.example.com/v1",
            2_000,
            1024,
        ) {
            Ok(_) => panic!("expected missing rustls provider error"),
            Err(error) => error,
        };
        assert_eq!(err.stage(), "governance_model_http");
        assert!(err
            .to_string()
            .contains("no rustls crypto provider is installed"));
    }

    #[test]
    fn openai_responses_protocol_builds_responses_payload_and_parses_native_or_incomplete_replies()
    {
        let binding = ImmutableGovernanceExecutionBinding {
            binding_id: "binding-responses".to_string(),
            binding_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
            endpoint: "https://api.openai.com/v1/".to_string(),
            model_id: "gpt-5.4-mini".to_string(),
            credential_reference: Some("OPENAI_API_KEY".to_string()),
            request_timeout_ms: 5000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
            canonical_digest: "sha256:synthetic-responses".to_string(),
        };
        let llm = ConfiguredGovernanceLlmClient::new(
            GovernanceProviderBinding::llm_binding(&binding).expect("llm binding"),
        );

        let mut inner = RecordingHttpClient {
            response_body: br#"{
                "id": "resp_1",
                "status": "completed",
                "output": [
                    {"type": "reasoning", "id": "rs_1", "summary": []},
                    {
                        "type": "message",
                        "role": "assistant",
                        "content": [
                            {"type": "output_text", "text": "responses-"},
                            {"type": "output_text", "text": "ok"}
                        ]
                    }
                ]
            }"#
            .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut authorized_http = CredentialInjectingHttpClient {
            inner: &mut inner,
            expected_origin: origin(&binding.endpoint),
            protocol: binding.protocol,
            credential: Some(
                ResolvedGovernanceCredential::secret("ref-resp", 1, "sk-resp-synthetic")
                    .expect("credential"),
            ),
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };
        let reply = llm
            .chat(
                &mut authorized_http,
                "system-instructions",
                &[Message {
                    role: "user".into(),
                    content: "hello".to_string(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect("responses chat");
        assert_eq!(reply.content, "responses-ok");
        assert_eq!(reply.stop_reason, bm_sdk::StopReason::EndTurn);
        assert_eq!(inner.calls.len(), 1);
        assert_eq!(inner.calls[0].0, "https://api.openai.com/v1/responses");
        assert_eq!(
            header_values(&inner.calls[0].1, "authorization"),
            vec!["Bearer sk-resp-synthetic"]
        );
        assert!(header_values(&inner.calls[0].1, "x-api-key").is_empty());
        let sent: serde_json::Value =
            serde_json::from_slice(&inner.calls[0].2).expect("responses request JSON");
        assert_eq!(sent["model"], "gpt-5.4-mini");
        assert_eq!(sent["instructions"], "system-instructions");
        assert_eq!(sent["stream"], false);
        assert_eq!(sent["store"], false);
        assert_eq!(sent["max_output_tokens"], 1024);
        assert_eq!(sent["input"][0]["role"], "user");
        assert_eq!(sent["input"][0]["content"], "hello");

        let mut incomplete_inner = RecordingHttpClient {
            response_body: br#"{
                "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"},
                "output_text": "partial-ok"
            }"#
            .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut incomplete_http = CredentialInjectingHttpClient {
            inner: &mut incomplete_inner,
            expected_origin: origin(&binding.endpoint),
            protocol: binding.protocol,
            credential: None,
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };
        let incomplete_reply = llm
            .chat(
                &mut incomplete_http,
                "",
                &[Message {
                    role: "user".into(),
                    content: "hello".to_string(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect("incomplete fallback");
        assert_eq!(incomplete_reply.content, "partial-ok");
        assert_eq!(incomplete_reply.stop_reason, bm_sdk::StopReason::MaxTokens);

        let mut reasoning_only = RecordingHttpClient {
            response_body: br#"{"status":"completed","output":[{"type":"reasoning","id":"rs_2"}]}"#
                .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut malformed_http = CredentialInjectingHttpClient {
            inner: &mut reasoning_only,
            expected_origin: origin(&binding.endpoint),
            protocol: binding.protocol,
            credential: None,
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };
        let malformed = llm
            .chat(
                &mut malformed_http,
                "system",
                &[Message {
                    role: "user".into(),
                    content: "hello".to_string(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect_err("reasoning-only response must fail closed");
        assert_eq!(malformed.stage(), "governance_model_response");

        let ok_probe = HttpClientGovernanceModelConnectionProbe::new(Arc::new(
            FixedHttpClientFactory {
                response_body: br#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"OK"}]}]}"#.to_vec(),
            },
        ));
        let report = ok_probe
            .probe(&EntryGovernanceModelProbePlan {
                url: "https://api.openai.com/v1/responses".to_string(),
                protocol: EntryGovernanceModelProtocol::OpenAiResponses,
                model: "gpt-5.4-mini".to_string(),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 2_000,
                response_max_bytes: 64 * 1024,
                body: b"{}".to_vec(),
            })
            .expect("responses probe should pass");
        assert_eq!(report.status, "ready");
        assert_eq!(
            report.protocol,
            EntryGovernanceModelProtocol::OpenAiResponses
        );

        let bad_probe =
            HttpClientGovernanceModelConnectionProbe::new(Arc::new(FixedHttpClientFactory {
                response_body: br#"{"status":"completed","output":[]}"#.to_vec(),
            }));
        let bad_probe_err = bad_probe
            .probe(&EntryGovernanceModelProbePlan {
                url: "https://api.openai.com/v1/responses".to_string(),
                protocol: EntryGovernanceModelProtocol::OpenAiResponses,
                model: "gpt-5.4-mini".to_string(),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 2_000,
                response_max_bytes: 64 * 1024,
                body: b"{}".to_vec(),
            })
            .expect_err("empty responses probe must fail");
        assert_eq!(bad_probe_err.stage(), "governance_model_probe");
    }

    #[test]
    fn openai_responses_handles_endpoint_dedup_failed_responses_and_binding_validation() {
        assert_eq!(
            crate::governance_model::openai_responses_url("https://api.openai.com/v1/responses"),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            crate::governance_model::openai_responses_url("https://api.openai.com/v1/responses/"),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            crate::governance_model::openai_responses_url("https://responses.example.com"),
            "https://responses.example.com/responses"
        );

        let binding = ImmutableGovernanceExecutionBinding {
            binding_id: "binding-responses-dedup".to_string(),
            binding_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
            endpoint: "https://api.openai.com/v1/responses/".to_string(),
            model_id: "gpt-6.1-sol".to_string(),
            credential_reference: Some("OPENAI_API_KEY".to_string()),
            request_timeout_ms: 5000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
            canonical_digest: "sha256:synthetic-responses-dedup".to_string(),
        };
        let llm = ConfiguredGovernanceLlmClient::new(
            GovernanceProviderBinding::llm_binding(&binding).expect("llm binding"),
        );

        let mut failed_inner = RecordingHttpClient {
            response_body: br#"{
                "status": "failed",
                "error": {"code": "rate_limit_exceeded", "message": "secret-leak-token"}
            }"#
            .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut failed_http = CredentialInjectingHttpClient {
            inner: &mut failed_inner,
            expected_origin: origin(&binding.endpoint),
            protocol: binding.protocol,
            credential: None,
            response_max_bytes: DEFAULT_RESPONSE_MAX_BYTES,
            stop,
            attachment_active,
        };
        let failed_err = llm
            .chat(
                &mut failed_http,
                "system",
                &[Message {
                    role: "user".into(),
                    content: "hello".to_string(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect_err("failed responses payload must error");
        assert_eq!(
            failed_inner.calls[0].0,
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(failed_err.stage(), "governance_model_response");
        let failed_msg = failed_err.to_string();
        assert!(failed_msg.contains("openai_responses_failed:rate_limit_exceeded"));
        assert!(!failed_msg.contains("secret-leak-token"));

        let failed_probe =
            HttpClientGovernanceModelConnectionProbe::new(Arc::new(FixedHttpClientFactory {
                response_body: br#"{
                    "status": "failed",
                    "error": {"code": "model_not_found", "message": "raw-private-detail"}
                }"#
                .to_vec(),
            }));
        let failed_probe_err = failed_probe
            .probe(&EntryGovernanceModelProbePlan {
                url: "https://api.openai.com/v1/responses".to_string(),
                protocol: EntryGovernanceModelProtocol::OpenAiResponses,
                model: "gpt-6.1-sol".to_string(),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 2_000,
                response_max_bytes: 64 * 1024,
                body: b"{}".to_vec(),
            })
            .expect_err("failed probe must surface sanitized code");
        assert_eq!(failed_probe_err.stage(), "governance_model_probe");
        let probe_msg = failed_probe_err.to_string();
        assert!(probe_msg.contains("openai_responses_failed:model_not_found"));
        assert!(!probe_msg.contains("raw-private-detail"));

        let remote_binding = GovernanceProviderBinding {
            source_owner_id: "owner-1".to_string(),
            source_config_id: "cfg-1".to_string(),
            source_revision: 1,
            protocol: EntryGovernanceModelProtocol::OpenAiResponses,
            endpoint: "https://api.openai.com/v1/responses".to_string(),
            model_id: "gpt-6.1-sol".to_string(),
            credential_reference: Some("OPENAI_API_KEY".to_string()),
            request_timeout_ms: 5000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        };
        assert!(remote_binding.validate().is_ok());

        let ipv6_local_binding = GovernanceProviderBinding {
            endpoint: "http://[::1]:11434/v1/responses".to_string(),
            credential_reference: None,
            ..remote_binding
        };
        assert!(ipv6_local_binding.validate().is_ok());
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn entry_runtime_open_with_governance_http_client_factory_wires_factory() {
        use bm_sdk::{MemoryCapabilityPolicy, MemoryPrivacyPolicy, ProfileId, StoreBackendConfig};
        let mut capability = MemoryCapabilityPolicy::strict_profile();
        capability.maintenance_enabled = true;
        let entry = crate::EntryRuntime::open_with_governance_http_client_factory(
            crate::EntryRuntimeConfig {
                identity: crate::EntryIdentity {
                    agent_id: "entry-proxy-test".to_string(),
                    owner_id: "owner-default".to_string(),
                },
                scope: crate::EntryScope {
                    conversation_id: None,
                    channel: "local".to_string(),
                    chat_id: "chat-1".to_string(),
                },
                store: StoreBackendConfig::in_memory(
                    ProfileId::native_dev_full().expect("profile"),
                )
                .expect("store config"),
                transports: crate::EntryTransportConfig::all_disabled(),
                auth: crate::EntryAuthConfig::disabled_for_local(),
                idempotency: crate::EntryIdempotencyConfig { max_keys: 16 },
                privacy: MemoryPrivacyPolicy::standard_private_boundary(),
                capability,
            },
            Arc::new(FixedHttpClientFactory {
                response_body: b"{}".to_vec(),
            }),
        )
        .expect("entry runtime with explicit http factory");
        let _ = entry.runtime();
    }
}
