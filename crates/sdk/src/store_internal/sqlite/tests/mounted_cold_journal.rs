use super::*;
use crate::StorePlatform;
use rusqlite::ffi;
use std::ffi::{c_int, c_void};
use std::fs;
use std::process::Command;

const PHASE: &str = "BM_TEST_MOUNTED_JOURNAL_PHASE";
const STORE: &str = "BM_TEST_MOUNTED_JOURNAL_PATH";
const LARGE: usize = 96 * 1024;
const SMALL: usize = 32;

struct FixtureDirectory(PathBuf);

impl Drop for FixtureDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove isolated journal fixture");
    }
}

fn write(
    store: &StorePlatform,
    key: &str,
    byte: u8,
    size: usize,
) -> Result<StoreTransactionReport> {
    let request = StoreTransactionRequest::new(
        format!("write-{key}-{byte}"),
        vec![],
        vec![StoreEngineMutation::PutBlob {
            namespace: "state_fs".into(),
            key: key.into(),
            value: vec![byte; size],
        }],
        None,
    );
    store
        .sqlite_archive_source()?
        .commit_transaction_admitted(&request, &store.current_store_transaction_admission()?)
}

fn run_child(path: &Path, phase: &str, expected_exit: i32) {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(STORE, path)
        .env(PHASE, phase)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected_exit), "{output:?}");
}

fn leave_large_cold_journal(path: &Path) -> usize {
    run_child(path, "large", 74);
    let journal = fs::read(path.with_extension("sqlite3-journal")).unwrap();
    assert!(journal.len() >= LARGE);
    assert_eq!(&journal[..8], &[0; 8]);
    assert!(journal[512..].contains(&0x27));
    journal.len()
}

fn assert_blob(engine: &SqliteStoreEngine, key: &str, byte: u8, size: usize) {
    let blob = engine.get_blob("state_fs", key).unwrap().unwrap();
    assert_eq!(blob.len(), size, "{key} length changed");
    assert!(
        blob.iter().all(|&value| value == byte),
        "{key} contents changed"
    );
}

unsafe extern "C" fn interrupt_before_sync(_: *mut c_void) -> c_int {
    std::process::exit(74)
}

unsafe extern "C" fn interrupt_after_first_main_write(ptr: *mut c_void) -> c_int {
    // The hook runs synchronously inside the metered transaction below.
    unsafe { &*ptr.cast::<metered_vfs::Meter>() }.trace(|trace| trace.exit_after_main_write = true);
    0
}

fn run_phase(path: &Path, phase: &str) {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(30));
        std::process::exit(75);
    });
    let config =
        StoreBackendConfig::sqlite(path, crate::ProfileId::native_dev_full().unwrap()).unwrap();
    let store = StorePlatform::open(config).unwrap();
    let engine = store.sqlite_archive_source().unwrap();
    if phase == "large" {
        // No pointer state is retained by this hook.
        unsafe {
            ffi::sqlite3_commit_hook(
                engine.connection.lock().unwrap().handle(),
                Some(interrupt_before_sync),
                std::ptr::null_mut(),
            );
        }
        let result = write(&store, "large", 0x3a, LARGE);
        panic!("expected to interrupt the large write before sync: {result:?}");
    }
    assert_eq!(phase, "small");
    // This connection was already mounted before the other writer crashed.
    leave_large_cold_journal(path);
    assert_blob(engine, "small", 0x16, SMALL);
    let db = engine.connection.lock().unwrap();
    let meter = metered_vfs::Meter::for_connection(&db).unwrap();
    // SQLite owns its handle and the meter stays live through the commit.
    unsafe {
        ffi::sqlite3_commit_hook(
            db.handle(),
            Some(interrupt_after_first_main_write),
            std::ptr::from_ref(&meter).cast_mut().cast(),
        );
    }
    drop(db);
    let result = write(&store, "small", 0x51, SMALL);
    let db = engine.connection.lock().unwrap();
    unsafe { ffi::sqlite3_commit_hook(db.handle(), None, std::ptr::null_mut()) };
    panic!("expected to interrupt the small write after the first main page: {result:?}");
}

#[test]
fn mounted_writer_survives_a_cold_journal_and_a_second_interruption() {
    if let Ok(phase) = std::env::var(PHASE) {
        run_phase(Path::new(&std::env::var_os(STORE).unwrap()), &phase);
        return;
    }
    let root = std::env::temp_dir().join(format!(
        "bm-mounted-journal-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let fixture = FixtureDirectory(root);
    let path = fixture.0.join("memory.sqlite3");
    let journal = path.with_extension("sqlite3-journal");
    let cfg =
        StoreBackendConfig::sqlite(&path, crate::ProfileId::native_dev_full().unwrap()).unwrap();
    let store = StorePlatform::open(cfg.clone()).unwrap();
    write(&store, "large", 0x27, LARGE).unwrap();
    write(&store, "small", 0x10, SMALL).unwrap();

    let first_cold_bytes = leave_large_cold_journal(&path);
    let engine = store.sqlite_archive_source().unwrap();
    assert_blob(engine, "large", 0x27, LARGE);
    write(&store, "small", 0x16, SMALL).unwrap();
    assert_blob(engine, "small", 0x16, SMALL);
    assert!(!journal.exists());
    drop(store);

    let before = fs::read(&path).unwrap();
    run_child(&path, "small", 73);
    let hot = fs::read(&journal).unwrap();
    assert_eq!(&hot[..8], b"\xd9\xd5\x05\xf9\x20\xa1\x63\xd7");
    let field =
        |offset: usize| u32::from_be_bytes(hot[offset..offset + 4].try_into().unwrap()) as usize;
    let records = field(8);
    let used = field(20) + records * (field(24) + 8);
    assert!(records > 0 && used < LARGE);
    assert_eq!(
        hot.len(),
        used,
        "the prior, larger journal left a stale tail"
    );
    assert!(
        fs::read(&path).unwrap() != before,
        "the second crash must reach the main file"
    );

    let recovered = StorePlatform::open(cfg).expect("recover the newer, smaller hot journal");
    let engine = recovered.sqlite_archive_source().unwrap();
    assert_blob(engine, "small", 0x16, SMALL);
    assert_blob(engine, "large", 0x27, LARGE);
    let db = engine.connection.lock().unwrap();
    assert_eq!(
        db.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert!(fs::read(&path).unwrap() == before);
    assert!(!journal.exists());
    eprintln!("first cold journal {first_cold_bytes} B; interrupted smaller hot journal {used} B; restored {} B main file", before.len());
}
