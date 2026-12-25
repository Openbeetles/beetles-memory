use super::super::{path, recovery, SqliteFileIdentity};
use super::STAGE;
use crate::store_internal::error::lock_mutex;
use crate::store_internal::mutation::SqliteMutationCapacity;
use bm_core::{Error, Result};
use rusqlite::{ffi, Connection};
use std::ffi::{c_int, c_void, CStr};
use std::num::NonZeroU64;
use std::ptr;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub(in super::super) struct Meter {
    state: Arc<Mutex<ConnectionState>>,
    allocation_unit: Option<NonZeroU64>,
}

#[derive(Debug, Default)]
struct ConnectionState {
    active: Option<Usage>,
    previous_page_limit: Option<u32>,
    recovery: Option<super::super::recovery::Gate>,
    recovery_error: Option<Error>,
    journal: JournalObservation,
}

#[derive(Debug, Default)]
pub(in super::super) struct JournalObservation {
    pub(in super::super) cold: Option<SqliteFileIdentity>,
    pub(in super::super) recovered_bytes: u64,
}

#[derive(Debug)]
struct Usage {
    allocation_unit: NonZeroU64,
    initial_main: u64,
    available: u64,
    main: u64,
    journal: u64,
    journal_peak: u64,
    allocated_peak: u64,
    #[cfg(test)]
    test: IoTrace,
}

#[cfg(test)]
#[derive(Clone, Copy, Default, Debug)]
pub(in super::super) struct IoTrace {
    pub main_writes: usize,
    pub main_shrinks: usize,
    pub main_refused: bool,
    pub journal_refused: bool,
    pub exit_after_main_write: bool,
}

impl Meter {
    pub(in super::super) fn for_connection(db: &Connection) -> Result<Self> {
        let mut file: *mut ffi::sqlite3_file = ptr::null_mut();
        // SAFETY: the caller owns this connection and its live main file.
        // Only our own vtable identifies the allocation as a WrappedFile.
        unsafe {
            let rc = ffi::sqlite3_file_control(
                db.handle(),
                c"main".as_ptr(),
                ffi::SQLITE_FCNTL_FILE_POINTER,
                ptr::from_mut(&mut file).cast(),
            );
            if rc != ffi::SQLITE_OK {
                return Err(Error::storage(STAGE, ffi::Error::new(rc)));
            }
            if file.is_null() || !ptr::eq((*file).pMethods, &METHODS) {
                return Err(Error::config(STAGE, "SQLite writer has no storage meter"));
            }
            Ok((*file.cast::<WrappedFile>()).meter.clone())
        }
    }

    pub(in super::super) fn allow_recovery(
        &self,
        gate: super::super::recovery::Gate,
    ) -> Result<()> {
        lock_mutex(&self.state, STAGE, "sqlite_meter_lock_poisoned")?.recovery = Some(gate);
        Ok(())
    }
    pub(in super::super) fn end_recovery(&self) -> Result<JournalObservation> {
        let mut s = lock_mutex(&self.state, STAGE, "sqlite_meter_lock_poisoned")?;
        s.recovery = None;
        match s.recovery_error.take() {
            Some(e) => Err(e),
            None => Ok(std::mem::take(&mut s.journal)),
        }
    }

    pub(in super::super) fn allocation_unit(&self) -> Result<NonZeroU64> {
        self.allocation_unit.ok_or_else(|| {
            Error::config(
                crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE,
                "SQLite filesystem allocation unit unavailable",
            )
        })
    }

    pub(in super::super) fn remember_page_limit(&self, previous: u32) -> Result<()> {
        lock_mutex(&self.state, STAGE, "sqlite_meter_lock_poisoned")?
            .previous_page_limit
            .get_or_insert(previous);
        Ok(())
    }

    pub(in super::super) fn restore_page_limit(&self, db: &Connection) -> rusqlite::Result<()> {
        // PRAGMA may acquire a filesystem lock. Release the meter mutex
        // before re-entering SQLite; retain the original ceiling on BUSY.
        let prior = self
            .state
            .lock()
            .map_err(|_| {
                rusqlite::Error::SqliteFailure(
                    ffi::Error::new(ffi::SQLITE_MISUSE),
                    Some("sqlite meter lock poisoned".to_string()),
                )
            })?
            .previous_page_limit;
        if let Some(prior) = prior {
            db.pragma_update(Some("main"), "max_page_count", prior)?;
            self.state
                .lock()
                .map_err(|_| {
                    rusqlite::Error::SqliteFailure(
                        ffi::Error::new(ffi::SQLITE_MISUSE),
                        Some("sqlite meter lock poisoned".to_string()),
                    )
                })?
                .previous_page_limit = None;
        }
        Ok(())
    }

    pub(in super::super) fn begin(
        &self,
        initial_main: u64,
        available: u64,
        allocation_unit: NonZeroU64,
    ) -> Result<()> {
        lock_mutex(&self.state, STAGE, "sqlite_meter_lock_poisoned")?.active = Some(Usage {
            allocation_unit,
            initial_main,
            available,
            main: initial_main,
            journal: 0,
            journal_peak: 0,
            allocated_peak: 0,
            #[cfg(test)]
            test: IoTrace::default(),
        });
        Ok(())
    }

    #[cfg(test)]
    pub(in super::super) fn trace(&self, inspect: impl FnOnce(&mut IoTrace)) {
        inspect(&mut self.state.lock().unwrap().active.as_mut().unwrap().test);
    }

    pub(in super::super) fn disarm(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.active.take();
        }
    }

    pub(in super::super) fn report(&self) -> Result<SqliteMutationCapacity> {
        let usage = lock_mutex(&self.state, STAGE, "sqlite_meter_lock_poisoned")?
            .active
            .take()
            .ok_or_else(|| Error::config_code(STAGE, "sqlite_meter_unarmed"))?;
        let report = SqliteMutationCapacity {
            available_growth_bytes: usage.available,
            rollback_journal_peak_bytes: usage.journal_peak,
            allocation_unit_bytes: usage.allocation_unit.get(),
            peak_allocated_growth_bytes: usage.allocated_peak,
            main_growth_bytes: usage.main.saturating_sub(usage.initial_main),
        };
        #[cfg(all(test, feature = "nonproduction-replay-harness"))]
        super::changes::record(|changes| changes.committed = Some(report));
        Ok(report)
    }
}

// SQLite allocates szOsFile bytes aligned for its native handles. The
// native object follows our header and always receives its own pointer and
// unmodified methods table, including during rollback and close.
#[repr(C, align(8))]
struct WrappedFile {
    base: ffi::sqlite3_file,
    native: *mut ffi::sqlite3_file,
    meter: Meter,
    journal: bool,
}

pub(super) const HEADER_BYTES: c_int = std::mem::size_of::<WrappedFile>() as c_int;

// SQLite supplies the live owning main handle for MAIN_JOURNAL. The pager
// holds SHARED for its read probe, EXCLUSIVE for playback, and the writer
// lock for CREATE at the first dirty page of a new transaction.
unsafe fn admit_journal(
    meter: &Meter,
    name: ffi::sqlite3_filename,
    native: *mut ffi::sqlite3_file,
    flags: c_int,
) -> Result<()> {
    let main = (*ffi::sqlite3_database_file_object(name).cast::<WrappedFile>()).native;
    let mut state = lock_mutex(&meter.state, STAGE, "sqlite_meter_lock_poisoned")?;
    if flags & ffi::SQLITE_OPEN_CREATE == 0 && flags & ffi::SQLITE_OPEN_READWRITE != 0 {
        let gate = state.recovery.as_ref().ok_or_else(|| {
            Error::config_code(
                "sqlite_store_recovery_required",
                "unadmitted_rollback_journal",
            )
        })?;
        state.journal.recovered_bytes =
            recovery::authenticate(gate, main, native, meter.allocation_unit()?.get())?;
        return Ok(());
    }

    let filename = CStr::from_ptr(name);
    #[cfg(unix)]
    let filename = {
        use std::os::unix::ffi::OsStrExt;
        std::path::Path::new(std::ffi::OsStr::from_bytes(filename.to_bytes()))
    };
    #[cfg(not(unix))]
    let filename =
        std::path::Path::new(filename.to_str().map_err(|_| {
            Error::config_code("sqlite_store_open_preflight", "invalid_journal_path")
        })?);
    let identity = path::sqlite_journal_identity(filename)?
        .ok_or_else(|| Error::config_code("sqlite_store_open_preflight", "journal_path_changed"))?;
    let cold = recovery::probe_journal(main, native, identity.length)?;
    if flags & ffi::SQLITE_OPEN_CREATE == 0 {
        if cold {
            state.journal.cold = Some(identity);
        }
        return Ok(());
    }
    if !cold {
        return Err(Error::config_code(
            "sqlite_store_recovery_required",
            "unadmitted_rollback_journal",
        ));
    }
    if identity.length > 0 {
        recovery::require_journal_identity(&identity)?;
        // SQLite is starting a real write. Start its new segment at zero so
        // an interruption of a shorter write cannot leave old frames at EOF.
        let rc = ((*(*native).pMethods).xTruncate.unwrap_unchecked())(native, 0);
        if rc != ffi::SQLITE_OK {
            return Err(Error::storage("sqlite_store_pager", ffi::Error::new(rc)));
        }
        #[cfg(all(test, feature = "nonproduction-replay-harness"))]
        super::changes::record(|io| io.truncates += 1);
    }
    Ok(())
}

pub(super) unsafe extern "C" fn open(
    vfs: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    (*file).pMethods = ptr::null();
    let journal = flags & ffi::SQLITE_OPEN_MAIN_JOURNAL != 0;
    let mut meter = if journal && !name.is_null() {
        // SQLite explicitly supplies the owning main sqlite3_file for a
        // MAIN_JOURNAL VFS filename. This binds the two extents across
        // paths, threads and independent connections without a registry.
        let main = ffi::sqlite3_database_file_object(name);
        if main.is_null() || !ptr::eq((*main).pMethods, &METHODS) {
            return ffi::SQLITE_CANTOPEN;
        }
        (*main.cast::<WrappedFile>()).meter.clone()
    } else if flags & ffi::SQLITE_OPEN_MAIN_DB != 0 && !name.is_null() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            match super::vacuum::candidate(CStr::from_ptr(name)) {
                Err(()) => return ffi::SQLITE_CANTOPEN,
                Ok(Some(meter)) => meter,
                Ok(None) => Meter::default(),
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        Meter::default()
    } else {
        // The Store admits a single rollback database with in-memory temp
        // tables and statement journals. Never open an unaccounted disk file.
        return ffi::SQLITE_CANTOPEN;
    };
    let base = (*vfs).pAppData.cast::<ffi::sqlite3_vfs>();
    let native = file
        .cast::<WrappedFile>()
        .add(1)
        .cast::<ffi::sqlite3_file>();
    ptr::write_bytes(native.cast::<u8>(), 0, (*base).szOsFile as usize);
    let open_flags = if journal {
        flags | ffi::SQLITE_OPEN_NOFOLLOW
    } else {
        let Ok(state) = meter.state.lock() else {
            return ffi::SQLITE_CANTOPEN;
        };
        if state.active.is_some() {
            (flags | ffi::SQLITE_OPEN_NOFOLLOW) & !ffi::SQLITE_OPEN_CREATE
        } else {
            flags
        }
    };
    let rc = ((*base).xOpen.unwrap_unchecked())(base, name, native, open_flags, out_flags);
    if rc != ffi::SQLITE_OK {
        if !(*native).pMethods.is_null() {
            ((*(*native).pMethods).xClose.unwrap_unchecked())(native);
        }
        return rc;
    }
    if journal {
        if let Err(error) = admit_journal(&meter, name, native, flags) {
            if let Ok(mut state) = meter.state.lock() {
                state.recovery_error = Some(error);
            }
            ((*(*native).pMethods).xClose.unwrap_unchecked())(native);
            return ffi::SQLITE_IOERR;
        }
    }
    if !journal {
        meter.allocation_unit = super::allocation::unit(CStr::from_ptr(name));
    }
    file.cast::<WrappedFile>().write(WrappedFile {
        base: ffi::sqlite3_file { pMethods: &METHODS },
        native,
        meter,
        journal,
    });
    ffi::SQLITE_OK
}

unsafe extern "C" fn close(file: *mut ffi::sqlite3_file) -> c_int {
    let wrapper = file.cast::<WrappedFile>();
    let native = (*wrapper).native;
    let rc = ((*(*native).pMethods).xClose.unwrap_unchecked())(native);
    ptr::drop_in_place(wrapper);
    (*file).pMethods = ptr::null();
    rc
}

// Shrinks and original-page rewrites are always available to SQLite's
// rollback. Update lengths only after a successful native operation.
fn change_extent(
    file: &WrappedFile,
    end: u64,
    truncate: bool,
    operation: impl FnOnce() -> c_int,
) -> c_int {
    let Ok(mut guard) = file.meter.state.lock() else {
        return if truncate {
            ffi::SQLITE_IOERR_TRUNCATE
        } else {
            ffi::SQLITE_IOERR_WRITE
        };
    };
    let Some(usage) = guard.active.as_mut() else {
        return operation();
    };
    let prior = if file.journal {
        usage.journal
    } else {
        usage.main
    };
    let next = if truncate { end } else { end.max(prior) };
    let (main, journal) = if file.journal {
        (usage.main, next)
    } else {
        (next, usage.journal)
    };
    let unit = usage.allocation_unit.get();
    let allocated = main
        .div_ceil(unit)
        .saturating_sub(usage.initial_main.div_ceil(unit))
        .saturating_add(journal.div_ceil(unit))
        .saturating_mul(unit);
    // Each file consumes a whole final filesystem allocation unit. Main
    // blocks present at admission and in-place rewrites carry no growth.
    if next > prior && allocated > usage.available {
        #[cfg(test)]
        if file.journal {
            usage.test.journal_refused = true;
        } else {
            usage.test.main_refused = true;
        }
        return ffi::SQLITE_FULL;
    }
    let rc = operation();
    if rc == ffi::SQLITE_OK {
        usage.main = main;
        usage.journal = journal;
        usage.journal_peak = usage.journal_peak.max(journal);
        usage.allocated_peak = usage.allocated_peak.max(allocated);
        #[cfg(test)]
        if !file.journal {
            if truncate {
                usage.test.main_shrinks += usize::from(next < prior);
            } else {
                usage.test.main_writes += 1;
                if usage.test.exit_after_main_write {
                    std::process::exit(73);
                }
            }
        }
    }
    rc
}

unsafe extern "C" fn write(
    file: *mut ffi::sqlite3_file,
    bytes: *const c_void,
    len: c_int,
    offset: i64,
) -> c_int {
    let file = &*file.cast::<WrappedFile>();
    #[cfg(all(test, feature = "nonproduction-replay-harness"))]
    super::changes::record(|io| io.writes += 1);
    if len < 0 || offset < 0 {
        return ffi::SQLITE_IOERR_WRITE;
    }
    let end = offset as u64 + len as u64;
    change_extent(file, end, false, || {
        ((*(*file.native).pMethods).xWrite.unwrap_unchecked())(file.native, bytes, len, offset)
    })
}

unsafe extern "C" fn truncate(file: *mut ffi::sqlite3_file, size: i64) -> c_int {
    let file = &*file.cast::<WrappedFile>();
    #[cfg(all(test, feature = "nonproduction-replay-harness"))]
    super::changes::record(|io| io.truncates += 1);
    if size < 0 {
        return ffi::SQLITE_IOERR_TRUNCATE;
    }
    change_extent(file, size as u64, true, || {
        ((*(*file.native).pMethods).xTruncate.unwrap_unchecked())(file.native, size)
    })
}

unsafe extern "C" fn file_control(
    file: *mut ffi::sqlite3_file,
    op: c_int,
    arg: *mut c_void,
) -> c_int {
    if matches!(
        op,
        ffi::SQLITE_FCNTL_SIZE_HINT | ffi::SQLITE_FCNTL_CHUNK_SIZE
    ) {
        // These optional optimizations can extend the underlying file
        // independently of xWrite/xTruncate. Use exact-length native writes.
        return ffi::SQLITE_OK;
    }
    let native = (*file.cast::<WrappedFile>()).native;
    ((*(*native).pMethods).xFileControl.unwrap_unchecked())(native, op, arg)
}

// The mandatory version-1 methods preserve native I/O and locking.
// WAL shared memory and memory mapping are outside this rollback-only VFS.
macro_rules! forward {
    ($name:ident, $method:ident $(, $arg:ident: $ty:ty)*) => {
        unsafe extern "C" fn $name(file: *mut ffi::sqlite3_file $(, $arg: $ty)*) -> c_int {
            let native = (*file.cast::<WrappedFile>()).native;
            ((*(*native).pMethods).$method.unwrap_unchecked())(native $(, $arg)*)
        }
    }
}
forward!(read, xRead, bytes: *mut c_void, size: c_int, offset: i64);
unsafe extern "C" fn sync(file: *mut ffi::sqlite3_file, flags: c_int) -> c_int {
    #[cfg(all(test, feature = "nonproduction-replay-harness"))]
    super::changes::record(|io| io.syncs += 1);
    let native = (*file.cast::<WrappedFile>()).native;
    ((*(*native).pMethods).xSync.unwrap_unchecked())(native, flags)
}
forward!(size, xFileSize, out: *mut i64);
forward!(lock, xLock, level: c_int);
forward!(unlock, xUnlock, level: c_int);
forward!(reserved_lock, xCheckReservedLock, out: *mut c_int);
forward!(characteristics, xDeviceCharacteristics);

unsafe extern "C" fn sector_size(file: *mut ffi::sqlite3_file) -> c_int {
    let native = (*file.cast::<WrappedFile>()).native;
    // SQLite's platform VFS may omit xSectorSize. Match the bundled
    // sqlite3OsSectorSize fallback in that case.
    (*(*native).pMethods)
        .xSectorSize
        .map_or(4096, |get| get(native))
}

static METHODS: ffi::sqlite3_io_methods = ffi::sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(close),
    xRead: Some(read),
    xWrite: Some(write),
    xTruncate: Some(truncate),
    xSync: Some(sync),
    xFileSize: Some(size),
    xLock: Some(lock),
    xUnlock: Some(unlock),
    xCheckReservedLock: Some(reserved_lock),
    xFileControl: Some(file_control),
    xSectorSize: Some(sector_size),
    xDeviceCharacteristics: Some(characteristics),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: None,
    xUnfetch: None,
};
