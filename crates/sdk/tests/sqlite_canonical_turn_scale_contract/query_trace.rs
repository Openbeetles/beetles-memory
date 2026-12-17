use rusqlite::ffi;
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};

#[derive(Debug, Default)]
pub(super) struct Counts {
    pub read_rows: u64,
    pub kv_statements: u64,
    pub retired_page_reads: u64,
    pub retired_page_writes: u64,
    pub transcript_page_selects: u64,
    pub transcript_owner_selects: u64,
}

// Names used by the retired JSON directory and posting pages. Keep these
// historical storage identifiers in the regression fixture only.
pub(super) const RETIRED_NAMESPACES: [&str; 7] = [
    "conversation_transcript_catalog_pages",
    "conversation_transcript_catalog_roots",
    "conversation_transcript_time_postings",
    "conversation_transcript_time_roots",
    "conversation_transcript_search_postings",
    "conversation_transcript_search_roots",
    "conversation_transcript_search_message_manifests",
];

thread_local! {
    static OBSERVATION: RefCell<Option<Counts>> = const { RefCell::new(None) };
}

pub(super) fn install() {
    // Only invoked in the test's dedicated child. SQLite calls attach when the
    // SDK opens a new connection owned by that child.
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
    let events = ffi::SQLITE_TRACE_STMT | ffi::SQLITE_TRACE_ROW;
    // SQLite owns db throughout the callback. No context pointer is retained.
    unsafe { ffi::sqlite3_trace_v2(db, events, Some(on_statement), std::ptr::null_mut()) }
}

unsafe extern "C" fn on_statement(
    event: c_uint,
    _: *mut c_void,
    pointer: *mut c_void,
    _: *mut c_void,
) -> c_int {
    // Every selected trace event passes a live sqlite3_stmt as its third argument.
    let statement = pointer.cast::<ffi::sqlite3_stmt>();
    let sql = unsafe { ffi::sqlite3_sql(statement) };
    if sql.is_null() {
        return 0;
    }
    OBSERVATION.with(|slot| {
        let Ok(mut slot) = slot.try_borrow_mut() else {
            return;
        };
        let Some(counts) = slot.as_mut() else { return };
        let text = unsafe { CStr::from_ptr(sql) }.to_string_lossy();
        let verb = text.split_ascii_whitespace().next().unwrap_or_default();
        let readonly = unsafe { ffi::sqlite3_stmt_readonly(statement) } != 0;
        let reads =
            readonly && (verb.eq_ignore_ascii_case("SELECT") || verb.eq_ignore_ascii_case("WITH"));
        match event {
            ffi::SQLITE_TRACE_STMT => {
                if text.contains("bm_kv") {
                    let expanded = unsafe { ffi::sqlite3_expanded_sql(statement) };
                    if !expanded.is_null() {
                        let bound = unsafe { CStr::from_ptr(expanded) }.to_string_lossy();
                        counts.kv_statements += 1;
                        if bound
                            .split('\'')
                            .any(|part| RETIRED_NAMESPACES.contains(&part))
                        {
                            if readonly {
                                counts.retired_page_reads += 1;
                            } else {
                                counts.retired_page_writes += 1;
                            }
                        }
                        if reads {
                            counts.transcript_page_selects +=
                                u64::from(bound.contains("'conversation_transcript_pages'"));
                            counts.transcript_owner_selects +=
                                u64::from(bound.contains("'conversation_transcript_turn'"));
                        }
                        unsafe { ffi::sqlite3_free(expanded.cast()) };
                    }
                }
            }
            ffi::SQLITE_TRACE_ROW if reads => counts.read_rows += 1,
            _ => {}
        }
    });
    0
}

pub(super) fn observe<T>(operation: impl FnOnce() -> T) -> (T, Counts) {
    OBSERVATION.with(|slot| *slot.borrow_mut() = Some(Counts::default()));
    let out = operation();
    let counts = OBSERVATION.with(|slot| slot.borrow_mut().take().unwrap());
    (out, counts)
}
