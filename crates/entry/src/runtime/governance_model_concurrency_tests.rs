use super::*;
use crate::{EntryGovernanceModelAuthMode, EntryGovernanceModelProtocol};
use std::collections::BTreeSet;
use std::sync::{Arc, Barrier};

fn sqlite_config_for_concurrent_governance_updates(
    db_path: &std::path::Path,
) -> EntryRuntimeConfig {
    #[cfg(target_os = "macos")]
    let profile = ProfileId::DesktopMacosStandaloneMemory;
    #[cfg(target_os = "linux")]
    let profile = ProfileId::LinuxDeviceStandaloneMemory;
    #[cfg(target_os = "windows")]
    let profile = ProfileId::DesktopWindowsEmbeddedSdk;
    let mut capability = MemoryCapabilityPolicy::strict_profile();
    capability.communication_adapter_enabled = true;
    capability.maintenance_enabled = true;
    EntryRuntimeConfig {
        identity: EntryIdentity {
            agent_id: "gov-concurrency-agent".into(),
            owner_id: "gov-concurrency-owner".into(),
        },
        scope: EntryScope {
            channel: "local".into(),
            chat_id: "gov-concurrency".into(),
            conversation_id: None,
        },
        store: StoreBackendConfig::sqlite(db_path, profile)
            .expect("sqlite store config")
            .with_fsync(false),
        transports: EntryTransportConfig::all_enabled(),
        auth: EntryAuthConfig::disabled_for_local(),
        idempotency: EntryIdempotencyConfig { max_keys: 16 },
        privacy: MemoryPrivacyPolicy::standard_private_boundary(),
        capability,
    }
}

#[test]
fn concurrent_console_governance_model_updates_serialize_revisions_without_race() {
    let dir = std::env::temp_dir().join(format!(
        "bm-entry-gov-concurrency-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("memory.sqlite3");
    let runtime = Arc::new(
        EntryRuntime::open(sqlite_config_for_concurrent_governance_updates(&db_path))
            .expect("open entry runtime with maintenance enabled"),
    );

    let threads = 4usize;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::with_capacity(threads);
    for idx in 0..threads {
        let runtime = Arc::clone(&runtime);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            runtime.console_update_governance_model(EntryGovernanceModelConfigUpdate {
                enabled: true,
                protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
                endpoint: "http://127.0.0.1:11434/v1".to_string(),
                model: format!("qwen-concurrent-{idx}"),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 20_000,
                max_input_tokens: 4096,
                max_output_tokens: 1024,
            })
        }));
    }

    let mut revisions = BTreeSet::new();
    for handle in handles {
        let view = handle
            .join()
            .expect("worker thread")
            .expect("concurrent governance model update should succeed");
        revisions.insert(view.config_revision.expect("revision present"));
    }
    assert_eq!(revisions, (1..=4).collect::<BTreeSet<u64>>());
    assert_eq!(runtime.console_governance_model().config_revision, Some(4));

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn factory_multi_scope_concurrent_governance_updates_serialize_without_conflict() {
    let dir = std::env::temp_dir().join(format!(
        "bm-entry-gov-factory-concurrency-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = sqlite_config_for_concurrent_governance_updates(&dir.join("memory.sqlite3"));
    let factory = EntryRuntimeFactory::open(cfg.base_config()).expect("open runtime factory");
    let rt_a = Arc::new(
        factory
            .runtime_for_scope(EntryRuntimeScope {
                identity: cfg.identity.clone(),
                scope: EntryScope {
                    channel: "local".into(),
                    chat_id: "scope-a".into(),
                    conversation_id: None,
                },
            })
            .expect("runtime a"),
    );
    let rt_b = Arc::new(
        factory
            .runtime_for_scope(EntryRuntimeScope {
                identity: cfg.identity,
                scope: EntryScope {
                    channel: "local".into(),
                    chat_id: "scope-b".into(),
                    conversation_id: None,
                },
            })
            .expect("runtime b"),
    );

    let threads = 4usize;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::with_capacity(threads);
    for idx in 0..threads {
        let rt = if idx % 2 == 0 {
            Arc::clone(&rt_a)
        } else {
            Arc::clone(&rt_b)
        };
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            rt.console_update_governance_model(EntryGovernanceModelConfigUpdate {
                enabled: true,
                protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
                endpoint: "http://127.0.0.1:11434/v1".to_string(),
                model: format!("qwen-factory-{idx}"),
                auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
                request_timeout_ms: 20_000,
                max_input_tokens: 4096,
                max_output_tokens: 1024,
            })
        }));
    }

    let mut revisions = BTreeSet::new();
    for handle in handles {
        let view = handle
            .join()
            .expect("worker thread")
            .expect("cross-runtime update must succeed without Conflict");
        revisions.insert(view.config_revision.expect("revision present"));
    }
    assert_eq!(revisions, (1..=4).collect::<BTreeSet<u64>>());

    drop(rt_a);
    drop(rt_b);
    drop(factory);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disabling_governance_model_persists_disabled_state_without_error() {
    let dir = std::env::temp_dir().join(format!(
        "bm-entry-gov-disable-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let runtime = EntryRuntime::open(sqlite_config_for_concurrent_governance_updates(
        &dir.join("memory.sqlite3"),
    ))
    .expect("open runtime");

    let enabled = runtime
        .console_update_governance_model(EntryGovernanceModelConfigUpdate {
            enabled: true,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: "http://127.0.0.1:11434/v1".to_string(),
            model: "qwen-disable-check".to_string(),
            auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
            request_timeout_ms: 20_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
        })
        .expect("enable model");
    assert!(enabled.enabled);

    let disabled = runtime
        .console_update_governance_model(EntryGovernanceModelConfigUpdate {
            enabled: false,
            protocol: EntryGovernanceModelProtocol::OpenAiCompatible,
            endpoint: "http://127.0.0.1:11434/v1".to_string(),
            model: "qwen-disable-check".to_string(),
            auth_mode: EntryGovernanceModelAuthMode::LocalUnauthenticated,
            request_timeout_ms: 20_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
        })
        .expect("disabling governance model must succeed");
    assert!(!disabled.enabled);
    assert_eq!(disabled.readiness, "disabled");
    assert_eq!(disabled.config_revision, Some(2));
    assert_eq!(runtime.console_governance_model().readiness, "disabled");

    drop(runtime);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn entry_runtime_manager_concurrent_scopes_reuse_cached_and_avoid_duplicate_open() {
    let dir = std::env::temp_dir().join(format!(
        "bm-runtime-manager-concurrency-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = sqlite_config_for_concurrent_governance_updates(&dir.join("memory.sqlite3"));
    let manager = Arc::new(
        EntryRuntimeManager::from_factory(
            EntryRuntimeFactory::open(cfg.base_config()).expect("open runtime factory"),
            Some(4),
        )
        .expect("open runtime manager"),
    );
    let barrier = Arc::new(Barrier::new(6));
    let scopes = [
        EntryScope {
            channel: "local".into(),
            chat_id: "chat-a".into(),
            conversation_id: None,
        },
        EntryScope {
            channel: "local".into(),
            chat_id: "chat-b".into(),
            conversation_id: None,
        },
    ];

    let handles = (0..6)
        .map(|idx| {
            let manager = Arc::clone(&manager);
            let barrier = Arc::clone(&barrier);
            let identity = cfg.identity.clone();
            let scope = scopes[idx % 2].clone();
            std::thread::spawn(move || {
                barrier.wait();
                manager
                    .runtime_for_scope(EntryRuntimeScope { identity, scope })
                    .expect("runtime for scope")
            })
        })
        .collect::<Vec<_>>();
    let resolved = handles
        .into_iter()
        .map(|handle| handle.join().expect("manager thread"))
        .collect::<Vec<_>>();

    for idx in (2..6).step_by(2) {
        assert!(Arc::ptr_eq(&resolved[0], &resolved[idx]));
        assert!(Arc::ptr_eq(&resolved[1], &resolved[idx + 1]));
    }
    assert!(!Arc::ptr_eq(&resolved[0], &resolved[1]));

    drop(resolved);
    drop(manager);
    let _ = std::fs::remove_dir_all(&dir);
}
