use bm_entry::{
    EntryAuthConfig, EntryAuthDecision, EntryBearerPrincipal, EntryOperationCapability,
};
use bm_llm_gateway::{
    GatewayOllamaAppScopeConfig, GatewayScopeRequest, GatewayScopeResolver,
    GatewayScopeResolverConfig, GatewayTrustedHeaders,
};

mod support;

fn remote_auth(
    principal_id: &str,
    owner_id: &str,
    capabilities: impl IntoIterator<Item = EntryOperationCapability>,
) -> EntryAuthDecision {
    let config = EntryAuthConfig::required_bearer_principal(
        "scope-token",
        EntryBearerPrincipal::new(principal_id, owner_id, capabilities),
    );
    config.verify_bearer(Some("Bearer scope-token"))
}

#[test]
fn body_conversation_is_stable_across_requests_and_client_hint_has_precedence() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig::default_for_local_dev());
    let mut request = support::loopback_scope_request("conversation-binding");
    request.body_conversation_hint = Some("body-thread".into());
    request.request_id_hint = Some("request-one".into());
    let first = resolver.resolve(&request).unwrap();
    request.request_id_hint = Some("request-two".into());
    let second = resolver.resolve(&request).unwrap();
    assert_eq!(first.entry_scope, second.entry_scope);
    assert_eq!(
        first.entry_scope.scope.conversation_id.as_deref(),
        Some("body-thread")
    );
    request.client_conversation_hint = Some("client-thread".into());
    assert_eq!(
        resolver
            .resolve(&request)
            .unwrap()
            .entry_scope
            .scope
            .conversation_id
            .as_deref(),
        Some("client-thread")
    );
    request.client_conversation_hint = Some("   ".into());
    assert!(resolver.resolve(&request).is_err());
}

#[test]
fn scope_resolver_never_accepts_owner_from_untrusted_headers() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig {
        local_owner_id: Some("local-owner".to_string()),
        first_run_owner_id: Some("first-run-owner".to_string()),
        default_agent_id: "agent-default".to_string(),
        default_channel: "llm.gateway".to_string(),
        default_chat_id: None,
        trusted_headers: GatewayTrustedHeaders::none(),
        ollama_app: GatewayOllamaAppScopeConfig::disabled(),
    });
    let mut request = support::loopback_scope_request("scope-test");
    request.headers.insert(
        "x-bm-owner-id".to_string(),
        "attacker-owner-from-header".to_string(),
    );

    let resolved = resolver.resolve(&request).expect("resolve scope");

    assert_eq!(resolved.entry_scope.identity.owner_id, "local-owner");
    assert!(!resolved
        .audit_safe_summary
        .contains("attacker-owner-from-header"));
}

#[test]
fn scope_resolver_owner_source_order_uses_bearer_owner_then_local_then_first_run() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig {
        local_owner_id: Some("local-owner".to_string()),
        first_run_owner_id: Some("first-run-owner".to_string()),
        default_agent_id: "agent-default".to_string(),
        default_channel: "llm.gateway".to_string(),
        default_chat_id: None,
        trusted_headers: GatewayTrustedHeaders::none(),
        ollama_app: GatewayOllamaAppScopeConfig::disabled(),
    });
    let resolved = resolver
        .resolve(&GatewayScopeRequest {
            auth: remote_auth(
                "service-principal",
                "token-owner",
                [
                    EntryOperationCapability::Project,
                    EntryOperationCapability::Maintain,
                ],
            ),
            ..support::loopback_scope_request("unused")
        })
        .expect("resolve token owner");
    assert_eq!(resolved.entry_scope.identity.owner_id, "token-owner");
    assert_eq!(resolved.audit_principal_id, "service-principal");
    assert_eq!(resolved.capabilities, ["project", "maintain"]);

    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig {
        local_owner_id: None,
        first_run_owner_id: Some("first-run-owner".to_string()),
        default_agent_id: "agent-default".to_string(),
        default_channel: "llm.gateway".to_string(),
        default_chat_id: None,
        trusted_headers: GatewayTrustedHeaders::none(),
        ollama_app: GatewayOllamaAppScopeConfig::disabled(),
    });
    let resolved = resolver
        .resolve(&support::loopback_scope_request("scope-test"))
        .expect("resolve first-run owner");
    assert_eq!(resolved.entry_scope.identity.owner_id, "first-run-owner");
}

#[test]
fn scope_resolver_uses_trusted_agent_channel_chat_headers_and_bearer_owner() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig {
        local_owner_id: Some("local-owner".to_string()),
        first_run_owner_id: Some("first-run-owner".to_string()),
        default_agent_id: "agent-default".to_string(),
        default_channel: "llm.gateway".to_string(),
        default_chat_id: None,
        trusted_headers: GatewayTrustedHeaders {
            agent_id: Some("x-bm-agent-id".to_string()),
            channel: Some("x-bm-channel".to_string()),
            chat_id: Some("x-bm-chat-id".to_string()),
        },
        ollama_app: GatewayOllamaAppScopeConfig::disabled(),
    });
    let mut request = GatewayScopeRequest {
        auth: remote_auth(
            "service-principal",
            "token-owner",
            EntryOperationCapability::all().iter().copied(),
        ),
        ..support::loopback_scope_request("unused")
    };
    request
        .headers
        .insert("x-bm-agent-id".to_string(), "agent-header".to_string());
    request
        .headers
        .insert("x-bm-channel".to_string(), "ide.zed".to_string());
    request
        .headers
        .insert("x-bm-chat-id".to_string(), "chat-header".to_string());

    let resolved = resolver.resolve(&request).expect("resolve scope");

    assert_eq!(resolved.entry_scope.identity.owner_id, "token-owner");
    assert_eq!(resolved.entry_scope.identity.agent_id, "agent-header");
    assert_eq!(resolved.entry_scope.scope.channel, "ide.zed");
    assert_eq!(resolved.entry_scope.scope.chat_id, "chat-header");
}

#[test]
fn loopback_principal_is_audit_identity_and_never_becomes_owner() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig {
        local_owner_id: Some("local-owner".to_string()),
        first_run_owner_id: Some("first-run-owner".to_string()),
        default_agent_id: "agent-default".to_string(),
        default_channel: "llm.gateway".to_string(),
        default_chat_id: None,
        trusted_headers: GatewayTrustedHeaders::none(),
        ollama_app: GatewayOllamaAppScopeConfig::disabled(),
    });

    let resolved = resolver
        .resolve(&GatewayScopeRequest {
            ..support::loopback_scope_request("local-service-principal")
        })
        .expect("resolve loopback scope");

    assert_eq!(resolved.owner_id, "local-owner");
    assert_eq!(resolved.audit_principal_id, "local-service-principal");
}

#[test]
fn bearer_capability_check_rejects_missing_gateway_operation() {
    let request = GatewayScopeRequest {
        auth: remote_auth(
            "service-principal",
            "token-owner",
            [EntryOperationCapability::Project],
        ),
        ..support::loopback_scope_request("unused")
    };

    let error = request
        .require_capabilities(&[
            EntryOperationCapability::Project,
            EntryOperationCapability::Maintain,
        ])
        .expect_err("maintain capability must be required");

    assert_eq!(error.key(), bm_llm_gateway::GatewayErrorKey::Forbidden);
    assert!(error.message().contains("maintain"));
}

#[test]
fn scope_resolver_can_use_configured_default_chat_id_for_local_gateway_and_mcp_pairing() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig {
        local_owner_id: Some("local-owner".to_string()),
        first_run_owner_id: Some("first-run-owner".to_string()),
        default_agent_id: "agent-default".to_string(),
        default_channel: "llm.gateway".to_string(),
        default_chat_id: Some("chat-shared".to_string()),
        trusted_headers: GatewayTrustedHeaders::none(),
        ollama_app: GatewayOllamaAppScopeConfig::disabled(),
    });

    let resolved = resolver
        .resolve(&support::loopback_scope_request("scope-test"))
        .expect("resolve configured chat");

    assert_eq!(resolved.entry_scope.scope.chat_id, "chat-shared");
}

#[test]
fn scope_resolver_stable_hash_changes_by_workspace_digest_without_leaking_path() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig::default_for_local_dev());
    let left = GatewayScopeRequest {
        workspace_root_digest: Some("digest-left".to_string()),
        client_conversation_hint: Some("thread-1".to_string()),
        model_alias: Some("local-model".to_string()),
        ..support::loopback_scope_request("scope-test")
    };

    let mut right = left.clone();
    right.workspace_root_digest = Some("digest-right".to_string());

    let resolved_left_a = resolver.resolve(&left).expect("resolve left a");
    let resolved_left_b = resolver.resolve(&left).expect("resolve left b");
    let resolved_right = resolver.resolve(&right).expect("resolve right");

    assert_eq!(
        resolved_left_a.entry_scope.scope.chat_id,
        resolved_left_b.entry_scope.scope.chat_id
    );
    assert_ne!(
        resolved_left_a.entry_scope.scope.chat_id,
        resolved_right.entry_scope.scope.chat_id
    );
    assert!(!resolved_left_a.audit_safe_summary.contains("/Users/alice"));
}

#[test]
fn non_ollama_app_scope_preserves_request_id_fallback() {
    let resolver = GatewayScopeResolver::new(GatewayScopeResolverConfig::default_for_local_dev());
    let base = GatewayScopeRequest {
        model_alias: Some("local-model".to_string()),
        ..support::loopback_scope_request("scope-test")
    };
    let mut first = base.clone();
    first.request_id_hint = Some("request-a".to_string());
    let mut second = base;
    second.request_id_hint = Some("request-b".to_string());

    let resolved_first = resolver.resolve(&first).expect("resolve first");
    let resolved_second = resolver.resolve(&second).expect("resolve second");

    assert_ne!(
        resolved_first.entry_scope.scope.chat_id,
        resolved_second.entry_scope.scope.chat_id
    );
}

#[test]
fn ollama_app_scope_ignores_transient_request_id_for_internal_new_chat_requests() {
    let mut config = GatewayScopeResolverConfig::default_for_local_dev();
    config.ollama_app = GatewayOllamaAppScopeConfig {
        enabled: true,
        local_app_identity: "ollama-app".to_string(),
    };
    let resolver = GatewayScopeResolver::new(config);
    let base = GatewayScopeRequest {
        model_alias: Some("qwen3.5:0.8b".to_string()),
        ..support::loopback_scope_request("scope-test")
    };
    let mut first = base.clone();
    first.request_id_hint = Some("request-a".to_string());
    let mut second = base;
    second.request_id_hint = Some("request-b".to_string());

    let resolved_first = resolver.resolve(&first).expect("resolve first");
    let resolved_second = resolver.resolve(&second).expect("resolve second");

    assert_eq!(
        resolved_first.entry_scope.scope.chat_id,
        resolved_second.entry_scope.scope.chat_id
    );
    assert!(resolved_first
        .audit_safe_summary
        .contains("ollama_app_hint_source=local_app_daily_bucket"));
    assert!(!resolved_first.has_explicit_conversation_scope);
    assert!(!resolved_first.audit_safe_summary.contains("request-a"));
}

#[test]
fn ollama_app_scope_prefers_referer_chat_path_over_daily_bucket() {
    let mut config = GatewayScopeResolverConfig::default_for_local_dev();
    config.ollama_app = GatewayOllamaAppScopeConfig {
        enabled: true,
        local_app_identity: "ollama-app".to_string(),
    };
    let resolver = GatewayScopeResolver::new(config);
    let mut request = GatewayScopeRequest {
        model_alias: Some("qwen3.5:0.8b".to_string()),
        ..support::loopback_scope_request("scope-test")
    };
    request.headers.insert(
        "referer".to_string(),
        "app://ollama/c/chat-from-ollama-ui".to_string(),
    );
    request.request_id_hint = Some("transient-request".to_string());

    let resolved_a = resolver.resolve(&request).expect("resolve a");
    request.request_id_hint = Some("another-transient-request".to_string());
    let resolved_b = resolver.resolve(&request).expect("resolve b");

    assert_eq!(
        resolved_a.entry_scope.scope.chat_id,
        resolved_b.entry_scope.scope.chat_id
    );
    assert!(resolved_a
        .audit_safe_summary
        .contains("ollama_app_hint_source=referer_chat_path"));
    assert!(resolved_a.has_explicit_conversation_scope);
    assert!(!resolved_a.audit_safe_summary.contains("transient-request"));
}
