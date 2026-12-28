use super::*;
use rusqlite::ffi;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicPtr, Ordering};

const CONVERSATION: &str = "crash-history";
const INTERRUPTED_BODY: &str = "interrupted public finalize journal fixture";
const CHILD_STORE: &str = "BM_SQLITE_COLD_JOURNAL_CHILD_STORE";
const INTERRUPTED: i32 = 74;

// Installed only inside the child. Target the connection that actually writes
// this turn's body, even if the runtime commits another operation first.
static WRITING_TURN: AtomicPtr<ffi::sqlite3> = AtomicPtr::new(std::ptr::null_mut());

unsafe extern "C" fn watch_turn_write(
    _: c_uint,
    db: *mut c_void,
    statement: *mut c_void,
    _: *mut c_void,
) -> c_int {
    // SQLITE_TRACE_STMT supplies a live sqlite3_stmt. SQLite owns the
    // statement; the expanded SQL is allocated for this callback.
    let statement = statement.cast::<ffi::sqlite3_stmt>();
    if unsafe { ffi::sqlite3_stmt_readonly(statement) } == 0 {
        let sql = unsafe { ffi::sqlite3_expanded_sql(statement) };
        if !sql.is_null() {
            if unsafe { CStr::from_ptr(sql) }
                .to_string_lossy()
                .contains(INTERRUPTED_BODY)
            {
                WRITING_TURN.store(db.cast(), Ordering::Relaxed);
            }
            unsafe { ffi::sqlite3_free(sql.cast()) };
        }
    }
    0
}

unsafe extern "C" fn interrupt_before_commit(db: *mut c_void) -> c_int {
    if WRITING_TURN.load(Ordering::Relaxed) == db.cast() {
        // Terminate before SQLite syncs the journal header or writes main
        // pages. No connection or transaction destructor may run.
        unsafe { libc::_exit(INTERRUPTED) };
    }
    0
}

unsafe extern "C" fn attach(
    db: *mut ffi::sqlite3,
    _: *mut *mut c_char,
    _: *const ffi::sqlite3_api_routines,
) -> c_int {
    // The callback context is this connection's own live handle.
    unsafe {
        ffi::sqlite3_commit_hook(db, Some(interrupt_before_commit), db.cast());
        ffi::sqlite3_trace_v2(
            db,
            ffi::SQLITE_TRACE_STMT,
            Some(watch_turn_write),
            db.cast(),
        )
    }
}

fn open_strict(path: &Path, conversation: Option<&str>) -> MemoryRuntime {
    let cfg = StoreBackendConfig::sqlite(path, PROFILE)
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict);
    let store = MemoryStoreHandle::open(cfg).unwrap();
    mount(store, CHAT, conversation)
}

fn seed(path: &Path) {
    let runtime = open_strict(path, Some(CONVERSATION));
    let report = finalize(&runtime, turn(&runtime, CONVERSATION, 1));
    assert!(report.transcript_commit.unwrap().committed);
}

fn assert_history(runtime: &MemoryRuntime, ordinals: &[usize]) {
    let replay = runtime
        .replay_transcript(MemoryTranscriptReplayRequest {
            memory_space_id: runtime.memory_space_id().into(),
            channel_id: CHANNEL.into(),
            conversation_id: CONVERSATION.into(),
            limit: 8,
            cursor: None,
            view: TranscriptReplayView::HostUi,
        })
        .unwrap();
    assert!(!replay.has_more);
    assert_eq!(replay.slice.turns.len(), ordinals.len());
    for (index, (stored, ordinal)) in replay.slice.turns.iter().zip(ordinals).enumerate() {
        assert_eq!(stored.sequence, index as u64 + 1);
        assert_eq!(stored.turn_id, format!("turn-{ordinal}"));
        assert_eq!(stored.input_messages.len(), 1);
        assert_eq!(stored.assistant_messages.len(), 1);
        assert_eq!(
            stored.input_messages[0].content.as_ref().unwrap(),
            &format!("input {CONVERSATION} turn {ordinal}")
        );
        assert_eq!(
            stored.assistant_messages[0]
                .message
                .content
                .as_ref()
                .unwrap(),
            &format!("reply {CONVERSATION} turn {ordinal}")
        );
    }
}

fn resume_and_reopen(path: &Path) {
    let committed_bytes = fs::metadata(path).unwrap().len();
    let cfg = StoreBackendConfig::sqlite(path, PROFILE)
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict);
    let store = MemoryStoreHandle::open(cfg.clone()).expect("mount the committed store");
    assert!(!store.open_report().sqlite.unwrap().created);
    assert_eq!(
        store
            .runtime_budget()
            .resource_snapshot
            .sampled_store_file_bytes,
        Some(committed_bytes),
        "the first successful open must sample the committed main file"
    );
    let runtime = mount(store, CHAT, Some(CONVERSATION));
    assert_history(&runtime, &[1]);
    let report = finalize(&runtime, turn(&runtime, CONVERSATION, 3));
    assert!(report.transcript_commit.unwrap().committed);
    drop(runtime);

    assert!(!path.with_extension("sqlite3-journal").exists());
    let reopened = MemoryStoreHandle::open(cfg).expect("reopen after a new committed turn");
    assert_history(&mount(reopened, CHAT, Some(CONVERSATION)), &[1, 3]);
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        db.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
}

#[test]
fn interrupted_public_finalize_resumes_from_a_nonempty_cold_journal() {
    if let Some(path) = std::env::var_os(CHILD_STORE) {
        // The process runs only this one test. Future SDK connections install
        // our observer. The alarm also bounds a stalled child independently of SQLite.
        assert_eq!(
            unsafe {
                libc::alarm(30);
                ffi::sqlite3_auto_extension(Some(attach))
            },
            ffi::SQLITE_OK
        );
        let runtime = open_strict(Path::new(&path), Some(CONVERSATION));
        let mut pending = turn(&runtime, CONVERSATION, 2);
        pending.input_messages[0].content = INTERRUPTED_BODY.into();
        finalize(&runtime, pending);
        panic!("the child committed the turn without hitting the commit hook");
    }

    let fixture = Fixture::create();
    let path = fixture.db();
    seed(&path);
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(CHILD_STORE, &path)
        .output()
        .unwrap();
    assert_eq!(child.status.code(), Some(INTERRUPTED), "{child:?}");
    let journal = fs::read(path.with_extension("sqlite3-journal")).unwrap();
    assert!(
        journal.len() > 512,
        "expected a journal containing page records"
    );
    assert_eq!(
        &journal[..8],
        &[0; 8],
        "header has not been synced for rollback"
    );
    assert!(journal[512..].iter().any(|&byte| byte != 0));
    resume_and_reopen(&path);
}

#[test]
fn public_finalize_resumes_from_an_empty_cold_journal() {
    let fixture = Fixture::create();
    let path = fixture.db();
    seed(&path);
    drop(fs::File::create_new(path.with_extension("sqlite3-journal")).unwrap());
    resume_and_reopen(&path);
}
