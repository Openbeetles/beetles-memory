use super::*;
use crate::MemoryStoreHandle as Handle;
use std::fs;
use std::time::Duration;

struct Fixture {
    root: PathBuf,
    cfg: StoreBackendConfig,
    path: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("bm-compact-{:016x}", getrandom::u64().unwrap()));
        fs::create_dir(&root).unwrap();
        let path = root.join("store.db");
        let cfg = StoreBackendConfig::sqlite(&path, crate::ProfileId::native_dev_full().unwrap())
            .unwrap()
            .with_lock_timeout(Duration::ZERO);
        drop(Handle::open(cfg.clone()).unwrap());
        Self { root, cfg, path }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn sqlite_compact_busy_and_verified_reopen() {
    let f = Fixture::new();
    let store = Handle::open(f.cfg.clone()).unwrap();
    let id = store.physical_store_id().unwrap();
    let before = sqlite_file_identity(&f.path).unwrap().unwrap();
    assert_eq!(
        Handle::compact_sqlite(&f.cfg).unwrap_err().stage(),
        maintenance::STAGE
    );
    assert_eq!(
        Handle::repair_sqlite(&f.cfg).unwrap_err().stage(),
        maintenance::STAGE
    );
    require_sqlite_file_identity(&f.path, &before).unwrap();
    assert!(Handle::verify_sqlite(&f.cfg).unwrap().is_valid());
    drop(store);
    for _ in 0..2 {
        let result = Handle::compact_sqlite(&f.cfg).unwrap();
        eprintln!("compact: {result:?}");
        assert!(result.verified && result.candidate_peak_allocated_bytes >= result.bytes_after);
        assert_eq!(result.freelist_after, 0);
        assert!(Handle::verify_sqlite(&f.cfg).unwrap().is_valid());
        assert_eq!(
            Handle::open(f.cfg.clone()).unwrap().physical_store_id(),
            Some(id)
        );
    }
}

#[test]
fn sqlite_compact_reclaims_exact_retired_event_rows() {
    reclaim_retired_rows(false);
}

#[test]
fn sqlite_compact_reclamation_progress_survives_failed_publication() {
    if std::env::var("BM_SQLITE_TEST_FAULT").as_deref() == Ok("file_sync") {
        reclaim_retired_rows(true);
        return;
    }
    assert!(std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env("BM_SQLITE_TEST_FAULT", "file_sync")
        .status()
        .unwrap()
        .success());
}

fn reclaim_retired_rows(fail_publication: bool) {
    use crate::store_internal::event::{MemoryStoreEventKind, StoreEventScope};
    let f = Fixture::new();
    let marker = "retired-".repeat(8);
    let live = "live-".repeat(13);
    let platform = crate::StorePlatform::open(f.cfg.clone()).unwrap();
    let engine = platform.sqlite_archive_source().unwrap();
    let scope = crate::StoreScopedProjectionScope::subject("space", "subject-A").unwrap();
    let event = |id: String| {
        MemoryStoreEvent::new(
            id,
            MemoryStoreEventKind::MemoryMaintenance,
            StoreEventScope::system("stage-test")
                .with_memory_space("space")
                .with_subject("subject-A"),
            1,
        )
    };
    let n = 140;
    platform
        .append_restored_events((0..n).map(|i| event(format!("{marker}-{i}"))).collect())
        .unwrap();
    let admission = platform.current_store_transaction_admission().unwrap();
    let stamp = engine.archive_target_stamp(&scope).unwrap();
    let id = engine
        .begin_archive_publication(&scope, stamp, &admission)
        .unwrap();
    engine
        .stage_archive_events(id, &scope, stamp, &[event(live.clone())], &admission)
        .unwrap();
    let scratch = f.root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let (stored, _) = engine
        .seal_archive_documents(
            id,
            &scope,
            stamp,
            (0, 0),
            crate::store_internal::ArchiveDocumentPolicy::Private {
                visual: false,
                retained_revisions_per_owner: 1,
            },
            &scratch,
            || platform.current_store_transaction_admission(),
        )
        .unwrap();
    engine
        .publish_archive_documents(id, &scope, stamp, (stored, 0, 1), &admission)
        .unwrap();
    drop(platform);
    let contains = |needle: &str| {
        fs::read(&f.path)
            .unwrap()
            .windows(needle.len())
            .any(|bytes| bytes == needle.as_bytes())
    };
    assert!(contains(&marker) && contains(&live));
    let result = Handle::compact_sqlite(&f.cfg);
    if fail_publication {
        let err = result.unwrap_err();
        assert_eq!(err.stage(), "sqlite_store_compact");
        assert_eq!(SqliteCompactionReport::reclaimed_before_error(&err), n);
        assert!(Handle::verify_sqlite(&f.cfg).unwrap().is_valid());
        assert!(contains(&live) && !contains(&marker));
        return;
    }
    assert_eq!(result.unwrap().reclaimed_archive_rows, n);
    assert!(contains(&live) && !contains(&marker));
    assert_eq!(
        Handle::compact_sqlite(&f.cfg)
            .unwrap()
            .reclaimed_archive_rows,
        0
    );
}

#[test]
fn sqlite_compact_alias_links_and_exclusive_maintenance() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let alt = f.root.join("hard");
    fs::hard_link(&f.path, &alt).unwrap();
    assert!(Handle::compact_sqlite(&f.cfg).is_err());
    fs::remove_file(&alt).unwrap();
    symlink(&f.path, &alt).unwrap();
    let cfg = |path: &Path| {
        StoreBackendConfig::sqlite(path, crate::ProfileId::native_dev_full().unwrap())
            .unwrap()
            .with_lock_timeout(Duration::ZERO)
    };
    assert!(Handle::compact_sqlite(&cfg(&alt)).is_err());
    let alias = f.root.join("alias");
    symlink(&f.root, &alias).unwrap();
    let lease = Lease::exclusive(&f.path, Duration::ZERO).unwrap();
    assert!(Handle::open(cfg(&alias.join("store.db"))).is_err());
    assert!(Handle::verify_sqlite(&f.cfg).is_err());
    assert!(Handle::compact_sqlite(&f.cfg).is_err());
    drop(lease);
    assert!(Handle::compact_sqlite(&f.cfg).unwrap().verified);
    assert_eq!(fs::metadata(&f.path).unwrap().mode() & 0o777, 0o600);
}

#[test]
fn sqlite_compact_output_meter_refuses_over_budget() {
    let f = Fixture::new();
    let candidate = f.root.join("candidate");
    fs::File::create_new(&candidate).unwrap();
    let db = metered_vfs::open(&f.path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    disk_capacity::configure_write_connection(&db).unwrap();
    let unit = std::num::NonZeroU64::new(4096).unwrap();
    let e = metered_vfs::copy(
        &db,
        &fs::canonicalize(&candidate).unwrap(),
        unit.get(),
        unit,
    )
    .unwrap_err();
    assert_eq!(e.stage(), "store_medium_capacity", "{e}");
    assert!(fs::metadata(&candidate).unwrap().len() <= unit.get());
    assert!(Handle::verify_sqlite(&f.cfg).unwrap().is_valid());
}

#[test]
fn sqlite_compact_process_exit_and_fault_recovery() {
    const CHILD: &str = "BM_SQLITE_TEST_COMPACT_FIXTURE";
    if let Some(path) = std::env::var_os(CHILD) {
        let cfg = StoreBackendConfig::sqlite(path, crate::ProfileId::native_dev_full().unwrap())
            .unwrap()
            .with_lock_timeout(Duration::ZERO);
        if std::env::var_os("BM_SQLITE_TEST_BUSY").is_some() {
            assert_eq!(
                Handle::compact_sqlite(&cfg).unwrap_err().stage(),
                maintenance::STAGE
            );
            return;
        }
        let result = Handle::compact_sqlite(&cfg);
        if let Ok(stage) = std::env::var("BM_SQLITE_TEST_FAULT") {
            let e = result.unwrap_err();
            assert_eq!(
                e.stage(),
                if stage == "file_sync" {
                    "sqlite_store_compact"
                } else {
                    "sqlite_publication_unconfirmed"
                },
                "{e}"
            );
            return;
        }
        panic!("expected interruption, got {result:?}");
    }
    let f = Fixture::new();
    let child = |mode: &str, stage: &str| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .arg("sqlite_compact_process_exit_and_fault_recovery")
            .env(CHILD, &f.path)
            .env(mode, stage)
            .status()
            .unwrap()
            .code()
    };
    let mounted = Handle::open(f.cfg.clone()).unwrap();
    let id = mounted.physical_store_id();
    assert_eq!(child("BM_SQLITE_TEST_BUSY", "1"), Some(0));
    drop(mounted);
    for (mode, stage, code, published) in [
        ("BM_SQLITE_TEST_CRASH", "reserved", 74, false),
        ("BM_SQLITE_TEST_CRASH", "candidate_write", 73, false),
        ("BM_SQLITE_TEST_FAULT", "file_sync", 0, false),
        ("BM_SQLITE_TEST_CRASH", "before_rename", 74, false),
        ("BM_SQLITE_TEST_CRASH", "directory_sync", 74, true),
        ("BM_SQLITE_TEST_FAULT", "directory_sync", 0, true),
        ("BM_SQLITE_TEST_FAULT", "reopen", 0, true),
    ] {
        let before = sqlite_file_identity(&f.path).unwrap().unwrap();
        assert_eq!(child(mode, stage), Some(code), "{stage}");
        let after = sqlite_file_identity(&f.path).unwrap().unwrap();
        assert_eq!(!before.same_file_object(&after), published, "{stage}");
        // A zero timeout probes contention, including a transient OS lock
        // during process teardown. Recovery must finish within a bounded wait.
        // Keep the busy probe above and the subsequent verification nonblocking.
        let reopen = f.cfg.clone().with_lock_timeout(Duration::from_secs(1));
        let recovered = Handle::open(reopen).unwrap_or_else(|e| panic!("{stage}: {e}"));
        assert_eq!(recovered.physical_store_id(), id);
        drop(recovered);
        assert!(Handle::verify_sqlite(&f.cfg).unwrap().is_valid());
        drop(Lease::exclusive(&f.path, Duration::ZERO).unwrap());
        assert_eq!(fs::read_dir(&f.root).unwrap().count(), 2);
    }
}

#[test]
fn sqlite_compact_unproven_residue_prevents_silent_bootstrap() {
    let f = Fixture::new();
    fs::remove_file(&f.path).unwrap();
    let lock = recovery::sidecar(&f.path, ".bm-lock");
    fs::write(&lock, b"incomplete").unwrap();
    assert!(Handle::open(f.cfg.clone()).is_err());
    assert!(!f.path.exists());
    assert_eq!(fs::read(&lock).unwrap(), b"incomplete");
}

#[test]
fn sqlite_compact_vacuum_bounded_pager_memory() {
    const CHILD: &str = "BM_TEST_SQLITE_MEMORY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let f = Fixture::new();
    let big = f.root.join("large.db");
    let target = f.root.join("output.db");
    let db = metered_vfs::open(
        &big,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .unwrap();
    disk_capacity::configure_write_connection(&db).unwrap();
    db.execute_batch(
        "PRAGMA cache_size=-512; CREATE TABLE objects(id INTEGER PRIMARY KEY,payload BLOB);",
    )
    .unwrap();
    for _ in 0..64 {
        db.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<128) INSERT INTO objects(payload) SELECT zeroblob(3000) FROM n").unwrap();
    }
    fs::File::create_new(&target).unwrap();
    // SAFETY: these counters are queried only in a dedicated child test.
    let baseline = unsafe {
        rusqlite::ffi::sqlite3_memory_highwater(1);
        rusqlite::ffi::sqlite3_memory_used()
    };
    let peak = metered_vfs::copy(
        &db,
        &target.canonicalize().unwrap(),
        64 << 20,
        std::num::NonZeroU64::new(4096).unwrap(),
    )
    .unwrap();
    // SAFETY: process-local SQLite diagnostic without a reset.
    let heap = unsafe { rusqlite::ffi::sqlite3_memory_highwater(0) } - baseline;
    eprintln!("sqlite vacuum heap growth={heap}, allocated output peak={peak}");
    assert!(peak >= 24 << 20);
    assert!((1..8 << 20).contains(&heap));
    let output = Connection::open_with_flags(target, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        output
            .query_row("SELECT count(*) FROM objects", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        8192
    );
}

#[test]
fn sqlite_archive_retirement_must_prove_owner_and_detachment_before_reclamation() {
    let f = Fixture::new();
    let platform = crate::StorePlatform::open(f.cfg.clone()).unwrap();
    let engine = platform.sqlite_archive_source().unwrap();
    let scope = crate::StoreScopedProjectionScope::subject("space", "retirement-owner").unwrap();
    let admission = platform.current_store_transaction_admission().unwrap();
    let stamp = engine.archive_target_stamp(&scope).unwrap();
    let id = engine
        .begin_archive_publication(&scope, stamp, &admission)
        .unwrap();
    let db = Connection::open(&f.path).unwrap();
    let address: String = db
        .query_row(
            "SELECT address FROM bm_archive_generations WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap();
    let other = r#"["space","subject","other","other"]"#;
    db.execute("INSERT INTO bm_archive_owners(address) VALUES(?1)", [other])
        .unwrap();
    assert!(archive_publication::verify_inventory(&db).unwrap());
    for (who, generation) in [
        (&*address, -1),
        (&*address, 0),
        (&*address, id),
        (other, id),
        (other, id + 1),
        ("missing", id),
    ] {
        db.execute(
            "INSERT INTO bm_archive_retired VALUES(?1,?2)",
            params![who, generation],
        )
        .unwrap();
        let before = fs::read(&f.path).unwrap();
        assert!(
            !archive_publication::verify_inventory(&db).unwrap(),
            "generation {generation}"
        );
        assert!(engine.reclaim_archive_batch(&admission).is_err());
        assert_eq!(fs::read(&f.path).unwrap(), before);
        db.execute("DELETE FROM bm_archive_retired", []).unwrap();
    }
    // Legitimate in-progress work survives maintenance. An interrupted
    // publication must not turn into a request to discard its own live data.
    db.execute(
        "INSERT INTO bm_archive_retired VALUES(?1,?2)",
        params![address, id],
    )
    .unwrap();
    drop((db, platform));
    let before = fs::read(&f.path).unwrap();
    assert!(!Handle::verify_sqlite(&f.cfg).unwrap().is_valid());
    assert!(Handle::compact_sqlite(&f.cfg).is_err());
    assert_eq!(fs::read(&f.path).unwrap(), before);
}
