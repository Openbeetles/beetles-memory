//! The Store's rollback-only VFS forwards all filesystem work to SQLite's
//! platform VFS. The Store's writer and its read-only capacity sampler share
//! the same journal probe; only an admitted mount can replay a hot journal.
use std::ffi::{c_char, c_int};
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;

use bm_core::{Error, Result};
use rusqlite::{ffi, Connection, OpenFlags};

mod allocation;
mod file;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod vacuum;
pub(super) use file::Meter;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) use vacuum::copy;

const NAME: &std::ffi::CStr = c"beetle-memory-metered-rollback";
const STAGE: &str = "sqlite_store_pager";

pub(super) fn open(path: &Path, flags: OpenFlags) -> Result<Connection> {
    static REGISTERED: OnceLock<c_int> = OnceLock::new();
    let status = *REGISTERED.get_or_init(register);
    if status != ffi::SQLITE_OK {
        return Err(Error::storage(STAGE, ffi::Error::new(status)));
    }
    Connection::open_with_flags_and_vfs(path, flags | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE, NAME)
        .map_err(|error| Error::storage("sqlite_store_open", error))
}

fn register() -> c_int {
    // SAFETY: SQLite's default VFS has process lifetime. Our non-default
    // registration is immutable once published and lives for the same period.
    unsafe {
        let base = ffi::sqlite3_vfs_find(ptr::null());
        if base.is_null() {
            return ffi::SQLITE_CANTOPEN;
        }
        let Some(size) = (*base).szOsFile.checked_add(file::HEADER_BYTES) else {
            return ffi::SQLITE_NOMEM;
        };
        let time64 = if (*base).iVersion >= 2 {
            (*base).xCurrentTimeInt64.map(|_| current_time64 as _)
        } else {
            None
        };
        let vfs = Box::new(ffi::sqlite3_vfs {
            iVersion: if time64.is_some() { 2 } else { 1 },
            szOsFile: size,
            mxPathname: (*base).mxPathname,
            pNext: ptr::null_mut(),
            zName: NAME.as_ptr(),
            pAppData: base.cast(),
            xOpen: Some(file::open),
            xDelete: Some(delete),
            xAccess: Some(access),
            xFullPathname: Some(full_pathname),
            xRandomness: Some(randomness),
            xSleep: Some(sleep),
            xCurrentTime: Some(current_time),
            xGetLastError: (*base).xGetLastError.map(|_| last_error as _),
            xCurrentTimeInt64: time64,
            // The SDK never loads extensions or replaces platform system calls.
            xDlOpen: None,
            xDlError: None,
            xDlSym: None,
            xDlClose: None,
            xSetSystemCall: None,
            xGetSystemCall: None,
            xNextSystemCall: None,
        });
        let vfs = Box::into_raw(vfs);
        let status = ffi::sqlite3_vfs_register(vfs, 0);
        if status != ffi::SQLITE_OK {
            drop(Box::from_raw(vfs));
        }
        status
    }
}

// SQLite passes the registered VFS as the first parameter. Forward the
// original VFS pointer so the platform receives its own private state.
macro_rules! forward {
    ($name:ident, $method:ident, $($arg:ident: $ty:ty),*) => {
        unsafe extern "C" fn $name(vfs: *mut ffi::sqlite3_vfs, $($arg: $ty),*) -> c_int {
            let base = (*vfs).pAppData.cast::<ffi::sqlite3_vfs>();
            ((*base).$method.unwrap_unchecked())(base, $($arg),*)
        }
    }
}
unsafe extern "C" fn delete(
    vfs: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    sync_dir: c_int,
) -> c_int {
    #[cfg(all(test, feature = "nonproduction-replay-harness"))]
    changes::record(|io| io.deletes += 1);
    let base = (*vfs).pAppData.cast::<ffi::sqlite3_vfs>();
    ((*base).xDelete.unwrap_unchecked())(base, name, sync_dir)
}

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
pub(super) mod changes {
    use std::cell::Cell;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct Counts {
        pub writes: u64,
        pub truncates: u64,
        pub syncs: u64,
        pub deletes: u64,
        pub committed: Option<crate::store_internal::mutation::SqliteMutationCapacity>,
    }
    thread_local! {static OBSERVER: Cell<Option<Counts>> = const {Cell::new(None)};}
    pub(super) fn record(f: impl FnOnce(&mut Counts)) {
        OBSERVER.with(|s| {
            if let Some(mut n) = s.get() {
                f(&mut n);
                s.set(Some(n));
            }
        });
    }
    pub(crate) fn observe<T>(operation: impl FnOnce() -> T) -> (T, Counts) {
        OBSERVER.with(|s| {
            assert!(s.replace(Some(Counts::default())).is_none());
        });
        let value = operation();
        let counts = OBSERVER.with(Cell::take).unwrap();
        (value, counts)
    }
}
forward!(access, xAccess, name: *const c_char, flags: c_int, result: *mut c_int);
forward!(full_pathname, xFullPathname, name: *const c_char, size: c_int, out: *mut c_char);
forward!(randomness, xRandomness, size: c_int, out: *mut c_char);
forward!(sleep, xSleep, microseconds: c_int);
forward!(current_time, xCurrentTime, out: *mut f64);
forward!(current_time64, xCurrentTimeInt64, out: *mut i64);
forward!(last_error, xGetLastError, size: c_int, out: *mut c_char);
