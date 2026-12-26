use bm_entry::{
    EntryAuthConfig, EntryConsoleDeviceCreate, EntryConsoleDeviceUpdate,
    EntryConsoleRuntimeSkillEdit, EntryConsoleSkillSetEnabled, EntryConsoleTransportUpdate,
    EntryIdempotencyConfig, EntryIdentity, EntryRuntime, EntryRuntimeConfig, EntryScope,
    EntryTransportConfig,
};
use bm_sdk::{
    LongTermMemoryKind, MemoryCandidateContent, MemoryCandidateSemanticDecision,
    MemoryCandidateSemanticJudgment, MemoryCandidateTarget, MemoryCapabilityPolicy,
    MemoryEvidenceAuthority, MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryProjectionRequest,
    MemoryRecallRequest, MemorySemanticJudgmentSource, MemorySubjectVisibilityPolicy,
    MemoryWriteCandidate, MemoryWriteRequest, PressureLevel, RuntimeLifecycleModeInput,
    StoreBackendConfig,
};
use std::fs;

mod support;

fn config() -> EntryRuntimeConfig {
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    let profile = support::host_production_profile();
    EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "console-agent".to_string(),
            owner_id: "owner-default".to_string(),
        },
        scope: EntryScope {
            conversation_id: None,
            channel: "console".to_string(),
            chat_id: "chat-1".to_string(),
        },
        store: StoreBackendConfig::in_memory(profile)
            .expect("store config")
            .with_fsync(false),
        transports: EntryTransportConfig::all_disabled().with_cli(true),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 16 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    }
}

#[test]
fn console_surface_exposes_process_config_without_app_key_plaintext() {
    let runtime = EntryRuntime::open(config()).expect("runtime");

    let overview = runtime.console_overview().expect("console overview");
    assert_eq!(overview.runtime_shape.store, "in-memory");
    assert_eq!(overview.runtime_shape.shell, "HTTP console");
    assert!(overview
        .memory_context
        .iter()
        .any(|row| row.label == "Owner" && row.value == "owner-default"));
    assert!(overview
        .memory_context
        .iter()
        .any(|row| row.label == "Chat" && row.value == "chat-1"));

    let devices = runtime.console_devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].device_id, "console-agent");
    assert_eq!(devices[0].app_key_fingerprint, "N/A");
    assert_eq!(devices[0].status, "draft");
    assert!(!devices[0].app_key_fingerprint.contains("owner-default"));
}

#[test]
fn console_overview_aggregates_memory_runtime_events_from_the_store() {
    let runtime = EntryRuntime::open(config()).expect("runtime");
    let target = MemoryCandidateTarget::LongTermMemory {
        kind: LongTermMemoryKind::Project,
        topic: "console metrics".to_string(),
    };

    let write = runtime
        .runtime()
        .write(MemoryWriteRequest::Candidates {
            candidates: vec![MemoryWriteCandidate {
                candidate_id: "console-system-metrics".to_string(),
                authority: MemoryEvidenceAuthority::ProgramMemoryCanonical,
                target: target.clone(),
                long_term_subject_visibility: Some(MemorySubjectVisibilityPolicy::AllSubjects),
                privacy: MemoryPrivacyClass::SharedWithSubject,
                content: MemoryCandidateContent::Text {
                    topic: "console metrics".to_string(),
                    body: "Console system metrics aggregate MemoryRuntime projection lifecycle hits from the unified event stream."
                        .to_string(),
                    keywords: vec![
                        "console".to_string(),
                        "system".to_string(),
                        "metrics".to_string(),
                    ],
                },
                evidence_refs: vec!["console overview contract".to_string()],
                canonical_entities: Vec::new(),
                semantic_judgment: Some(MemoryCandidateSemanticJudgment {
                    source: MemorySemanticJudgmentSource::RuntimeGate,
                    decision: MemoryCandidateSemanticDecision::Accept,
                    governed_target: Some(target),
                    reason: "console telemetry fixture".to_string(),
                }),
                governed_evidence_refs: Vec::new(),
            }],
        })
        .expect("write");
    assert_eq!(
        write.changed, 1,
        "console telemetry seed must be material: {write:?}"
    );
    runtime
        .runtime()
        .recall(MemoryRecallRequest {
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            query: "How should console system metrics work?".to_string(),
            limit: 4,
            tool_registry_refs: Vec::new(),
        })
        .expect("recall");
    runtime
        .runtime()
        .project(MemoryProjectionRequest {
            binding: bm_sdk::ProceduralProjectionBindingV1::Preview,
            temporal_operation: bm_sdk::MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: "How should console system metrics work?".to_string(),
            system_max_len: 4096,
            recent_messages_limit: 8,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project");

    let overview = runtime.console_overview().expect("console overview");

    assert_eq!(overview.writes_today.value, "1");
    assert_eq!(overview.recall.value, "100.0%");
    assert_eq!(overview.recall.desc, "1 recall requests / 1 with hits");
    assert!(overview
        .projection
        .desc
        .starts_with("1 conversations received memory context"));
    assert_ne!(overview.projection.value, "0");
    assert!(overview.runtime_budget.projection_render_max_chars > 0);
}

#[test]
fn console_storage_metric_reports_memory_store_usage_over_host_total_storage() {
    let database = std::env::temp_dir().join(format!(
        "bm-console-storage-metric-{}-{}.sqlite3",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let mut config = config();
    config.store = StoreBackendConfig::sqlite(&database, config.store.profile())
        .expect("SQLite store config")
        .with_fsync(false);
    let runtime = EntryRuntime::open(config).expect("runtime");
    let overview = runtime.console_overview().expect("console overview");
    let bytes = fs::metadata(&database).unwrap().len();
    assert!(bytes > 0);
    let (used, _) = overview
        .storage
        .value
        .split_once(" / ")
        .expect("used / total storage");
    let (value, unit) = used.split_once(' ').expect("number and unit");
    let units = ["B", "KB", "MB", "GB"];
    let power = units
        .iter()
        .position(|candidate| *candidate == unit)
        .expect("storage unit");
    let expected = bytes as f64 / 1024_f64.powi(power as i32);
    assert_eq!(
        value,
        if power == 0 {
            bytes.to_string()
        } else {
            format!("{expected:.2}")
        }
    );
    drop(runtime);
    fs::remove_file(database).unwrap();
}

#[test]
fn console_device_create_and_rotate_return_plain_key_once_only() {
    let runtime = EntryRuntime::open(config()).expect("runtime");

    let created = runtime
        .console_add_device(EntryConsoleDeviceCreate {
            device_id: Some("edge-node-01".to_string()),
            label: "Edge node".to_string(),
        })
        .expect("device create");
    assert_eq!(created.device.device_id, "edge-node-01");
    assert_eq!(created.device.persistence, "ephemeral_runtime");
    assert!(created.app_key_once.starts_with("bm-api-"));
    assert_eq!(created.app_key_once.len(), 7 + 48);
    assert!(created.app_key_once[7..]
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_ne!(created.device.app_key_fingerprint, created.app_key_once);

    let listed = runtime.console_devices();
    let listed_device = listed
        .iter()
        .find(|device| device.device_id == "edge-node-01")
        .expect("listed device");
    assert_eq!(
        listed_device.app_key_fingerprint,
        created.device.app_key_fingerprint
    );
    assert_ne!(listed_device.app_key_fingerprint, created.app_key_once);

    let rotated = runtime
        .console_rotate_device_key("edge-node-01")
        .expect("csprng ok")
        .expect("rotate");
    assert!(rotated.app_key_once.starts_with("bm-api-"));
    assert_eq!(rotated.app_key_once.len(), 7 + 48);
    assert_ne!(rotated.app_key_once, created.app_key_once);
    assert_ne!(
        rotated.device.app_key_fingerprint,
        created.device.app_key_fingerprint
    );
}

#[test]
fn console_updates_transports_and_devices() {
    let runtime = EntryRuntime::open(config()).expect("runtime");

    let http = runtime
        .console_update_transport(
            "http",
            EntryConsoleTransportUpdate {
                enabled: Some(true),
                endpoint: Some("127.0.0.1:8718".to_string()),
            },
        )
        .expect("http transport");
    assert!(http.enabled);
    assert_eq!(http.status, "draft");
    assert_eq!(http.endpoint, "127.0.0.1:8718");

    let updated = runtime
        .console_update_device(
            "console-agent",
            EntryConsoleDeviceUpdate {
                label: Some("Console owner".to_string()),
                status: Some("disabled".to_string()),
            },
        )
        .expect("device update");
    assert_eq!(updated.label, "Console owner");
    assert_eq!(updated.status, "draft");
    assert_eq!(updated.desired_status, "disabled");
}

#[test]
fn console_llm_gateway_surface_reports_protocols_rules_and_smoke_checks() {
    let mut config = config();
    config.transports = EntryTransportConfig::all_enabled();
    let runtime = EntryRuntime::open(config).expect("runtime");

    let gateway = runtime.console_llm_gateway();

    assert!(gateway.enabled);
    assert_eq!(gateway.status, "draft");
    assert_eq!(gateway.openai_base_url, "http://127.0.0.1:8787/v1");
    assert_eq!(gateway.ollama_base_url, "http://127.0.0.1:8787/api");
    assert_eq!(
        gateway.provider_capabilities_url,
        "http://127.0.0.1:8787/v1/bm/provider-capabilities"
    );
    assert!(gateway
        .protocols
        .iter()
        .any(|protocol| protocol.id == "openai-compatible" && protocol.status == "draft"));
    assert!(gateway
        .protocols
        .iter()
        .any(|protocol| protocol.id == "ollama-native" && protocol.status == "draft"));
    assert!(gateway
        .rule_exports
        .iter()
        .any(|rule| rule.target == "continue"
            && rule
                .command
                .contains("--gateway-url http://127.0.0.1:8787/v1")));
    let provider_check = gateway
        .smoke_checks
        .iter()
        .find(|check| check.id == "provider-capabilities")
        .expect("provider check");
    assert_eq!(provider_check.endpoint, gateway.provider_capabilities_url);
    assert_eq!(gateway.smoke_checks.len(), 1);

    runtime
        .console_update_transport(
            "llm-gateway",
            EntryConsoleTransportUpdate {
                enabled: None,
                endpoint: Some("https://gateway.example.test".to_string()),
            },
        )
        .expect("update advertised gateway address");
    let updated = runtime.console_llm_gateway();
    assert_eq!(
        updated.provider_capabilities_url,
        "https://gateway.example.test/v1/bm/provider-capabilities"
    );
    assert_eq!(
        updated.smoke_checks[0].endpoint,
        updated.provider_capabilities_url
    );
    assert_eq!(updated.smoke_checks[0].status, "blocked");

    for bad_endpoint in [
        "",
        "not a url",
        "javascript:alert(1)",
        "https://gateway.example.test; rm -rf /",
        "https://gateway.example.test/$(id)",
        "http://127.0.0.1:8787/v1&whoami",
    ] {
        assert!(
            runtime
                .console_update_transport(
                    "llm-gateway",
                    EntryConsoleTransportUpdate {
                        enabled: None,
                        endpoint: Some(bad_endpoint.to_string()),
                    },
                )
                .is_err(),
            "malformed or shell-unsafe endpoint must be rejected: {bad_endpoint}"
        );
    }
    assert_eq!(
        runtime.console_llm_gateway().endpoint,
        "https://gateway.example.test"
    );

    // Non-loopback endpoint must be blocked before any network call regardless of reqwest feature.
    let blocked = runtime
        .console_run_llm_gateway_smoke_check("provider-capabilities")
        .expect("structured blocked report for non-loopback endpoint");
    assert_eq!(blocked.status, "blocked");
    assert_eq!(blocked.reason, "non_loopback_endpoint");
    assert_eq!(blocked.endpoint, updated.provider_capabilities_url);
    assert_eq!(blocked.http_status, None);

    // Switching back to a custom loopback port must propagate dynamically to smoke checks.
    runtime
        .console_update_transport(
            "llm-gateway",
            EntryConsoleTransportUpdate {
                enabled: None,
                endpoint: Some("127.0.0.1:18787".to_string()),
            },
        )
        .expect("update gateway to dynamic loopback port");
    let custom_loopback = runtime.console_llm_gateway();
    assert_eq!(
        custom_loopback.smoke_checks[0].endpoint,
        "http://127.0.0.1:18787/v1/bm/provider-capabilities"
    );

    #[cfg(not(feature = "governance-model-client-std"))]
    {
        let unavailable = runtime
            .console_run_llm_gateway_smoke_check("provider-capabilities")
            .expect("structured unavailable report");
        assert_eq!(unavailable.status, "blocked");
        assert_eq!(unavailable.reason, "runner_unavailable");
        assert_eq!(
            unavailable.endpoint,
            "http://127.0.0.1:18787/v1/bm/provider-capabilities"
        );
        assert_eq!(unavailable.http_status, None);
    }

    #[cfg(feature = "governance-model-client-std")]
    {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").expect("dynamic loopback listener");
        let addr = listener.local_addr().expect("dynamic loopback addr");
        let expected_url = format!("http://{addr}/v1/bm/provider-capabilities");
        runtime
            .console_update_transport(
                "llm-gateway",
                EntryConsoleTransportUpdate {
                    enabled: None,
                    endpoint: Some(addr.to_string()),
                },
            )
            .expect("update gateway to live ephemeral loopback port");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept dynamic probe");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout");
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("request line");
            assert_eq!(line, "GET /v1/bm/provider-capabilities HTTP/1.1\r\n");
            loop {
                line.clear();
                if reader.read_line(&mut line).expect("header") == 0 || line == "\r\n" {
                    break;
                }
            }
            let body = r#"{"provider_name":"dynamic-loopback","models":[]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .expect("write response");
        });
        let report = runtime
            .console_run_llm_gateway_smoke_check("provider-capabilities")
            .expect("live dynamic loopback probe report");
        assert_eq!(
            report.status, "ready",
            "unexpected probe report: {report:?}"
        );
        assert_eq!(
            report.reason, "available",
            "unexpected probe report: {report:?}"
        );
        assert_eq!(report.endpoint, expected_url);
        assert_eq!(report.http_status, Some(200));
        server.join().expect("fixture server done");
    }

    for id in ["release-integrations", "ollama-native", "not-a-smoke-check"] {
        assert!(runtime.console_run_llm_gateway_smoke_check(id).is_none());
    }
}

#[test]
fn console_update_device_validates_atomically_without_partial_mutation_or_fake_events() {
    let runtime = EntryRuntime::open(config()).expect("runtime");
    let before_device = runtime
        .console_devices()
        .into_iter()
        .find(|d| d.device_id == "console-agent")
        .expect("seeded console-agent");
    let before_events = runtime
        .console_overview()
        .expect("overview")
        .recent_events
        .len();

    let missing = runtime
        .console_update_device(
            "nonexistent-device",
            EntryConsoleDeviceUpdate {
                label: Some("Valid".to_string()),
                status: None,
            },
        )
        .expect_err("missing device must return NotFound");
    assert_eq!(missing.class(), Some(bm_sdk::ErrorClass::NotFound));

    for bad_update in [
        EntryConsoleDeviceUpdate {
            label: None,
            status: None,
        },
        EntryConsoleDeviceUpdate {
            label: Some("   ".to_string()),
            status: None,
        },
        EntryConsoleDeviceUpdate {
            label: None,
            status: Some("revoked".to_string()),
        },
        EntryConsoleDeviceUpdate {
            label: Some("Should Not Persist".to_string()),
            status: Some("bogus".to_string()),
        },
    ] {
        let err = runtime
            .console_update_device("console-agent", bad_update)
            .expect_err("invalid device update must fail closed");
        assert_eq!(err.class(), Some(bm_sdk::ErrorClass::InvalidInput));
        assert_eq!(err.stage(), "console_device");
    }

    let after_device = runtime
        .console_devices()
        .into_iter()
        .find(|d| d.device_id == "console-agent")
        .expect("seeded console-agent");
    assert_eq!(after_device.label, before_device.label);
    assert_eq!(after_device.desired_status, before_device.desired_status);
    assert_eq!(
        runtime
            .console_overview()
            .expect("overview")
            .recent_events
            .len(),
        before_events
    );
}

#[test]
fn console_transport_validation_and_write_dtos_reject_empty_and_unknown_fields() {
    let runtime = EntryRuntime::open(config()).expect("runtime");
    let before_events = runtime
        .console_overview()
        .expect("overview")
        .recent_events
        .len();

    let missing = runtime
        .console_update_transport(
            "missing-transport",
            EntryConsoleTransportUpdate {
                enabled: Some(true),
                endpoint: None,
            },
        )
        .expect_err("unknown transport must return NotFound");
    assert_eq!(missing.class(), Some(bm_sdk::ErrorClass::NotFound));
    assert_eq!(missing.stage(), "console_transport");

    let empty = runtime
        .console_update_transport(
            "http",
            EntryConsoleTransportUpdate {
                enabled: None,
                endpoint: None,
            },
        )
        .expect_err("empty transport update must fail closed");
    assert_eq!(empty.class(), Some(bm_sdk::ErrorClass::InvalidInput));
    assert_eq!(empty.stage(), "console_transport");
    assert_eq!(
        runtime
            .console_overview()
            .expect("overview")
            .recent_events
            .len(),
        before_events
    );

    assert!(serde_json::from_str::<EntryConsoleTransportUpdate>(
        r#"{"enabled":true,"unexpected":1}"#,
    )
    .is_err());
    assert!(
        serde_json::from_str::<EntryConsoleDeviceCreate>(r#"{"label":"Node","unexpected":1}"#,)
            .is_err()
    );
    assert!(
        serde_json::from_str::<EntryConsoleDeviceUpdate>(r#"{"label":"Node","unexpected":1}"#,)
            .is_err()
    );
    assert!(serde_json::from_str::<EntryConsoleSkillSetEnabled>(
        r#"{"locator":{"owning_scope":{"kind":"shared_program"},"owner_id":"s1","owner_revision":1},"enabled":true,"unexpected":1}"#,
    )
    .is_err());
    assert!(serde_json::from_str::<EntryConsoleRuntimeSkillEdit>(
        r#"{"locator":{"owning_scope":{"kind":"shared_program"},"owner_id":"s1","owner_revision":1},"title":"T","topic":"t","summary":"s","procedure":"p","unexpected":1}"#,
    )
    .is_err());
}

#[test]
fn console_overview_derives_real_capability_rows_from_policy_privacy_and_mount_mode() {
    let find_row = |overview: &bm_entry::EntryConsoleOverview, title: &str| {
        overview
            .capabilities
            .iter()
            .find(|row| row.title == title)
            .cloned()
            .expect("capability row present")
    };

    // 1. write_enabled = false -> Write governance is disabled with updated desc.
    let mut no_write_cfg = config();
    no_write_cfg.capability.write_enabled = false;
    let no_write_runtime = EntryRuntime::open(no_write_cfg).expect("no-write runtime");
    let no_write_overview = no_write_runtime.console_overview().expect("overview");
    let write_row = find_row(&no_write_overview, "Write governance");
    assert_eq!(write_row.status, "disabled");
    assert!(write_row.desc.contains("disabled"));
    assert_eq!(
        find_row(&no_write_overview, "Soul and subject memory").status,
        "ready"
    );

    // 2. projection_enabled = false -> Soul and subject memory is disabled.
    let mut no_proj_cfg = config();
    no_proj_cfg.capability.projection_enabled = false;
    let no_proj_runtime = EntryRuntime::open(no_proj_cfg).expect("no-proj runtime");
    let no_proj_overview = no_proj_runtime.console_overview().expect("overview");
    let soul_disabled = find_row(&no_proj_overview, "Soul and subject memory");
    assert_eq!(soul_disabled.status, "disabled");
    assert!(soul_disabled.desc.contains("disabled"));

    // 3. privacy forbids prompt_projection -> Soul and subject memory is blocked.
    let mut blocked_privacy_cfg = config();
    blocked_privacy_cfg.privacy.prompt_projection_allowed = false;
    let blocked_privacy_runtime =
        EntryRuntime::open(blocked_privacy_cfg).expect("blocked-privacy runtime");
    let blocked_privacy_overview = blocked_privacy_runtime
        .console_overview()
        .expect("overview");
    let soul_blocked = find_row(&blocked_privacy_overview, "Soul and subject memory");
    assert_eq!(soul_blocked.status, "blocked");
    assert!(soul_blocked.desc.contains("blocked"));

    // 4. ReadOnlyCapacity mount -> Write governance is blocked.
    let base_cfg = config();
    let base_runtime = EntryRuntime::open(base_cfg.clone()).expect("base runtime");
    let budget = base_runtime.runtime_budget();
    let metrics = base_runtime
        .runtime()
        .runtime_metrics_report()
        .expect("metrics");
    let console_state = bm_entry::EntryConsoleState::new(&base_cfg, &budget);
    let ro_overview = console_state.overview_with_runtime_metrics_and_budget(
        &metrics,
        &budget,
        bm_sdk::DeferredGovernanceQueueReport::default(),
        base_runtime.runtime().capabilities(),
        true,
    );
    let ro_write = find_row(&ro_overview, "Write governance");
    assert_eq!(ro_write.status, "blocked");
    assert!(ro_write.desc.contains("read-only"));
}
