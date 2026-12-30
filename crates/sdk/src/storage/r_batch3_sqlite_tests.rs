//! R-Batch 3 SQLite negative & golden-vector tests (`NV-08` preflight + `NV-10` verify/repair).

use std::fs::{self, File};
use std::io::Read;

use rusqlite::Connection;
use serde_json::json;

use crate::runtime::metric_events::read_sqlite_metric_events;
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::storage::config::StoreBackendConfig;
use crate::storage::error::SqliteJournalMode;
use crate::storage::schema::{MESSAGE_INDEX_NAMESPACE, STORE_SCHEMA_VERSION};
use crate::storage::sqlite::capacity::sidecar_path;
use crate::storage::sqlite::ddl::SQLITE_APPLICATION_ID;
use crate::storage::sqlite::preflight::SQLITE_PREFLIGHT_STAGE;
use crate::storage::tests::{native_persistent_profile, temp_dir};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, StoreEventScope, WriteBatch,
};
use crate::storage::MemoryStorage;

fn make_foreign_v36_wal_db(path: &std::path::Path) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE foreign_data (id INTEGER PRIMARY KEY, body TEXT);
         INSERT INTO foreign_data(id, body) VALUES (1, 'v36-row');
         PRAGMA application_id = 0x424D454D;
         PRAGMA user_version = 36;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )
    .unwrap();
    drop(conn);
    let _ = fs::remove_file(sidecar_path(path, "-wal"));
    let _ = fs::remove_file(sidecar_path(path, "-shm"));
}

#[test]
fn nv08_sqlite_golden_100_byte_header_and_zero_event_fresh_open() {
    let dir = temp_dir("r3-nv08-golden");
    let db_path = dir.join("golden.sqlite3");
    let cfg = StoreBackendConfig::sqlite(&db_path, native_persistent_profile())
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal);

    let store = MemoryStorage::open(cfg).unwrap();
    let (gen, event_count) = store
        .with_snapshot(|s| Ok((s.generation()?, s.read_events()?.len())))
        .unwrap();
    assert_eq!(gen, 0);
    assert_eq!(event_count, 0);
    drop(store);

    let mut header = [0u8; 100];
    File::open(&db_path)
        .unwrap()
        .read_exact(&mut header)
        .unwrap();
    assert_eq!(&header[0..16], b"SQLite format 3\0");
    assert!(matches!((header[18], header[19]), (1, 1) | (2, 2)));
    assert_eq!(
        u32::from_be_bytes([header[60], header[61], header[62], header[63]]),
        STORE_SCHEMA_VERSION
    );
    assert_eq!(
        i32::from_be_bytes([header[68], header[69], header[70], header[71]]),
        SQLITE_APPLICATION_ID
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nv08_sqlite_preflight_rejects_dir_symlinks_zero_byte_missing_offline_and_foreign_wal() {
    let dir = temp_dir("r3-nv08-preflight");
    let profile = native_persistent_profile();

    // 1. Existing directory -> sqlite_store_open_preflight containing path and "regular file".
    let existing_dir = dir.join("dir-as-db");
    fs::create_dir_all(&existing_dir).unwrap();
    let marker = existing_dir.join("keep.txt");
    fs::write(&marker, b"untouched").unwrap();
    let dir_cfg = StoreBackendConfig::sqlite(&existing_dir, profile).unwrap();
    let dir_err = MemoryStorage::open(dir_cfg)
        .err()
        .expect("directory path must be rejected");
    assert_eq!(dir_err.stage(), SQLITE_PREFLIGHT_STAGE);
    let dir_msg = dir_err.to_string();
    assert!(
        dir_msg.contains(existing_dir.to_str().unwrap()) && dir_msg.contains("regular file"),
        "unexpected directory error: {dir_msg}"
    );
    assert_eq!(fs::read(&marker).unwrap(), b"untouched");

    // 2. Existing 0-byte and 50-byte truncated files -> fail closed and preserve exact files.
    let zero_path = dir.join("zero.sqlite3");
    File::create(&zero_path).unwrap();
    let zero_err = MemoryStorage::open(StoreBackendConfig::sqlite(&zero_path, profile).unwrap())
        .err()
        .expect("0-byte existing file must fail closed");
    assert_eq!(zero_err.stage(), SQLITE_PREFLIGHT_STAGE);
    assert_eq!(fs::metadata(&zero_path).unwrap().len(), 0);

    let short_path = dir.join("short.sqlite3");
    fs::write(&short_path, vec![0x42u8; 50]).unwrap();
    let short_err = MemoryStorage::open(StoreBackendConfig::sqlite(&short_path, profile).unwrap())
        .err()
        .expect("50-byte existing file must fail closed");
    assert_eq!(short_err.stage(), SQLITE_PREFLIGHT_STAGE);
    assert_eq!(fs::metadata(&short_path).unwrap().len(), 50);

    // 3. Unix symlinks: direct DB symlink + dangling -wal/-shm/-journal sidecar symlinks.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let real_db = dir.join("real.sqlite3");
        let seeded =
            MemoryStorage::open(StoreBackendConfig::sqlite(&real_db, profile).unwrap()).unwrap();
        drop(seeded);
        let db_link = dir.join("link.sqlite3");
        symlink(&real_db, &db_link).unwrap();
        let link_err = MemoryStorage::open(StoreBackendConfig::sqlite(&db_link, profile).unwrap())
            .err()
            .expect("direct symlink DB must be rejected");
        assert_eq!(link_err.stage(), SQLITE_PREFLIGHT_STAGE);

        for suffix in ["-wal", "-shm", "-journal"] {
            let db_path = dir.join(format!("dangling-{suffix}.sqlite3"));
            let target = dir.join(format!("never-create-{suffix}"));
            symlink(&target, sidecar_path(&db_path, suffix)).unwrap();
            let sidecar_err =
                MemoryStorage::open(StoreBackendConfig::sqlite(&db_path, profile).unwrap())
                    .err()
                    .expect("dangling sidecar symlink must be rejected");
            assert_eq!(sidecar_err.stage(), SQLITE_PREFLIGHT_STAGE);
            assert!(!db_path.exists());
            assert!(!target.exists());
        }
    }

    // 4. Offline maintenance against a non-existent path creates zero files on disk.
    let missing_path = dir.join("does-not-exist.sqlite3");
    let missing_cfg = StoreBackendConfig::sqlite(&missing_path, profile).unwrap();
    for err in [
        MemoryStorage::verify_sqlite_offline(&missing_cfg, None).unwrap_err(),
        MemoryStorage::repair_sqlite_offline(&missing_cfg, None).unwrap_err(),
        MemoryStorage::compact_sqlite_offline(&missing_cfg, None).unwrap_err(),
        ScopedStoragePlatform::verify_sqlite_offline(&missing_cfg).unwrap_err(),
        ScopedStoragePlatform::repair_sqlite_offline(&missing_cfg).unwrap_err(),
        ScopedStoragePlatform::compact_sqlite_offline(&missing_cfg).unwrap_err(),
    ] {
        assert_eq!(err.stage(), SQLITE_PREFLIGHT_STAGE, "err={err}");
        assert!(!missing_path.exists());
    }

    // 5. Foreign WAL v36 DB: zero sidecars created + exact 3-way schema_stage mapping.
    let v36_path = dir.join("foreign-v36-wal.sqlite3");
    make_foreign_v36_wal_db(&v36_path);
    let v36_cfg = StoreBackendConfig::sqlite(&v36_path, profile).unwrap();

    let online_err = MemoryStorage::open(v36_cfg.clone())
        .err()
        .expect("online open must reject v36 foreign WAL DB");
    assert_eq!(online_err.stage(), "storage_sqlite_open");
    assert!(online_err
        .to_string()
        .contains("unsupported_store_schema_version"));
    assert!(!sidecar_path(&v36_path, "-wal").exists());
    assert!(!sidecar_path(&v36_path, "-shm").exists());

    for off_err in [
        MemoryStorage::verify_sqlite_offline(&v36_cfg, None).unwrap_err(),
        MemoryStorage::repair_sqlite_offline(&v36_cfg, None).unwrap_err(),
        MemoryStorage::compact_sqlite_offline(&v36_cfg, None).unwrap_err(),
    ] {
        assert_eq!(off_err.stage(), "store_schema", "err={off_err}");
        assert!(off_err
            .to_string()
            .contains("unsupported_store_schema_version"));
        assert!(!sidecar_path(&v36_path, "-wal").exists());
        assert!(!sidecar_path(&v36_path, "-shm").exists());
    }

    let capacity = crate::storage::config::StoreCapacityBudget::full();
    let metric_err = read_sqlite_metric_events(&v36_path, capacity).unwrap_err();
    assert_eq!(metric_err.stage(), SQLITE_PREFLIGHT_STAGE);
    assert!(!sidecar_path(&v36_path, "-wal").exists());
    assert!(!sidecar_path(&v36_path, "-shm").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nv10_sqlite_verify_detects_tamper_and_repair_restores_dropped_derived_ddl() {
    let dir = temp_dir("r3-nv10-sqlite-verify");
    let profile = native_persistent_profile();

    // Part A: Drop derived trigger AND derived term table -> verify flags derived_index=true,
    // repair atomically restores both and rebuilds term index rows.
    let ddl_db = dir.join("ddl-repair.sqlite3");
    let ddl_cfg = StoreBackendConfig::sqlite(&ddl_db, profile)
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal);
    let store = MemoryStorage::open(ddl_cfg.clone()).unwrap();
    let msg_doc = json!({
        "locator": {
            "key": {
                "memory_space_id": "space-1",
                "channel_id": "chat",
                "conversation_id": "conv-1"
            },
            "mounted_subject_id": "subject-1",
            "observed_at": 1700000000u64
        },
        "lifecycle": "active",
        "redaction": "none",
        "terms": ["0102030405060708090a0b0c0d0e0f10"]
    });
    store
        .commit(
            WriteBatch::new("tx-msg-idx").with_mutation(Mutation::PutJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: "msg-1".to_string(),
                value: msg_doc,
            }),
        )
        .unwrap();
    assert!(store.verify_sqlite(None).unwrap().is_valid());
    drop(store);

    {
        let raw = Connection::open(&ddl_db).unwrap();
        raw.execute_batch(
            "DROP TRIGGER bm_message_terms_insert;
             DROP TABLE bm_transcript_terms;",
        )
        .unwrap();
    }

    let reopened = MemoryStorage::open(ddl_cfg).unwrap();
    let broken = reopened.verify_sqlite(None).unwrap();
    assert!(!broken.is_valid());
    assert!(broken.findings.iter().all(|f| f.derived_index));
    assert!(broken
        .findings
        .iter()
        .any(|f| f.stage == "missing_derived_ddl_object"
            && f.namespace.as_deref() == Some("bm_message_terms_insert")));
    assert!(broken
        .findings
        .iter()
        .any(|f| f.stage == "missing_derived_ddl_object"
            && f.namespace.as_deref() == Some("bm_transcript_terms")));

    let repaired = reopened.repair_sqlite(None).unwrap();
    assert!(repaired.repaired);
    assert!(repaired.verification.is_valid());
    drop(reopened);

    {
        let raw = Connection::open(&ddl_db).unwrap();
        let term_rows: i64 = raw
            .query_row("SELECT COUNT(*) FROM bm_transcript_terms", [], |r| r.get(0))
            .unwrap();
        assert_eq!(term_rows, 1);
    }

    // Part B: Non-repairable authoritative tamper checks (unregistered ns, control-char key,
    // oversized blob guarded by SQL LENGTH(), and mismatched bm_events.event_id).
    let tamper_db = dir.join("tamper.sqlite3");
    let tamper_cfg = StoreBackendConfig::sqlite(&tamper_db, profile)
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal);
    let store2 = MemoryStorage::open(tamper_cfg.clone()).unwrap();
    let blob_limit = store2.capacity().blob_max_bytes;
    let ev = MemoryStoreEvent::new(
        "evt-real-1",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::system("nv10"),
        100,
    );
    store2
        .commit(WriteBatch::new("tx-ev").with_mutation(Mutation::AppendEvent(ev)))
        .unwrap();
    drop(store2);

    {
        let raw = Connection::open(&tamper_db).unwrap();
        raw.execute(
            "INSERT INTO bm_kv(namespace, key, value_json, updated_seq) VALUES ('ghost_ns', 'k1', '{}', 1)",
            [],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO bm_kv(namespace, key, value_json, updated_seq) VALUES ('world_sense', 'bad\nkey', '{}', 1)",
            [],
        )
        .unwrap();
        raw.execute(
            "INSERT INTO bm_blobs(namespace, key, value_blob, sha256, byte_len) \
             VALUES ('state_fs', 'huge', zeroblob(?1), zeroblob(32), ?1)",
            [(blob_limit + 1) as i64],
        )
        .unwrap();
        raw.execute(
            "UPDATE bm_events SET event_id = 'evt-tampered' WHERE event_id = 'evt-real-1'",
            [],
        )
        .unwrap();
    }

    let store3 = MemoryStorage::open(tamper_cfg).unwrap();
    let report = store3.verify_sqlite(None).unwrap();
    assert!(!report.is_valid());
    for expected_stage in [
        "unregistered_json_namespace",
        "invalid_json_key",
        "oversized_blob_value",
        "corrupt_event_column_mismatch",
    ] {
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.stage == expected_stage && !f.derived_index),
            "missing non-derived finding {expected_stage}: {:?}",
            report.findings
        );
    }
    let no_repair = store3.repair_sqlite(None).unwrap();
    assert!(!no_repair.repaired);

    let _ = fs::remove_dir_all(&dir);
}
