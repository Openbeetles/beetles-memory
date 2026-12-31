#![cfg(feature = "server-std")]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Mutex;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use bm_entry::{
    EntryAuthConfig, EntryGovernanceModelProtocol, EntryIdempotencyConfig, EntryIdentity,
    EntryRuntime, EntryRuntimeConfig, EntryScope, EntryTransportConfig,
    GovernanceModelConnectionProbe, GovernanceModelConnectionReport,
    ReqwestGovernanceModelConnectionProbe,
};
use bm_http::{
    console_route_specs, handle_http_in_process_request,
    handle_http_in_process_request_with_console, HttpConsoleServices, HttpMethod,
    HttpRuntimeRequest,
};
use bm_ollama_transparent::{
    DisableOllamaTransparentRequest, EnableOllamaTransparentRequest, GatewayFrontReport,
    ManagedRunnerReport, OllamaAppReport, OllamaTransparentController,
    OllamaTransparentPreflightReport, OllamaTransparentState, OllamaTransparentStatus,
    OllamaTransparentTransitionReport, PortBindingReport, PortOwnerKind, ProcessActionReport,
    TransitionOutcome, TransitionStep, TransitionStepReport,
};
use bm_sdk::{
    LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryCapabilityPolicy,
    MemoryEvidenceAuthority, MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryProjectionRequest,
    MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy, MemoryWriteCandidate,
    MemoryWriteRequest, PressureLevel, RuntimeLifecycleModeInput, RuntimeSkillListRequest,
    RuntimeSkillOwningScope, StoreBackendConfig,
};
use serde_json::Value;

fn runtime() -> EntryRuntime {
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "http-console-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "console".to_string(),
            chat_id: "chat-1".to_string(),
        },
        store: StoreBackendConfig::in_memory(support::native_runtime_profile())
            .expect("store config")
            .with_fsync(false),
        transports: EntryTransportConfig::all_disabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 32 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    })
    .expect("entry runtime")
}

fn factual_http_write_body(candidate_id: &str, body: &str) -> String {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: "http factual transport".to_string(),
    };
    serde_json::to_string(&MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: candidate_id.to_string(),
            authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
            target: target.clone(),
            long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::Text {
                topic: "http factual transport".to_string(),
                body: body.to_string(),
                keywords: vec!["http".to_string(), "factual".to_string()],
            },
            evidence_refs: vec!["synthetic:http-factual-transport".to_string()],
            canonical_entities: Vec::new(),
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::RuntimeGate,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "typed factual HTTP transport contract".to_string(),
            }),
            governed_evidence_refs: Vec::new(),
        }],
    })
    .expect("serialize factual HTTP write")
}

fn procedural_http_candidate_body(candidate_id: &str) -> String {
    let target = MemoryCandidateTarget::ProceduralMemory {
        name: "runtime_skill__http_forbidden".to_string(),
        topic: "forbidden http procedure".to_string(),
    };
    serde_json::to_string(&MemoryWriteRequest::Candidates {
        candidates: vec![MemoryWriteCandidate {
            candidate_id: candidate_id.to_string(),
            authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
            target: target.clone(),
            long_term_subject_visibility: None,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            content: MemoryCandidateContent::RuntimeSkill {
                name: "runtime_skill__http_forbidden".to_string(),
                topic: "forbidden http procedure".to_string(),
                title: "Forbidden HTTP procedure".to_string(),
                summary: "HTTP callers cannot establish procedural learning authority.".to_string(),
                content: "1. Submit a public write.\n2. Verify it remains rejected.".to_string(),
                citations: vec!["synthetic:http-procedural-negative".to_string()],
            },
            evidence_refs: vec!["synthetic:http-procedural-negative".to_string()],
            canonical_entities: Vec::new(),
            semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                source: MemorySemanticJudgmentSource::RuntimeGate,
                decision: MemoryCandidateSemanticDecision::Accept,
                governed_target: Some(target),
                reason: "negative HTTP authority contract".to_string(),
            }),
            governed_evidence_refs: Vec::new(),
        }],
    })
    .expect("serialize procedural HTTP write")
}

#[test]
fn http_write_accepts_typed_factual_candidates_and_rejects_procedural_creation() {
    let runtime = runtime();
    let factual = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/memory/write",
            factual_http_write_body(
                "http-factual-transport-candidate",
                "The HTTP adapter preserves factual write authority.",
            ),
        )
        .with_idempotency_key("http-factual-transport-operation"),
    )
    .expect("factual HTTP write response");
    assert_eq!(factual.status_code, 200, "{}", factual.body);
    let factual: Value = serde_json::from_str(&factual.body).expect("factual response json");
    assert_eq!(factual["status"], "accepted");
    assert_eq!(factual["operation"], "write.candidates");
    assert_eq!(factual["changed"], 1);

    #[cfg(feature = "nonproduction-replay-harness")]
    let before = runtime
        .runtime()
        .replay_harness()
        .export_store_snapshot()
        .unwrap();
    let rejected = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/memory/write",
            procedural_http_candidate_body("http-procedural-transport-candidate"),
        )
        .with_idempotency_key("http-procedural-transport-operation"),
    )
    .expect_err("procedural HTTP rejection");
    let bm_sdk::Error::Other { source, .. } = rejected else {
        panic!("typed SDK authority rejection");
    };
    assert_eq!(
        source
            .downcast_ref::<bm_sdk::ProceduralLearningSdkError>()
            .unwrap()
            .key,
        bm_sdk::ProceduralLearningErrorKeyV1::TransitionRequiresGovernance
    );
    #[cfg(feature = "nonproduction-replay-harness")]
    assert!(
        runtime
            .runtime()
            .replay_harness()
            .export_store_snapshot()
            .unwrap()
            == before,
        "HTTP rejected intent must not mutate any Store document or event"
    );

    let skills = runtime
        .runtime()
        .list_runtime_skills(RuntimeSkillListRequest {
            owning_scope: RuntimeSkillOwningScope::Subject {
                mounted_subject_id: runtime
                    .runtime()
                    .scoped_runtime()
                    .mounted_subject_id
                    .clone(),
            },
            query: None,
            include_disabled: true,
            include_retired: true,
            limit: 16,
        })
        .expect("runtime skill list");
    assert!(skills.read_availability.is_ready());
    assert_eq!(skills.total, Some(0));
    assert!(skills.skills.is_empty());
}

fn runtime_with_sqlite_store(path: &Path) -> EntryRuntime {
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "http-console-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "console".to_string(),
            chat_id: "chat-1".to_string(),
        },
        store: StoreBackendConfig::sqlite(path, support::native_runtime_profile())
            .expect("store config")
            .with_fsync(false),
        transports: EntryTransportConfig::all_disabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 32 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    })
    .expect("entry runtime")
}

fn seed_memory_runtime_activity(runtime: &EntryRuntime) {
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Fact,
        topic: "transparent ollama metrics".to_string(),
    };
    runtime
        .runtime()
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "transparent-ollama-metrics".to_string(),
                authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "transparent ollama metrics".to_string(),
                    body: "Console metrics consume the SDK/Core event report.".to_string(),
                    keywords: vec!["console".to_string(), "metrics".to_string()],
                },
                evidence_refs: vec!["http console overview contract".to_string()],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::RuntimeGate,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "http_console_metrics_fixture".to_string(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .expect("write");
    runtime
        .runtime()
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "How should transparent Ollama metrics appear?".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project");
}

fn test_database(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("bm-http-{label}-{nanos}.sqlite3"))
}

#[derive(Default)]
struct MockOllamaTransparentController {
    calls: Mutex<Vec<String>>,
}

#[derive(Default)]
struct MockGovernanceModelProbe {
    urls: Mutex<Vec<String>>,
}

impl GovernanceModelConnectionProbe for MockGovernanceModelProbe {
    fn probe(
        &self,
        plan: &bm_entry::EntryGovernanceModelProbePlan,
    ) -> bm_sdk::Result<GovernanceModelConnectionReport> {
        self.urls.lock().expect("probe urls").push(plan.url.clone());
        Ok(GovernanceModelConnectionReport {
            status: "ready".to_string(),
            protocol: plan.protocol,
            model: plan.model.clone(),
            credential_used: plan.auth_mode.credential_env().is_some(),
            response_bytes: 42,
            duration_ms: 3,
            reason: "model_protocol_probe_succeeded".to_string(),
        })
    }
}

impl MockOllamaTransparentController {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("mock calls").clone()
    }

    fn record(&self, call: impl Into<String>) {
        self.calls.lock().expect("mock calls").push(call.into());
    }
}

impl OllamaTransparentController for MockOllamaTransparentController {
    fn preflight(&self) -> bm_ollama_transparent::Result<OllamaTransparentPreflightReport> {
        self.record("preflight");
        Ok(mock_preflight_report())
    }

    fn enable(
        &self,
        request: EnableOllamaTransparentRequest,
    ) -> bm_ollama_transparent::Result<OllamaTransparentTransitionReport> {
        self.record(format!(
            "enable:open_app={:?}:allow_stop={}",
            request.open_app, request.allow_stop_official_ollama
        ));
        Ok(mock_transition_report(
            OllamaTransparentState::Disabled,
            OllamaTransparentState::Active,
            TransitionStep::StartTransparentFront,
        ))
    }

    fn disable(
        &self,
        request: DisableOllamaTransparentRequest,
    ) -> bm_ollama_transparent::Result<OllamaTransparentTransitionReport> {
        self.record(format!(
            "disable:restore={:?}",
            request.restore_official_app
        ));
        Ok(mock_transition_report(
            OllamaTransparentState::Active,
            OllamaTransparentState::Disabled,
            TransitionStep::StopTransparentFront,
        ))
    }

    fn status(&self) -> bm_ollama_transparent::Result<OllamaTransparentStatus> {
        self.record("status");
        Ok(mock_status_report())
    }

    fn open_app(&self) -> bm_ollama_transparent::Result<ProcessActionReport> {
        self.record("open_app");
        Ok(ProcessActionReport::ok("open_official_app"))
    }
}

fn mock_status_report() -> OllamaTransparentStatus {
    let public_port = PortBindingReport::owned(
        "127.0.0.1:11434".parse().expect("public bind"),
        PortOwnerKind::BeetleMemoryTransparentFront,
        bm_ollama_transparent::ObservedProcess::new(11434, "bm-llm-gateway", "/tmp/bm-llm-gateway"),
    );
    OllamaTransparentStatus {
        state: OllamaTransparentState::Active,
        public_port: public_port.clone(),
        upstream_port: PortBindingReport::owned(
            "127.0.0.1:11435".parse().expect("upstream bind"),
            PortOwnerKind::ManagedOllamaRunner,
            bm_ollama_transparent::ObservedProcess::new(
                11435,
                "bm-real-ollama",
                "/tmp/bm-real-ollama",
            ),
        ),
        app: OllamaAppReport {
            bundle_path: "/Applications/Ollama.app".into(),
            allow_stop_official_ollama: false,
            open_app_after_enable: true,
            restore_official_after_disable: true,
            last_action: None,
        },
        managed_runner: mock_runner_report(),
        gateway_front: GatewayFrontReport::from_public_port(&public_port),
        last_transition: None,
    }
}

fn mock_preflight_report() -> OllamaTransparentPreflightReport {
    OllamaTransparentPreflightReport {
        accepted: true,
        resulting_state: OllamaTransparentState::Disabled,
        public_port: PortBindingReport::empty("127.0.0.1:11434".parse().expect("public bind")),
        upstream_port: PortBindingReport::empty("127.0.0.1:11435".parse().expect("upstream bind")),
        managed_runner: mock_runner_report(),
        gateway_executable: None,
        stop_plan: None,
        blockers: Vec::new(),
    }
}

fn mock_runner_report() -> ManagedRunnerReport {
    ManagedRunnerReport::installed(
        "/Applications/Ollama.app/Contents/Resources/ollama".into(),
        "/tmp/beetle-memory/ollama-runner".into(),
        Some("fnv1a64:test".to_string()),
    )
}

fn mock_transition_report(
    from_state: OllamaTransparentState,
    to_state: OllamaTransparentState,
    step: TransitionStep,
) -> OllamaTransparentTransitionReport {
    OllamaTransparentTransitionReport {
        from_state,
        to_state,
        outcome: TransitionOutcome::Completed,
        steps: vec![TransitionStepReport::ok(step)],
        failing_step: None,
        rollback: None,
    }
}

#[test]
fn console_ollama_transparent_routes_are_registered_as_thin_console_routes() {
    let routes = console_route_specs();

    for (method, path) in [
        (HttpMethod::Get, "/console/capabilities"),
        (HttpMethod::Get, "/console/workbench/api-map"),
        (HttpMethod::Get, "/console/workbench/report"),
        (HttpMethod::Get, "/console/ollama-transparent/status"),
        (HttpMethod::Post, "/console/ollama-transparent/preflight"),
        (HttpMethod::Post, "/console/ollama-transparent/enable"),
        (HttpMethod::Post, "/console/ollama-transparent/disable"),
        (HttpMethod::Post, "/console/ollama-transparent/open-app"),
        (HttpMethod::Get, "/console/governance-model"),
        (HttpMethod::Patch, "/console/governance-model"),
        (
            HttpMethod::Post,
            "/console/governance-model/test-connection",
        ),
    ] {
        assert!(
            routes
                .iter()
                .any(|route| route.method == method && route.path == path),
            "missing console route {method:?} {path}"
        );
    }
}

#[test]
fn governance_model_console_routes_persist_safe_config_and_probe_exact_protocol() {
    let runtime = runtime();
    let initial = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::get("/console/governance-model"),
    )
    .expect("initial config");
    let initial_body: Value = serde_json::from_str(&initial.body).expect("initial json");
    assert_eq!(initial_body["governanceModel"]["configured"], false);

    let env_name = format!(
        "BM_HTTP_CONSOLE_TEST_KEY_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    );
    let _env_guard = TestEnvRestore::acquire(env_name.clone());
    std::env::remove_var(&env_name);

    let raw_secret = "sk-must-never-appear";
    let save = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/governance-model",
            serde_json::json!({
                "enabled": true,
                "protocol": "ollama_native",
                "endpoint": "http://127.0.0.1:11434/api",
                "model": "qwen3:8b",
                "authMode": {
                    "kind": "credential_env",
                    "credentialEnv": env_name
                },
                "requestTimeoutMs": 30000,
                "maxInputTokens": 8192,
                "maxOutputTokens": 1024
            })
            .to_string(),
        ),
    )
    .expect("save config");
    assert_eq!(save.status_code, 200, "{}", save.body);
    assert!(!save.body.contains(raw_secret));
    let body: Value = serde_json::from_str(&save.body).expect("save json");
    assert_eq!(body["governanceModel"]["protocol"], "ollama_native");
    assert_eq!(body["governanceModel"]["credentialConfigured"], false);
    assert_eq!(
        body["governanceModel"]["readiness"],
        "missing_credential_env"
    );

    std::env::set_var(&env_name, raw_secret);
    let after_env = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::get("/console/governance-model"),
    )
    .expect("config after setting credential env");
    let after_env_body: Value = serde_json::from_str(&after_env.body).expect("after env json");
    assert_eq!(
        after_env_body["governanceModel"]["credentialConfigured"],
        true
    );
    assert_eq!(after_env_body["governanceModel"]["readiness"], "ready");

    let probe = MockGovernanceModelProbe::default();
    let tested = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::post_json("/console/governance-model/test-connection", "{}"),
        HttpConsoleServices::none().with_governance_model_probe(&probe),
    )
    .expect("test connection");
    std::env::remove_var(&env_name);
    assert_eq!(tested.status_code, 200, "{}", tested.body);
    let tested_body: Value = serde_json::from_str(&tested.body).expect("test json");
    assert_eq!(tested_body["result"]["status"], "ready");
    assert_eq!(tested_body["result"]["protocol"], "ollama_native");
    assert_eq!(
        probe.urls.lock().expect("probe urls").as_slice(),
        ["http://127.0.0.1:11434/api/chat"]
    );
    assert_eq!(
        tested_body["result"]["protocol"],
        serde_json::to_value(EntryGovernanceModelProtocol::OllamaNative).expect("protocol json")
    );
    assert!(!tested.body.contains(raw_secret));
}

static GOVERNANCE_MODEL_ENV_LOCK: Mutex<()> = Mutex::new(());

struct TestEnvRestore {
    key: String,
    old: Option<std::ffi::OsString>,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl TestEnvRestore {
    fn acquire(key: String) -> Self {
        let guard = GOVERNANCE_MODEL_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let old = std::env::var_os(&key);
        Self {
            key,
            old,
            _guard: guard,
        }
    }
}

impl Drop for TestEnvRestore {
    fn drop(&mut self) {
        match &self.old {
            Some(value) => std::env::set_var(&self.key, value),
            None => std::env::remove_var(&self.key),
        }
    }
}

#[test]
fn governance_model_console_patch_rejects_raw_key_shaped_credential_without_leaking_it() {
    let runtime = runtime();
    let raw_secret = "sk-live-pl1-secret-sentinel";
    let response = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/governance-model",
            serde_json::json!({
                "enabled": true,
                "protocol": "open_ai_compatible",
                "endpoint": "https://example.invalid/v1",
                "model": "governance-model",
                "authMode": {
                    "kind": "credential_env",
                    "credentialEnv": raw_secret
                },
                "requestTimeoutMs": 30000,
                "maxInputTokens": 8192,
                "maxOutputTokens": 1024
            })
            .to_string(),
        ),
    )
    .expect("invalid config is a typed HTTP response");

    assert_eq!(response.status_code, 422, "{}", response.body);
    assert!(!response.body.contains(raw_secret));
    assert!(!format!("{response:?}").contains(raw_secret));
    assert!(!runtime.console_governance_model().configured);
}

#[test]
fn governance_model_probe_error_never_leaks_resolved_credential() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe fixture");
    let endpoint = format!("http://{}/v1", listener.local_addr().expect("fixture addr"));
    let fixture = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept probe request");
        let mut request = [0_u8; 4096];
        let _ = stream.read(&mut request).expect("read probe request");
        stream
            .write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .expect("write probe rejection");
    });
    let runtime = runtime();
    let env_name = format!(
        "BEETLE_MEMORY_PL1_PROBE_TOKEN_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    );
    let _env_guard = TestEnvRestore::acquire(env_name.clone());
    let raw_secret = "sk-probe-error-secret-sentinel";
    std::env::set_var(&env_name, raw_secret);
    let save = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/governance-model",
            serde_json::json!({
                "enabled": true,
                "protocol": "open_ai_compatible",
                "endpoint": endpoint,
                "model": "governance-model",
                "authMode": {
                    "kind": "credential_env",
                    "credentialEnv": env_name
                },
                "requestTimeoutMs": 1000,
                "maxInputTokens": 8192,
                "maxOutputTokens": 1024
            })
            .to_string(),
        ),
    )
    .expect("save probe fixture config");
    assert_eq!(save.status_code, 200, "{}", save.body);

    let probe = ReqwestGovernanceModelConnectionProbe::new();
    let error = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::post_json("/console/governance-model/test-connection", "{}"),
        HttpConsoleServices::none().with_governance_model_probe(&probe),
    )
    .expect_err("fixture rejects the probe");
    std::env::remove_var(&env_name);
    fixture.join().expect("probe fixture");

    assert!(!error.to_string().contains(raw_secret));
    assert!(!format!("{error:?}").contains(raw_secret));
}

#[test]
fn governance_model_console_route_accepts_remote_endpoint_without_secondary_scope_switch() {
    let runtime = runtime();
    let response = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/governance-model",
            serde_json::json!({
                "enabled": true,
                "protocol": "open_ai_compatible",
                "endpoint": "https://api.openai.com/v1",
                "model": "gpt-4.1-mini",
                "authMode": {
                    "kind": "credential_env",
                    "credentialEnv": "OPENAI_API_KEY"
                },
                "requestTimeoutMs": 30000,
                "maxInputTokens": 8192,
                "maxOutputTokens": 1024
            })
            .to_string(),
        ),
    )
    .expect("save remote endpoint");
    assert_eq!(response.status_code, 200, "{}", response.body);
    assert_eq!(
        runtime.console_governance_model().endpoint.as_deref(),
        Some("https://api.openai.com/v1")
    );
}

#[test]
fn console_workbench_api_map_route_exposes_entry_owned_report_apis() {
    let runtime = runtime();

    let response = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::get("/console/workbench/api-map"),
    )
    .expect("workbench api map");

    assert_eq!(response.status_code, 200, "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).expect("workbench json");
    assert_eq!(body["status"], "accepted");
    let surfaces = body["workbench"]["surfaces"].as_array().expect("surfaces");
    assert_eq!(surfaces.len(), 8);
    assert!(surfaces
        .iter()
        .any(|surface| surface["reportApi"] == "sdk.project.subject_projection"));
    let facet_surface = surfaces
        .iter()
        .find(|surface| surface["surfaceId"] == "facet_inspector")
        .expect("facet surface");
    assert_eq!(facet_surface["reportApi"], "sdk.recall.facet_index_report");
    assert_eq!(facet_surface["privateRawAllowed"], false);
    assert!(surfaces
        .iter()
        .all(|surface| surface["privateRawAllowed"] == false));
    let missing = body["workbench"]["missingReportApis"]
        .as_array()
        .expect("missing");
    #[cfg(feature = "nonproduction-replay-harness")]
    assert!(missing.is_empty());
    #[cfg(not(feature = "nonproduction-replay-harness"))]
    assert_eq!(missing.len(), 1);
}

#[test]
fn console_workbench_report_route_exposes_runtime_report_summaries() {
    let runtime = runtime();

    let response = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::get("/console/workbench/report"),
    )
    .expect("workbench report");

    assert_eq!(response.status_code, 200, "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).expect("workbench report json");
    assert_eq!(body["status"], "accepted");
    let report = &body["workbenchReport"];
    assert_eq!(
        report["apiMap"]["surfaces"]
            .as_array()
            .expect("surfaces")
            .len(),
        8
    );
    assert_eq!(report["facetInspector"]["status"]["status"], "ready");
    assert_eq!(report["facetInspector"]["reportOnly"], true);
    assert_eq!(report["facetInspector"]["directMutationAllowed"], false);
    assert_eq!(
        report["facetInspector"]["auditMarkdownFormat"],
        "obsidian-style-facet-audit-markdown"
    );
    #[cfg(feature = "nonproduction-replay-harness")]
    assert_eq!(report["benchmarkWall"]["report"]["passed"], true);
    #[cfg(not(feature = "nonproduction-replay-harness"))]
    {
        assert!(report["benchmarkWall"]["report"].is_null());
        assert_eq!(
            report["benchmarkWall"]["status"]["reason"],
            "replay_harness_not_compiled"
        );
    }
    assert_eq!(report["projectionInspector"]["rawPrivateViolationCount"], 0);
    assert_eq!(
        report["projectionInspector"]["disclosureIntegrityPassed"],
        true
    );
    let report_object = report.as_object().expect("workbench report object");
    assert!(!report_object.contains_key("vaultMigration"));
    let archive = &report["archiveRestore"];
    if runtime.runtime().capabilities().export.visible {
        assert_eq!(archive["status"]["status"], "ready");
        assert_eq!(archive["status"]["available"], true);
        assert_eq!(archive["status"]["reason"], "typed_archive_export_ready");
        assert!(archive["archiveRoot"].is_object());
    } else {
        assert_eq!(archive["status"]["status"], "blocked");
        assert_eq!(archive["status"]["available"], false);
        assert_eq!(
            archive["status"]["reason"],
            "capability unavailable: inspect.memory_space_archive_root (forbidden_by_profile) (stage: memory_runtime_operation)"
        );
        assert!(archive["archiveRoot"].is_null());
    }
    assert_eq!(archive["scope"]["kind"], "subject");
    assert_eq!(archive["scope"]["memory_space_id"], "space:owner-default");
    assert_eq!(
        archive["scope"]["mounted_subject_id"],
        "agent:http-console-agent"
    );
    assert_eq!(archive["privateMaterialPolicy"], "exclude_private");
    let archive_object = archive.as_object().expect("archive summary object");
    assert_eq!(archive_object.len(), 4);
}

#[test]
fn console_ollama_transparent_routes_delegate_to_controller_trait() {
    let runtime = runtime();
    let controller = MockOllamaTransparentController::default();
    let services = HttpConsoleServices::with_ollama_transparent(&controller);

    let capabilities = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::get("/console/capabilities"),
        services,
    )
    .expect("capabilities");
    assert_eq!(capabilities.status_code, 200, "{}", capabilities.body);
    let capabilities: Value = serde_json::from_str(&capabilities.body).expect("capabilities json");
    assert_eq!(capabilities["status"], "accepted");
    assert_eq!(
        capabilities["capabilities"]["schema"],
        "beetle-memory.console.capabilities.v1"
    );
    assert_eq!(
        capabilities["capabilities"]["features"]["ollamaTransparentApp"]["visible"],
        true
    );
    assert_eq!(
        capabilities["capabilities"]["features"]["ollamaTransparentApp"]["owner"],
        "desktop-shell"
    );
    assert_eq!(
        capabilities["capabilities"]["features"]["ollamaTransparentApp"]["routes"]["status"],
        "/console/ollama-transparent/status"
    );

    let status = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::get("/console/ollama-transparent/status"),
        services,
    )
    .expect("status");
    assert_eq!(status.status_code, 200, "{}", status.body);
    let status: Value = serde_json::from_str(&status.body).expect("status json");
    assert_eq!(status["status"], "accepted");
    assert_eq!(status["ollamaTransparent"]["state"], "Active");
    assert_eq!(
        status["ollamaTransparent"]["gatewayFront"]["expectedOwner"],
        "BeetleMemoryTransparentFront"
    );

    let preflight = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::post_json("/console/ollama-transparent/preflight", "{}"),
        services,
    )
    .expect("preflight");
    assert_eq!(preflight.status_code, 200, "{}", preflight.body);
    let preflight: Value = serde_json::from_str(&preflight.body).expect("preflight json");
    assert_eq!(preflight["status"], "accepted");
    assert_eq!(preflight["preflight"]["accepted"], true);

    let enable = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/console/ollama-transparent/enable",
            r#"{"openApp":false,"allowStopOfficialOllama":true}"#,
        ),
        services,
    )
    .expect("enable");
    assert_eq!(enable.status_code, 200, "{}", enable.body);
    let enable: Value = serde_json::from_str(&enable.body).expect("enable json");
    assert_eq!(enable["transition"]["outcome"], "Completed");
    assert_eq!(enable["transition"]["toState"], "Active");

    let disable = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/console/ollama-transparent/disable",
            r#"{"restoreOfficialApp":false}"#,
        ),
        services,
    )
    .expect("disable");
    assert_eq!(disable.status_code, 200, "{}", disable.body);
    let disable: Value = serde_json::from_str(&disable.body).expect("disable json");
    assert_eq!(disable["transition"]["outcome"], "Completed");
    assert_eq!(disable["transition"]["toState"], "Disabled");

    let open_app = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::post_json("/console/ollama-transparent/open-app", "{}"),
        services,
    )
    .expect("open app");
    assert_eq!(open_app.status_code, 200, "{}", open_app.body);
    let open_app: Value = serde_json::from_str(&open_app.body).expect("open app json");
    assert_eq!(open_app["action"]["action"], "open_official_app");
    assert_eq!(open_app["action"]["ok"], true);

    assert_eq!(
        controller.calls(),
        vec![
            "status",
            "preflight",
            "enable:open_app=Some(false):allow_stop=true",
            "disable:restore=Some(false)",
            "open_app",
        ]
    );
}

#[test]
fn console_capabilities_hide_ollama_transparent_when_controller_is_not_wired() {
    let runtime = runtime();
    let response =
        handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/capabilities"))
            .expect("capabilities should be available");

    assert_eq!(response.status_code, 200, "{}", response.body);
    let body: Value = serde_json::from_str(&response.body).expect("capabilities json");
    assert_eq!(body["status"], "accepted");
    assert_eq!(
        body["capabilities"]["features"]["ollamaTransparentApp"]["visible"],
        false
    );
    assert_eq!(
        body["capabilities"]["features"]["ollamaTransparentApp"]["reason"],
        "DesktopShellOnly"
    );
    assert!(
        body["capabilities"]["features"]["ollamaTransparentApp"]["routes"]
            .as_object()
            .is_some_and(|routes| routes.is_empty()),
        "{}",
        response.body
    );
}

#[test]
fn console_ollama_transparent_status_and_actions_fail_when_controller_is_not_wired() {
    let runtime = runtime();

    for request in [
        HttpRuntimeRequest::get("/console/ollama-transparent/status"),
        HttpRuntimeRequest::post_json("/console/ollama-transparent/preflight", "{}"),
        HttpRuntimeRequest::post_json(
            "/console/ollama-transparent/enable",
            r#"{"openApp":false,"allowStopOfficialOllama":true}"#,
        ),
        HttpRuntimeRequest::post_json(
            "/console/ollama-transparent/disable",
            r#"{"restoreOfficialApp":false}"#,
        ),
        HttpRuntimeRequest::post_json("/console/ollama-transparent/open-app", "{}"),
    ] {
        let error = handle_http_in_process_request(&runtime, request)
            .expect_err("missing controller should reject mutating transparent routes");
        assert!(
            error
                .to_string()
                .contains("ollama transparent controller is not configured"),
            "{error}"
        );
    }
}

#[test]
fn console_http_routes_are_served_outside_memory_operation_routes() {
    let runtime = runtime();

    let overview =
        handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/overview"))
            .expect("overview");
    assert_eq!(overview.status_code, 200);
    let overview: Value = serde_json::from_str(&overview.body).expect("overview json");
    assert_eq!(overview["status"], "accepted");
    assert_eq!(
        overview["overview"]["runtimeShape"]["shell"],
        "HTTP console"
    );
    assert!(overview["overview"]["systemInfo"]["name"]
        .as_str()
        .is_some_and(|value| !value.is_empty()));
    assert!(overview["overview"]["systemInfo"]["cpu"]
        .as_str()
        .is_some_and(|value| !value.is_empty()));
    assert!(overview["overview"]["systemInfo"]["memory"]
        .as_str()
        .is_some_and(|value| !value.is_empty()));
    assert!(overview["overview"]["systemInfo"]["timeUnixSecs"]
        .as_u64()
        .is_some_and(|value| value > 0));
    assert!(overview["overview"]["storage"]["value"]
        .as_str()
        .is_some_and(|value| value.contains(" / ")));
    let capabilities = overview["overview"]["capabilities"]
        .as_array()
        .expect("capabilities");
    assert!(capabilities
        .iter()
        .any(|row| row["title"] == "Write governance"));
    assert!(capabilities
        .iter()
        .any(|row| row["title"] == "Soul and subject memory"));
    assert!(capabilities
        .iter()
        .any(|row| row["title"] == "Device allowlist" && row["status"] == "draft"));
    let kernel = overview["overview"]["kernel"].as_array().expect("kernel");
    assert!(kernel.iter().any(|row| row["label"] == "Profile"));
    assert!(kernel.iter().any(|row| row["label"] == "Store backend"));
    assert!(kernel.iter().any(|row| row["label"] == "Console shell"));
    let memory_context = overview["overview"]["memoryContext"]
        .as_array()
        .expect("memory context");
    assert!(memory_context
        .iter()
        .any(|row| row["label"] == "Owner" && row["value"] == "owner-default"));
    assert!(memory_context
        .iter()
        .any(|row| row["label"] == "Chat" && row["value"] == "chat-1"));

    let transports =
        handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/transports"))
            .expect("transports");
    assert_eq!(transports.status_code, 200);
    assert!(transports.body.contains("\"transports\""));
    assert!(transports
        .body
        .contains("\"persistence\":\"ephemeral_runtime\""));

    let llm_gateway =
        handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/llm-gateway"))
            .expect("llm gateway");
    assert_eq!(llm_gateway.status_code, 200);
    let llm_gateway: Value = serde_json::from_str(&llm_gateway.body).expect("llm gateway json");
    assert_eq!(llm_gateway["status"], "accepted");
    assert_eq!(
        llm_gateway["llmGateway"]["openaiBaseUrl"],
        "http://127.0.0.1:8787/v1"
    );
    assert_eq!(
        llm_gateway["llmGateway"]["ollamaBaseUrl"],
        "http://127.0.0.1:8787/api"
    );
    assert_eq!(
        llm_gateway["llmGateway"]["providerCapabilitiesUrl"],
        "http://127.0.0.1:8787/v1/bm/provider-capabilities"
    );
    assert_eq!(
        llm_gateway["llmGateway"]["mcpStreamableHttpUrl"],
        "http://127.0.0.1:8788/mcp"
    );
    assert!(llm_gateway["llmGateway"]
        .as_object()
        .expect("llm gateway object")
        .get("sharedRuntime")
        .is_none());
    let protocols = llm_gateway["llmGateway"]["protocols"]
        .as_array()
        .expect("protocols");
    assert!(protocols
        .iter()
        .any(|protocol| protocol["id"] == "openai-compatible"));
    assert!(protocols
        .iter()
        .any(|protocol| protocol["id"] == "ollama-native"));
    assert!(protocols
        .iter()
        .any(|protocol| protocol["id"] == "mcp-streamable-http"));
    assert!(llm_gateway["llmGateway"]["ruleExports"]
        .as_array()
        .expect("rule exports")
        .iter()
        .any(|rule| rule["target"] == "continue"
            && rule["command"]
                .as_str()
                .is_some_and(|command| command.contains("--target continue"))));
    let smoke_checks = llm_gateway["llmGateway"]["smokeChecks"]
        .as_array()
        .expect("smoke checks");
    assert_eq!(smoke_checks.len(), 1);
    assert_eq!(smoke_checks[0]["id"], "provider-capabilities");
    assert_eq!(
        smoke_checks[0]["endpoint"],
        "http://127.0.0.1:8787/v1/bm/provider-capabilities"
    );

    for id in ["release-integrations", "ollama-native", "not-a-smoke-check"] {
        let response = handle_http_in_process_request(
            &runtime,
            HttpRuntimeRequest::post_json(
                format!("/console/llm-gateway/smoke-checks/{id}/run"),
                "{}",
            ),
        )
        .expect("unavailable smoke check");
        assert_eq!(response.status_code, 404);
    }
}

#[test]
fn console_http_device_keys_are_only_returned_on_create_or_rotate() {
    let runtime = runtime();

    let created = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/console/devices",
            r#"{"deviceId":"edge-node-01","label":"Edge node"}"#,
        ),
    )
    .expect("create");
    assert_eq!(created.status_code, 200);
    let created: Value = serde_json::from_str(&created.body).expect("created json");
    let app_key_once = created["appKeyOnce"].as_str().expect("app key once");
    assert!(app_key_once.starts_with("bm-api-"));
    assert_eq!(app_key_once.len(), 7 + 48);
    assert!(app_key_once[7..]
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_eq!(created["device"]["persistence"], "ephemeral_runtime");
    assert_eq!(created["device"]["status"], "draft");
    assert_eq!(created["device"]["desiredStatus"], "allowed");
    assert_ne!(
        created["device"]["appKeyFingerprint"].as_str(),
        Some(app_key_once)
    );

    let listed =
        handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/devices"))
            .expect("devices");
    assert_eq!(listed.status_code, 200);
    assert!(!listed.body.contains(app_key_once));
    assert!(listed
        .body
        .contains("\"persistence\":\"ephemeral_runtime\""));

    let rotated = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json("/console/devices/edge-node-01/rotate-key", "{}"),
    )
    .expect("rotate");
    assert_eq!(rotated.status_code, 200);
    let rotated: Value = serde_json::from_str(&rotated.body).expect("rotated json");
    let rotated_key = rotated["appKeyOnce"].as_str().expect("rotated app key");
    assert!(rotated_key.starts_with("bm-api-"));
    assert_eq!(rotated_key.len(), 7 + 48);
    assert_ne!(rotated_key, app_key_once);
}

#[test]
fn console_http_updates_transport_and_device_state() {
    let runtime = runtime();

    let transport = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/transports/http",
            r#"{"enabled":true,"endpoint":"127.0.0.1:8718"}"#,
        ),
    )
    .expect("transport patch");
    assert_eq!(transport.status_code, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&transport.body).unwrap()["transport"]["status"],
        "draft"
    );
    assert!(transport.body.contains("\"endpoint\":\"127.0.0.1:8718\""));

    let device = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/devices/http-console-agent",
            r#"{"status":"disabled"}"#,
        ),
    )
    .expect("device patch");
    assert_eq!(device.status_code, 200);
    let response: Value = serde_json::from_str(&device.body).unwrap();
    assert_eq!(response["device"]["status"], "draft");
    assert_eq!(response["device"]["desiredStatus"], "disabled");
}

#[test]
fn console_overview_reflects_real_memory_operations() {
    let runtime = runtime();

    let before =
        handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/overview"))
            .expect("overview before");
    let before: Value = serde_json::from_str(&before.body).expect("overview before json");
    assert_eq!(before["overview"]["writesToday"]["value"], "0");

    let write_body = factual_http_write_body(
        "release_patch_flow",
        "Patch the release and verify the result",
    );
    let mut write_request = HttpRuntimeRequest::post_json("/memory/write", &write_body);
    write_request.idempotency_key = "console-overview-release-patch-flow".to_string();
    let write = handle_http_in_process_request(&runtime, write_request).expect("write");
    assert_eq!(write.status_code, 200, "{}", write.body);

    let mut duplicate_request = HttpRuntimeRequest::post_json("/memory/write", &write_body);
    duplicate_request.idempotency_key = "console-overview-release-patch-flow".to_string();
    let duplicate_write =
        handle_http_in_process_request(&runtime, duplicate_request).expect("duplicate write");
    assert_eq!(duplicate_write.status_code, 200, "{}", duplicate_write.body);

    let recall = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/memory/recall",
            r#"{"temporal_operation":{"kind":"current"},"query":"http factual transport","limit":4}"#,
        ),
    )
    .expect("recall");
    assert_eq!(recall.status_code, 200, "{}", recall.body);
    let recalled: Value = serde_json::from_str(&recall.body).unwrap();
    assert!(
        !recalled["result"]["report"]["governed_recall"]["validity_candidate_bindings"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let after =
        handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/overview"))
            .expect("overview after");
    let after: Value = serde_json::from_str(&after.body).expect("overview after json");
    let safe_overview_json = after.to_string();
    assert!(!safe_overview_json.contains("release_patch_flow"));
    assert!(!safe_overview_json.contains("Patch the release and verify the result"));
    assert!(!safe_overview_json.contains("patch rollback guards"));
    assert_eq!(after["overview"]["writesToday"]["value"], "1");
    assert_eq!(after["overview"]["recall"]["value"], "100.0%");
    assert!(after["overview"]["recentEvents"]
        .as_array()
        .expect("events")
        .iter()
        .any(|event| event["text"]
            .as_str()
            .is_some_and(|text| text.contains("Memory write accepted"))));
    let recent_events = after["overview"]["recentEvents"]
        .as_array()
        .expect("events");
    assert!(recent_events
        .iter()
        .any(|event| event["text"] == "Recall completed"));
    assert!(recent_events.iter().all(|event| event["text"]
        .as_str()
        .is_some_and(|text| !text.contains("release_patch_flow"))));
}

#[test]
fn console_overview_aggregates_one_external_memory_event_database() {
    let transparent_store_path = test_database("transparent-ollama-events");
    let transparent_runtime = runtime_with_sqlite_store(&transparent_store_path);
    seed_memory_runtime_activity(&transparent_runtime);

    let runtime = runtime();
    let event_store_paths = vec![transparent_store_path];
    let services = HttpConsoleServices::none().with_memory_event_store_paths(&event_store_paths);

    let overview = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::get("/console/overview"),
        services,
    )
    .expect("overview");

    assert_eq!(overview.status_code, 200, "{}", overview.body);
    let body: Value = serde_json::from_str(&overview.body).expect("overview json");
    assert_eq!(body["overview"]["writesToday"]["value"], "1");
    assert_eq!(body["overview"]["recall"]["value"], "0.0%");
    assert_eq!(
        body["overview"]["recall"]["desc"],
        "0 recall requests / 0 with hits"
    );
    assert!(body["overview"]["projection"]["desc"]
        .as_str()
        .unwrap_or_default()
        .starts_with("1 conversations received memory context"));
    assert_ne!(body["overview"]["projection"]["value"], "0");
    assert!(
        body["overview"]["runtimeBudget"]["projectionRenderMaxChars"]
            .as_u64()
            .unwrap_or_default()
            > 0
    );
}

#[test]
fn console_overview_rejects_metric_databases_beyond_the_active_budget() {
    let transparent_store_path = test_database("transparent-ollama-events-over-budget");
    let transparent_runtime = runtime_with_sqlite_store(&transparent_store_path);
    seed_memory_runtime_activity(&transparent_runtime);

    let runtime = runtime();
    let event_store_paths = vec![transparent_store_path.clone(), transparent_store_path];
    let services = HttpConsoleServices::none().with_memory_event_store_paths(&event_store_paths);

    let error = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::get("/console/overview"),
        services,
    )
    .expect_err("raw database paths beyond the active budget must fail closed");

    assert_eq!(error.stage(), "runtime_metrics_source_store_capacity");
}

#[test]
fn console_overview_fails_closed_when_external_metric_evidence_is_unreadable() {
    let runtime = runtime();
    let missing_store = test_database("missing-metric-evidence");
    let event_store_paths = vec![missing_store];
    let services = HttpConsoleServices::none().with_memory_event_store_paths(&event_store_paths);

    let error = handle_http_in_process_request_with_console(
        &runtime,
        HttpRuntimeRequest::get("/console/overview"),
        services,
    )
    .expect_err("unreadable metric evidence must not become a zero report");

    assert_eq!(error.stage(), "runtime_metrics_event_store_root");
}

#[test]
fn legacy_name_based_console_skill_route_is_not_available() {
    let runtime = runtime();
    let response = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest {
            method: HttpMethod::Delete,
            path: "/console/skills/runtime_skill__missing".to_string(),
            body: String::new(),
            request_id: "http-delete-req".to_string(),
            idempotency_key: "http-delete-idem".to_string(),
            audit_id: "http-delete-audit".to_string(),
            authorization: None,
        },
    )
    .expect("delete");
    assert_eq!(response.status_code, 404);
}

#[test]
#[cfg(feature = "nonproduction-replay-harness")]
fn console_http_skill_routes_edit_runtime_skills_without_store_shortcut() {
    let runtime = runtime();

    let create_forbidden = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/console/skills",
            r#"{"title":"Release guard","topic":"release","summary":"Check artifacts before publishing.","procedure":"1. run gates\n2. inspect artifacts\n3. dry run publish","citations":["http-test"]}"#,
        ),
    )
    .expect("create forbidden");
    assert_eq!(
        create_forbidden.status_code, 405,
        "{}",
        create_forbidden.body
    );

    runtime
        .runtime()
        .seed_runtime_skills_for_replay(
            vec![support::governed_runtime_skill_write(
                bm_sdk::RuntimeSkillWrite {
                    name: "runtime_skill__release".into(),
                    topic: "release".into(),
                    title: "Release guard".into(),
                    summary: "Check artifacts before publishing.".into(),
                    content: "1. run gates\n2. inspect artifacts\n3. dry run publish".into(),
                    citations: vec!["http-test".into()],
                    source_chat_id: Some("chat-1".into()),
                    observed_at: 1_700_000_000,
                },
            )],
            support::runtime_skill_subject_scope("http-console-agent"),
        )
        .expect("nonproduction governed skill fixture");

    let list = handle_http_in_process_request(&runtime, HttpRuntimeRequest::get("/console/skills"))
        .expect("list");
    assert_eq!(list.status_code, 200);
    assert!(list.body.contains("Release guard"));
    assert!(list.body.contains("runtimeLearned"));
    let list_body: Value = serde_json::from_str(&list.body).expect("list json");
    let locator = list_body["skills"]["skills"][0]["locator"].clone();
    assert!(locator.get("owner_revision_ref").is_none());

    let detail = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json("/console/skills/detail", locator.to_string()),
    )
    .expect("detail");
    assert_eq!(detail.status_code, 200, "{}", detail.body);
    assert!(detail.body.contains("run gates"));

    let mut missing_locator = locator.clone();
    missing_locator["owner_id"] = Value::String(format!("runtime_skill:sha256:{}", "0".repeat(64)));
    let missing = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json("/console/skills/detail", missing_locator.to_string()),
    )
    .expect("missing detail response");
    assert_eq!(missing.status_code, 404, "{}", missing.body);

    let mut invalid_locator = locator.clone();
    invalid_locator["owner_revision_ref"] = serde_json::json!({
        "owner_ref": {
            "owner_plane": "long_term",
            "owner_id": "legacy-raw-owner"
        },
        "owner_revision": 1
    });
    let invalid = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json("/console/skills/detail", invalid_locator.to_string()),
    )
    .expect_err("legacy raw locator must fail strict JSON decoding");
    assert_eq!(invalid.stage(), "console_json");

    let edit_body = serde_json::json!({
        "locator": locator,
        "title": "Release guard",
        "topic": "release",
        "summary": "Check artifacts and changelog before publishing.",
        "procedure": "1. run gates\n2. inspect artifacts\n3. inspect changelog",
        "editReason": "http_test_edit",
    })
    .to_string();
    let edited = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json("/console/skills", &edit_body),
    )
    .expect("edit");
    assert_eq!(edited.status_code, 200, "{}", edited.body);
    let edited_body: Value = serde_json::from_str(&edited.body).expect("edit json");
    let edited_locator = edited_body["mutation"]["currentLocator"].clone();

    let stale_edit = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json("/console/skills", &edit_body),
    )
    .expect("stale edit response");
    assert_eq!(stale_edit.status_code, 409, "{}", stale_edit.body);

    let disabled_body = serde_json::json!({
        "locator": edited_locator,
        "enabled": false,
    })
    .to_string();
    let disabled = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json("/console/skills/enabled", &disabled_body),
    )
    .expect("disable");
    assert_eq!(disabled.status_code, 200, "{}", disabled.body);
    let disabled_body: Value = serde_json::from_str(&disabled.body).expect("disable json");
    let disabled_locator = disabled_body["mutation"]["currentLocator"].clone();

    let retired = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json("/console/skills/retire", disabled_locator.to_string()),
    )
    .expect("retire");
    assert_eq!(retired.status_code, 200, "{}", retired.body);
    let retired_body: Value = serde_json::from_str(&retired.body).expect("retire json");
    let retired_locator = retired_body["mutation"]["currentLocator"].clone();

    let detail_after_retire = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json("/console/skills/detail", retired_locator.to_string()),
    )
    .expect("detail after retire");
    assert_eq!(detail_after_retire.status_code, 200);
    assert!(detail_after_retire.body.contains("\"status\":\"retired\""));
}

#[test]
fn console_transport_patch_distinguishes_invalid_endpoint_from_unknown_transport() {
    let runtime = runtime();

    let bad_endpoint = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/transports/llm-gateway",
            r#"{"enabled":true,"endpoint":"http://127.0.0.1:8080/bad;cmd"}"#,
        ),
    )
    .expect("invalid endpoint response");
    assert_eq!(bad_endpoint.status_code, 400, "{}", bad_endpoint.body);

    let unknown_transport = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/transports/unknown-transport-id",
            r#"{"enabled":true,"endpoint":"http://127.0.0.1:8080"}"#,
        ),
    )
    .expect("unknown transport response");
    assert_eq!(
        unknown_transport.status_code, 404,
        "{}",
        unknown_transport.body
    );
}

#[test]
fn console_error_maps_capability_unavailable_to_403_or_422_never_500() {
    use bm_sdk::{CapabilityUnavailableReason, Error};

    for reason in [
        CapabilityUnavailableReason::ForbiddenByProfile,
        CapabilityUnavailableReason::UncompiledFeature,
        CapabilityUnavailableReason::DisabledByPolicy,
    ] {
        let resp = bm_http::console_error_to_http_response(Error::capability_unavailable(
            "perception_runtime",
            "visual_perception",
            reason,
        ));
        assert_eq!(resp.status_code, 422, "{:?} -> {}", reason, resp.body);
        let body: Value = serde_json::from_str(&resp.body).expect("json");
        assert_eq!(body["error_key"], "UnsupportedOperation");
        assert_eq!(body["capability"], "visual_perception");
        assert_eq!(body["reason"], reason.as_str());
    }

    for reason in [
        CapabilityUnavailableReason::ForbiddenByPrivacyPolicy,
        CapabilityUnavailableReason::PermissionDenied,
    ] {
        let resp = bm_http::console_error_to_http_response(Error::capability_unavailable(
            "memory_runtime_operation",
            "export.memory_space",
            reason,
        ));
        assert_eq!(resp.status_code, 403, "{:?} -> {}", reason, resp.body);
        let body: Value = serde_json::from_str(&resp.body).expect("json");
        assert_eq!(body["error_key"], "Forbidden");
        assert_eq!(body["capability"], "export.memory_space");
        assert_eq!(body["reason"], reason.as_str());
    }
}

fn assert_json_shape_matches(
    path: &str,
    fixture: &Value,
    live: &Value,
    optional_null_paths: &[&str],
    empty_ok_arrays: &[&str],
) {
    match (fixture, live) {
        (Value::Object(f_map), Value::Object(l_map)) => {
            let mut f_keys: Vec<&str> = f_map.keys().map(String::as_str).collect();
            let mut l_keys: Vec<&str> = l_map.keys().map(String::as_str).collect();
            f_keys.sort_unstable();
            l_keys.sort_unstable();
            assert_eq!(
                f_keys, l_keys,
                "object key mismatch at {path}: fixture={f_keys:?}, live={l_keys:?}"
            );
            for key in f_keys {
                let child_path = format!("{path}.{key}");
                assert_json_shape_matches(
                    &child_path,
                    &f_map[key],
                    &l_map[key],
                    optional_null_paths,
                    empty_ok_arrays,
                );
            }
        }
        (Value::Array(f_arr), Value::Array(l_arr)) => match (f_arr.first(), l_arr.first()) {
            (Some(f_first), Some(l_first)) => assert_json_shape_matches(
                &format!("{path}[0]"),
                f_first,
                l_first,
                optional_null_paths,
                empty_ok_arrays,
            ),
            (Some(_), None) if empty_ok_arrays.contains(&path) => {}
            (Some(_), None) => panic!(
                "fixture array at {path} is non-empty while live array is empty (construct a populated live DTO)"
            ),
            (None, Some(_)) | (None, None) => {}
        },
        (Value::Null, _) | (_, Value::Null) if optional_null_paths.contains(&path) => {}
        (Value::Null, Value::Null)
        | (Value::Bool(_), Value::Bool(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::String(_), Value::String(_)) => {}
        (f_val, l_val) => panic!("JSON type mismatch at {path}: fixture={f_val:?}, live={l_val:?}"),
    }
}

#[test]
fn console_frontend_contract_snapshot_matches_live_rust_serialization() {
    use bm_entry::{
        EntryConsoleMemoryBenchmarkBaseline, EntryConsoleMemoryBenchmarkClassCoverage,
        EntryConsoleMemoryBenchmarkFailure, EntryConsoleMemoryBenchmarkMissingClass,
        EntryConsoleMemoryBenchmarkPhaseJudge, EntryConsoleMemoryBenchmarkReport,
        EntryConsoleSkillDetail, EntryConsoleSkillList, EntryConsoleSkillMutation,
        EntryConsoleSkillSummary, EntryConsoleWorkbenchProceduralEvolution,
        EntryConsoleWorkbenchSkillRef, EntryConsoleWorkbenchSoulHealth,
        EntryConsoleWorkbenchStatus, EntryGovernanceModelAuthMode, EntryGovernanceModelConfigView,
    };
    use bm_ollama_transparent::{ExecutableFileIdentity, ObservedProcess, RollbackReport};
    use bm_sdk::{
        DeferredGovernanceJobStatus, DeferredGovernanceJobSummary, GovernedScopeArchiveRootV2,
        MemoryArchiveScope, MemorySpacePrivateMaterialPolicy, ProceduralLearningReadAvailabilityV1,
        RuntimeSkillOwnerLocator,
    };

    let snapshots: Value = serde_json::from_str(include_str!(
        "../../../apps/console/tests/fixtures/console-contract-snapshots.json"
    ))
    .expect("valid console contract snapshot JSON");

    // 1. Exact 12 canonical ProfileId::as_str() parity (exhaustive match guards new variants at compile time).
    let all_profiles = [
        bm_sdk::ProfileId::EspStandaloneMemory,
        bm_sdk::ProfileId::EspEmbeddedSdk,
        bm_sdk::ProfileId::LinuxDeviceStandaloneMemory,
        bm_sdk::ProfileId::LinuxDeviceEmbeddedSdk,
        bm_sdk::ProfileId::DesktopMacosStandaloneMemory,
        bm_sdk::ProfileId::DesktopMacosEmbeddedSdk,
        bm_sdk::ProfileId::DesktopMacosDevFull,
        bm_sdk::ProfileId::DesktopLinuxEmbeddedSdk,
        bm_sdk::ProfileId::DesktopWindowsEmbeddedSdk,
        bm_sdk::ProfileId::DesktopWindowsDevFull,
        bm_sdk::ProfileId::ServerLinuxMemoryGateway,
        bm_sdk::ProfileId::ServerLinuxDevFull,
    ];
    let live_profiles: Vec<Value> = all_profiles
        .into_iter()
        .map(|profile| {
            let _exhaustive: &'static str = match profile {
                bm_sdk::ProfileId::EspStandaloneMemory
                | bm_sdk::ProfileId::EspEmbeddedSdk
                | bm_sdk::ProfileId::LinuxDeviceStandaloneMemory
                | bm_sdk::ProfileId::LinuxDeviceEmbeddedSdk
                | bm_sdk::ProfileId::DesktopMacosStandaloneMemory
                | bm_sdk::ProfileId::DesktopMacosEmbeddedSdk
                | bm_sdk::ProfileId::DesktopMacosDevFull
                | bm_sdk::ProfileId::DesktopLinuxEmbeddedSdk
                | bm_sdk::ProfileId::DesktopWindowsEmbeddedSdk
                | bm_sdk::ProfileId::DesktopWindowsDevFull
                | bm_sdk::ProfileId::ServerLinuxMemoryGateway
                | bm_sdk::ProfileId::ServerLinuxDevFull => profile.as_str(),
            };
            Value::String(_exhaustive.to_string())
        })
        .collect();
    assert_eq!(live_profiles.len(), 12);
    assert_eq!(snapshots["profiles"], Value::Array(live_profiles));

    // 2. Flat 3-field RuntimeSkillOwnerLocator wire contract.
    let locator = RuntimeSkillOwnerLocator::try_new(
        RuntimeSkillOwningScope::Subject {
            mounted_subject_id: "subject-console".to_string(),
        },
        "skill-deploy-checklist",
        2,
    )
    .expect("locator");
    let live_locator = serde_json::to_value(&locator).expect("serialize locator");
    assert_json_shape_matches(
        "runtimeSkillOwnerLocator",
        &snapshots["runtimeSkillOwnerLocator"],
        &live_locator,
        &[],
        &[],
    );
    assert!(live_locator.get("owner_revision_ref").is_none());

    // 3. Live runtime overview & workbench (only explicit runtime-dependent Option/empty paths allowlisted).
    let rt = runtime();
    let live_overview = serde_json::to_value(rt.console_overview().expect("overview")).unwrap();
    assert_json_shape_matches(
        "overview",
        &snapshots["overview"],
        &live_overview,
        &[
            "overview.storage.progress",
            "overview.writesToday.progress",
            "overview.recall.progress",
            "overview.projection.progress",
            "overview.devices.progress",
            "overview.deferredGovernance.oldestPendingAt",
            "overview.deferredGovernance.newestPendingAt",
        ],
        &["overview.deferredGovernance.recentJobs"],
    );

    let live_job = serde_json::to_value(DeferredGovernanceJobSummary {
        job_id: "job-1".to_string(),
        idempotency_key: "idem-1".to_string(),
        status: DeferredGovernanceJobStatus::Pending,
        memory_space_id: "space-1".to_string(),
        subject_id: "subject-1".to_string(),
        channel: "http".to_string(),
        chat_id: "chat-1".to_string(),
        conversation_id: Some("conv-1".to_string()),
        turn_id: "turn-1".to_string(),
        candidate_ids: vec!["cand-1".to_string()],
        reason: "v3_durable_governance_intent".to_string(),
        retry_policy: "bounded_exponential_backoff".to_string(),
        created_at: 1,
        attempts: 0,
        last_error: None,
        last_failure_stage: None,
        last_failure_code: None,
    })
    .unwrap();
    assert_json_shape_matches(
        "overview.deferredGovernance.recentJobs[0]",
        &snapshots["overview"]["deferredGovernance"]["recentJobs"][0],
        &live_job,
        &[],
        &[],
    );

    let live_wb = serde_json::to_value(rt.console_workbench_report()).unwrap();
    assert_json_shape_matches(
        "workbenchReady",
        &snapshots["workbenchReady"],
        &live_wb,
        &[
            "workbenchReady.benchmarkWall.report",
            "workbenchReady.facetInspector.indexRevision",
            "workbenchReady.proceduralEvolution.totalSkills",
            "workbenchReady.proceduralEvolution.activeSkills",
            "workbenchReady.proceduralEvolution.runtimeLearned",
            "workbenchReady.proceduralEvolution.disabled",
            "workbenchReady.archiveRestore.archiveRoot",
            "workbenchReady.soulHealth.agentToolExperiences",
            "workbenchReady.soulHealth.agentToolStaleExperiences",
        ],
        &[
            "workbenchReady.recallInspector.graphSelectedIds",
            "workbenchReady.proceduralEvolution.topSkills",
        ],
    );
    assert_json_shape_matches(
        "workbenchNullCounts",
        &snapshots["workbenchNullCounts"],
        &live_wb,
        &[
            "workbenchNullCounts.benchmarkWall.report",
            "workbenchNullCounts.facetInspector.indexRevision",
            "workbenchNullCounts.proceduralEvolution.totalSkills",
            "workbenchNullCounts.proceduralEvolution.activeSkills",
            "workbenchNullCounts.proceduralEvolution.runtimeLearned",
            "workbenchNullCounts.proceduralEvolution.disabled",
            "workbenchNullCounts.archiveRestore.archiveRoot",
            "workbenchNullCounts.soulHealth.agentToolExperiences",
            "workbenchNullCounts.soulHealth.agentToolStaleExperiences",
        ],
        &[],
    );

    let live_proc_ready = serde_json::to_value(EntryConsoleWorkbenchProceduralEvolution {
        status: EntryConsoleWorkbenchStatus {
            available: true,
            status: "ready".into(),
            reason: "ok".into(),
        },
        total_skills: Some(2),
        active_skills: Some(1),
        runtime_learned: Some(1),
        disabled: Some(1),
        top_skills: vec![EntryConsoleWorkbenchSkillRef {
            locator: locator.clone(),
            owner_id: "skill-deploy-checklist".into(),
            title: "Deploy Checklist".into(),
            topic: "release".into(),
            status: "active".into(),
            quality_score: Some(92),
        }],
    })
    .unwrap();
    assert_json_shape_matches(
        "workbenchReady.proceduralEvolution",
        &snapshots["workbenchReady"]["proceduralEvolution"],
        &live_proc_ready,
        &[],
        &[],
    );
    let live_proc_null = serde_json::to_value(EntryConsoleWorkbenchProceduralEvolution {
        status: EntryConsoleWorkbenchStatus {
            available: false,
            status: "limited".into(),
            reason: "not_materialized".into(),
        },
        total_skills: None,
        active_skills: None,
        runtime_learned: None,
        disabled: None,
        top_skills: Vec::new(),
    })
    .unwrap();
    assert_json_shape_matches(
        "workbenchNullCounts.proceduralEvolution",
        &snapshots["workbenchNullCounts"]["proceduralEvolution"],
        &live_proc_null,
        &[],
        &[],
    );
    let live_soul_ready = serde_json::to_value(EntryConsoleWorkbenchSoulHealth {
        status: EntryConsoleWorkbenchStatus {
            available: true,
            status: "ready".into(),
            reason: "ok".into(),
        },
        profile: "target-desktop-macos+role-standalone-memory".into(),
        hygiene_summary: "healthy".into(),
        runtime_skill_records: 2,
        deferred_total: 1,
        deferred_pending: 1,
        deferred_failed: 0,
        safe_actions: Vec::new(),
        agent_tool_registries: 1,
        agent_tool_registry_tools: 3,
        agent_tool_read_availability: ProceduralLearningReadAvailabilityV1::Ready,
        agent_tool_experiences: Some(5),
        agent_tool_stale_experiences: Some(1),
    })
    .unwrap();
    assert_json_shape_matches(
        "workbenchReady.soulHealth",
        &snapshots["workbenchReady"]["soulHealth"],
        &live_soul_ready,
        &[],
        &[],
    );
    let live_soul_null = serde_json::to_value(EntryConsoleWorkbenchSoulHealth {
        status: EntryConsoleWorkbenchStatus {
            available: true,
            status: "ready".into(),
            reason: "ok".into(),
        },
        profile: "target-esp+role-standalone-memory".into(),
        hygiene_summary: "healthy".into(),
        runtime_skill_records: 0,
        deferred_total: 0,
        deferred_pending: 0,
        deferred_failed: 0,
        safe_actions: Vec::new(),
        agent_tool_registries: 0,
        agent_tool_registry_tools: 0,
        agent_tool_read_availability: ProceduralLearningReadAvailabilityV1::NotMaterialized,
        agent_tool_experiences: None,
        agent_tool_stale_experiences: None,
    })
    .unwrap();
    assert_json_shape_matches(
        "workbenchNullCounts.soulHealth",
        &snapshots["workbenchNullCounts"]["soulHealth"],
        &live_soul_null,
        &[],
        &[],
    );
    let live_archive_root = serde_json::to_value(GovernedScopeArchiveRootV2 {
        schema_version: 2,
        store_schema_id: "bm-store-v36".into(),
        store_schema_version: 36,
        scope: MemoryArchiveScope::Subject {
            memory_space_id: "space-1".into(),
            mounted_subject_id: "subject-console".into(),
        },
        private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        json_doc_count: 12,
        event_count: 4,
        blob_count: 2,
        json_bytes: 2048,
        event_bytes: 512,
        blob_bytes: 1024,
        closure_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
    })
    .unwrap();
    assert_json_shape_matches(
        "workbenchReady.archiveRestore.archiveRoot",
        &snapshots["workbenchReady"]["archiveRestore"]["archiveRoot"],
        &live_archive_root,
        &[],
        &[],
    );

    let live_bench = serde_json::to_value(EntryConsoleMemoryBenchmarkReport {
        suite: "w1".to_string(),
        total_fixtures: 1,
        passed_fixtures: 1,
        baseline: EntryConsoleMemoryBenchmarkBaseline {
            accuracy_bps: 10000,
            evidence_precision_bps: 10000,
            projection_faithfulness_bps: 10000,
            privacy_violation_count: 0,
            stale_memory_false_positive_count: 0,
            procedural_reuse_success_bps: 10000,
            soul_regression_count: 0,
            latency_ms: 1,
            token_budget: 1024,
            memory_bytes: 1024,
        },
        class_coverage: vec![EntryConsoleMemoryBenchmarkClassCoverage {
            class: "recall_multisession".to_string(),
            compact_fixtures: 1,
            full_fixtures: 1,
        }],
        missing_classes: vec![EntryConsoleMemoryBenchmarkMissingClass {
            class: "privacy_refusal".to_string(),
            mode: "compact".to_string(),
        }],
        soul_kernel_judge: EntryConsoleMemoryBenchmarkPhaseJudge {
            release_gate_passed: true,
            fixture_ids: vec!["f1".to_string()],
            blocked_reasons: Vec::new(),
        },
        subject_projection_judge: EntryConsoleMemoryBenchmarkPhaseJudge {
            release_gate_passed: true,
            fixture_ids: vec!["f2".to_string()],
            blocked_reasons: Vec::new(),
        },
        agent_tool_experience_judge: EntryConsoleMemoryBenchmarkPhaseJudge {
            release_gate_passed: true,
            fixture_ids: vec!["f3".to_string()],
            blocked_reasons: Vec::new(),
        },
        failures: vec![EntryConsoleMemoryBenchmarkFailure {
            fixture_id: "fix-1".to_string(),
            class: "recall_multisession".to_string(),
            mode: "full".to_string(),
            profile: "target-desktop-macos+role-standalone-memory".to_string(),
            stage: "recall".to_string(),
            reason: "sample_failure".to_string(),
        }],
        passed: true,
    })
    .unwrap();
    assert_json_shape_matches(
        "workbenchReady.benchmarkWall.report",
        &snapshots["workbenchReady"]["benchmarkWall"]["report"],
        &live_bench,
        &[],
        &[],
    );

    let summary = EntryConsoleSkillSummary {
        locator: locator.clone(),
        owner_id: "skill-deploy-checklist".to_string(),
        title: "Deploy Checklist".to_string(),
        topic: "release".to_string(),
        status: "active".to_string(),
        enabled: true,
        quality_score: Some(92),
        use_count: 4,
        validated_success_count: 3,
        mismatch_count: 0,
        revision_pending: false,
        updated_at: 1,
        last_used_at: Some(2),
    };
    let live_skill_list_ready = serde_json::to_value(EntryConsoleSkillList {
        read_availability: ProceduralLearningReadAvailabilityV1::Ready,
        total: Some(1),
        active: Some(1),
        disabled: Some(0),
        runtime_learned: Some(1),
        skills: vec![summary.clone()],
    })
    .unwrap();
    assert_json_shape_matches(
        "skillListReady",
        &snapshots["skillListReady"],
        &live_skill_list_ready,
        &[],
        &[],
    );
    let live_skill_list_unavail = serde_json::to_value(EntryConsoleSkillList {
        read_availability: ProceduralLearningReadAvailabilityV1::NotMaterialized,
        total: None,
        active: None,
        disabled: None,
        runtime_learned: None,
        skills: Vec::new(),
    })
    .unwrap();
    assert_json_shape_matches(
        "skillListUnavailable",
        &snapshots["skillListUnavailable"],
        &live_skill_list_unavail,
        &[],
        &[],
    );
    let live_skill_detail = serde_json::to_value(EntryConsoleSkillDetail {
        summary,
        summary_text: "sum".to_string(),
        procedure_text: "step 1".to_string(),
        raw_content: "# doc".to_string(),
        citations: vec!["turn:t1".to_string()],
        source_chat_id: Some("chat-1".to_string()),
        lineage: vec!["rev-1".to_string()],
        strategy_diffs: vec!["diff-1".to_string()],
        last_outcome_note: "ok".to_string(),
    })
    .unwrap();
    assert_json_shape_matches(
        "skillDetail",
        &snapshots["skillDetail"],
        &live_skill_detail,
        &[],
        &[],
    );
    let prev_locator = RuntimeSkillOwnerLocator::try_new(
        RuntimeSkillOwningScope::Subject {
            mounted_subject_id: "subject-console".to_string(),
        },
        "skill-deploy-checklist",
        1,
    )
    .expect("prev locator");
    let live_skill_mutation = serde_json::to_value(EntryConsoleSkillMutation {
        accepted: true,
        changed: true,
        previous_locator: prev_locator,
        current_locator: locator,
        owner_id: "skill-deploy-checklist".to_string(),
        operation: "edit".to_string(),
        reason: "console_runtime_skill_edit".to_string(),
    })
    .unwrap();
    assert_json_shape_matches(
        "skillMutation",
        &snapshots["skillMutation"],
        &live_skill_mutation,
        &[],
        &[],
    );

    let live_gov_model = serde_json::to_value(EntryGovernanceModelConfigView {
        configured: true,
        readiness: "ready".to_string(),
        persistence: "ephemeral".to_string(),
        binding_id: Some("binding-1".to_string()),
        enabled: true,
        protocol: Some(EntryGovernanceModelProtocol::OpenAiCompatible),
        endpoint: Some("http://127.0.0.1:11434/v1".to_string()),
        model: Some("qwen2.5:7b".to_string()),
        auth_mode: Some(EntryGovernanceModelAuthMode::LocalUnauthenticated),
        credential_env: None,
        credential_configured: false,
        request_timeout_ms: Some(30_000),
        max_input_tokens: Some(8_192),
        max_output_tokens: Some(1_024),
        config_revision: Some(1),
    })
    .unwrap();
    assert_json_shape_matches(
        "governanceModel",
        &snapshots["governanceModel"],
        &live_gov_model,
        &[],
        &[],
    );
    let live_gov_conn = serde_json::to_value(GovernanceModelConnectionReport {
        status: "ready".to_string(),
        protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
        model: "qwen2.5:7b".to_string(),
        credential_used: false,
        response_bytes: 128,
        duration_ms: 42,
        reason: "ok".to_string(),
    })
    .unwrap();
    assert_json_shape_matches(
        "governanceModelConnection",
        &snapshots["governanceModelConnection"],
        &live_gov_conn,
        &[],
        &[],
    );

    let exec_id = ExecutableFileIdentity {
        sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        byte_len: 1024,
        device: 1,
        inode: 2,
        unix_mode: 493,
    };
    let live_transparent_status = serde_json::to_value(OllamaTransparentStatus {
        state: OllamaTransparentState::Disabled,
        public_port: PortBindingReport {
            bind: "127.0.0.1:11434".parse().unwrap(),
            owner: PortOwnerKind::NoListener,
            process: Some(
                ObservedProcess::new(
                    1234,
                    "ollama",
                    "/Applications/Ollama.app/Contents/Resources/ollama",
                )
                .with_start_identity("macos:utc:1.000000")
                .with_executable_identity(exec_id.clone()),
            ),
            detail: None,
        },
        upstream_port: PortBindingReport {
            bind: "127.0.0.1:11435".parse().unwrap(),
            owner: PortOwnerKind::NoListener,
            process: None,
            detail: None,
        },
        app: OllamaAppReport {
            bundle_path: Path::new("/Applications/Ollama.app").to_path_buf(),
            allow_stop_official_ollama: true,
            open_app_after_enable: true,
            restore_official_after_disable: true,
            last_action: None,
        },
        managed_runner: ManagedRunnerReport {
            source_path: Path::new("/Applications/Ollama.app/Contents/Resources/ollama")
                .to_path_buf(),
            managed_path: Path::new("/tmp/managed-ollama").to_path_buf(),
            source_exists: true,
            managed_exists: false,
            installed: false,
            source_digest: None,
            managed_digest: None,
            copy_digest: None,
            execution_identity: Some(exec_id.clone()),
            message: None,
        },
        gateway_front: GatewayFrontReport {
            expected_owner: PortOwnerKind::BeetleMemoryTransparentFront,
            bind: "127.0.0.1:11434".parse().unwrap(),
            active: false,
            message: None,
        },
        last_transition: Some(OllamaTransparentTransitionReport {
            from_state: OllamaTransparentState::Disabled,
            to_state: OllamaTransparentState::Disabled,
            outcome: TransitionOutcome::Completed,
            steps: vec![TransitionStepReport {
                step: TransitionStep::Preflight,
                ok: true,
                message: None,
            }],
            failing_step: None,
            rollback: Some(RollbackReport {
                attempted: false,
                completed: false,
                steps: Vec::new(),
            }),
        }),
    })
    .unwrap();
    assert_json_shape_matches(
        "ollamaTransparentStatus",
        &snapshots["ollamaTransparentStatus"],
        &live_transparent_status,
        &[],
        &[],
    );

    let live_transparent_preflight = serde_json::to_value(OllamaTransparentPreflightReport {
        accepted: true,
        resulting_state: OllamaTransparentState::Disabled,
        public_port: PortBindingReport {
            bind: "127.0.0.1:11434".parse().unwrap(),
            owner: PortOwnerKind::NoListener,
            process: None,
            detail: None,
        },
        upstream_port: PortBindingReport {
            bind: "127.0.0.1:11435".parse().unwrap(),
            owner: PortOwnerKind::NoListener,
            process: None,
            detail: None,
        },
        managed_runner: ManagedRunnerReport {
            source_path: Path::new("/Applications/Ollama.app/Contents/Resources/ollama")
                .to_path_buf(),
            managed_path: Path::new("/tmp/managed-ollama").to_path_buf(),
            source_exists: true,
            managed_exists: false,
            installed: false,
            source_digest: None,
            managed_digest: None,
            copy_digest: None,
            execution_identity: None,
            message: None,
        },
        gateway_executable: Some(exec_id),
        stop_plan: None,
        blockers: Vec::new(),
    })
    .unwrap();
    assert_json_shape_matches(
        "ollamaTransparentPreflight",
        &snapshots["ollamaTransparentPreflight"],
        &live_transparent_preflight,
        &[],
        &[],
    );
}

#[test]
fn console_http_decodes_percent_encoded_device_ids_on_patch_and_rotate_key() {
    let runtime = runtime();
    let created = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/console/devices",
            r#"{"deviceId":"esp32:living@home+1","label":"Living Room Node"}"#,
        ),
    )
    .expect("create custom device");
    assert_eq!(created.status_code, 200, "{}", created.body);

    let patched = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/devices/esp32%3Aliving%40home%2B1",
            r#"{"status":"disabled"}"#,
        ),
    )
    .expect("patch percent-encoded device");
    assert_eq!(patched.status_code, 200, "{}", patched.body);
    let patched_body: Value = serde_json::from_str(&patched.body).expect("patch json");
    assert_eq!(patched_body["device"]["deviceId"], "esp32:living@home+1");
    assert_eq!(patched_body["device"]["desiredStatus"], "disabled");

    let rotated = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json(
            "/console/devices/esp32%3Aliving%40home%2B1/rotate-key",
            "{}",
        ),
    )
    .expect("rotate key on percent-encoded device");
    assert_eq!(rotated.status_code, 200, "{}", rotated.body);
    let rotated_body: Value = serde_json::from_str(&rotated.body).expect("rotate json");
    assert_eq!(rotated_body["device"]["deviceId"], "esp32:living@home+1");
    assert!(rotated_body["appKeyOnce"]
        .as_str()
        .is_some_and(|key| !key.is_empty()));
}

#[test]
fn agent_tool_registry_routes_percent_decode_and_distinguish_404_from_405() {
    use bm_sdk::{AgentToolDescriptor, AgentToolRegistrySnapshot};

    let runtime = runtime();
    for (decoded_id, encoded_segment) in [
        ("codex:default", "codex%3Adefault"),
        ("host+tools", "host%2Btools"),
        ("工具:本地", "%E5%B7%A5%E5%85%B7%3A%E6%9C%AC%E5%9C%B0"),
    ] {
        let tool = AgentToolDescriptor::compact("pdf.extract", "Extract PDF", "schema-pdf-v1");
        let snapshot =
            AgentToolRegistrySnapshot::compact(decoded_id, "host", vec![tool], 1_800_000_000);
        let path = format!("/agent-tool-registries/{encoded_segment}");

        let put = handle_http_in_process_request(
            &runtime,
            HttpRuntimeRequest::put_json(&path, serde_json::to_string(&snapshot).unwrap()),
        )
        .expect("put percent-encoded registry");
        assert_eq!(put.status_code, 200, "{}", put.body);

        let get = handle_http_in_process_request(&runtime, HttpRuntimeRequest::get(&path))
            .expect("get percent-encoded registry");
        assert_eq!(get.status_code, 200, "{}", get.body);
        let get_body: Value = serde_json::from_str(&get.body).expect("get json");
        assert_eq!(get_body["registry"]["registry_id"], decoded_id);

        let delete = handle_http_in_process_request(&runtime, HttpRuntimeRequest::delete(&path))
            .expect("delete percent-encoded registry");
        assert_eq!(delete.status_code, 200, "{}", delete.body);
        let del_body: Value = serde_json::from_str(&delete.body).expect("delete json");
        assert_eq!(del_body["deleted"], decoded_id);
    }

    let post_collection = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::post_json("/agent-tool-registries", "{}"),
    )
    .expect("post collection 405");
    assert_eq!(post_collection.status_code, 405, "{}", post_collection.body);

    let patch_item = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json("/agent-tool-registries/codex%3Adefault", "{}"),
    )
    .expect("patch item 405");
    assert_eq!(patch_item.status_code, 405, "{}", patch_item.body);

    for bad_path in ["/agent-tool-registries/", "/agent-tool-registries/a/b"] {
        let resp = handle_http_in_process_request(&runtime, HttpRuntimeRequest::get(bad_path))
            .expect("invalid subpath 404");
        assert_eq!(resp.status_code, 404, "{bad_path} -> {}", resp.body);
        let body: Value = serde_json::from_str(&resp.body).expect("404 json");
        assert_eq!(body["error_key"], "NotFound");
    }
}

#[test]
fn console_error_maps_ollama_transparent_and_transport_errors_without_leaking_internals() {
    use bm_sdk::Error;

    let cases = [
        (
            "ollama transparent controller is not configured",
            422,
            "UnsupportedOperation",
            "ollama_transparent_controller_unavailable",
        ),
        (
            "invalid_config: /Users/secret/path invalid",
            422,
            "InvalidInput",
            "invalid_config",
        ),
        (
            "preflight_rejected: /Users/secret/ollama pid 99",
            422,
            "PreflightRejected",
            "preflight_rejected",
        ),
        (
            "unsupported: /Users/secret/platform",
            422,
            "UnsupportedOperation",
            "unsupported",
        ),
        (
            "transition_lease_failed: /Users/secret/lock busy",
            409,
            "TransitionLeaseFailed",
            "transition_lease_failed",
        ),
        (
            "port_inspection_failed: lsof /Users/secret stderr",
            500,
            "PortInspectionFailed",
            "port_inspection_failed",
        ),
        (
            "runner_install_failed: /Users/secret/bin copy failed",
            500,
            "RunnerInstallFailed",
            "runner_install_failed",
        ),
        (
            "process_action_failed: managed_upstream /Users/secret stderr",
            502,
            "ProcessActionFailed",
            "process_action_failed:managed_upstream_api",
        ),
        (
            "process_action_failed: public_front /Users/secret stderr",
            502,
            "ProcessActionFailed",
            "process_action_failed:public_front_api",
        ),
        (
            "process_action_failed: launchctl /Users/secret stderr",
            502,
            "ProcessActionFailed",
            "process_action_failed",
        ),
    ];

    for (raw_msg, expected_status, expected_key, expected_reason) in cases {
        let resp = bm_http::console_error_to_http_response(Error::config(
            "console_ollama_transparent",
            raw_msg,
        ));
        assert_eq!(
            resp.status_code, expected_status,
            "{raw_msg} -> {}",
            resp.body
        );
        let body: Value = serde_json::from_str(&resp.body).expect("json");
        assert_eq!(body["error_key"], expected_key);
        assert_eq!(body["reason"], expected_reason);
        assert!(!resp.body.contains("/Users/"), "leaked path: {}", resp.body);
        assert!(
            !resp.body.contains("secret"),
            "leaked secret: {}",
            resp.body
        );
        assert!(
            !resp.body.contains("stderr"),
            "leaked stderr: {}",
            resp.body
        );
    }

    let readonly_resp = bm_http::console_error_to_http_response(Error::config(
        "console_transport_readonly",
        "console transport is not editable",
    ));
    assert_eq!(readonly_resp.status_code, 422, "{}", readonly_resp.body);
    let readonly_body: Value = serde_json::from_str(&readonly_resp.body).expect("json");
    assert_eq!(readonly_body["error_key"], "UnsupportedOperation");

    let runtime = runtime();
    let unknown_field_err = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json(
            "/console/transports/llm-gateway",
            r#"{"enabled":true,"extraField":123}"#,
        ),
    )
    .expect_err("unknown field on transport patch must reject as console_json");
    let unknown_field_resp = bm_http::console_error_to_http_response(unknown_field_err);
    assert_eq!(
        unknown_field_resp.status_code, 400,
        "{}",
        unknown_field_resp.body
    );
    let unknown_body: Value = serde_json::from_str(&unknown_field_resp.body).expect("json");
    assert_eq!(unknown_body["error_key"], "invalid_json");

    let empty_patch = handle_http_in_process_request(
        &runtime,
        HttpRuntimeRequest::patch_json("/console/transports/llm-gateway", "{}"),
    )
    .expect("empty transport patch response");
    assert_eq!(empty_patch.status_code, 400, "{}", empty_patch.body);
    let empty_body: Value = serde_json::from_str(&empty_patch.body).expect("json");
    assert_eq!(empty_body["error_key"], "InvalidInput");
}
