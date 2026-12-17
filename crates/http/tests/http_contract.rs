use bm_adapter::{AdapterErrorKey, AdapterOperation, TransportKind};
use bm_http::{
    agent_tool_registry_route_specs, console_route_specs, route_specs, HttpMethod, RouteAuth,
    RouteBodyMode,
};

#[test]
fn route_catalog_declares_method_body_auth_and_profile_gate() {
    let routes = route_specs();
    assert_eq!(
        routes.iter().map(|route| route.path).collect::<Vec<_>>(),
        vec![
            "/memory/profile/capabilities",
            "/memory/write",
            "/memory/finalize-turn",
            "/memory/recall",
            "/memory/project",
            "/memory/maintain",
            "/memory/inspect",
            "/memory/recover",
            "/memory/replay",
            "/memory/long-term/list",
            "/memory/long-term/detail",
            "/memory/long-term/mutate",
            "/memory/long-term/policy/list",
            "/memory/long-term/policy/detail",
            "/memory/long-term/policy",
            "/memory/evidence-documents/list",
            "/memory/evidence-documents/replace-logical",
            "/memory/transcript/attrs",
            "/memory/conversations/list",
            "/memory/conversations/create",
            "/memory/conversations/update",
            "/memory/transcript/timeline",
            "/memory/transcript/search",
            "/memory/transcript/compact",
            "/memory/transcript/export",
            "/memory/transcript/turns/begin",
            "/memory/transcript/turns/append",
            "/memory/transcript/turns/finish",
            "/memory/transcript/turns/milestone",
            "/memory/transcript/turns/items",
            "/memory/transcript/blobs/read",
        ]
    );
    let capabilities = routes
        .iter()
        .find(|route| route.path == "/memory/profile/capabilities")
        .expect("capabilities route");
    assert_eq!(capabilities.method, HttpMethod::Get);
    assert_eq!(capabilities.operation, AdapterOperation::Capabilities);
    assert_eq!(capabilities.transport, TransportKind::Http);
    assert!(matches!(capabilities.body, RouteBodyMode::None));
    assert!(matches!(capabilities.auth, RouteAuth::TokenOrLoopback));
    assert!(capabilities.profile_gate_required);
    for (path, operation) in [
        ("/memory/finalize-turn", AdapterOperation::FinalizeTurn),
        ("/memory/long-term/list", AdapterOperation::LongTermList),
        ("/memory/long-term/detail", AdapterOperation::LongTermDetail),
        ("/memory/long-term/mutate", AdapterOperation::LongTermMutate),
        ("/memory/long-term/policy", AdapterOperation::LongTermPolicy),
        (
            "/memory/long-term/policy/list",
            AdapterOperation::LongTermPolicyList,
        ),
        (
            "/memory/long-term/policy/detail",
            AdapterOperation::LongTermPolicyDetail,
        ),
        (
            "/memory/evidence-documents/list",
            AdapterOperation::EvidenceDocumentList,
        ),
        (
            "/memory/evidence-documents/replace-logical",
            AdapterOperation::EvidenceDocumentReplaceLogical,
        ),
        (
            "/memory/transcript/attrs",
            AdapterOperation::TranscriptAttrWrite,
        ),
    ] {
        let route = routes
            .iter()
            .find(|route| route.path == path)
            .unwrap_or_else(|| panic!("missing route {path}"));
        assert_eq!(route.method, HttpMethod::Post);
        assert_eq!(route.operation, operation);
        assert!(matches!(route.body, RouteBodyMode::Json));
        assert!(matches!(route.auth, RouteAuth::TokenOrLoopback));
        assert!(route.profile_gate_required);
    }
}

#[test]
fn console_route_catalog_is_separate_from_memory_operations() {
    let routes = console_route_specs();
    assert!(routes
        .iter()
        .any(|route| route.method == HttpMethod::Get && route.path == "/console/overview"));
    assert!(routes
        .iter()
        .any(|route| route.method == HttpMethod::Get && route.path == "/console/skills"));
    assert!(routes.iter().any(|route| {
        route.method == HttpMethod::Post && route.path == "/console/skills/retire"
    }));
    assert!(routes.iter().any(|route| {
        route.method == HttpMethod::Post && route.path == "/console/skills/detail"
    }));
    assert!(routes.iter().any(|route| {
        route.method == HttpMethod::Patch && route.path == "/console/transports/{id}"
    }));
    for (method, path) in [
        (HttpMethod::Get, "/console/capabilities"),
        (HttpMethod::Get, "/console/ollama-transparent/status"),
        (HttpMethod::Post, "/console/ollama-transparent/preflight"),
        (HttpMethod::Post, "/console/ollama-transparent/enable"),
        (HttpMethod::Post, "/console/ollama-transparent/disable"),
        (HttpMethod::Post, "/console/ollama-transparent/open-app"),
    ] {
        assert!(
            routes
                .iter()
                .any(|route| route.method == method && route.path == path),
            "missing console route {method:?} {path}"
        );
    }
    assert!(routes
        .iter()
        .all(|route| matches!(route.auth, RouteAuth::TokenOrLoopback)));
}

#[test]
fn transcript_attr_http_route_is_declared_as_thin_adapter_operation() {
    let route = route_specs()
        .iter()
        .find(|route| route.path == "/memory/transcript/attrs")
        .expect("transcript attr route");

    assert_eq!(route.method, HttpMethod::Post);
    assert_eq!(route.operation, AdapterOperation::TranscriptAttrWrite);
    assert_eq!(route.body, RouteBodyMode::Json);
    assert!(matches!(route.auth, RouteAuth::TokenOrLoopback));
    assert!(route.profile_gate_required);
}

#[test]
fn agent_tool_registry_route_catalog_declares_body_auth_and_profile_gate() {
    let routes = agent_tool_registry_route_specs();
    assert_eq!(routes.len(), 4);
    for (method, path, body) in [
        (
            HttpMethod::Get,
            "/agent-tool-registries",
            RouteBodyMode::None,
        ),
        (
            HttpMethod::Get,
            "/agent-tool-registries/{id}",
            RouteBodyMode::None,
        ),
        (
            HttpMethod::Put,
            "/agent-tool-registries/{id}",
            RouteBodyMode::Json,
        ),
        (
            HttpMethod::Delete,
            "/agent-tool-registries/{id}",
            RouteBodyMode::None,
        ),
    ] {
        let route = routes
            .iter()
            .find(|route| route.method == method && route.path == path)
            .unwrap_or_else(|| panic!("missing agent tool registry route {method:?} {path}"));
        assert_eq!(route.body, body);
        assert!(matches!(route.auth, RouteAuth::TokenOrLoopback));
        assert!(route.profile_gate_required);
    }
}

#[test]
fn http_adapter_exposes_stable_error_keys() {
    assert_eq!(bm_http::invalid_json_error(), AdapterErrorKey::InvalidJson);
    assert_eq!(bm_http::unauthorized_error(), AdapterErrorKey::Unauthorized);
    assert_eq!(bm_http::forbidden_error(), AdapterErrorKey::Forbidden);
    assert_eq!(
        bm_http::duplicate_idempotency_error(),
        AdapterErrorKey::Duplicated
    );
    assert_eq!(
        bm_http::payload_too_large_error(),
        AdapterErrorKey::PayloadTooLarge
    );
}

#[test]
fn http_crate_manifest_has_no_direct_core_or_store_dependency() {
    let manifest = std::fs::read_to_string(format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR")))
        .expect("manifest");
    let dependencies = manifest
        .split("[dependencies]")
        .nth(1)
        .unwrap_or_default()
        .split('[')
        .next()
        .unwrap_or_default();
    assert!(!dependencies.contains("bm-core"));
    assert!(!dependencies.contains("bm-store"));
    assert!(dependencies.contains("bm-adapter"));
}
