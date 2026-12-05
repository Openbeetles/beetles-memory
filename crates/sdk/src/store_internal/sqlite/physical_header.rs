use std::path::Path;

use bm_core::{Error, Result};
use rusqlite::{ffi, Connection, OpenFlags};

const STAGE: &str = "sqlite_store_open_preflight";

/// Read the main file without asking the pager to open a WAL or recover a
/// journal. Going through SQLite's VFS also preserves other connections' POSIX
/// locks when this handle closes.
pub(super) fn read(canonical_path: &Path) -> Result<[u8; 100]> {
    let connection = Connection::open_with_flags(
        canonical_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|error| Error::storage(STAGE, error))?;
    let mut header = [0_u8; 100];
    let file = main_file(&connection)?;
    // SAFETY: the private connection outlives its main handle and the read.
    unsafe {
        let read = file
            .as_ref()
            .and_then(|file| file.pMethods.as_ref())
            .and_then(|methods| methods.xRead)
            .ok_or_else(|| Error::config(STAGE, "SQLite VFS cannot read the main file"))?;
        // xRead receives the original VFS handle and the exact output length.
        let status = read(file, header.as_mut_ptr().cast(), header.len() as i32, 0);
        if status != ffi::SQLITE_OK {
            return Err(Error::storage(STAGE, ffi::Error::new(status)));
        }
    }
    Ok(header)
}

/// Read the native lock before interpreting a live writer's provisional file.
/// SQLite makes the authoritative second check while acquiring EXCLUSIVE.
pub(super) fn has_reserved_lock(connection: &Connection) -> Result<bool> {
    let file = main_file(connection)?;
    let mut held = 0;
    // SAFETY: xCheckReservedLock writes one integer through the output pointer;
    // the connection owns `file` for the entire call.
    let rc = unsafe {
        let check = file
            .as_ref()
            .and_then(|f| f.pMethods.as_ref())
            .and_then(|m| m.xCheckReservedLock)
            .ok_or_else(|| Error::config_code(STAGE, "unavailable_sqlite_file_lock"))?;
        check(file, &mut held)
    };
    if rc != ffi::SQLITE_OK {
        return Err(Error::storage(STAGE, ffi::Error::new(rc)));
    }
    Ok(held != 0)
}

fn main_file(connection: &Connection) -> Result<*mut ffi::sqlite3_file> {
    let mut file = std::ptr::null_mut::<ffi::sqlite3_file>();
    // SAFETY: FILE_POINTER writes a borrowed sqlite3_file pointer to this slot.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            connection.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            std::ptr::from_mut(&mut file).cast(),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(Error::storage(STAGE, ffi::Error::new(rc)));
    }
    Ok(file)
}
