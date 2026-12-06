use rusqlite::ffi;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub(super) struct Counts {
    pub(super) statements: usize,
    begins: usize,
    commits: usize,
    selects: usize,
}

static EVENTS: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());

pub(super) fn install() {
    // Only the fixture child installs a process-wide SQLite connection callback.
    assert_eq!(
        unsafe { ffi::sqlite3_auto_extension(Some(attach)) },
        ffi::SQLITE_OK
    );
}

unsafe extern "C" fn attach(
    db: *mut ffi::sqlite3,
    _: *mut *mut c_char,
    _: *const ffi::sqlite3_api_routines,
) -> c_int {
    unsafe {
        ffi::sqlite3_trace_v2(
            db,
            ffi::SQLITE_TRACE_STMT,
            Some(observe),
            std::ptr::null_mut(),
        )
    }
}

unsafe extern "C" fn observe(
    _: c_uint,
    _: *mut c_void,
    statement: *mut c_void,
    _: *mut c_void,
) -> c_int {
    if std::thread::current().name() != Some("beetle-memory-learning") {
        return 0;
    }
    // SQLite guarantees that the prepared statement lives through this callback.
    let raw = unsafe { ffi::sqlite3_sql(statement.cast()) };
    if raw.is_null() {
        return 0;
    }
    let sql = unsafe { CStr::from_ptr(raw) }.to_string_lossy();
    let verb = sql.split_ascii_whitespace().next().unwrap_or("");
    let mut recorded = verb.to_string();
    // Only expand reads, where namespace and key identify the observed job.
    if verb == "SELECT" {
        let expanded = unsafe { ffi::sqlite3_expanded_sql(statement.cast()) };
        if !expanded.is_null() {
            recorded = unsafe { CStr::from_ptr(expanded) }
                .to_string_lossy()
                .into_owned();
            unsafe { ffi::sqlite3_free(expanded.cast()) };
        }
    }
    EVENTS.lock().unwrap().push((Instant::now(), recorded));
    0
}

pub(super) fn first_subject_index_reads() -> usize {
    let events = EVENTS.lock().unwrap();
    // The first subject is initially the only attachment. An identical expanded
    // query identifies a later lookup of that same subject's index key.
    let (_, first) = events
        .iter()
        .find(|(_, sql)| sql.contains("'post_turn_governance_scope_indexes'"))
        .expect("the trace must see initial semantic index discovery");
    events.iter().filter(|(_, sql)| sql == first).count()
}

pub(super) fn job_body_reads() -> usize {
    EVENTS
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, sql)| {
            sql.starts_with("SELECT value_json") && sql.contains("'post_turn_governance_jobs'")
        })
        .count()
}

pub(super) fn statements() -> usize {
    EVENTS.lock().unwrap().len()
}

pub(super) fn sample(duration: Duration) -> Counts {
    let start = Instant::now();
    let end = start + duration;
    std::thread::sleep(duration);
    let mut counts = Counts::default();
    for (time, sql) in EVENTS.lock().unwrap().iter() {
        if (start..end).contains(time) {
            counts.statements += 1;
            match sql.split_ascii_whitespace().next() {
                Some("BEGIN") => counts.begins += 1,
                Some("COMMIT") => counts.commits += 1,
                Some("SELECT" | "WITH") => counts.selects += 1,
                _ => {}
            }
        }
    }
    counts
}
