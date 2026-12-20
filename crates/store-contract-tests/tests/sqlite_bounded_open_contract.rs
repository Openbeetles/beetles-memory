#![cfg(feature = "sqlite-store")]

mod support;

use bm_core::feature_gate::ProfileId;
use bm_core::Platform;
use bm_sdk::nonproduction_replay_harness::{
    SqliteStoreEngine, StoreBackendConfig, StoreCapacityBudget, StoreEngine,
};
use std::path::PathBuf;

#[test]
#[ignore = "requires a completed production scale fixture"]
fn verify_retained_production_sqlite() {
    let path = PathBuf::from(
        std::env::var_os("BM_TEST_SQLITE_VERIFY_DB").expect("completed scale fixture"),
    );
    let config =
        StoreBackendConfig::sqlite(&path, ProfileId::DesktopMacosStandaloneMemory).unwrap();
    let before = std::fs::metadata(&path).unwrap();
    let started = std::time::Instant::now();
    let report = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    let elapsed = started.elapsed();
    let after = std::fs::metadata(&path).unwrap();
    eprintln!(
        "main_bytes={} elapsed_ms={} report={report:?}",
        after.len(),
        elapsed.as_millis()
    );
    assert_eq!(before.len(), after.len());
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    assert!(report.is_valid(), "{report:?}");
}

#[test]
#[ignore = "copies a completed production scale fixture to an isolated directory"]
fn verify_retained_production_sqlite_corruption_and_repair() {
    let original = PathBuf::from(
        std::env::var_os("BM_TEST_SQLITE_VERIFY_DB").expect("completed scale fixture"),
    );
    let root = std::env::temp_dir().join(format!(
        "bm-offline-repair-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("copy.sqlite3");
    std::fs::copy(&original, &path).unwrap();
    let config =
        StoreBackendConfig::sqlite(&path, ProfileId::DesktopMacosStandaloneMemory).unwrap();
    let db = || rusqlite::Connection::open(&path).unwrap();
    let tamper_catalog = |db: &rusqlite::Connection| {
        assert_eq!(db.execute("UPDATE bm_kv_rows SET value_json=json_set(value_json,
          '$.disclosed.active.first_observed_at',json_extract(value_json,'$.disclosed.active.first_observed_at')-1,
          '$.lifecycle.active.first_observed_at',json_extract(value_json,'$.lifecycle.active.first_observed_at')-1)
          WHERE rowid=(SELECT rowid FROM bm_kv WHERE namespace='conversation_catalog_heads'
          AND json_extract(value_json,'$.disclosed.active.first_observed_at')>1 LIMIT 1)",[]).unwrap(),1);
    };
    tamper_catalog(&db());
    let bad = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(
        bad.physical_complete
            && bad.logical_complete
            && bad.findings.iter().any(|f| f.namespace.as_deref()
                == Some("conversation_catalog_heads")
                && f.derived_index),
        "{bad:?}"
    );
    let repaired = bm_sdk::MemoryStoreHandle::repair_sqlite(&config).unwrap();
    assert!(
        repaired.repaired && repaired.verification.is_valid(),
        "{repaired:?}"
    );
    let c = db();
    tamper_catalog(&c);
    assert_eq!(c.execute("DELETE FROM bm_kv_rows WHERE rowid=(SELECT rowid FROM bm_kv WHERE namespace='post_turn_governance_scope_indexes' LIMIT 1)",[]).unwrap(),1);
    drop(c);
    let before = std::fs::read(&path).unwrap();
    let untouched = bm_sdk::MemoryStoreHandle::repair_sqlite(&config).unwrap();
    assert!(
        !untouched.repaired && untouched.verification.logical_complete,
        "{untouched:?}"
    );
    assert!(
        untouched
            .verification
            .findings
            .iter()
            .any(|f| f.stage == "post_turn_governance_closure"
                && !f.derived_index
                && f.row_id.is_some()),
        "{untouched:?}"
    );
    assert!(
        std::fs::read(&path).unwrap() == before,
        "authority failure changed the database"
    );
    let lock = root.join("copy.sqlite3.bm-lock");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
    assert_eq!(std::fs::symlink_metadata(&lock).unwrap().len(), 0);
    std::fs::remove_file(lock).unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

fn database(name: &str) -> (PathBuf, StoreBackendConfig) {
    let path = std::env::temp_dir().join(format!(
        "bm-sqlite-bounded-{name}-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = StoreBackendConfig::sqlite(&path, ProfileId::native_dev_full().unwrap()).unwrap();
    drop(SqliteStoreEngine::open_with_capacity(&config, StoreCapacityBudget::full()).unwrap());
    (path, config)
}

#[test]
fn clean_reopen_does_not_decode_unrelated_rows_and_exact_read_still_checks_them() {
    let (path, config) = database("local-read");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute(
            "INSERT INTO bm_kv(namespace,key,value_json) VALUES('world_sense','damaged-record','{')",
            [],
        )
        .unwrap();
    drop(writer);
    let (store, _) = SqliteStoreEngine::open_with_capacity(&config, StoreCapacityBudget::full())
        .expect("clean reopen only reads Store roots");
    assert!(store
        .get_json_value("world_sense", "damaged-record")
        .is_err());
    drop(store);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn missing_root_has_a_read_only_maintenance_diagnosis() {
    let (path, config) = database("root");
    let before = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(before.is_valid(), "{before:?}");
    let c = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(c.execute("DELETE FROM bm_store_root", []).unwrap(), 1);
    drop(c);
    let bytes = std::fs::read(&path).unwrap();
    let err = bm_sdk::MemoryStoreHandle::open(config.clone())
        .err()
        .unwrap();
    assert_eq!(err.stage(), "sqlite_store_root");
    let outcome = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(outcome.physical_complete);
    assert!(!outcome.is_valid());
    assert!(outcome
        .findings
        .iter()
        .any(|f| f.stage == "sqlite_store_root"));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn independently_reopened_pagers_materialize_the_same_metadata_for_small_and_large_tables() {
    let (path, config) = database("cold-mount");
    let small = bm_sdk::MemoryStoreHandle::open(config.clone())
        .unwrap()
        .open_report()
        .sqlite
        .unwrap();
    assert!(!small.created);
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<512)
     INSERT INTO bm_kv(namespace,key,value_json) SELECT 'session',printf('opaque-%06d',i),json_quote(hex(zeroblob(3000))) FROM n",[]).unwrap();
    drop(c);
    let payload = std::fs::metadata(&path).unwrap().len();
    assert!(payload > 3_000_000);
    let bytes = std::fs::read(&path).unwrap();
    let handle = bm_sdk::MemoryStoreHandle::open(config).unwrap();
    let large = handle.open_report().sqlite.unwrap();
    assert_eq!(small.metadata_rows, large.metadata_rows);
    assert_eq!(small.metadata_value_bytes, large.metadata_value_bytes);
    assert_eq!(small.database_pages_read, large.database_pages_read);
    assert!(small.database_pages_read > 0 && small.metadata_rows > 2);
    assert!(handle.open_report().open_event_id.is_none());
    drop(handle);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    eprintln!(
        "main_bytes={payload} metadata_rows={} metadata_value_bytes={} pager_reads={}",
        large.metadata_rows, large.metadata_value_bytes, large.database_pages_read
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn explicit_repair_corrects_only_provable_root_counts_in_one_transaction() {
    let (path, config) = database("count-repair");
    let sql = || rusqlite::Connection::open(&path).unwrap();
    let identity = |db: &rusqlite::Connection| {
        db.query_row("SELECT store_id,generation FROM bm_store_root", [], |r| {
            Ok((r.get::<_, [u8; 16]>(0)?, r.get::<_, i64>(1)?))
        })
        .unwrap()
    };
    let before = identity(&sql());
    sql()
        .execute("UPDATE bm_store_root SET json_rows=719", [])
        .unwrap();
    let dry = bm_sdk::MemoryStoreHandle::verify_sqlite(&config).unwrap();
    assert!(dry.findings.iter().any(|f| f.stage == "sqlite_root_counts"));
    assert_eq!(identity(&sql()), before);
    let result = bm_sdk::MemoryStoreHandle::repair_sqlite(&config).unwrap();
    assert!(
        result.repaired && result.verification.is_valid(),
        "{result:?}"
    );
    assert_eq!(identity(&sql()), (before.0, before.1 + 1));
    let clean_bytes = std::fs::read(&path).unwrap();
    let unchanged = bm_sdk::MemoryStoreHandle::repair_sqlite(&config).unwrap();
    assert!(!unchanged.repaired && unchanged.verification.is_valid());
    assert!(std::fs::read(&path).unwrap() == clean_bytes);
    let db = sql();
    db.execute(
        "INSERT INTO bm_kv(namespace,key,value_json) VALUES('session','damaged','{')",
        [],
    )
    .unwrap();
    db.execute("UPDATE bm_store_root SET json_rows=170", [])
        .unwrap();
    drop(db);
    let damaged = std::fs::read(&path).unwrap();
    let result = bm_sdk::MemoryStoreHandle::repair_sqlite(&config).unwrap();
    assert!(
        !result.repaired && !result.verification.is_valid(),
        "{result:?}"
    );
    assert!(
        std::fs::read(&path).unwrap() == damaged,
        "unresolved authority must roll back the tentative count repair"
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn sqlite_public_write_and_clean_reopen_use_operation_limits_above_all_three_inventory_ceilings() {
    let (path, _) = database("large-inventory");
    std::fs::remove_file(&path).unwrap();
    let config = StoreBackendConfig::sqlite(&path, support::native_persistent_profile()).unwrap();
    let active = support::open_store(config.clone()).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    // Seed physical history near each old ceiling. All three cumulative counts
    // exceed the unmodified production profile, even though the next write
    // needs only one short blob and one event.
    db.execute_batch("BEGIN IMMEDIATE;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<4100)
        INSERT INTO bm_kv(namespace,key,value_json) SELECT 'session', printf('history-%d',i), '[]' FROM n;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<33)
        INSERT INTO bm_blob(namespace,key,value_blob) SELECT 'state_fs', printf('content-%d',i), zeroblob(262144) FROM n;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<8200)
        INSERT INTO bm_event_log(event_id,event_json) SELECT printf('history-evt-%d',i),
          json_set((SELECT event_json FROM bm_event_log ORDER BY sequence LIMIT 1), '$.event_id',printf('history-evt-%d',i)) FROM n;
        COMMIT;").unwrap();
    drop(db);
    active.state_fs().write("latest", b"ok").unwrap();
    drop(active);
    let reopened = support::open_store(config).unwrap();
    assert_eq!(
        reopened.state_fs().read("latest").unwrap().as_deref(),
        Some(&b"ok"[..])
    );
    reopened.state_fs().write("latest", b"updated").unwrap();
    drop(reopened);
    std::fs::remove_file(path).unwrap();
}
