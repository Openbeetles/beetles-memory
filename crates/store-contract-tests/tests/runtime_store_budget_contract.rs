mod support;
use bm_core::budget::StoreRuntimeBudget;
use bm_core::feature_gate::ProfileId;
use bm_core::memory::LongTermMemoryVersionScopeManifest;
use bm_core::platform::Platform as _;
use bm_sdk::nonproduction_replay_harness::{
    MemoryStoreEvent, MemoryStoreEventKind, ReplayGovernedBatch, ReplayGovernedMutation,
    ReplayJsonPrecondition, StoreBackendConfig, StoreBackendKind, StoreEventScope, StorePlatform,
    StoreSnapshot, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, STORE_SCHEMA_ID,
    STORE_SCHEMA_VERSION,
};

fn empty_snapshot() -> StoreSnapshot {
    StoreSnapshot {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        json: Default::default(),
        blobs: Default::default(),
        events: Vec::new(),
    }
}
use serde_json::Value;
use sha2::{Digest, Sha256};

const TYPED_RESTORE_MEMORY_SPACE_ID: &str = "space:typed-restore";
const TYPED_RESTORE_SUBJECT_ID: &str = "subject:typed-restore";

fn tiny_store_budget() -> StoreRuntimeBudget {
    StoreRuntimeBudget {
        metric_source_max_items: 1,
        event_log_max_items: 8,
        kv_max_entries: 256,
        blob_max_bytes: 4,
        snapshot_max_bytes: 128,
        logical_namespace_max_bytes: 64,
        logical_key_max_bytes: 64,
        event_record_key_max_bytes: 64,
        export_max_bytes: 128,
        import_max_bytes: 128,
    }
}

fn typed_restore_budget() -> StoreRuntimeBudget {
    StoreRuntimeBudget {
        metric_source_max_items: 1,
        event_log_max_items: 8,
        kv_max_entries: 256,
        blob_max_bytes: 8,
        snapshot_max_bytes: 4096,
        logical_namespace_max_bytes: 128,
        logical_key_max_bytes: 128,
        event_record_key_max_bytes: 128,
        export_max_bytes: 4096,
        import_max_bytes: 4096,
    }
}

fn typed_restore_manifest_doc(revision: u64) -> (String, Value) {
    let manifest = LongTermMemoryVersionScopeManifest::build(
        TYPED_RESTORE_MEMORY_SPACE_ID,
        TYPED_RESTORE_MEMORY_SPACE_ID,
        revision,
        &[],
        &[],
        &[],
        &[],
        1,
        &[],
    )
    .expect("typed restore manifest");
    (
        manifest.physical_key.clone(),
        serde_json::to_value(manifest).expect("serialize typed restore manifest"),
    )
}

fn typed_restore_event(event_id: &str, revision: &str) -> MemoryStoreEvent {
    let (key, _) = typed_restore_manifest_doc(1);
    MemoryStoreEvent::new(
        event_id,
        MemoryStoreEventKind::MemoryProjection,
        StoreEventScope::new("agent", "owner", "test", "typed-restore")
            .with_memory_space(TYPED_RESTORE_MEMORY_SPACE_ID)
            .with_subject(TYPED_RESTORE_SUBJECT_ID),
        1,
    )
    .with_plane(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE)
    .with_record_key(key)
    .with_payload("revision", revision)
}

fn typed_restore_snapshot() -> StoreSnapshot {
    let (key, value) = typed_restore_manifest_doc(2);
    let mut snap = empty_snapshot();
    snap.json
        .entry(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(key, value);
    snap.blobs
        .entry("state_fs".to_string())
        .or_default()
        .insert("keep".to_string(), b"12345".to_vec());
    snap.events
        .push(typed_restore_event("typed-restore:new", "replacement"));
    snap
}

fn seed_typed_restore(platform: &StorePlatform) {
    let (key, value) = typed_restore_manifest_doc(1);
    let mut snap = empty_snapshot();
    snap.json
        .entry(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string())
        .or_default()
        .insert(key, value);
    snap.blobs
        .entry("state_fs".to_string())
        .or_default()
        .insert("keep".to_string(), b"1234".to_vec());
    snap.events
        .push(typed_restore_event("typed-restore:before", "before"));
    platform
        .import_store_snapshot(&snap)
        .expect("seed typed restore snapshot");
}

fn assert_typed_restore_budget_matrix(
    backend: &str,
    mut open: impl FnMut(&str, StoreRuntimeBudget) -> StorePlatform,
) {
    let incoming = typed_restore_snapshot();
    let incoming_bytes = serde_json::to_vec(&incoming).expect("snapshot bytes").len();
    let base = typed_restore_budget();

    let exact_snap = open("snap-exact", {
        let mut b = base;
        b.snapshot_max_bytes = incoming_bytes.max(1024);
        b.import_max_bytes = incoming_bytes;
        b
    });
    seed_typed_restore(&exact_snap);
    exact_snap
        .import_store_snapshot(&incoming)
        .unwrap_or_else(|e| panic!("{backend} exact import budget: {e}"));
    assert_eq!(
        exact_snap.export_store_snapshot().unwrap().events,
        incoming.events,
        "{backend}"
    );

    let import_plus_one = open("import-plus-one", {
        let mut b = base;
        b.import_max_bytes = incoming_bytes - 1;
        b
    });
    seed_typed_restore(&import_plus_one);
    let before = import_plus_one.export_store_snapshot().unwrap();
    let err = import_plus_one
        .import_store_snapshot(&incoming)
        .expect_err("import +1 budget must fail closed");
    assert_eq!(err.stage(), "store_budget_exceeded", "backend={backend}");
    assert_eq!(
        import_plus_one.export_store_snapshot().unwrap(),
        before,
        "backend={backend}"
    );

    let event_plus_one = open("event-plus-one", {
        let mut b = base;
        b.event_log_max_items = 1;
        b
    });
    seed_typed_restore(&event_plus_one);
    let before = event_plus_one.export_store_snapshot().unwrap();
    let mut two_events = incoming.clone();
    two_events
        .events
        .push(typed_restore_event("typed-restore:extra", "overflow"));
    let err = event_plus_one
        .import_store_snapshot(&two_events)
        .expect_err("event +1 budget must fail closed");
    assert_eq!(err.stage(), "store_budget_exceeded", "backend={backend}");
    assert_eq!(
        event_plus_one.export_store_snapshot().unwrap(),
        before,
        "backend={backend}"
    );

    let exact_blob = open("blob-exact", {
        let mut b = base;
        b.blob_max_bytes = 5;
        b
    });
    seed_typed_restore(&exact_blob);
    exact_blob
        .import_store_snapshot(&incoming)
        .unwrap_or_else(|e| panic!("{backend} exact blob budget: {e}"));

    let blob_plus_one = open("blob-plus-one", {
        let mut b = base;
        b.blob_max_bytes = 4;
        b
    });
    seed_typed_restore(&blob_plus_one);
    let before = blob_plus_one.export_store_snapshot().unwrap();
    assert!(
        !before.blobs.is_empty(),
        "blob +1 rollback check must start from seeded state"
    );
    let err = blob_plus_one
        .import_store_snapshot(&incoming)
        .expect_err("blob +1 budget must fail closed");
    assert_eq!(err.stage(), "store_budget_exceeded", "backend={backend}");
    assert_eq!(
        blob_plus_one.export_store_snapshot().unwrap(),
        before,
        "backend={backend}"
    );
}

#[test]
fn typed_restore_post_image_budgets_are_atomic_across_all_backends() {
    let profile = ProfileId::native_dev_full().expect("native dev-full profile");
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-restore-budget-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    assert_typed_restore_budget_matrix("in_memory", |_, budget| {
        let cfg = StoreBackendConfig::in_memory(profile)
            .unwrap()
            .try_with_nonproduction_store_budget_limit(budget)
            .unwrap();
        support::open_store(cfg).unwrap()
    });
    assert_typed_restore_budget_matrix("embedded", |case, budget| {
        let cfg = StoreBackendConfig::embedded_persistent(
            root.join(format!("emb-{case}")),
            ProfileId::EspEmbeddedSdk,
        )
        .unwrap()
        .try_with_nonproduction_store_budget_limit(budget)
        .unwrap();
        simulated_esp_store(cfg)
    });
    #[cfg(feature = "sqlite-store")]
    assert_typed_restore_budget_matrix("sqlite", |case, budget| {
        let cfg = StoreBackendConfig::sqlite(
            root.join(format!("sqlite-{case}.db")),
            support::native_persistent_profile(),
        )
        .unwrap()
        .try_with_nonproduction_store_budget_limit(budget)
        .unwrap();
        support::open_store(cfg).unwrap()
    });
    let _ = std::fs::remove_dir_all(root);
}

fn assert_stale_blob_cas_changes_nothing(backend: &str, platform: &StorePlatform) {
    platform
        .skill_storage()
        .write("owner.md", b"observed")
        .unwrap_or_else(|e| panic!("{backend} seed observed blob: {e}"));
    let observed_digest = format!("sha256:{:x}", Sha256::digest(b"observed"));
    platform
        .skill_storage()
        .write("owner.md", b"concurrent")
        .unwrap_or_else(|e| panic!("{backend} seed concurrent blob: {e}"));
    let before_events = platform
        .read_events()
        .unwrap_or_else(|e| panic!("{backend} events before stale commit: {e}"));
    let batch = ReplayGovernedBatch {
        transaction_id: format!("blob-cas:{backend}"),
        operation: "test.blob_cas".to_string(),
        scope: StoreEventScope::system("test.blob_cas"),
        mutations: vec![ReplayGovernedMutation::PutBlob {
            namespace: "skills".to_string(),
            key: "owner.md".to_string(),
            value: b"stale".to_vec(),
        }],
    };
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            batch,
            &[ReplayJsonPrecondition::BlobExactSha256 {
                namespace: "skills".to_string(),
                key: "owner.md".to_string(),
                expected_sha256: observed_digest,
            }],
        )
        .expect_err("stale blob CAS must fail before mutation");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_precondition_failed",
        "backend={backend}: {error}"
    );
    assert_eq!(
        platform
            .skill_storage()
            .read("owner.md")
            .unwrap_or_else(|e| panic!("{backend} read preserved blob: {e}")),
        b"concurrent".to_vec(),
        "backend={backend}"
    );
    assert_eq!(
        platform
            .read_events()
            .unwrap_or_else(|e| panic!("{backend} events after stale commit: {e}")),
        before_events,
        "backend={backend}"
    );
}

#[test]
fn stale_blob_cas_is_atomic_across_supported_backends() {
    let profile = ProfileId::native_dev_full().expect("native dev-full profile");
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-blob-cas-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    let mem = support::open_store(StoreBackendConfig::in_memory(profile).unwrap()).unwrap();
    assert_stale_blob_cas_changes_nothing("in_memory", &mem);
    let emb = simulated_esp_store(
        StoreBackendConfig::embedded_persistent(root.join("emb"), ProfileId::EspEmbeddedSdk)
            .unwrap(),
    );
    assert_stale_blob_cas_changes_nothing("embedded", &emb);
    #[cfg(feature = "sqlite-store")]
    {
        let sqlite_cfg = StoreBackendConfig::sqlite(
            root.join("sqlite.db"),
            support::native_persistent_profile(),
        )
        .unwrap();
        let sqlite = support::open_store(sqlite_cfg).unwrap();
        assert_stale_blob_cas_changes_nothing("sqlite", &sqlite);
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn in_memory_store_consumes_compiled_blob_budget() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(tiny_store_budget())
    .expect("valid store budget");
    let platform = support::open_store(config).expect("store");

    let err = platform
        .state_fs()
        .write("too-large.bin", b"12345")
        .expect_err("blob budget must reject oversized writes");

    assert_eq!(err.stage(), "store_budget_exceeded");
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_store_consumes_compiled_snapshot_budget() {
    let root = std::env::temp_dir().join(format!(
        "bm-store-budget-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut budget = tiny_store_budget();
    budget.blob_max_bytes = 512;
    budget.snapshot_max_bytes = 1024;
    budget.export_max_bytes = 128;
    let config = StoreBackendConfig::sqlite(
        &root,
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(budget)
    .expect("valid store budget");
    let platform = support::open_store(config).expect("store");
    platform
        .state_fs()
        .write("seed.bin", &[b'x'; 200])
        .expect("seed blob under blob_max_bytes");
    let err = platform
        .export_store_snapshot()
        .expect_err("snapshot budget must apply to SQLite");
    assert_eq!(err.stage(), "store_budget_exceeded");
    drop(platform);
    std::fs::remove_file(root).unwrap();
}

struct SimulatedFirmwareHeap;

impl bm_core::resource::RuntimeResourceProbe for SimulatedFirmwareHeap {
    fn probe(
        &self,
        now_secs: u64,
    ) -> bm_sdk::Result<bm_core::resource::RuntimeResourceObservation> {
        Ok(bm_core::resource::RuntimeResourceObservation {
            observed_at_unix_secs: now_secs,
            ttl_ms: 120_000,
            stale: false,
            pressure: bm_sdk::PressureLevel::Normal,
            available_parallelism: Some(1),
            memory_total_bytes: None,
            memory_available_bytes: None,
            internal_heap_free_bytes: Some(512 * 1024),
            internal_heap_minimum_free_bytes: Some(384 * 1024),
            internal_heap_largest_block_bytes: Some(256 * 1024),
            psram_total_bytes: None,
            psram_free_bytes: None,
            psram_largest_block_bytes: None,
            storage_total_bytes: Some(4 * 1024 * 1024),
            storage_available_bytes: Some(2 * 1024 * 1024),
            unavailable_reason: None,
            unavailable_detail: None,
        })
    }
}

fn simulated_esp_store(
    config: StoreBackendConfig,
) -> bm_sdk::nonproduction_replay_harness::StorePlatform {
    bm_sdk::nonproduction_replay_harness::StorePlatform::open_with_firmware_resource_probe(
        config,
        Some(std::sync::Arc::new(SimulatedFirmwareHeap)),
    )
    .expect("store with firmware heap observation")
}

#[test]
fn store_capacity_comes_from_the_open_runtime_budget_authority() {
    let config = StoreBackendConfig::in_memory(ProfileId::EspEmbeddedSdk).expect("config");
    let missing = support::open_store(config.clone())
        .err()
        .expect("firmware heap sample is required");
    assert_eq!(missing.stage(), "store_medium_capacity");
    let platform = simulated_esp_store(config);
    assert!(platform.capacity().snapshot_max_bytes <= 256 * 1024);
    let config = platform.config();
    assert_eq!(config.backend(), StoreBackendKind::InMemory);
}

#[test]
fn store_platform_rejects_logical_keys_that_exceed_runtime_budget() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(tiny_store_budget())
    .expect("valid store budget");
    let platform = support::open_store(config).expect("store");
    let oversized_key = "k".repeat(65);

    let err = platform
        .state_fs()
        .write(&oversized_key, b"1")
        .expect_err("logical key budget must reject oversized keys before persistence");

    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("logical key"));
    assert!(!platform
        .state_fs()
        .list_dir("")
        .unwrap()
        .contains(&oversized_key));
}

#[test]
fn in_memory_store_platform_rejects_event_log_overflow_without_persisting_state() {
    let mut budget = tiny_store_budget();
    budget.event_log_max_items = 1;
    let config = StoreBackendConfig::in_memory(ProfileId::EspEmbeddedSdk)
        .expect("config")
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("valid store budget");
    let platform = simulated_esp_store(config);

    platform
        .state_fs()
        .write("first", b"1")
        .expect("one write reaches the cap");
    let err = platform
        .state_fs()
        .write("second", b"2")
        .expect_err("event log cap must reject the write before mutating state");

    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("event log"));
    assert_eq!(platform.state_fs().read("second").unwrap(), None);
}

#[test]
fn direct_in_memory_engine_consumes_capacity_budget() {
    let budget = StoreRuntimeBudget {
        metric_source_max_items: 1,
        event_log_max_items: 1,
        kv_max_entries: 256,
        blob_max_bytes: 1,
        snapshot_max_bytes: 256,
        logical_namespace_max_bytes: 16,
        logical_key_max_bytes: 16,
        event_record_key_max_bytes: 16,
        export_max_bytes: 256,
        import_max_bytes: 256,
    };
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(budget)
    .expect("valid budget");
    let platform = support::open_store_in_memory(config).expect("store");

    platform
        .state_fs()
        .write("small", b"1")
        .expect("first byte fits budget");
    let err = platform
        .state_fs()
        .write("second", b"1")
        .expect_err("store platform must enforce cumulative blob budget");
    assert_eq!(err.stage(), "store_budget_exceeded");

    let err = platform
        .append_event(MemoryStoreEvent::new(
            "evt-2",
            MemoryStoreEventKind::RuntimeLifecycle,
            StoreEventScope::system("direct"),
            2,
        ))
        .expect_err("store platform must enforce event budget");
    assert_eq!(err.stage(), "store_budget_exceeded");
}

#[test]
fn export_and_import_use_dedicated_runtime_budgets() {
    let source = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("source");
    source
        .state_fs()
        .write("payload", b"payload large enough for snapshot budget split")
        .expect("seed source");
    let snapshot = source.export_store_snapshot().expect("snapshot");

    let mut export_budget = tiny_store_budget();
    export_budget.blob_max_bytes = 1024 * 1024;
    export_budget.snapshot_max_bytes = 1024 * 1024;
    export_budget.export_max_bytes = 64;
    let export_config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(export_budget)
    .expect("valid export budget");
    let export_target = support::open_store(export_config).expect("export target");
    export_target
        .state_fs()
        .write("payload", b"payload large enough for snapshot budget split")
        .expect("seed target");
    let err = export_target
        .export_store_snapshot()
        .expect_err("export must use export_max_bytes, not snapshot_max_bytes");
    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("export"));

    let mut import_budget = tiny_store_budget();
    import_budget.blob_max_bytes = 1024 * 1024;
    import_budget.snapshot_max_bytes = 1024 * 1024;
    import_budget.import_max_bytes = 64;
    let import_config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(import_budget)
    .expect("valid import budget");
    let import_target = support::open_store(import_config).expect("import target");
    let err = import_target
        .import_store_snapshot(&snapshot)
        .expect_err("import must use import_max_bytes, not snapshot_max_bytes");
    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("import"));
}

#[test]
fn snapshot_import_rejects_oversized_logical_key_before_replacing_state() {
    let mut budget = tiny_store_budget();
    budget.blob_max_bytes = 1024 * 1024;
    budget.snapshot_max_bytes = 1024 * 1024;
    budget.import_max_bytes = 1024 * 1024;
    budget.export_max_bytes = 1024 * 1024;
    let target = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config")
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("valid import budget"),
    )
    .expect("target");
    target
        .state_fs()
        .write("keep", b"state")
        .expect("seed state before failed import");
    let mut snapshot = empty_snapshot();
    snapshot
        .blobs
        .entry("state_fs".to_string())
        .or_default()
        .insert("x".repeat(65), b"1".to_vec());

    let err = target
        .import_store_snapshot(&snapshot)
        .expect_err("oversized import key must be rejected before replacement");
    assert_eq!(err.stage(), "store_budget_exceeded");
    assert!(err.to_string().contains("logical key"));
    assert_eq!(
        target.state_fs().read("keep").unwrap(),
        Some(b"state".to_vec())
    );
}

#[cfg(feature = "sqlite-store")]
#[path = "runtime_store_budget_contract/sqlite_watermark.rs"]
mod sqlite_watermark;
