mod support;

use bm_core::feature_gate::ProfileId;
use bm_core::platform::Platform;
use bm_sdk::nonproduction_replay_harness::StoreBackendConfig;
#[cfg(feature = "sqlite-store")]
use bm_sdk::nonproduction_replay_harness::{
    MemoryStoreEvent, MemoryStoreEventKind, StoreEventScope,
};

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_store_rejects_unknown_schema_and_duplicate_events() {
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-sqlite-corrupt-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("memory.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                r#"
                CREATE TABLE bm_schema (
                    schema_id TEXT PRIMARY KEY,
                    schema_version INTEGER NOT NULL,
                    manifest_json TEXT NOT NULL
                );
                INSERT INTO bm_schema(schema_id, schema_version, manifest_json)
                VALUES ('old_schema', 1, '{}');
                "#,
            )
            .unwrap();
    }

    let err = match support::open_store(
        StoreBackendConfig::sqlite(&path, support::native_persistent_profile()).unwrap(),
    ) {
        Ok(_) => panic!("unknown sqlite schema must be rejected"),
        Err(error) => error,
    };
    assert_eq!(err.stage(), "storage_sqlite_open");

    let valid_path = root.join("valid.sqlite3");
    let platform = support::open_store(
        StoreBackendConfig::sqlite(&valid_path, support::native_persistent_profile()).unwrap(),
    )
    .unwrap();
    let event = MemoryStoreEvent::new(
        "evt-sqlite-dup",
        MemoryStoreEventKind::RuntimeLifecycle,
        StoreEventScope::system("dup"),
        1,
    );
    platform.append_event(event.clone()).unwrap();
    let err = platform
        .append_event(event)
        .expect_err("duplicate event id must be rejected");
    assert_eq!(err.stage(), "storage_transaction");
    assert!(err.to_string().contains("duplicate_event_id"));
}

#[test]
fn embedded_store_returns_budget_error_instead_of_dropping_data() {
    let mut budget =
        support::open_store(StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).unwrap())
            .unwrap()
            .capacity()
            .into_runtime_budget();
    budget.blob_max_bytes = 1;
    let config = StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk)
        .unwrap()
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("blob budget must be a valid semantic contraction");
    let platform = support::open_store(config).unwrap();

    let err = platform
        .state_fs()
        .write("too-large", b"12")
        .expect_err("embedded budget overflow must be explicit");
    assert_eq!(err.stage(), "store_budget_exceeded");
}

#[test]
fn embedded_store_rejects_state_write_when_event_capacity_is_exhausted() {
    let mut budget =
        support::open_store(StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory).unwrap())
            .unwrap()
            .capacity()
            .into_runtime_budget();
    budget.event_log_max_items = 1;
    let config = StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory)
        .unwrap()
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("append-only audit budget must be a valid semantic contraction");
    let platform = support::open_store(config).unwrap();

    platform.state_fs().write("one", b"1").unwrap();
    let error = platform
        .state_fs()
        .write("two", b"2")
        .expect_err("state and event must be rejected atomically at capacity");

    assert_eq!(error.stage(), "store_budget_exceeded");
    assert_eq!(platform.read_events().unwrap().len(), 1);
    assert_eq!(
        platform.state_fs().read("one").unwrap(),
        Some(b"1".to_vec())
    );
    assert_eq!(platform.state_fs().read("two").unwrap(), None);
}
