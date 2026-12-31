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
            provider_authority: None,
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
                provider_authority: None,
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
            provider_authority: None,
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
            spec: bm_sdk::GovernanceBindingSpecV1 {
                source_owner_id: "fixture-owner".into(),
                source_config_id: "fixture-config".into(),
                source_revision: 1,
                protocol: PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
                endpoint: "https://api.anthropic.com/v1".to_string(),
                model_id: "claude-sonnet-4-5".to_string(),
                credential_reference: Some("ANTHROPIC_API_KEY".to_string()),
                request_timeout_ms: 5000,
                max_input_tokens: 4096,
                max_output_tokens: 1024,
                provider_permission_generation: 1,
            },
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
            provider_authority: None,
            inner: &mut inner,
            expected_origin: origin(&anthropic_binding.spec.endpoint),
            protocol: anthropic_binding.spec.protocol,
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
            spec: bm_sdk::GovernanceBindingSpecV1 {
                source_owner_id: "fixture-owner".into(),
                source_config_id: "fixture-config".into(),
                source_revision: 1,
                protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
                endpoint: "https://api.openai.com/v1".to_string(),
                model_id: "gpt-4o-mini".to_string(),
                credential_reference: Some("OPENAI_API_KEY".to_string()),
                request_timeout_ms: 5000,
                max_input_tokens: 4096,
                max_output_tokens: 1024,
                provider_permission_generation: 1,
            },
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
            provider_authority: None,
            inner: &mut inner,
            expected_origin: origin(&openai_binding.spec.endpoint),
            protocol: openai_binding.spec.protocol,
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
            provider_authority: None,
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
        struct NoBindingSource;
        impl super::super::GovernanceBindingSource for NoBindingSource {
            fn current_binding(
                &self,
            ) -> bm_sdk::Result<Option<super::super::GovernanceProviderBinding>> {
                Ok(None)
            }

            fn with_current_binding(
                &self,
                operation: &mut dyn FnMut(
                    Option<super::super::GovernanceProviderBinding>,
                ) -> bm_sdk::Result<()>,
            ) -> bm_sdk::Result<()> {
                operation(None)
            }
        }
        let port = OfficialLearningExecutionPort {
            binding_source: Arc::new(NoBindingSource),
            credential_resolver: Arc::new(UnusedCredentialResolver),
            http_client_factory: Some(factory.clone()),
            stop,
            attachment_active,
            active_lease: Arc::new(std::sync::Mutex::new(None)),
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
            provider_authority: None,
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
    fn openai_responses_protocol_builds_native_payload_and_rejects_incomplete_replies() {
        let binding = ImmutableGovernanceExecutionBinding {
            binding_id: "binding-responses".to_string(),
            binding_revision: 1,
            spec: bm_sdk::GovernanceBindingSpecV1 {
                source_owner_id: "fixture-owner".into(),
                source_config_id: "fixture-config".into(),
                source_revision: 1,
                protocol: PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
                endpoint: "https://api.openai.com/v1/".to_string(),
                model_id: "gpt-5.4-mini".to_string(),
                credential_reference: Some("OPENAI_API_KEY".to_string()),
                request_timeout_ms: 5000,
                max_input_tokens: 4096,
                max_output_tokens: 1024,
                provider_permission_generation: 1,
            },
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
            provider_authority: None,
            inner: &mut inner,
            expected_origin: origin(&binding.spec.endpoint),
            protocol: binding.spec.protocol,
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
                "output_text": "{}"
            }"#
            .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut incomplete_http = CredentialInjectingHttpClient {
            provider_authority: None,
            inner: &mut incomplete_inner,
            expected_origin: origin(&binding.spec.endpoint),
            protocol: binding.spec.protocol,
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
            .expect_err("valid JSON cannot override incomplete status");
        assert!(matches!(
            incomplete_reply,
            bm_sdk::Error::MalformedModelOutput {
                reason_code: "openai_responses_max_output_tokens",
                ..
            }
        ));

        let mut reasoning_only = RecordingHttpClient {
            response_body: br#"{"status":"completed","output":[{"type":"reasoning","id":"rs_2"}]}"#
                .to_vec(),
            ..RecordingHttpClient::default()
        };
        let (stop, attachment_active) = active_flags();
        let mut malformed_http = CredentialInjectingHttpClient {
            provider_authority: None,
            inner: &mut reasoning_only,
            expected_origin: origin(&binding.spec.endpoint),
            protocol: binding.spec.protocol,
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
        let plan = EntryGovernanceModelProbePlan {
            url: "https://api.openai.com/v1/responses".to_string(),
            protocol: EntryGovernanceModelProtocol::OpenAiResponses,
            model: "gpt-5.4-mini".to_string(),
            auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
            request_timeout_ms: 2_000,
            response_max_bytes: 64 * 1024,
            body: b"{}".to_vec(),
        };
        let interrupted =
            HttpClientGovernanceModelConnectionProbe::new(Arc::new(FixedHttpClientFactory {
                response_body: br#"{"status":"incomplete","output_text":"{}"}"#.to_vec(),
            }));
        assert_eq!(
            interrupted.probe(&plan).unwrap_err().stage(),
            "governance_model_probe"
        );
        let report = ok_probe.probe(&plan).expect("responses probe should pass");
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
            spec: bm_sdk::GovernanceBindingSpecV1 {
                source_owner_id: "fixture-owner".into(),
                source_config_id: "fixture-config".into(),
                source_revision: 1,
                protocol: PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
                endpoint: "https://api.openai.com/v1/responses/".to_string(),
                model_id: "gpt-6.1-sol".to_string(),
                credential_reference: Some("OPENAI_API_KEY".to_string()),
                request_timeout_ms: 5000,
                max_input_tokens: 4096,
                max_output_tokens: 1024,
                provider_permission_generation: 1,
            },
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
            provider_authority: None,
            inner: &mut failed_inner,
            expected_origin: origin(&binding.spec.endpoint),
            protocol: binding.spec.protocol,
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
            spec: bm_sdk::GovernanceBindingSpecV1 {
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
            },
        };
        assert!(remote_binding.validate().is_ok());

        let ipv6_local_binding = GovernanceProviderBinding {
            spec: bm_sdk::GovernanceBindingSpecV1 {
                endpoint: "http://[::1]:11434/v1/responses".to_string(),
                credential_reference: None,
                ..remote_binding.spec
            },
        };
        assert!(ipv6_local_binding.validate().is_ok());
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    #[test]
    fn entry_runtime_builder_composes_http_factory_and_host_environment_provider() {
        use bm_sdk::{
            HostEnvironmentProvider, HostEnvironmentSnapshot, MemoryCapabilityPolicy,
            MemoryPrivacyPolicy, ProfileId, StoreBackendConfig,
        };
        struct DummyEnv;
        impl HostEnvironmentProvider for DummyEnv {
            fn current_environment(
                &self,
                _unix_secs: u64,
            ) -> bm_sdk::Result<Option<HostEnvironmentSnapshot>> {
                Ok(Some(HostEnvironmentSnapshot {
                    network_online: Some(true),
                    ..Default::default()
                }))
            }
        }
        let mut capability = MemoryCapabilityPolicy::strict_profile();
        capability.maintenance_enabled = true;
        let env_provider: Arc<dyn HostEnvironmentProvider> = Arc::new(DummyEnv);
        let entry = crate::EntryRuntime::builder(crate::EntryRuntimeConfig {
            identity: crate::EntryIdentity {
                agent_id: "entry-proxy-test".to_string(),
                owner_id: "owner-default".to_string(),
            },
            scope: crate::EntryScope {
                conversation_id: None,
                channel: "local".to_string(),
                chat_id: "chat-1".to_string(),
            },
            store: StoreBackendConfig::in_memory(ProfileId::native_dev_full().expect("profile"))
                .expect("store config"),
            transports: crate::EntryTransportConfig::all_disabled(),
            auth: crate::EntryAuthConfig::disabled_for_local(),
            idempotency: crate::EntryIdempotencyConfig { max_keys: 16 },
            privacy: MemoryPrivacyPolicy::standard_private_boundary(),
            capability,
        })
        .space_knowledge_write_allowed(true)
        .host_environment_provider(Arc::clone(&env_provider))
        .governance_http_client_factory(Arc::new(FixedHttpClientFactory {
            response_body: b"{}".to_vec(),
        }))
        .open()
        .expect("entry runtime builder composes options");
        assert!(Arc::ptr_eq(
            &entry.runtime().config().host_environment_provider,
            &env_provider
        ));
    }
}

mod service_options_tests {
    mod managed_autonomy;

    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use bm_sdk::{
        default_agent_subject_id, primary_human_subject_id, system_governor_subject_id,
        AutonomyCadenceAvailability, CanonicalTurnDelta, ConversationScope, IngressKind,
        LlmHttpClient, MemoryCapabilityPolicy, MemoryClock, MemoryIdentity,
        MemoryLearningCycleRequest, MemoryLearningEngine, MemoryPrivacyPolicy,
        MemoryProjectionRequest, MemoryRecallTemporalOperation, MemoryRuntime, MemoryScope,
        MemoryStoreHandle, MemoryTurnDeliveryStatus, MemoryTurnFinalizeRequest, MemoryTurnProtocol,
        MemoryTurnSource, NoopMemoryAuditSink, PostTurnLearningInputV3, PressureLevel,
        ProceduralProjectionBindingV1, ProfileId, ResponseBody, RuntimeLifecycleModeInput,
        StoreBackendConfig, SubjectDescriptor, SubjectRegistry, SubjectRelationshipGraph,
        SubjectScopedRuntime, SubjectSoulFoundingCharterSeedV1, SubjectSoulProvisionIntentV1,
        TranscriptAssistantMessage, TranscriptInputMessage,
    };

    use super::super::{
        EnvironmentGovernanceCredentialResolver, GovernanceBindingSource,
        GovernanceProviderBinding, MemoryLearningService, MemoryLearningServiceBuilder,
        MemoryLearningServiceStatusRequest,
    };
    use crate::{EntryGovernanceModelProtocol, GovernanceLlmHttpClientFactory};

    struct TestClock(Arc<AtomicU64>);

    impl MemoryClock for TestClock {
        fn now_secs(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct FixedBindingSource;

    impl GovernanceBindingSource for FixedBindingSource {
        fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
            Ok(Some(GovernanceProviderBinding {
                spec: bm_sdk::GovernanceBindingSpecV1 {
                    source_owner_id: "test-host".to_string(),
                    source_config_id: "scripted-ollama".to_string(),
                    source_revision: 1,
                    protocol: EntryGovernanceModelProtocol::OllamaNative,
                    endpoint: "http://127.0.0.1:11434/api".to_string(),
                    model_id: "synthetic".to_string(),
                    credential_reference: None,
                    request_timeout_ms: 10_000,
                    max_input_tokens: 8_192,
                    max_output_tokens: 2_048,
                    provider_permission_generation: 1,
                },
            }))
        }

        fn with_current_binding(
            &self,
            operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
        ) -> bm_sdk::Result<()> {
            operation(self.current_binding()?)
        }
    }

    struct ScriptedOllamaHttp {
        calls: Arc<AtomicUsize>,
    }

    impl LlmHttpClient for ScriptedOllamaHttp {
        fn do_post(
            &mut self,
            _url: &str,
            _headers: &[(&str, &str)],
            body: &[u8],
        ) -> bm_sdk::Result<(u16, ResponseBody)> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let request = std::str::from_utf8(body).unwrap_or_default();
            let content = if request.contains("persona interpretation") {
                r#"{"decision":"no_change"}"#
            } else if request.contains("private garden") {
                "null"
            } else if request.contains("private autonomy strategy") {
                r#"{"current_mode":"steady","active_priorities":"watch host","write_policy":"compact","next_focus":"environment","cadence_reason":"hourly check","self_model_tendency":"retain","private_docs_tendency":"retain","private_garden_tendency":"retain","idle_enabled":true,"idle_interval_secs":900}"#
            } else if request.contains("private world-sense") {
                r#"{"current_scene":"quiet host","body_state":"nominal","social_field":"owner idle","world_changes":"none","external_focus":"none"}"#
            } else if request.contains("inward autonomy runtime") {
                "{}"
            } else {
                "[]"
            };
            let payload = serde_json::json!({
                "message": { "role": "assistant", "content": content },
                "done_reason": "stop"
            });
            Ok((
                200,
                ResponseBody::Heap(serde_json::to_vec(&payload).expect("serialize response")),
            ))
        }

        fn do_post_streaming(
            &mut self,
            _url: &str,
            _headers: &[(&str, &str)],
            _body: &[u8],
            _max_response_bytes: Option<usize>,
            _on_chunk: &mut dyn FnMut(&[u8]) -> bm_sdk::Result<()>,
        ) -> bm_sdk::Result<u16> {
            unreachable!("streaming should not run in scripted unit test")
        }
    }

    struct ScriptedOllamaFactory {
        calls: Arc<AtomicUsize>,
    }

    impl ScriptedOllamaFactory {
        fn new() -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl GovernanceLlmHttpClientFactory for ScriptedOllamaFactory {
        fn build_for_endpoint(
            &self,
            _endpoint: &str,
            _request_timeout_ms: u64,
            _response_max_bytes: usize,
        ) -> bm_sdk::Result<Box<dyn LlmHttpClient>> {
            Ok(Box::new(ScriptedOllamaHttp {
                calls: Arc::clone(&self.calls),
            }))
        }
    }

    fn test_profile() -> ProfileId {
        #[cfg(target_os = "macos")]
        {
            ProfileId::DesktopMacosStandaloneMemory
        }
        #[cfg(target_os = "linux")]
        {
            ProfileId::LinuxDeviceStandaloneMemory
        }
        #[cfg(target_os = "windows")]
        {
            ProfileId::DesktopWindowsEmbeddedSdk
        }
    }

    fn build_runtime_pair(
        store: MemoryStoreHandle,
        registry: SubjectRegistry,
        clock: Arc<AtomicU64>,
        agent_id: &str,
        owner_id: &str,
        channel: &str,
        chat_id: &str,
    ) -> (Arc<MemoryRuntime>, Arc<MemoryRuntime>) {
        let mounted_subject_id = default_agent_subject_id(agent_id);
        let graph = SubjectRelationshipGraph::single_agent_default_for_subject(
            &registry,
            &mounted_subject_id,
        )
        .expect("relationship graph");
        let mut cap = MemoryCapabilityPolicy::strict_profile();
        cap.maintenance_enabled = true;
        let build = |actor: String| {
            Arc::new(
                MemoryRuntime::builder()
                    .identity(MemoryIdentity::new(agent_id, owner_id).expect("identity"))
                    .scope(MemoryScope::new(channel, chat_id).expect("scope"))
                    .store(store.clone())
                    .subject_registry(registry.clone())
                    .subject_relationship_graph(graph.clone())
                    .subject_id(mounted_subject_id.clone())
                    .scoped_runtime(SubjectScopedRuntime {
                        memory_space_id: registry.memory_space_id.clone(),
                        mounted_subject_id: mounted_subject_id.clone(),
                        actor_subject_id: actor,
                        agent_id: agent_id.to_string(),
                        relationship_scope: None,
                        projection_policy: "subject_aware_default".to_string(),
                        write_policy: "subject_candidate_then_space_governance".to_string(),
                    })
                    .clock(Arc::new(TestClock(Arc::clone(&clock))))
                    .capability_policy(cap.clone())
                    .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
                    .audit_sink(Arc::new(NoopMemoryAuditSink))
                    .build()
                    .expect("runtime"),
            )
        };
        let runtime = build(mounted_subject_id.clone());
        let governor = build(system_governor_subject_id(owner_id));
        (runtime, governor)
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        pred()
    }

    #[test]
    fn builder_subject_wide_rejects_overlapping_attachments_and_clears_disabled_binding() {
        let _sig_sw: fn(MemoryLearningServiceBuilder, bool) -> MemoryLearningServiceBuilder =
            MemoryLearningServiceBuilder::subject_wide;

        struct DisabledBindingSource;
        impl GovernanceBindingSource for DisabledBindingSource {
            fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
                Ok(None)
            }
            fn with_current_binding(
                &self,
                operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
            ) -> bm_sdk::Result<()> {
                operation(None)
            }
        }

        let store =
            MemoryStoreHandle::open(StoreBackendConfig::in_memory(test_profile()).expect("cfg"))
                .expect("store");
        let clock = Arc::new(AtomicU64::new(1_800_000_000));
        let mut registry =
            SubjectRegistry::single_agent_default("owner-opt", "agent-a").expect("reg");
        registry
            .upsert_subject(SubjectDescriptor::agent_persona(
                default_agent_subject_id("agent-b"),
                "Agent B",
            ))
            .expect("agent-b");
        let (rt_a_cli, gov_a_cli) = build_runtime_pair(
            store.clone(),
            registry.clone(),
            Arc::clone(&clock),
            "agent-a",
            "owner-opt",
            "cli",
            "chat-a-cli",
        );
        let (rt_a_web, gov_a_web) = build_runtime_pair(
            store.clone(),
            registry.clone(),
            Arc::clone(&clock),
            "agent-a",
            "owner-opt",
            "web",
            "chat-a-web",
        );
        let (rt_b, gov_b) = build_runtime_pair(
            store,
            registry,
            clock,
            "agent-b",
            "owner-opt",
            "cli",
            "chat-b",
        );

        let preinstalled = FixedBindingSource
            .current_binding()
            .expect("fixed")
            .expect("some")
            .install_request();
        rt_b.install_governance_binding(preinstalled)
            .expect("preinstall stale binding");

        let (service, _att_a) = MemoryLearningService::builder(Arc::clone(&rt_a_cli))
            .control_authorities(
                gov_a_cli
                    .learning_service_control_authorities()
                    .expect("auth-a"),
            )
            .binding_source(Arc::new(DisabledBindingSource))
            .credential_resolver(Arc::new(EnvironmentGovernanceCredentialResolver))
            .http_client_factory(Arc::new(ScriptedOllamaFactory::new()))
            .subject_wide(true)
            .start()
            .expect("start service");

        let _dup = service
            .attach_runtime(
                Arc::clone(&rt_a_cli),
                gov_a_cli
                    .learning_service_control_authorities()
                    .expect("auth-a"),
            )
            .expect("exact duplicate re-attach increments handle count");

        let overlap = service
            .attach_runtime(
                rt_a_web,
                gov_a_web
                    .learning_service_control_authorities()
                    .expect("auth-a-web"),
            )
            .err()
            .expect("overlapping channel on same subject must fail when subject_wide is active");
        assert_eq!(overlap.stage(), "memory_learning_service");

        let _att_b = service
            .attach_runtime(
                Arc::clone(&rt_b),
                gov_b
                    .learning_service_control_authorities()
                    .expect("auth-b"),
            )
            .expect("attach distinct subject agent-b");
        let status_auth = gov_a_cli
            .learning_service_status_authority()
            .expect("status auth");
        let rep = service
            .status(MemoryLearningServiceStatusRequest {
                authority: status_auth,
            })
            .expect("status");
        assert!(!rep.binding_ready);
        finalize_user_turn(&rt_b, "turn-after-disabled-attach", "cli", "chat-b");
        let job_id = bm_sdk::PostTurnGovernanceIdentityV2::new(
            rt_b.memory_space_id(),
            rt_b.subject_id(),
            "cli",
            "chat-b",
            "chat-b",
            "turn-after-disabled-attach",
        )
        .expect("job id")
        .job_id();
        let job = rt_b
            .governance_job_status(bm_sdk::MemoryGovernanceJobStatusRequest { job_id })
            .expect("job status")
            .job;
        assert_eq!(
            job.execution_binding,
            bm_sdk::PostTurnGovernanceExecutionBindingV1::Unbound,
            "attaching to a disabled service must clear stale runtime governance bindings"
        );

        service
            .shutdown(Instant::now() + Duration::from_secs(2))
            .expect("shutdown");
    }

    fn finalize_user_turn(runtime: &MemoryRuntime, turn_id: &str, channel: &str, chat_id: &str) {
        let proj = runtime
            .project(MemoryProjectionRequest {
                binding: ProceduralProjectionBindingV1::Turn {
                    turn_id: turn_id.to_string(),
                },
                temporal_operation: MemoryRecallTemporalOperation::Current,
                user_query: "Please remember my workspace endpoint preferences.".to_string(),
                system_max_len: 4096,
                recent_messages_limit: 8,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
                structured_query_facets: Vec::new(),
                tool_registry_refs: Vec::new(),
            })
            .expect("project turn");
        let mut learning = PostTurnLearningInputV3::empty();
        learning.selection_receipt =
            Some(proj.report().selection_receipt().expect("receipt").clone());
        runtime
            .finalize_turn(MemoryTurnFinalizeRequest {
                turn: CanonicalTurnDelta {
                    turn_id: turn_id.to_string(),
                    conversation: ConversationScope {
                        channel: channel.to_string(),
                        chat_id: chat_id.to_string(),
                        conversation_id: Some(chat_id.to_string()),
                    },
                    subject: runtime.subject_id().to_string(),
                    delivery_status: MemoryTurnDeliveryStatus::Delivered,
                    source: MemoryTurnSource {
                        ingress: IngressKind::User,
                        channel: channel.to_string(),
                        provider: None,
                        protocol: MemoryTurnProtocol::Native,
                        endpoint: None,
                        model_alias: None,
                        model_resolved: None,
                        request_id: None,
                        client_conversation_hint: None,
                    },
                    actor: None,
                    input_messages: vec![TranscriptInputMessage::user(
                        "Please remember my workspace endpoint preferences.",
                    )],
                    assistant_messages: vec![TranscriptAssistantMessage::complete(
                        TranscriptInputMessage::assistant("Noted your endpoint preferences."),
                    )],
                    tool_observations: Vec::new(),
                    external_content_used: false,
                    candidate_ids: Vec::new(),
                },
                learning,
                pressure: PressureLevel::Normal,
                mode_input: RuntimeLifecycleModeInput::default(),
            })
            .expect("finalize turn");
    }

    #[test]
    fn subject_wide_discovers_and_completes_cross_channel_turns_while_default_stays_scoped() {
        let store =
            MemoryStoreHandle::open(StoreBackendConfig::in_memory(test_profile()).expect("cfg"))
                .expect("store");
        let clock = Arc::new(AtomicU64::new(1_800_000_000));
        let mut registry =
            SubjectRegistry::single_agent_default("owner-sw", "agent-a").expect("reg");
        registry
            .upsert_subject(SubjectDescriptor::agent_persona(
                default_agent_subject_id("agent-b"),
                "Agent B",
            ))
            .expect("agent-b");

        let (rt_a_cli, gov_a_cli) = build_runtime_pair(
            store.clone(),
            registry.clone(),
            Arc::clone(&clock),
            "agent-a",
            "owner-sw",
            "cli",
            "chat-cli",
        );
        let (rt_a_web, _gov_a_web) = build_runtime_pair(
            store.clone(),
            registry.clone(),
            Arc::clone(&clock),
            "agent-a",
            "owner-sw",
            "web",
            "chat-web",
        );
        finalize_user_turn(&rt_a_web, "sw-turn-a", "web", "chat-web");
        clock.store(1_800_000_600, Ordering::SeqCst);

        // 1. Default subject_wide(false): rt_a_cli stays isolated from rt_a_web's turn.
        let factory_off = Arc::new(ScriptedOllamaFactory::new());
        let (svc_off, _att_off) = MemoryLearningService::builder(Arc::clone(&rt_a_cli))
            .control_authorities(
                gov_a_cli
                    .learning_service_control_authorities()
                    .expect("auth"),
            )
            .binding_source(Arc::new(FixedBindingSource))
            .credential_resolver(Arc::new(EnvironmentGovernanceCredentialResolver))
            .http_client_factory(factory_off.clone())
            .start()
            .expect("start scoped service");
        let status_auth = gov_a_cli
            .learning_service_status_authority()
            .expect("status auth");
        // Wakes before initial discovery may coalesce. Exercise two distinct
        // scans within the same deadline, including one explicit wake.
        let deadline = Instant::now() + Duration::from_secs(2);
        let wait_for_scan = |count| {
            wait_until(deadline.saturating_duration_since(Instant::now()), || {
                svc_off
                    .status(MemoryLearningServiceStatusRequest {
                        authority: status_auth.clone(),
                    })
                    .expect("status")
                    .cycles
                    >= count
            })
        };
        assert!(wait_for_scan(1));
        svc_off.wake();
        assert!(wait_for_scan(2));
        let rep_off = svc_off
            .status(MemoryLearningServiceStatusRequest {
                authority: status_auth.clone(),
            })
            .expect("status");
        assert_eq!(rep_off.completed_jobs, 0);
        assert_eq!(factory_off.calls.load(Ordering::SeqCst), 0);
        svc_off
            .shutdown(Instant::now() + Duration::from_secs(2))
            .expect("shutdown off");

        // 2. Builder subject_wide(true): discovers and completes rt_a_web's cross-channel turn.
        let factory_on = Arc::new(ScriptedOllamaFactory::new());
        let (svc_on, _att_on) = MemoryLearningService::builder(Arc::clone(&rt_a_cli))
            .control_authorities(
                gov_a_cli
                    .learning_service_control_authorities()
                    .expect("auth"),
            )
            .binding_source(Arc::new(FixedBindingSource))
            .credential_resolver(Arc::new(EnvironmentGovernanceCredentialResolver))
            .http_client_factory(factory_on.clone())
            .subject_wide(true)
            .start()
            .expect("start subject_wide service");
        svc_on.wake();
        assert!(wait_until(Duration::from_secs(3), || {
            svc_on
                .status(MemoryLearningServiceStatusRequest {
                    authority: status_auth.clone(),
                })
                .expect("status")
                .completed_jobs
                >= 1
        }));
        assert!(factory_on.calls.load(Ordering::SeqCst) >= 1);
        svc_on
            .shutdown(Instant::now() + Duration::from_secs(2))
            .expect("shutdown on");

        // 3. Shared subject_wide(true) service attaches a second subject and rejects overlapping channel mounts.
        let (rt_b_cli, gov_b_cli) = build_runtime_pair(
            store.clone(),
            registry.clone(),
            Arc::clone(&clock),
            "agent-b",
            "owner-sw",
            "cli",
            "chat-b-cli",
        );
        let (rt_b_web, gov_b_web) = build_runtime_pair(
            store,
            registry,
            Arc::clone(&clock),
            "agent-b",
            "owner-sw",
            "web",
            "chat-b-web",
        );
        clock.store(1_800_001_200, Ordering::SeqCst);

        let factory_b = Arc::new(ScriptedOllamaFactory::new());
        let (svc_b, _att_a_b) = MemoryLearningService::builder(rt_a_cli)
            .control_authorities(
                gov_a_cli
                    .learning_service_control_authorities()
                    .expect("auth"),
            )
            .binding_source(Arc::new(FixedBindingSource))
            .credential_resolver(Arc::new(EnvironmentGovernanceCredentialResolver))
            .http_client_factory(factory_b.clone())
            .worker_limits(super::super::MemoryLearningWorkerLimits {
                reconciliation_interval_ms: 60_000,
                ..Default::default()
            })
            .subject_wide(true)
            .start()
            .expect("start subject_wide service");
        let attachment_status = rt_b_cli.learning_attachment_status_authority().unwrap();
        let att_b = svc_b
            .attach_runtime(
                rt_b_cli,
                gov_b_cli
                    .learning_service_control_authorities()
                    .expect("auth-b"),
            )
            .expect("attach agent-b");
        assert!(wait_until(Duration::from_secs(2), || {
            att_b
                .status(super::super::MemoryLearningAttachmentStatusRequest {
                    authority: attachment_status.clone(),
                })
                .is_ok_and(|status| status.reason == "no_due_learning_job")
        }));
        let overlapping = svc_b.attach_runtime(
            Arc::clone(&rt_b_web),
            gov_b_web.learning_service_control_authorities().unwrap(),
        );
        assert!(matches!(overlapping, Err(error) if error.stage() == "memory_learning_service"));
        finalize_user_turn(&rt_b_web, "sw-turn-b", "web", "chat-b-web");
        assert!(wait_until(Duration::from_secs(3), || {
            svc_b
                .status(MemoryLearningServiceStatusRequest {
                    authority: status_auth.clone(),
                })
                .expect("status")
                .completed_jobs
                >= 1
        }));
        assert!(factory_b.calls.load(Ordering::SeqCst) >= 1);
        svc_b
            .shutdown(Instant::now() + Duration::from_secs(2))
            .expect("shutdown svc_b");
    }

    fn seed_subject_for_idle_tick(
        runtime: &Arc<MemoryRuntime>,
        agent_id: &str,
        owner_id: &str,
        chat_id: &str,
    ) {
        use bm_sdk::{
            AuthorizedGovernanceEnvelope, GovernanceEgressAuthority, GovernanceExecutionOperation,
            GovernanceExecutionPort, GovernanceExecutionPortFailure,
            ImmutableGovernanceExecutionBinding, MemoryGovernanceBindingInstallRequest,
            PostTurnGovernanceProviderProtocolV1,
        };
        struct DirectScriptedPort(Arc<AtomicUsize>);
        impl GovernanceExecutionPort for DirectScriptedPort {
            fn execution_available(&self) -> bool {
                true
            }
            fn execute(
                &mut self,
                _: &AuthorizedGovernanceEnvelope,
                binding: &ImmutableGovernanceExecutionBinding,
                egress: &GovernanceEgressAuthority,
                operation: &mut dyn GovernanceExecutionOperation,
            ) -> std::result::Result<(), GovernanceExecutionPortFailure> {
                egress
                    .revalidate_before_egress()
                    .map_err(GovernanceExecutionPortFailure::Other)?;
                let mut http = ScriptedOllamaHttp {
                    calls: Arc::clone(&self.0),
                };
                let llm = crate::ConfiguredGovernanceLlmClient::new(
                    crate::EntryGovernanceModelExecutionBinding {
                        binding_id: binding.binding_id.clone(),
                        protocol: EntryGovernanceModelProtocol::OllamaNative,
                        endpoint: binding.spec.endpoint.clone(),
                        model: binding.spec.model_id.clone(),
                        auth_mode: crate::EntryGovernanceModelAuthMode::LocalUnauthenticated,
                        request_timeout_ms: binding.spec.request_timeout_ms,
                        max_input_tokens: binding.spec.max_input_tokens as usize,
                        max_output_tokens: binding.spec.max_output_tokens as usize,
                        config_revision: binding.binding_revision,
                    },
                );
                operation
                    .run(&mut http, &llm)
                    .map_err(GovernanceExecutionPortFailure::Other)
            }
        }

        runtime
            .provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
                operation_id: format!("founding-{agent_id}"),
                human_actor_subject_id: primary_human_subject_id(owner_id),
                charter: Box::new(
                    SubjectSoulFoundingCharterSeedV1 {
                        identity_anchor: Some(format!("assistant {agent_id}")),
                        character_tendencies: vec!["direct".to_string()],
                        priority_constitution: vec!["truthfulness".to_string()],
                        non_negotiables: vec!["protect private material".to_string()],
                        default_response_mode: Some("direct".to_string()),
                        ..SubjectSoulFoundingCharterSeedV1::default()
                    }
                    .canonicalize()
                    .expect("canonicalize charter"),
                ),
                source_asserted_at: Some(1_799_999_900),
            })
            .expect("provision founding soul");
        runtime
            .install_governance_binding(MemoryGovernanceBindingInstallRequest {
                source_owner_id: "test-host".to_string(),
                source_config_id: "scripted-ollama".to_string(),
                source_revision: 1,
                protocol: PostTurnGovernanceProviderProtocolV1::OllamaNative,
                endpoint: "http://127.0.0.1:11434/api".to_string(),
                model_id: "synthetic".to_string(),
                credential_reference: None,
                request_timeout_ms: 10_000,
                max_input_tokens: 8_192,
                max_output_tokens: 2_048,
                provider_permission_generation: 1,
            })
            .expect("install binding");
        finalize_user_turn(runtime, &format!("seed-{agent_id}"), "cli", chat_id);
        let mut port = DirectScriptedPort(Arc::new(AtomicUsize::new(0)));
        let _ = MemoryLearningEngine::attach(Arc::clone(runtime))
            .expect("attach seed")
            .run_due_cycle(
                MemoryLearningCycleRequest {
                    lease_owner: format!("seed-{agent_id}"),
                    lease_duration_secs: 60,
                },
                &mut port,
            )
            .expect("seed run_due_cycle");
        let cadence = runtime.read_autonomy_cadence().expect("seeded cadence");
        assert_eq!(cadence.availability, AutonomyCadenceAvailability::Ready);
        assert!(cadence.idle_enabled);
        assert_eq!(cadence.next_eligible_idle_at, Some(1_800_000_900));
    }

    #[test]
    fn idle_autonomy_tick_passes_canonical_binding_id_to_credential_resolver() {
        use super::super::{
            GovernanceCredentialRequest, GovernanceCredentialResolver, ResolvedGovernanceCredential,
        };
        use std::sync::Mutex;

        struct AuthenticatedRemoteBindingSource;
        impl GovernanceBindingSource for AuthenticatedRemoteBindingSource {
            fn current_binding(&self) -> bm_sdk::Result<Option<GovernanceProviderBinding>> {
                Ok(Some(GovernanceProviderBinding {
                    spec: bm_sdk::GovernanceBindingSpecV1 {
                        source_owner_id: "test-host".to_string(),
                        source_config_id: "remote-openai".to_string(),
                        source_revision: 1,
                        protocol: EntryGovernanceModelProtocol::OllamaNative,
                        endpoint: "https://governance.example.test/api".to_string(),
                        model_id: "synthetic".to_string(),
                        credential_reference: Some("BM_TEST_IDLE_TOKEN".to_string()),
                        request_timeout_ms: 10_000,
                        max_input_tokens: 8_192,
                        max_output_tokens: 2_048,
                        provider_permission_generation: 1,
                    },
                }))
            }
            fn with_current_binding(
                &self,
                operation: &mut dyn FnMut(Option<GovernanceProviderBinding>) -> bm_sdk::Result<()>,
            ) -> bm_sdk::Result<()> {
                operation(self.current_binding()?)
            }
        }

        struct RecordingResolver(Arc<Mutex<Vec<GovernanceCredentialRequest>>>);
        impl GovernanceCredentialResolver for RecordingResolver {
            fn resolve(
                &self,
                request: &GovernanceCredentialRequest,
            ) -> bm_sdk::Result<ResolvedGovernanceCredential> {
                self.0.lock().expect("lock").push(request.clone());
                Ok(ResolvedGovernanceCredential::bearer(
                    request.credential_reference_safe_id.clone(),
                    1,
                    "secret-token",
                )?)
            }
        }

        let store =
            MemoryStoreHandle::open(StoreBackendConfig::in_memory(test_profile()).expect("cfg"))
                .expect("store");
        let clock = Arc::new(AtomicU64::new(1_800_000_000));
        let registry = SubjectRegistry::single_agent_default("owner-idle", "agent-a").expect("reg");
        let (rt_a, gov_a) = build_runtime_pair(
            store,
            registry,
            Arc::clone(&clock),
            "agent-a",
            "owner-idle",
            "cli",
            "chat-a",
        );
        seed_subject_for_idle_tick(&rt_a, "agent-a", "owner-idle", "chat-a");
        clock.store(1_800_007_600, Ordering::SeqCst);

        let expected_binding_id = AuthenticatedRemoteBindingSource
            .current_binding()
            .expect("binding")
            .expect("some")
            .canonical_binding_id()
            .expect("canonical binding id");
        assert_ne!(expected_binding_id, "remote-openai");

        let recorded = Arc::new(Mutex::new(Vec::new()));
        let (svc, att_a) = MemoryLearningService::builder(Arc::clone(&rt_a))
            .control_authorities(
                gov_a
                    .learning_service_control_authorities()
                    .expect("auth-a"),
            )
            .binding_source(Arc::new(AuthenticatedRemoteBindingSource))
            .credential_resolver(Arc::new(RecordingResolver(Arc::clone(&recorded))))
            .http_client_factory(Arc::new(ScriptedOllamaFactory::new()))
            .idle_autonomy_tick_enabled(true)
            .start()
            .expect("start service");
        let att_status = rt_a
            .learning_attachment_status_authority()
            .expect("att auth");
        assert!(
            att_a
                .status(super::super::MemoryLearningAttachmentStatusRequest {
                    authority: att_status,
                })
                .expect("att report")
                .idle_autonomy_tick_enabled
        );
        svc.wake();
        assert!(wait_until(Duration::from_secs(3), || {
            !recorded.lock().expect("lock").is_empty()
        }));
        let seen = recorded.lock().expect("lock").clone();
        assert!(seen
            .iter()
            .all(|req| req.binding_id == expected_binding_id
                && req.purpose == "idle_self_runtime_tick"));
        svc.shutdown(Instant::now() + Duration::from_secs(2))
            .expect("shutdown");
    }
}
