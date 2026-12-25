use super::*;

fn with_capacity_fixture(test: impl FnOnce(&Path, &mut Connection)) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
    let directory = std::env::var_os("BM_TEST_SQLITE_FIXTURE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = directory.join(format!(
        "bm-sqlite-capacity-{}-{}-{}.db",
        std::process::id(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut db = metered_vfs::open(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .unwrap();
    disk_capacity::configure_write_connection(&db).unwrap();
    test(&path, &mut db);
    drop(db);
    std::fs::remove_file(path).unwrap();
}

fn commit_fixture(
    tx: rusqlite::Transaction<'_>,
    meter: Option<metered_vfs::Meter>,
) -> Result<crate::store_internal::mutation::SqliteMutationCapacity> {
    Ok(disk_capacity::commit(tx, meter, |e| map_transaction_error("test_write", e))?.unwrap())
}

#[test]
fn sqlite_capacity_sparse_overwrite_uses_only_touched_pages_in_a_large_database() {
    assert_sparse_overwrite(1024, 4_000_000);
}

#[test]
#[ignore = "writes and reads back a 128 MiB physical database"]
fn sqlite_capacity_128_mib_database_accepts_sparse_overwrite_with_48_kib() {
    assert_sparse_overwrite(32768, 128 * 1024 * 1024);
}

fn assert_sparse_overwrite(rows: u32, minimum_main_bytes: u64) {
    with_capacity_fixture(|path, db| {
        db.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY, value BLOB)")
            .unwrap();
        db.execute(
            "WITH RECURSIVE idx(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM idx WHERE i<?1)
             INSERT INTO items SELECT i, zeroblob(3000) FROM idx",
            [rows],
        )
        .unwrap();
        let main_bytes = std::fs::metadata(path).unwrap().len();
        assert!(main_bytes >= minimum_main_bytes);
        let page_count: u32 = db
            .query_row("PRAGMA main.page_count", [], |row| row.get(0))
            .unwrap();
        let allowance = 48 * 1024;
        let key = rows / 2;
        let value = vec![0xa5_u8; 3000];
        let mut tx = disk_capacity::WriteFence::new(db)
            .unwrap()
            .begin(|error| map_transaction_error("test_write", error))
            .unwrap();
        tx.reserve(|current, _| {
            assert_eq!(current, main_bytes);
            Ok(Some(allowance))
        })
        .unwrap();
        assert_eq!(
            tx.execute("UPDATE items SET value=?1 WHERE id=?2", params![value, key])
                .unwrap(),
            1
        );
        let measured = tx
            .commit(|error| map_transaction_error("test_write", error))
            .unwrap()
            .unwrap();
        assert!(measured.rollback_journal_peak_bytes > 0);
        assert!(measured.peak_allocated_growth_bytes <= allowance);
        assert_eq!(measured.main_growth_bytes, 0);
        assert_eq!(std::fs::metadata(path).unwrap().len(), main_bytes);
        let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let returned: Vec<u8> = reader
            .query_row("SELECT value FROM items WHERE id=?1", [key], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(returned, value);
        // Exercise the measured allocation boundary on this same physical database.
        let peak = measured.peak_allocated_growth_bytes;
        let replacement = vec![0x3c_u8; 3000];
        let replace_with_allowance = |bytes| -> Result<_> {
            let mut tx = disk_capacity::WriteFence::new(db)?
                .begin(|error| map_transaction_error("test_write", error))?;
            tx.reserve(|_, _| Ok(Some(bytes)))?;
            tx.execute(
                "UPDATE items SET value=?1 WHERE id=?2",
                params![replacement, key],
            )
            .map_err(|error| map_transaction_error("test_write", error))?;
            tx.commit(|error| map_transaction_error("test_write", error))
        };
        assert_eq!(
            replace_with_allowance(peak - 1).unwrap_err().stage(),
            "store_medium_capacity"
        );
        let read_value = || {
            reader
                .query_row("SELECT value FROM items WHERE id=?1", [key], |row| {
                    row.get::<_, Vec<u8>>(0)
                })
                .unwrap()
        };
        assert_eq!(read_value(), value);
        let exact = replace_with_allowance(peak).unwrap().unwrap();
        assert_eq!(exact.peak_allocated_growth_bytes, peak);
        assert_eq!(read_value(), replacement);
        // Read every unchanged payload and verify SQLite's b-tree structure.
        let (total, unchanged): (u32, u32) = reader
            .query_row(
                "SELECT COUNT(*), SUM(id!=?1 AND value=zeroblob(3000)) FROM items",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((total, unchanged), (rows, rows - 1));
        let integrity: String = reader
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        let old_reservation = 65536 + main_bytes + u64::from(page_count) * 8;
        assert!(old_reservation > allowance);
        eprintln!("main={main_bytes} pages={page_count} original_reservation={old_reservation} changed=1 unchanged={unchanged} integrity={integrity} rejected_allowance={} exact_committed={peak} {measured:?}", peak-1);
    });
}

#[test]
fn sqlite_capacity_one_byte_below_allocated_journal_peak_rejects_before_disk_growth() {
    with_capacity_fixture(|path, db| {
        fn update(db: &Connection, value: i64) -> rusqlite::Result<()> {
            db.execute("UPDATE items SET value=?1", [value])?;
            // Journal page 1 before commit so the native journal can be
            // inspected at its peak while the transaction is still open.
            db.pragma_update(Some("main"), "user_version", value)
        }
        db.execute_batch("CREATE TABLE items(value INTEGER); INSERT INTO items VALUES (1);")
            .unwrap();
        let unit = metered_vfs::Meter::for_connection(db)
            .unwrap()
            .allocation_unit()
            .unwrap()
            .get();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(256 * 1024))).unwrap();
        update(&tx, 2).unwrap();
        let mut journal_path = path.as_os_str().to_owned();
        journal_path.push("-journal");
        let journal = std::fs::metadata(journal_path).unwrap();
        let first = commit_fixture(tx, meter).unwrap();
        assert_eq!(first.main_growth_bytes, 0);
        assert_eq!(journal.len(), first.rollback_journal_peak_bytes);
        let required = first.rollback_journal_peak_bytes.div_ceil(unit) * unit;
        #[cfg(unix)]
        assert!(journal.blocks() * 512 >= required);
        assert_eq!(first.peak_allocated_growth_bytes, required);
        assert_eq!(first.allocation_unit_bytes, unit);
        assert!(
            required > first.rollback_journal_peak_bytes,
            "fixture needs a partial final allocation unit"
        );
        let before = std::fs::read(path).unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(required - 1))).unwrap();
        let result = update(&tx, 3)
            .map_err(|e| map_transaction_error("test_write", e))
            .and_then(|_| commit_fixture(tx, meter));
        assert_eq!(result.unwrap_err().stage(), "store_medium_capacity");
        assert_eq!(std::fs::read(path).unwrap(), before);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(required))).unwrap();
        update(&tx, 3).unwrap();
        assert_eq!(
            commit_fixture(tx, meter)
                .unwrap()
                .rollback_journal_peak_bytes,
            first.rollback_journal_peak_bytes
        );
    });
}

#[test]
fn sqlite_capacity_journal_write_rejects_multiple_overwrites_before_growing_beyond_allowance() {
    with_capacity_fixture(|path, db| {
        db.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY, value BLOB);
            INSERT INTO items VALUES (1, x'01'), (2, randomblob(65536)); PRAGMA cache_size=4;",
        )
        .unwrap();
        assert_eq!(
            db.pragma_query_value(None, "temp_store", |r| r.get::<_, u32>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            db.pragma_query_value(Some("main"), "cache_spill", |r| r.get::<_, u32>(0))
                .unwrap(),
            0
        );
        let before = std::fs::read(path).unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let allowance = 24 * 1024;
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(allowance)))
            .unwrap()
            .unwrap();
        tx.execute("UPDATE items SET value=x'02' WHERE id=1", [])
            .unwrap();
        let mut journal = path.as_os_str().to_owned();
        journal.push("-journal");
        let prior = std::fs::metadata(&journal).unwrap().len();
        assert!(prior > 0 && prior < allowance);
        let full = tx
            .execute(
                "UPDATE items SET value=randomblob(length(value)) WHERE id=2",
                [],
            )
            .unwrap_err();
        assert_eq!(full.sqlite_error_code(), Some(ErrorCode::DiskFull));
        drop(tx);
        meter.trace(|trace| assert!(trace.journal_refused));
        let measured = meter.report().unwrap();
        assert!(
            measured.rollback_journal_peak_bytes >= prior
                && measured.rollback_journal_peak_bytes <= allowance
        );
        assert_eq!(std::fs::read(path).unwrap(), before);
        assert!(!Path::new(&journal).exists());
        assert_eq!(
            db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    });
}

#[test]
fn sqlite_capacity_commit_refusal_restores_already_written_main_pages() {
    with_capacity_fixture(|path, db| {
        db.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY, value BLOB); INSERT INTO items VALUES(1,x'01');").unwrap();
        let before = std::fs::read(path).unwrap();
        let page: u32 = db
            .pragma_query_value(Some("main"), "page_size", |r| r.get(0))
            .unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(u64::from(page) * 8)))
            .unwrap()
            .unwrap();
        tx.execute("UPDATE items SET value=x'02' WHERE id=1", [])
            .unwrap();
        tx.execute("INSERT INTO items VALUES(2,zeroblob(?1))", [page * 7])
            .unwrap();
        let full = tx.commit().unwrap_err();
        assert_eq!(
            map_transaction_error("test_write", full).stage(),
            "store_medium_capacity"
        );
        meter.trace(|trace| {
            assert!(trace.main_refused && trace.main_writes > 0, "{trace:?}");
            assert!(trace.main_shrinks > 0, "{trace:?}");
        });
        assert_eq!(std::fs::read(path).unwrap(), before);
        validate_sqlite_sidecar_absence(path).unwrap();
    });
}

#[test]
fn sqlite_capacity_independent_databases_keep_distinct_inflight_allowances() {
    with_capacity_fixture(|first_path, first| {
        with_capacity_fixture(|_, peer| {
            for db in [&*first, &*peer] {
                db.execute_batch(
                    "CREATE TABLE items(value BLOB); INSERT INTO items VALUES(randomblob(65536));",
                )
                .unwrap();
            }
            let before = std::fs::read(first_path).unwrap();
            let first_tx = first
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            let first_meter = disk_capacity::reserve_write(&first_tx, |_, _| Ok(Some(24 * 1024)))
                .unwrap()
                .unwrap();
            let peer_tx = peer
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            let peer_meter =
                disk_capacity::reserve_write(&peer_tx, |_, _| Ok(Some(128 * 1024))).unwrap();
            let update = "UPDATE items SET value=randomblob(length(value))";
            assert_eq!(
                first_tx
                    .execute(update, [])
                    .unwrap_err()
                    .sqlite_error_code(),
                Some(ErrorCode::DiskFull)
            );
            first_meter.trace(|trace| assert!(trace.journal_refused));
            peer_tx.execute(update, []).unwrap();
            let report = commit_fixture(peer_tx, peer_meter).unwrap();
            assert!(report.rollback_journal_peak_bytes > 24 * 1024);
            drop(first_tx);
            assert_eq!(std::fs::read(first_path).unwrap(), before);
        })
    });
}

#[test]
fn sqlite_capacity_crash_during_main_write_leaves_native_recoverable_journal() {
    const CRASH_DB: &str = "BM_TEST_SQLITE_CRASH_DURING_MAIN_WRITE";
    if let Some(path) = std::env::var_os(CRASH_DB) {
        let mut writer =
            metered_vfs::open(Path::new(&path), OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        disk_capacity::configure_write_connection(&writer).unwrap();
        let tx = writer
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(64 * 1024)))
            .unwrap()
            .unwrap();
        tx.execute("UPDATE items SET value=randomblob(length(value))", [])
            .unwrap();
        meter.trace(|trace| trace.exit_after_main_write = true);
        tx.commit().unwrap();
        panic!("the child should exit inside the first native main write");
    }
    with_capacity_fixture(|path, db| {
        db.execute_batch(
            "CREATE TABLE items(value BLOB); INSERT INTO items VALUES(randomblob(8192));",
        )
        .unwrap();
        let before = std::fs::read(path).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CRASH_DB, path)
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(73), "{child:?}");
        assert_eq!(
            validate_sqlite_physical_open_preflight(path)
                .unwrap_err()
                .stage(),
            "sqlite_store_open_preflight"
        );
        let recovery = Connection::open(path).unwrap();
        assert_eq!(
            recovery
                .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        recovery.close().unwrap();
        assert_eq!(std::fs::read(path).unwrap(), before);
        validate_sqlite_sidecar_absence(path).unwrap();
    });
}

#[test]
fn sqlite_capacity_failed_transaction_releases_limits_for_the_next_native_write() {
    with_capacity_fixture(|_, db| {
        db.execute_batch(
            "CREATE TABLE items(value BLOB); INSERT INTO items VALUES(randomblob(16384));",
        )
        .unwrap();
        let original_limit: u32 = db
            .query_row("PRAGMA main.max_page_count", [], |r| r.get(0))
            .unwrap();
        let mut tx = disk_capacity::WriteFence::new(db)
            .unwrap()
            .begin(|error| map_transaction_error("test_write", error))
            .unwrap();
        tx.reserve(|_, _| Ok(Some(8192))).unwrap();
        let full = tx
            .execute("UPDATE items SET value=randomblob(16384)", [])
            .unwrap_err();
        assert_eq!(full.sqlite_error_code(), Some(ErrorCode::DiskFull));
        drop(tx);
        let after_failure: u32 = db
            .query_row("PRAGMA main.max_page_count", [], |r| r.get(0))
            .unwrap();
        assert_eq!(after_failure, original_limit);
        db.execute("INSERT INTO items VALUES (zeroblob(65536))", [])
            .unwrap();
        let mut tx = disk_capacity::WriteFence::new(db)
            .unwrap()
            .begin(|error| map_transaction_error("test_write", error))
            .unwrap();
        tx.reserve(|_, _| Ok(Some(128 * 1024))).unwrap();
        tx.execute("UPDATE items SET value=randomblob(length(value))", [])
            .unwrap();
        let receipt = tx
            .commit(|error| map_transaction_error("test_write", error))
            .unwrap()
            .unwrap();
        assert!(receipt.rollback_journal_peak_bytes > 8192);
    });
}

#[test]
fn sqlite_capacity_retries_page_limit_restoration_after_an_exclusive_peer() {
    with_capacity_fixture(|path, db| {
        db.busy_timeout(std::time::Duration::ZERO).unwrap();
        db.execute_batch(
            "CREATE TABLE items(value BLOB); INSERT INTO items VALUES(randomblob(16384));",
        )
        .unwrap();
        let initial: u32 = db
            .query_row("PRAGMA main.max_page_count", [], |row| row.get(0))
            .unwrap();
        let mut limited = disk_capacity::WriteFence::new(db)
            .unwrap()
            .begin(|e| map_transaction_error("test_write", e))
            .unwrap();
        limited.reserve(|_, _| Ok(Some(8192))).unwrap();
        let full = limited
            .execute("UPDATE items SET value=randomblob(16384)", [])
            .unwrap_err();
        assert_eq!(full.sqlite_error_code(), Some(ErrorCode::DiskFull));
        // Schedule the peer in the gap between the native transaction's
        // rollback and its Rust fence's destructor.
        limited.execute_batch("ROLLBACK").unwrap();
        let peer = Connection::open(path).unwrap();
        peer.busy_timeout(std::time::Duration::ZERO).unwrap();
        peer.execute_batch("BEGIN EXCLUSIVE").unwrap();
        drop(limited);
        peer.execute_batch("COMMIT").unwrap();
        let mut next = disk_capacity::WriteFence::new(db)
            .unwrap()
            .begin(|e| map_transaction_error("test_write", e))
            .unwrap();
        next.reserve(|_, _| Ok(None)).unwrap();
        let restored: u32 = next
            .query_row("PRAGMA main.max_page_count", [], |row| row.get(0))
            .unwrap();
        assert_eq!(restored, initial);
        next.execute("INSERT INTO items VALUES(zeroblob(65536))", [])
            .unwrap();
        assert!(next
            .commit(|e| map_transaction_error("test_write", e))
            .unwrap()
            .is_none());
    });
}

#[test]
fn sqlite_capacity_rolls_back_native_full_and_raises_the_next_ceiling() {
    with_capacity_fixture(|path, db| {
        db.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY, value BLOB); INSERT INTO items VALUES (1, x'01');").unwrap();
        let before = std::fs::read(path).unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        disk_capacity::reserve_write(&tx, |_, _| Ok(Some(16 * 1024))).unwrap();
        tx.execute("UPDATE items SET value=x'02' WHERE id=1", [])
            .unwrap();
        let full = tx
            .execute("INSERT INTO items VALUES (2, zeroblob(65536))", [])
            .unwrap_err();
        assert_eq!(
            map_transaction_error("test_write", full).stage(),
            "store_medium_capacity"
        );
        drop(tx);
        assert_eq!(std::fs::read(path).unwrap(), before);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(128 * 1024))).unwrap();
        tx.execute("INSERT INTO items VALUES (2, zeroblob(65536))", [])
            .unwrap();
        let measured = commit_fixture(tx, meter).unwrap();
        assert!(measured.rollback_journal_peak_bytes > 0);
        assert!(measured.main_growth_bytes >= 65536);
        assert_eq!(
            std::fs::metadata(path).unwrap().len(),
            before.len() as u64 + measured.main_growth_bytes
        );
    });
}

#[test]
fn sqlite_capacity_allows_reused_pages_without_crediting_disk_space() {
    with_capacity_fixture(|path, db| {
        db.execute_batch("CREATE TABLE items(value BLOB); INSERT INTO items VALUES (zeroblob(65536)); DELETE FROM items;").unwrap();
        let free: u32 = db
            .query_row("PRAGMA main.freelist_count", [], |r| r.get(0))
            .unwrap();
        assert!(free > 2);
        let before = std::fs::metadata(path).unwrap().len();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let meter = disk_capacity::reserve_write(&tx, |_, _| Ok(Some(48 * 1024))).unwrap();
        tx.execute("INSERT INTO items VALUES (zeroblob(8192))", [])
            .unwrap();
        assert_eq!(commit_fixture(tx, meter).unwrap().main_growth_bytes, 0);
        assert_eq!(std::fs::metadata(path).unwrap().len(), before);
    });
}

#[test]
fn sqlite_capacity_never_sets_a_zero_ceiling_on_a_new_database() {
    with_capacity_fixture(|path, db| {
        let err = disk_capacity::reserve_write(db, |bytes, _| {
            assert_eq!(bytes, 0);
            Ok(Some(1))
        })
        .unwrap_err();
        assert_eq!(err.stage(), "store_medium_capacity");
        assert_eq!(std::fs::metadata(path).unwrap().len(), 0);
    });
}

#[test]
fn sqlite_capacity_sample_holds_committed_pages_until_observation_finishes() {
    const CHILD_DB: &str = "BM_TEST_SQLITE_CAPACITY_READ_LOCK_DB";
    if let Some(path) = std::env::var_os(CHILD_DB) {
        let writer = Connection::open(path).unwrap();
        writer.busy_timeout(std::time::Duration::ZERO).unwrap();
        let busy = writer.execute_batch("BEGIN EXCLUSIVE").unwrap_err();
        assert_eq!(busy.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
        return;
    }
    with_capacity_fixture(|path, writer| {
        use super::super::sqlite_capacity_sample;

        writer
            .execute_batch("CREATE TABLE items(value BLOB)")
            .unwrap();
        writer.busy_timeout(std::time::Duration::ZERO).unwrap();
        let sample = sqlite_capacity_sample::begin(path).unwrap();
        let before = sample.committed_bytes();
        validate_sqlite_physical_open_preflight(path).unwrap();
        // A separate process checks the OS lock independently of SQLite's
        // in-process lock bookkeeping after the header probe has closed.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD_DB, path)
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{child:?}"
        );
        writer
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO items VALUES (zeroblob(65536))")
            .unwrap();
        let busy = writer.execute_batch("COMMIT").unwrap_err();
        assert_eq!(busy.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
        assert_eq!(sample.committed_bytes(), before);
        drop(sample);
        writer.execute_batch("COMMIT").unwrap();
        let after = sqlite_capacity_sample::begin(path)
            .unwrap()
            .committed_bytes();
        assert!(after > before);
        assert_eq!(after, std::fs::metadata(path).unwrap().len());
    });
}

#[test]
fn sqlite_capacity_sample_rejects_clean_wal_header_without_creating_sidecars() {
    with_capacity_fixture(|path, db| {
        let rollback_writer = std::mem::replace(db, Connection::open_in_memory().unwrap());
        rollback_writer.close().unwrap();
        let wal_writer = Connection::open(path).unwrap();
        wal_writer
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE items(value BLOB)")
            .unwrap();
        // The last writer checkpoints and removes the WAL and SHM files.
        wal_writer.close().unwrap();
        validate_sqlite_sidecar_absence(path).unwrap();
        let before = std::fs::read(path).unwrap();
        assert_eq!(&before[18..20], &[2, 2]);
        assert!(super::super::sqlite_capacity_sample::begin(path).is_none());
        let err = validate_sqlite_physical_open_preflight(path).unwrap_err();
        assert_eq!(err.stage(), "sqlite_store_open_preflight");
        validate_sqlite_sidecar_absence(path).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), before);
    });
}

#[test]
fn legacy_schema_is_rejected_by_read_only_preflight_without_byte_changes() {
    for version in [5, STORE_SCHEMA_VERSION - 1] {
        let path = std::env::temp_dir().join(format!(
            "bm-sqlite-v{version}-zero-mutation-{}-{}.db",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        let profile = crate::runtime::test_host_profile();
        let config = StoreBackendConfig::sqlite(&path, profile).expect("sqlite config");
        let mut legacy = StoreSchemaManifest::new(config.backend, config.profile, 7);
        if version == 5 {
            legacy.schema_id = "beetle_memory_store_schema_v5".to_string();
        }
        legacy.schema_version = version;
        {
            let connection = Connection::open(&path).expect("create legacy sqlite");
            connection
                .execute_batch(
                    "CREATE TABLE bm_schema (
                    schema_id TEXT PRIMARY KEY,
                    schema_version INTEGER NOT NULL,
                    manifest_json TEXT NOT NULL
                );",
                )
                .expect("create schema table");
            connection
                .execute(
                    "INSERT INTO bm_schema(schema_id, schema_version, manifest_json)
                 VALUES (?1, ?2, ?3)",
                    params![
                        &legacy.schema_id,
                        legacy.schema_version,
                        serde_json::to_string(&legacy).expect("legacy manifest")
                    ],
                )
                .expect("insert legacy schema");
        }
        let before = std::fs::read(&path).expect("read sqlite before");

        let error = validate_existing_sqlite_schema_read_only(&path, &config)
            .expect_err("previous schema must fail closed");
        assert_eq!(error.stage(), "store_rebuild_required");
        assert_eq!(std::fs::read(&path).expect("read sqlite after"), before);

        std::fs::remove_file(path).expect("remove sqlite fixture");
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn current_store_open_recovers_its_own_journal_and_preserves_unproven_copies() {
    const CHILD: &str = "BM_TEST_V22_RECOVERY_WRITER";
    if let Some(path) = std::env::var_os(CHILD) {
        let db = metered_vfs::open(Path::new(&path), OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        disk_capacity::configure_write_connection(&db).unwrap();
        let mut tx = disk_capacity::WriteFence::new(&db)
            .unwrap()
            .begin(|e| Error::storage("test", e))
            .unwrap();
        tx.reserve(|_, _| Ok(Some(256 * 1024))).unwrap();
        store_root::advance(&tx).unwrap();
        tx.execute(
            "UPDATE bm_blob_rows SET value_blob=randomblob(length(value_blob))",
            [],
        )
        .unwrap();
        metered_vfs::Meter::for_connection(&db)
            .unwrap()
            .trace(|t| t.exit_after_main_write = true);
        tx.commit(|e| Error::storage("test", e)).unwrap();
        panic!("expected process interruption inside the first main write");
    }
    let dir = std::env::temp_dir().join(format!(
        "bm-authenticated-recovery-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let config = |name: &str| {
        StoreBackendConfig::sqlite(
            dir.join(name),
            bm_core::feature_gate::ProfileId::native_dev_full().unwrap(),
        )
        .unwrap()
    };
    let init = |cfg: &StoreBackendConfig| {
        let (db, _) =
            SqliteStoreEngine::open_with_capacity(cfg, StoreCapacityBudget::full()).unwrap();
        db.put_blob("state_fs", "protected", &[0x27; 8192]).unwrap();
    };
    let original = config("source.db");
    let target = config("other.db");
    init(&original);
    init(&target);
    let path = original.data_path.as_ref().unwrap();
    let other = target.data_path.as_ref().unwrap();
    let journal = recovery::sidecar(path, "-journal");
    let other_journal = recovery::sidecar(other, "-journal");
    let before = std::fs::read(path).unwrap();
    let other_before = std::fs::read(other).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env(CHILD, path)
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(73), "{child:?}");
    let hot = std::fs::read(&journal).unwrap();
    std::fs::write(&other_journal, &hot).unwrap();
    let (foreign, io) = metered_vfs::changes::observe(|| {
        SqliteStoreEngine::open_with_capacity(&target, StoreCapacityBudget::full())
    });
    let err = foreign.err().unwrap();
    assert_eq!(io, metered_vfs::changes::Counts::default());
    assert_eq!(err.stage(), "sqlite_store_recovery_required", "{err}");
    assert_eq!(std::fs::read(other).unwrap(), other_before);
    assert_eq!(std::fs::read(&other_journal).unwrap(), hot);
    let interrupted = std::fs::read(path).unwrap();
    {
        let candidate = config("provisional.db");
        let db = candidate.data_path.as_ref().unwrap();
        let sidecar = recovery::sidecar(db, "-journal");
        let reject = |main: &[u8], log: &[u8]| {
            std::fs::write(db, main).unwrap();
            std::fs::write(&sidecar, log).unwrap();
            let (result, io) = metered_vfs::changes::observe(|| {
                assert!(super::super::sqlite_capacity_sample::begin(db).is_none());
                crate::MemoryStoreHandle::open(candidate.clone())
            });
            let error = result.err().expect("unproven provisional journal");
            assert_eq!(error.stage(), "sqlite_store_recovery_required", "{error}");
            assert_eq!(io, metered_vfs::changes::Counts::default());
            assert!(std::fs::read(db).unwrap() == main);
            assert!(std::fs::read(&sidecar).unwrap() == log);
        };
        let mut provisional = hot.clone();
        provisional[..12].fill(0);
        let sector = u32::from_be_bytes(provisional[20..24].try_into().unwrap()) as usize;
        let page = u32::from_be_bytes(provisional[24..28].try_into().unwrap()) as usize;
        std::fs::write(db, &before).unwrap();
        // The first record is written as a page number, a page, then a checksum.
        for end in [sector, sector + 4, sector + 4 + page, provisional.len()] {
            std::fs::write(&sidecar, &provisional[..end]).unwrap();
            let (_, io) = metered_vfs::changes::observe(|| {
                assert!(super::super::sqlite_capacity_sample::begin(db).is_some());
                drop(crate::MemoryStoreHandle::open(candidate.clone()).unwrap());
            });
            assert_eq!(io, metered_vfs::changes::Counts::default());
            assert!(std::fs::read(&sidecar).unwrap() == provisional[..end]);
        }
        reject(&before, &[0]); // Unix xFileSize reports one-byte files as zero.
        assert!(
            interrupted != before,
            "the interrupted writer must have written a main page"
        );
        reject(&interrupted, &provisional);

        // SQLite's sparse checksum skips the first payload byte. Admission
        // still has to compare every before-image byte with the main page.
        provisional[sector + 4] ^= 1;
        reject(&before, &provisional);
        provisional[sector + 4] ^= 1;
        provisional[sector + 4 + page] ^= 1;
        reject(&before, &provisional);
    }
    {
        let actual = sqlite_file_identity(path).unwrap().unwrap();
        let g = recovery::gate(
            &actual,
            recovery::journal(path).unwrap().unwrap(),
            0,
            1024 * 1024,
        );
        let c =
            metered_vfs::open(&actual.canonical_path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        let m = metered_vfs::Meter::for_connection(&c).unwrap();
        m.allow_recovery(g).unwrap();
        let (result, io) = metered_vfs::changes::observe(|| {
            c.query_row("PRAGMA main.page_count", [], |r| r.get::<_, i64>(0))
        });
        assert!(result.is_err());
        assert_eq!(io, metered_vfs::changes::Counts::default());
        assert!(m
            .end_recovery()
            .unwrap_err()
            .to_string()
            .contains("recovery_reserve_unavailable"));
    }
    assert_eq!(std::fs::read(path).unwrap(), interrupted);
    assert_eq!(std::fs::read(&journal).unwrap(), hot);
    let mut torn = hot.clone();
    let end = torn.len() - 1;
    torn[end] ^= 32;
    std::fs::write(&journal, &torn).unwrap();
    let (torn_attempt, io) = metered_vfs::changes::observe(|| {
        SqliteStoreEngine::open_with_capacity(&original, StoreCapacityBudget::full())
    });
    let err = torn_attempt.err().unwrap();
    assert_eq!(io, metered_vfs::changes::Counts::default());
    assert_eq!(err.stage(), "sqlite_store_recovery_required");
    assert_eq!(std::fs::read(path).unwrap(), interrupted);
    assert_eq!(std::fs::read(&journal).unwrap(), torn);
    std::fs::write(&journal, &hot).unwrap();
    let (handle, recovered) =
        metered_vfs::changes::observe(|| crate::MemoryStoreHandle::open(original.clone()).unwrap());
    assert_eq!(
        handle.open_report().sqlite.unwrap().recovered_journal_bytes,
        hot.len() as u64
    );
    assert!(handle.open_report().repair.repaired);
    assert_eq!(
        handle.open_report().repair.findings,
        [format!(
            "sqlite_rollback_journal_replayed bytes={}",
            hot.len()
        )]
    );
    assert_eq!(
        handle
            .runtime_budget()
            .resource_snapshot
            .sampled_store_file_bytes,
        Some(before.len() as u64)
    );
    assert!(
        recovered.writes > 0 && recovered.syncs > 0 && recovered.deletes == 1,
        "{recovered:?}"
    );
    drop(handle);
    let (reopened, io) = metered_vfs::changes::observe(|| {
        SqliteStoreEngine::open_with_capacity(&original, StoreCapacityBudget::full())
    });
    let (db, _) = reopened.unwrap();
    assert_eq!(io, metered_vfs::changes::Counts::default());
    assert_eq!(db.open_observation.recovered_journal_bytes, 0);
    assert_eq!(
        db.get_blob("state_fs", "protected").unwrap().unwrap(),
        vec![0x27; 8192]
    );
    drop(db);
    assert_eq!(std::fs::read(path).unwrap(), before);
    assert!(!journal.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn current_store_open_distinguishes_a_live_rollback_writer_from_an_abandoned_journal() {
    let path = std::env::temp_dir().join(format!(
        "bm-live-journal-{}-{}.db",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config = StoreBackendConfig::sqlite(
        &path,
        bm_core::feature_gate::ProfileId::native_dev_full().unwrap(),
    )
    .unwrap();
    drop(SqliteStoreEngine::open_with_capacity(&config, StoreCapacityBudget::full()).unwrap());
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA cache_spill=OFF; BEGIN IMMEDIATE")
        .unwrap();
    let journal = recovery::sidecar(&path, "-journal");
    // The pathname is visible between a writer opening the journal and its
    // first header write; its unfinished contents still belong to that writer.
    std::fs::File::create_new(&journal).unwrap();
    let (opening, io) = metered_vfs::changes::observe(|| {
        SqliteStoreEngine::open_with_capacity(&config, StoreCapacityBudget::full())
    });
    let opening = opening.err().unwrap();
    assert_eq!(io, metered_vfs::changes::Counts::default());
    assert_eq!(opening.stage(), "sqlite_store_recovery_busy", "{opening}");
    assert_eq!(std::fs::metadata(&journal).unwrap().len(), 0);
    std::fs::remove_file(&journal).unwrap();
    db.execute_batch("UPDATE bm_store_root SET generation=generation+1")
        .unwrap();
    let original_journal = std::fs::read(&journal).unwrap();
    let (result, io) = metered_vfs::changes::observe(|| {
        SqliteStoreEngine::open_with_capacity(&config, StoreCapacityBudget::full())
    });
    let error = result.err().unwrap();
    assert_eq!(io, metered_vfs::changes::Counts::default());
    assert_eq!(error.stage(), "sqlite_store_recovery_busy", "{error}");
    assert!(std::fs::read(&journal).unwrap() == original_journal);
    let prepared = crate::MemoryStoreHandle::prepare_for_nonproduction_harness(config).unwrap();
    assert!(prepared
        .runtime_budget()
        .resource_snapshot
        .sampled_store_file_bytes
        .is_none());
    db.execute_batch("COMMIT").unwrap();
    drop(db);
    let budget = prepared.runtime_budget().store_budget;
    let store = prepared.open_with_benchmark_store_capacity(budget).unwrap();
    let observation = store.open_report().sqlite.unwrap();
    assert_eq!(observation.commit_generation, 2);
    assert_eq!(observation.recovered_journal_bytes, 0);
    assert!(!store.open_report().repair.repaired);
    assert_eq!(
        store
            .runtime_budget()
            .resource_snapshot
            .sampled_store_file_bytes,
        Some(std::fs::metadata(&path).unwrap().len())
    );
    drop(store);
    std::fs::remove_file(path).unwrap();
}

#[cfg(feature = "nonproduction-replay-harness")]
mod mounted_cold_journal;

#[test]
fn sqlite_compact_bundled_ddl_and_root_positions() {
    with_capacity_fixture(|path, db| {
        store_root::install_schema(db).unwrap();
        store_root::initialize(db).unwrap();
        let options: String = db
            .query_row(
                "SELECT group_concat(compile_options) FROM pragma_compile_options",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let env:(String,String,i64,i64) = db.query_row("SELECT sqlite_version(),sqlite_source_id(),page_size,secure_delete FROM pragma_page_size,pragma_secure_delete", [], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        eprintln!("sqlite: {env:?} {options}");
        let target = path.with_extension("vacuum");
        db.execute("VACUUM INTO ?1", [target.to_str().unwrap()])
            .unwrap();
        let db2 = Connection::open_with_flags(&target, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert!(store_root::valid_location(&db2).unwrap());
        validate_store_format(
            &checked_header(&target, &sqlite_file_identity(&target).unwrap().unwrap()).unwrap(),
        )
        .unwrap();
        let verdict = validate_sqlite_schema_inventory(&db2);
        drop(db2);
        std::fs::remove_file(target).unwrap();
        verdict.unwrap();
    });
}

#[test]
fn poisoned_metered_vfs_lock_fails_closed() {
    with_capacity_fixture(|_path, db| {
        let meter = metered_vfs::Meter::for_connection(db).unwrap();
        let unit = meter.allocation_unit().unwrap();
        meter.begin(0, 4096, unit).unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            meter.trace(|_| panic!("intentional meter poison"));
        }));
        assert!(meter
            .begin(0, 4096, unit)
            .unwrap_err()
            .to_string()
            .contains("sqlite_meter_lock_poisoned"));
        assert!(meter
            .remember_page_limit(10)
            .unwrap_err()
            .to_string()
            .contains("sqlite_meter_lock_poisoned"));
        assert!(meter
            .end_recovery()
            .unwrap_err()
            .to_string()
            .contains("sqlite_meter_lock_poisoned"));
        assert!(meter
            .report()
            .unwrap_err()
            .to_string()
            .contains("sqlite_meter_lock_poisoned"));
        assert_eq!(
            meter
                .restore_page_limit(db)
                .unwrap_err()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::ApiMisuse)
        );
        meter.disarm();
    });
}
