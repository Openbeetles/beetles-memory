//! The subprocess exits after the native VFS has written a main page. This
//! leaves a real hot journal for the authenticated SDK open path.
use super::*;
use std::ffi::{c_int, c_void};

const MODE: &str = "BM_TEST_SQLITE_PUBLICATION_CRASH_MODE";
const STORE: &str = "BM_TEST_SQLITE_PUBLICATION_CRASH_PATH";

unsafe extern "C" fn arm_on_commit(ptr: *mut c_void) -> c_int {
    // SQLite calls this synchronously on the connection that registered it.
    // The meter is borrowed from that connection until the hook is removed.
    unsafe { &*ptr.cast::<metered_vfs::Meter>() }.trace(|io| io.exit_after_main_write = true);
    0
}

pub(super) fn run_child() -> bool {
    let Ok(mode) = std::env::var(MODE) else {
        return false;
    };
    let path = std::path::PathBuf::from(std::env::var_os(STORE).unwrap());
    let cfg =
        StoreBackendConfig::sqlite(path, crate::ProfileId::native_dev_full().unwrap()).unwrap();
    let platform = crate::StorePlatform::open(cfg).unwrap();
    let engine = platform.sqlite_archive_source().unwrap();
    let scope = crate::StoreScopedProjectionScope::subject("staging-space", "subject-A").unwrap();
    let stamp = engine.archive_target_stamp(&scope).unwrap();
    let admission = platform.current_store_transaction_admission().unwrap();
    let db = engine.connection.lock().unwrap();
    let meter = metered_vfs::Meter::for_connection(&db).unwrap();
    // SAFETY: the platform exclusively owns this child process's connection.
    // A live meter stays at this same address throughout the operation.
    unsafe {
        rusqlite::ffi::sqlite3_commit_hook(
            db.handle(),
            Some(arm_on_commit),
            std::ptr::from_ref(&meter).cast_mut().cast(),
        );
    }
    drop(db);
    let result = match mode.as_str() {
        "publish" => {
            let (id,documents)=engine.connection.lock().unwrap().query_row(
                "SELECT g.id,g.json_count FROM bm_archive_generations g JOIN bm_archive_owners h ON h.pending=g.id WHERE g.sealed",
                [],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?)) ).unwrap();
            engine
                .publish_archive_documents(
                    id,
                    &scope,
                    stamp,
                    (documents.try_into().unwrap(), 0, 8200),
                    &admission,
                )
                .map(|_| ())
        }
        "reclaim" => engine.reclaim_archive_publications(&admission).map(|_| ()),
        _ => panic!("unknown crash phase"),
    };
    let db = engine.connection.lock().unwrap();
    // SAFETY: detach the callback before the local meter goes out of scope.
    unsafe {
        rusqlite::ffi::sqlite3_commit_hook(db.handle(), None, std::ptr::null_mut());
    }
    panic!("the commit should have exited the child at its first main write: {result:?}");
}

pub(super) fn interrupt_and_recover(cfg: &StoreBackendConfig, path: &Path, mode: &str) {
    let before = std::fs::read(path).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(STORE, path)
        .env(MODE, mode)
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(73), "{child:?}");
    let journal = recovery::sidecar(path, "-journal");
    let bytes = std::fs::metadata(&journal).unwrap().len();
    assert!(bytes > 0);
    let recovered = crate::StorePlatform::open(cfg.clone()).unwrap();
    drop(recovered);
    assert!(!journal.exists());
    assert!(
        std::fs::read(path).unwrap() == before,
        "{mode} recovery changed the committed database"
    );
    eprintln!("{mode}: recovered original {} B main file from {bytes} B hot journal after first main write",before.len());
}
