use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::time::{SystemTime, UNIX_EPOCH};

use bm_entry::{
    ConfiguredGovernanceLlmClient, EntryAuthConfig, EntryGovernanceModelAuthMode,
    EntryGovernanceModelConfigUpdate, EntryGovernanceModelExecutionBinding,
    EntryGovernanceModelProtocol, EntryIdempotencyConfig, EntryIdentity, EntryRuntime,
    EntryRuntimeConfig, EntryScope, EntryTransportConfig,
};
use bm_sdk::{
    Error, LlmClient, LlmHttpClient, MemoryCapabilityPolicy, MemoryPrivacyPolicy, Message,
    ResponseBody, StoreBackendConfig, ToolChoicePolicy,
};

mod support;

fn runtime(
    store: StoreBackendConfig,
    agent_id: &str,
    channel: &str,
    chat_id: &str,
    privacy: MemoryPrivacyPolicy,
) -> EntryRuntime {
    EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: agent_id.to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: channel.to_string(),
            chat_id: chat_id.to_string(),
        },
        store,
        transports: EntryTransportConfig::all_disabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 32 },
        privacy,
        capability: MemoryCapabilityPolicy::strict_profile(),
    })
    .expect("entry runtime")
}

fn default_runtime(store: StoreBackendConfig) -> EntryRuntime {
    runtime(
        store,
        "governance-config-agent",
        "console",
        "local-console",
        MemoryPrivacyPolicy::standard_private_boundary(),
    )
}

fn credential_env() -> EntryGovernanceModelAuthMode {
    EntryGovernanceModelAuthMode::CredentialEnv {
        credential_env: "BEETLE_MEMORY_LLM_API_KEY".to_string(),
    }
}

fn update(
    protocol: EntryGovernanceModelProtocol,
    endpoint: &str,
) -> EntryGovernanceModelConfigUpdate {
    EntryGovernanceModelConfigUpdate {
        enabled: true,
        protocol,
        endpoint: endpoint.to_string(),
        model: "qwen3:8b".to_string(),
        auth_mode: credential_env(),
        request_timeout_ms: 30_000,
        max_input_tokens: 8_192,
        max_output_tokens: 1_024,
    }
}

fn temp_store(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("bm-governance-model-{label}-{nanos}"))
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn revision_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for binding in fs::read_dir(root).expect("binding root") {
        let binding = binding.expect("binding entry").path();
        if !binding.is_dir() {
            continue;
        }
        for entry in fs::read_dir(binding).expect("binding directory") {
            let path = entry.expect("revision entry").path();
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            if name.starts_with("revision-") && name.ends_with(".json") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[test]
fn sqlite_configs_use_immutable_per_binding_revisions() {
    let path = temp_store("sqlite");
    let revision_root = append_suffix(&path, ".memory-governance-model");
    let profile = support::host_production_profile();
    let store = StoreBackendConfig::sqlite(&path, profile)
        .expect("SQLite store")
        .with_fsync(false);
    let first = default_runtime(store.clone());
    let saved = first
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "https://api.example.test/v1",
        ))
        .expect("save config");
    assert!(saved.configured);
    assert_eq!(saved.config_revision, Some(1));
    assert_eq!(saved.auth_mode, Some(credential_env()));
    drop(first);

    let reopened = default_runtime(store);
    assert_eq!(reopened.console_governance_model(), saved);
    let revisions = revision_files(&revision_root);
    assert_eq!(
        revisions.len(),
        1,
        "SQLite must retain one immutable revision"
    );
    assert!(revisions[0].ends_with("revision-00000000000000000001.json"));

    drop(reopened);
    let _ = fs::remove_dir_all(&revision_root);
    let _ = fs::remove_file(&path);
}

#[test]
fn deployment_provider_config_is_shared_across_subject_chat_and_privacy_scopes() {
    let path = temp_store("binding-isolation");
    let revision_root = append_suffix(&path, ".memory-governance-model");
    let store = StoreBackendConfig::sqlite(&path, support::host_production_profile())
        .expect("SQLite store")
        .with_fsync(false);

    let mut registry =
        bm_sdk::SubjectRegistry::single_agent_default("owner-default", "agent-a").unwrap();
    registry
        .upsert_subject(bm_sdk::SubjectDescriptor::agent_persona(
            bm_sdk::default_agent_subject_id("agent-b"),
            "Agent B",
        ))
        .unwrap();
    bm_sdk::MemoryStoreHandle::open(store.clone())
        .unwrap()
        .initialize_subject_registry(registry)
        .unwrap();

    let subject_a = runtime(
        store.clone(),
        "agent-a",
        "console",
        "chat-a",
        MemoryPrivacyPolicy::standard_private_boundary(),
    );
    let mut private_projection = MemoryPrivacyPolicy::standard_private_boundary();
    private_projection.private_plane_projection_allowed = true;
    let subject_b = runtime(
        store.clone(),
        "agent-b",
        "console",
        "chat-b",
        private_projection,
    );
    let saved_a = subject_a
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "https://a.example.test/v1",
        ))
        .expect("subject a config");
    let saved_b = subject_b
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "https://b.example.test/v1",
        ))
        .expect("subject b config");

    assert_eq!(saved_a.binding_id, saved_b.binding_id);
    assert_eq!(
        saved_a.endpoint.as_deref(),
        Some("https://a.example.test/v1")
    );
    assert_eq!(
        saved_b.endpoint.as_deref(),
        Some("https://b.example.test/v1")
    );
    assert_eq!(saved_a.config_revision, Some(1));
    assert_eq!(saved_b.config_revision, Some(2));
    assert_eq!(revision_files(&revision_root).len(), 2);

    drop((subject_a, subject_b));
    let reopened_a = runtime(
        store.clone(),
        "agent-a",
        "console",
        "chat-a",
        MemoryPrivacyPolicy::standard_private_boundary(),
    );
    assert_eq!(reopened_a.console_governance_model(), saved_b);

    drop(reopened_a);
    let _ = fs::remove_dir_all(&revision_root);
    let _ = fs::remove_file(&path);
}

#[test]
fn concurrent_updates_reread_latest_revision_under_the_file_lock() {
    let path = temp_store("concurrent");
    let revision_root = append_suffix(&path, ".memory-governance-model");
    let store = StoreBackendConfig::sqlite(&path, support::host_production_profile())
        .expect("SQLite store")
        .with_fsync(false);
    let first = Arc::new(default_runtime(store.clone()));
    let second = Arc::new(default_runtime(store.clone()));
    let barrier = Arc::new(Barrier::new(3));

    let writers = [(first, "a"), (second, "b")]
        .into_iter()
        .map(|(runtime, model)| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut candidate = update(
                    EntryGovernanceModelProtocol::OpenAiCompatible,
                    "https://api.example.test/v1",
                );
                candidate.model = model.to_string();
                barrier.wait();
                runtime
                    .console_update_governance_model(candidate)
                    .expect("concurrent update")
                    .config_revision
                    .expect("revision")
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    let mut revisions = writers
        .into_iter()
        .map(|writer| writer.join().expect("writer thread"))
        .collect::<Vec<_>>();
    revisions.sort_unstable();
    assert_eq!(revisions, vec![1, 2]);
    assert_eq!(revision_files(&revision_root).len(), 2);

    let reopened = default_runtime(store);
    assert_eq!(reopened.console_governance_model().config_revision, Some(2));
    drop(reopened);
    let _ = fs::remove_dir_all(&revision_root);
    let _ = fs::remove_file(&path);
}

#[test]
fn auth_mode_allows_unauthenticated_loopback_and_rejects_remote_endpoints() {
    let runtime = default_runtime(
        StoreBackendConfig::in_memory(support::host_production_profile())
            .expect("memory store")
            .with_fsync(false),
    );
    let mut local = update(
        EntryGovernanceModelProtocol::OllamaNative,
        "http://127.0.0.1:11434/api",
    );
    local.auth_mode = EntryGovernanceModelAuthMode::LocalUnauthenticated;
    runtime
        .console_update_governance_model(local)
        .expect("loopback unauthenticated config");

    let mut remote = update(
        EntryGovernanceModelProtocol::OpenAiCompatible,
        "https://api.example.test/v1",
    );
    remote.auth_mode = EntryGovernanceModelAuthMode::LocalUnauthenticated;
    let error = runtime
        .console_update_governance_model(remote)
        .expect_err("remote endpoint without credential must fail");
    assert!(error
        .to_string()
        .contains("remote_endpoint_requires_credential_env"));
}

#[test]
fn protocol_probe_paths_are_exact_for_local_and_remote_endpoints() {
    let runtime = default_runtime(
        StoreBackendConfig::in_memory(support::host_production_profile())
            .expect("memory store")
            .with_fsync(false),
    );

    let mut local = update(
        EntryGovernanceModelProtocol::OpenAiCompatible,
        "http://localhost:11434/v1/",
    );
    local.auth_mode = EntryGovernanceModelAuthMode::LocalUnauthenticated;
    runtime
        .console_update_governance_model(local)
        .expect("openai config");
    let openai = runtime
        .console_governance_model_probe_plan()
        .expect("openai probe");
    assert_eq!(openai.url, "http://localhost:11434/v1/chat/completions");
    assert_eq!(
        openai.auth_mode,
        EntryGovernanceModelAuthMode::LocalUnauthenticated
    );

    runtime
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "https://api.openai.com/v1",
        ))
        .expect("remote endpoint config");
    assert_eq!(
        runtime
            .console_governance_model_probe_plan()
            .expect("remote probe")
            .url,
        "https://api.openai.com/v1/chat/completions"
    );
}

#[test]
fn invalid_endpoint_model_and_credential_reference_fail_closed() {
    let runtime = default_runtime(
        StoreBackendConfig::in_memory(support::host_production_profile())
            .expect("memory store")
            .with_fsync(false),
    );

    for (mut candidate, expected) in [
        (
            update(
                EntryGovernanceModelProtocol::OpenAiCompatible,
                "file:///tmp/model",
            ),
            "http",
        ),
        (
            update(
                EntryGovernanceModelProtocol::OpenAiCompatible,
                "https://api.example.test/v1",
            ),
            "model",
        ),
        (
            update(
                EntryGovernanceModelProtocol::OpenAiCompatible,
                "https://api.example.test/v1",
            ),
            "credential_env",
        ),
    ] {
        if expected == "model" {
            candidate.model.clear();
        }
        if expected == "credential_env" {
            candidate.auth_mode = EntryGovernanceModelAuthMode::CredentialEnv {
                credential_env: "RAW sk-secret".to_string(),
            };
        }
        let error = runtime
            .console_update_governance_model(candidate)
            .expect_err("invalid config must fail");
        assert!(
            error.to_string().contains(expected),
            "case {expected}: {error}"
        );
    }
}

#[derive(Default)]
struct RecordingGovernanceHttp {
    url: String,
    body: Vec<u8>,
    response: Vec<u8>,
}

fn test_execution_binding(
    auth_mode: EntryGovernanceModelAuthMode,
) -> EntryGovernanceModelExecutionBinding {
    EntryGovernanceModelExecutionBinding {
        binding_id: "synthetic-binding".into(),
        protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
        endpoint: "http://127.0.0.1:11434/v1".into(),
        model: "synthetic-model".into(),
        auth_mode,
        request_timeout_ms: 2_000,
        max_input_tokens: 1_024,
        max_output_tokens: 128,
        config_revision: 1,
    }
}

#[test]
fn missing_credential_is_configuration_failure_before_network_egress() {
    let variable = format!(
        "BEETLE_MEMORY_TEST_MISSING_CREDENTIAL_{}",
        std::process::id()
    );
    assert!(std::env::var(&variable).is_err());
    let client = ConfiguredGovernanceLlmClient::new(test_execution_binding(
        EntryGovernanceModelAuthMode::CredentialEnv {
            credential_env: variable,
        },
    ));
    let mut http = RecordingGovernanceHttp::default();
    let error = client
        .chat(
            &mut http,
            "system",
            &[Message {
                role: "user".into(),
                content: "hello".into(),
            }],
            None,
            ToolChoicePolicy::Auto,
        )
        .expect_err("missing credential must fail before request");
    assert!(matches!(&error, Error::Config { .. }));
    assert_eq!(error.stage(), "governance_model_credential");
    assert!(http.url.is_empty());
}

#[test]
fn malformed_provider_responses_have_typed_safe_failure_codes() {
    for (protocol, response, expected_code) in [
        (
            EntryGovernanceModelProtocol::OpenAiResponses,
            br#"{"output_text":"{}"}"#.as_slice(),
            "openai_responses_status_missing",
        ),
        (
            EntryGovernanceModelProtocol::OpenAiResponses,
            br#"{"status":"incomplete","output_text":"{}"}"#.as_slice(),
            "openai_responses_incomplete",
        ),
        (
            EntryGovernanceModelProtocol::OpenAiResponses,
            br#"{"status":"in_progress","output_text":"{}"}"#.as_slice(),
            "openai_responses_not_completed",
        ),
        (
            EntryGovernanceModelProtocol::OpenAiCompatible,
            b"{".as_slice(),
            "response_json_invalid",
        ),
        (
            EntryGovernanceModelProtocol::OpenAiCompatible,
            br#"{}"#.as_slice(),
            "openai_choices_missing",
        ),
        (
            EntryGovernanceModelProtocol::OpenAiCompatible,
            br#"{"choices":[{}]}"#.as_slice(),
            "openai_content_missing",
        ),
        (
            EntryGovernanceModelProtocol::OllamaNative,
            br#"{}"#.as_slice(),
            "ollama_content_missing",
        ),
    ] {
        let mut binding =
            test_execution_binding(EntryGovernanceModelAuthMode::LocalUnauthenticated);
        binding.protocol = protocol;
        let client = ConfiguredGovernanceLlmClient::new(binding);
        let mut http = RecordingGovernanceHttp {
            response: response.to_vec(),
            ..RecordingGovernanceHttp::default()
        };
        let error = client
            .chat(
                &mut http,
                "system",
                &[Message {
                    role: "user".into(),
                    content: "hello".into(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect_err("malformed response must be typed");
        assert_eq!(error.stage(), "governance_model_response");
        assert!(matches!(
            error,
            Error::MalformedModelOutput { reason_code, .. } if reason_code == expected_code
        ));
    }
}

impl LlmHttpClient for RecordingGovernanceHttp {
    fn do_post(
        &mut self,
        url: &str,
        _headers: &[(&str, &str)],
        body: &[u8],
    ) -> bm_sdk::Result<(u16, ResponseBody)> {
        self.url = url.to_string();
        self.body = body.to_vec();
        Ok((200, ResponseBody::Heap(self.response.clone())))
    }
}

#[test]
fn saved_binding_drives_the_exact_governance_llm_protocol_client() {
    for (protocol, endpoint, expected_url, response) in [
        (
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "http://127.0.0.1:11434/v1",
            "http://127.0.0.1:11434/v1/chat/completions",
            br#"{"choices":[{"message":{"content":"openai-ok"},"finish_reason":"stop"}]}"#
                .as_slice(),
        ),
        (
            EntryGovernanceModelProtocol::OpenAiResponses,
            "http://127.0.0.1:11434/v1",
            "http://127.0.0.1:11434/v1/responses",
            br#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"responses-ok"}]}]}"#
                .as_slice(),
        ),
        (
            EntryGovernanceModelProtocol::OllamaNative,
            "http://127.0.0.1:11434/api",
            "http://127.0.0.1:11434/api/chat",
            br#"{"message":{"content":"ollama-ok"},"done_reason":"stop"}"#.as_slice(),
        ),
    ] {
        let runtime = default_runtime(
            StoreBackendConfig::in_memory(support::host_production_profile())
                .expect("memory store"),
        );
        let mut config = update(protocol, endpoint);
        config.auth_mode = EntryGovernanceModelAuthMode::LocalUnauthenticated;
        runtime
            .console_update_governance_model(config)
            .expect("save binding");
        let binding = runtime
            .governance_model_execution_binding()
            .expect("execution binding");
        assert_eq!(binding.config_revision, 1);
        let client = ConfiguredGovernanceLlmClient::new(binding);
        let mut http = RecordingGovernanceHttp {
            response: response.to_vec(),
            ..RecordingGovernanceHttp::default()
        };
        let reply = client
            .chat(
                &mut http,
                "system",
                &[Message {
                    role: "user".into(),
                    content: "hello".to_string(),
                }],
                None,
                ToolChoicePolicy::Auto,
            )
            .expect("governance chat");
        assert_eq!(http.url, expected_url);
        let body: serde_json::Value = serde_json::from_slice(&http.body).expect("request json");
        assert_eq!(body["model"], "qwen3:8b");
        assert!(reply.content.ends_with("-ok"));
    }
}

#[test]
fn immutable_config_revision_remains_resolvable_after_a_model_update() {
    let runtime = default_runtime(
        StoreBackendConfig::in_memory(support::host_production_profile()).expect("memory store"),
    );
    let mut first = update(
        EntryGovernanceModelProtocol::OpenAiCompatible,
        "http://127.0.0.1:11434/v1",
    );
    first.auth_mode = EntryGovernanceModelAuthMode::LocalUnauthenticated;
    first.model = "model-v1".to_string();
    runtime
        .console_update_governance_model(first)
        .expect("save revision one");
    let mut second = update(
        EntryGovernanceModelProtocol::OllamaNative,
        "http://127.0.0.1:11434/api",
    );
    second.auth_mode = EntryGovernanceModelAuthMode::LocalUnauthenticated;
    second.model = "model-v2".to_string();
    runtime
        .console_update_governance_model(second)
        .expect("save revision two");

    let pinned = runtime
        .governance_model_execution_binding_for_revision(1)
        .expect("resolve pinned revision");
    let current = runtime
        .governance_model_execution_binding()
        .expect("resolve current revision");
    assert_eq!(pinned.config_revision, 1);
    assert_eq!(pinned.model, "model-v1");
    assert_eq!(current.config_revision, 2);
    assert_eq!(current.model, "model-v2");
}

#[test]
fn openai_responses_config_serializes_as_open_ai_responses_and_builds_safe_probe_plan() {
    assert_eq!(
        serde_json::to_string(&EntryGovernanceModelProtocol::OpenAiResponses)
            .expect("serialize protocol"),
        "\"open_ai_responses\""
    );
    let runtime = default_runtime(
        StoreBackendConfig::in_memory(support::host_production_profile()).expect("memory store"),
    );
    let saved = runtime
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiResponses,
            "https://api.openai.com/v1/",
        ))
        .expect("save openai responses config");
    assert_eq!(
        saved.protocol,
        Some(EntryGovernanceModelProtocol::OpenAiResponses)
    );

    let probe = runtime
        .console_governance_model_probe_plan()
        .expect("responses probe plan");
    assert_eq!(
        probe.protocol,
        EntryGovernanceModelProtocol::OpenAiResponses
    );
    assert_eq!(probe.url, "https://api.openai.com/v1/responses");
    let body: serde_json::Value = serde_json::from_slice(&probe.body).expect("probe body json");
    assert_eq!(body["model"], "qwen3:8b");
    assert_eq!(body["stream"], false);
    assert_eq!(body["store"], false);
    assert_eq!(body["max_output_tokens"], 16);
    assert_eq!(body["input"][0]["role"], "user");

    runtime
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiResponses,
            "https://api.openai.com/v1/responses",
        ))
        .expect("save openai responses endpoint with suffix");
    let suffixed_probe = runtime
        .console_governance_model_probe_plan()
        .expect("suffixed probe plan");
    assert_eq!(suffixed_probe.url, "https://api.openai.com/v1/responses");
}

#[test]
fn non_loopback_http_is_rejected_on_save_without_writing_or_poisoning_disk_revisions() {
    let path = temp_store("non-loopback-http-save");
    let revision_root = append_suffix(&path, ".memory-governance-model");
    let store = StoreBackendConfig::sqlite(&path, support::host_production_profile())
        .expect("SQLite store")
        .with_fsync(false);
    let runtime = default_runtime(store.clone());

    for enabled in [false, true] {
        let mut bad = update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "http://api.example.test/v1",
        );
        bad.enabled = enabled;
        let error = runtime
            .console_update_governance_model(bad)
            .expect_err("non-loopback http must fail before persisting");
        assert_eq!(error.stage(), "entry_governance_model");
        assert!(!runtime.console_governance_model().configured);
        assert!(
            !revision_root.exists() || revision_files(&revision_root).is_empty(),
            "rejected config must leave zero persisted revisions"
        );
    }

    let valid = runtime
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "https://api.example.test/v1",
        ))
        .expect("valid https save");
    assert_eq!(valid.config_revision, Some(1));

    let mut remote_http = update(
        EntryGovernanceModelProtocol::OpenAiCompatible,
        "http://203.0.113.10:8080/v1",
    );
    remote_http.enabled = true;
    runtime
        .console_update_governance_model(remote_http)
        .expect_err("remote http update must fail cleanly");
    assert_eq!(revision_files(&revision_root).len(), 1);
    assert_eq!(runtime.console_governance_model(), valid);

    drop(runtime);
    let _ = fs::remove_dir_all(&revision_root);
    let _ = fs::remove_file(&path);
}

#[test]
fn governance_model_view_reports_real_credential_env_readiness() {
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let env_name = format!(
        "BM_GOVERNANCE_VIEW_TEST_KEY_{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    );
    std::env::remove_var(&env_name);

    let runtime = default_runtime(
        StoreBackendConfig::in_memory(support::host_production_profile()).expect("memory store"),
    );
    let mut cfg = update(
        EntryGovernanceModelProtocol::OpenAiCompatible,
        "https://api.example.test/v1",
    );
    cfg.auth_mode = EntryGovernanceModelAuthMode::CredentialEnv {
        credential_env: env_name.clone(),
    };

    let saved_missing = runtime
        .console_update_governance_model(cfg.clone())
        .expect("save missing env config");
    assert!(!saved_missing.credential_configured);
    assert_eq!(saved_missing.readiness, "missing_credential_env");

    std::env::set_var(&env_name, "sk-test-token");
    let after_set = runtime.console_governance_model();
    assert!(after_set.credential_configured);
    assert_eq!(after_set.readiness, "ready");

    cfg.enabled = false;
    let disabled = runtime
        .console_update_governance_model(cfg)
        .expect("disable config");
    assert!(disabled.credential_configured);
    assert_eq!(disabled.readiness, "disabled");

    std::env::remove_var(&env_name);
}

#[test]
fn externally_tampered_revision_file_fails_closed_on_subsequent_view_and_execution() {
    let path = temp_store("tampered-revision");
    let revision_root = append_suffix(&path, ".memory-governance-model");
    let store = StoreBackendConfig::sqlite(&path, support::host_production_profile())
        .expect("SQLite store")
        .with_fsync(false);
    let runtime = default_runtime(store);
    let saved = runtime
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "https://api.example.test/v1",
        ))
        .expect("save initial config");
    assert_eq!(saved.readiness, "missing_credential_env");

    let revisions = revision_files(&revision_root);
    assert_eq!(revisions.len(), 1);
    fs::write(&revisions[0], b"{corrupted").expect("tamper revision file");

    let tampered_view = runtime.console_governance_model();
    assert!(!tampered_view.configured);
    assert_eq!(tampered_view.readiness, "blocked_config_read");
    runtime
        .governance_model_execution_binding()
        .expect_err("tampered revision must fail closed on execution");

    drop(runtime);
    let _ = fs::remove_dir_all(&revision_root);
    let _ = fs::remove_file(&path);
}

#[test]
fn stale_schema_v3_flat_revision_file_fails_closed() {
    let path = temp_store("stale-v3-revision");
    let revision_root = append_suffix(&path, ".memory-governance-model");
    let store = StoreBackendConfig::sqlite(&path, support::host_production_profile())
        .expect("SQLite store")
        .with_fsync(false);
    let runtime = default_runtime(store.clone());
    let saved = runtime
        .console_update_governance_model(update(
            EntryGovernanceModelProtocol::OpenAiCompatible,
            "https://api.example.test/v1",
        ))
        .expect("save initial v4 config");
    let binding_id = saved.binding_id.clone().expect("binding id");
    let revisions = revision_files(&revision_root);
    assert_eq!(revisions.len(), 1);
    let stale_v3 = serde_json::json!({
        "schemaVersion": 3,
        "bindingId": binding_id,
        "enabled": true,
        "protocol": "open_ai_compatible",
        "endpoint": "https://api.example.test/v1",
        "model": "gpt-4o-mini",
        "authMode": { "kind": "local_unauthenticated" },
        "requestTimeoutMs": 10000,
        "maxInputTokens": 4096,
        "maxOutputTokens": 1024,
        "configRevision": 1
    });
    fs::write(&revisions[0], serde_json::to_vec_pretty(&stale_v3).unwrap())
        .expect("overwrite with stale v3 flat json");

    let live_view = runtime.console_governance_model();
    assert!(!live_view.configured);
    assert_eq!(live_view.readiness, "blocked_config_read");
    runtime
        .governance_model_execution_binding()
        .expect_err("stale v3 flat json must fail closed on live reload");
    drop(runtime);

    let err = match EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "gov-model-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "console".to_string(),
            chat_id: "gov-model-chat".to_string(),
        },
        store: store.clone(),
        transports: EntryTransportConfig::all_disabled().with_cli(true),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 16 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability: {
            let mut capability = MemoryCapabilityPolicy::strict_profile();
            capability.communication_adapter_enabled = true;
            capability
        },
    }) {
        Ok(_) => panic!("stale v3 flat json must fail closed on reopen"),
        Err(err) => err,
    };
    assert_eq!(err.stage(), "entry_governance_model");

    let stale_nested_v3 = serde_json::json!({
        "schemaVersion": 3,
        "enabled": true,
        "execution": {
            "bindingId": binding_id,
            "protocol": "open_ai_compatible",
            "endpoint": "https://api.example.test/v1",
            "model": "gpt-4o-mini",
            "authMode": { "kind": "local_unauthenticated" },
            "requestTimeoutMs": 10000,
            "maxInputTokens": 4096,
            "maxOutputTokens": 1024,
            "configRevision": 1
        }
    });
    fs::write(
        &revisions[0],
        serde_json::to_vec_pretty(&stale_nested_v3).unwrap(),
    )
    .expect("overwrite with stale v3 nested json");
    let err_v3 = match EntryRuntime::open(EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "gov-model-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "console".to_string(),
            chat_id: "gov-model-chat".to_string(),
        },
        store,
        transports: EntryTransportConfig::all_disabled().with_cli(true),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 16 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability: {
            let mut capability = MemoryCapabilityPolicy::strict_profile();
            capability.communication_adapter_enabled = true;
            capability
        },
    }) {
        Ok(_) => panic!("schemaVersion 3 nested json must fail closed"),
        Err(err) => err,
    };
    assert_eq!(err_v3.stage(), "entry_governance_model");
    assert!(err_v3
        .to_string()
        .contains("unsupported memory governance model schema version"));

    let _ = fs::remove_dir_all(&revision_root);
    let _ = fs::remove_file(&path);
}
