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

#[cfg(feature = "governance-model-client-std")]
mod std_http_tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use bm_sdk::{
        ImmutableGovernanceExecutionBinding, LlmClient as _, LlmHttpClient as _, Message,
        PostTurnGovernanceProviderProtocolV1, ResponseBody, ToolChoicePolicy,
    };

    use super::super::{
        CredentialInjectingHttpClient, GovernanceProviderBinding, ResolvedGovernanceCredential,
    };
    use crate::ConfiguredGovernanceLlmClient;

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
            protocol: PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
            credential: Some(credential),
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
                protocol,
                credential: Some(credential),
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
            protocol: PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
            credential: None,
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
            protocol: anthropic_binding.protocol,
            credential: Some(
                ResolvedGovernanceCredential::secret("ref-ant", 1, "sk-ant-synthetic")
                    .expect("credential"),
            ),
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
            protocol: openai_binding.protocol,
            credential: Some(
                ResolvedGovernanceCredential::secret("ref-oai", 1, "sk-openai-synthetic")
                    .expect("credential"),
            ),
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
}
