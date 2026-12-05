//! ESP-IDF VFS & LittleFS (`CONFIG_LITTLEFS_SPIFFS_COMPAT`) safe filesystem primitives.
//!
//! Single source of truth shared by `CompactEspStore` (`target-esp`), `EmbeddedRedoWal`, and
//! `EmbeddedFlashStore` (`not(target-esp)`):
//! 1. Never invokes `std::fs::create_dir_all` (which recurses onto the ESP-IDF VFS mount root
//!    such as `/storage`, where `mkdir` returns non-`NotFound` and `stat` returns `ENOENT`).
//!    Instead creates directories top-down starting below the VFS mount prefix.
//! 2. Ensures parent directories idempotently right before every `open(O_CREAT)` / `rename`,
//!    surviving `CONFIG_LITTLEFS_SPIFFS_COMPAT=y` auto-removal (`rmdirs`) of empty directories.
//! 3. Avoids blind `unlink` on non-existent files so startup staging cleanup never triggers
//!    `rmdirs` on a freshly created empty `/storage/bm` directory.
//! 4. Treats `NotFound` on lane `read_dir` as an empty directory, and attaches exact
//!    `op(path)` context to every `Error::Io` without altering `bm_core::Error` variant shapes.

#[cfg(not(target_os = "espidf"))]
use std::fs::OpenOptions;
use std::fs::{self, File};
#[cfg(not(target_os = "espidf"))]
use std::io::Write;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use bm_core::{Error, Result};

use crate::store_budget_error;

#[cold]
#[inline(never)]
pub(crate) fn io_path_err(
    stage: &'static str,
    op: &'static str,
    path: &Path,
    err: io::Error,
) -> Error {
    let kind = err.kind();
    let msg = match err.raw_os_error() {
        Some(code) => format!("{op}({}): {err} [errno={code}]", path.display()),
        None => format!("{op}({}): {err}", path.display()),
    };
    Error::io(stage, io::Error::new(kind, msg))
}

#[cold]
#[inline(never)]
pub(crate) fn io_rename_err(stage: &'static str, src: &Path, dst: &Path, err: io::Error) -> Error {
    let kind = err.kind();
    let msg = match err.raw_os_error() {
        Some(code) => format!(
            "rename({} -> {}): {err} [errno={code}]",
            src.display(),
            dst.display()
        ),
        None => format!("rename({} -> {}): {err}", src.display(), dst.display()),
    };
    Error::io(stage, io::Error::new(kind, msg))
}

pub(crate) fn normalize_vfs_path(path: &Path) -> PathBuf {
    path.components().collect()
}

pub(crate) fn ensure_vfs_dir(dir: &Path, stage: &'static str) -> Result<()> {
    let dir = normalize_vfs_path(dir);
    let total_normal = dir
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    let mut cur = PathBuf::new();
    let mut normal_depth = 0usize;
    for comp in dir.components() {
        cur.push(comp);
        if !matches!(comp, Component::Normal(_)) {
            continue;
        }
        normal_depth += 1;
        // Skip probing/creating depth-1 VFS mountpoint (e.g. `/storage` on ESP-IDF).
        if normal_depth == 1 && total_normal > 1 {
            continue;
        }
        if cur.is_dir() {
            continue;
        }
        match fs::create_dir(&cur) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && !cur.is_file() => {}
            #[cfg(not(target_os = "espidf"))]
            Err(e) if normal_depth == 2 && e.kind() == io::ErrorKind::NotFound => {
                if let Some(top) = cur.parent() {
                    let _ = fs::create_dir(top);
                }
                match fs::create_dir(&cur) {
                    Ok(()) => {}
                    Err(e2) if e2.kind() == io::ErrorKind::AlreadyExists && !cur.is_file() => {}
                    Err(e2) => return Err(io_path_err(stage, "create_dir", &cur, e2)),
                }
            }
            Err(e) => return Err(io_path_err(stage, "create_dir", &cur, e)),
        }
    }
    Ok(())
}

pub(crate) fn ensure_parent_vfs_dir(file_path: &Path, stage: &'static str) -> Result<()> {
    if let Some(parent) = file_path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_vfs_dir(parent, stage)?;
        }
    }
    Ok(())
}

pub(crate) fn remove_vfs_file_if_present(path: &Path, stage: &'static str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_path_err(stage, "remove_file", path, e)),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_path_err(stage, "stat_before_remove", path, e)),
    }
}

pub(crate) fn read_vfs_dir_optional(
    dir: &Path,
    stage: &'static str,
) -> Result<Option<fs::ReadDir>> {
    match fs::read_dir(dir) {
        Ok(entries) => Ok(Some(entries)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_path_err(stage, "read_dir", dir, e)),
    }
}

pub(crate) fn read_vfs_file_bounded(
    path: &Path,
    max_bytes: usize,
    stage: &'static str,
) -> Result<Option<Vec<u8>>> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_path_err(stage, "open_read", path, e)),
    };
    let mut out = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|e| io_path_err(stage, "read", path, e))?;
        if n == 0 {
            break;
        }
        if n > max_bytes.saturating_sub(out.len()) {
            return Err(store_budget_error(format!(
                "{stage} file {} exceeds max bytes {max_bytes}",
                path.display()
            )));
        }
        let next = out.len() + n;
        if next > out.capacity() {
            let capacity = next.max(out.capacity().saturating_mul(2)).min(max_bytes);
            out.try_reserve_exact(capacity - out.len())
                .map_err(|_| store_budget_error("VFS read allocation unavailable"))?;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(Some(out))
}

pub(crate) fn write_vfs_file_durable(
    path: &Path,
    data: &[u8],
    fsync: bool,
    stage: &'static str,
) -> Result<()> {
    ensure_parent_vfs_dir(path, stage)?;
    #[cfg(target_os = "espidf")]
    {
        c_stdio_io::write_with_mode(path, data, b"wb\0", "fopen_wb", "fwrite", fsync, stage)
    }
    #[cfg(not(target_os = "espidf"))]
    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|e| io_path_err(stage, "open_write", path, e))?;
        file.write_all(data)
            .map_err(|e| io_path_err(stage, "write_all", path, e))?;
        if fsync {
            file.sync_all()
                .map_err(|e| io_path_err(stage, "fsync", path, e))?;
        }
        Ok(())
    }
}

pub(crate) fn append_vfs_file_durable(
    path: &Path,
    data: &[u8],
    fsync: bool,
    stage: &'static str,
) -> Result<()> {
    ensure_parent_vfs_dir(path, stage)?;
    #[cfg(target_os = "espidf")]
    {
        c_stdio_io::write_with_mode(
            path,
            data,
            b"ab\0",
            "fopen_ab",
            "fwrite_append",
            fsync,
            stage,
        )
    }
    #[cfg(not(target_os = "espidf"))]
    {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| io_path_err(stage, "open_append", path, e))?;
        file.write_all(data)
            .map_err(|e| io_path_err(stage, "write_append", path, e))?;
        if fsync {
            file.sync_all()
                .map_err(|e| io_path_err(stage, "fsync", path, e))?;
        }
        Ok(())
    }
}

/// Standard C stdio (`fopen` `"wb"` / `"ab"`) write/append path for `target_os = "espidf"`.
///
/// ESP-IDF v6.x (Picolibc) defines `O_CREAT=0x0040`, `O_TRUNC=0x0200`, `O_APPEND=0x0400`, whereas
/// Rust's `libc` for `espidf` hardcodes legacy Newlib values (`O_CREAT=0x0200`, `O_TRUNC=0x0400`,
/// `O_APPEND=0x0008`), causing `std::fs::OpenOptions` to omit `O_CREAT` and mis-map `O_APPEND`.
/// Calling ESP-IDF's own C `fopen("wb" / "ab")` resolves the exact C-library `O_*` flags natively.
#[cfg(any(target_os = "espidf", test))]
mod c_stdio_io {
    use core::ffi::{c_char, c_int, c_void};
    use std::ffi::CString;
    use std::io;
    use std::path::Path;

    use bm_core::Result;

    use super::io_path_err;

    extern "C" {
        fn fopen(pathname: *const c_char, mode: *const c_char) -> *mut c_void;
        fn fwrite(ptr: *const c_void, size: usize, nmemb: usize, stream: *mut c_void) -> usize;
        fn fflush(stream: *mut c_void) -> c_int;
        fn fileno(stream: *mut c_void) -> c_int;
        fn fsync(fd: c_int) -> c_int;
        fn fclose(stream: *mut c_void) -> c_int;
    }

    struct CStreamGuard(*mut c_void);

    impl Drop for CStreamGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = fclose(self.0);
                }
            }
        }
    }

    fn path_to_cstring(path: &Path, op: &'static str, stage: &'static str) -> Result<CString> {
        #[cfg(unix)]
        let bytes = {
            use std::os::unix::ffi::OsStrExt;
            path.as_os_str().as_bytes()
        };
        #[cfg(not(unix))]
        let bytes = path
            .to_str()
            .ok_or_else(|| {
                io_path_err(
                    stage,
                    op,
                    path,
                    io::Error::new(io::ErrorKind::InvalidInput, "non-UTF8 VFS path"),
                )
            })?
            .as_bytes();

        CString::new(bytes).map_err(|_| {
            io_path_err(
                stage,
                op,
                path,
                io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in VFS path"),
            )
        })
    }

    pub(super) fn write_with_mode(
        path: &Path,
        data: &[u8],
        mode: &[u8; 3],
        open_op: &'static str,
        write_op: &'static str,
        sync: bool,
        stage: &'static str,
    ) -> Result<()> {
        let c_path = path_to_cstring(path, open_op, stage)?;
        let raw_fp = unsafe { fopen(c_path.as_ptr(), mode.as_ptr().cast::<c_char>()) };
        if raw_fp.is_null() {
            return Err(io_path_err(
                stage,
                open_op,
                path,
                io::Error::last_os_error(),
            ));
        }
        let mut guard = CStreamGuard(raw_fp);

        let mut offset = 0usize;
        while offset < data.len() {
            let remaining = data.len() - offset;
            let written = unsafe {
                fwrite(
                    data[offset..].as_ptr().cast::<c_void>(),
                    1,
                    remaining,
                    guard.0,
                )
            };
            if written == 0 {
                return Err(io_path_err(
                    stage,
                    write_op,
                    path,
                    io::Error::last_os_error(),
                ));
            }
            offset += written;
        }

        if unsafe { fflush(guard.0) } != 0 {
            return Err(io_path_err(
                stage,
                "fflush",
                path,
                io::Error::last_os_error(),
            ));
        }

        if sync {
            let fd = unsafe { fileno(guard.0) };
            if fd < 0 {
                return Err(io_path_err(
                    stage,
                    "fileno",
                    path,
                    io::Error::last_os_error(),
                ));
            }
            if unsafe { fsync(fd) } != 0 {
                return Err(io_path_err(
                    stage,
                    "fsync",
                    path,
                    io::Error::last_os_error(),
                ));
            }
        }

        let fp = core::mem::replace(&mut guard.0, core::ptr::null_mut());
        if unsafe { fclose(fp) } != 0 {
            return Err(io_path_err(
                stage,
                "fclose",
                path,
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_stdio_wb_and_ab_roundtrip_truncate_append_and_report_open_errors() {
        let dir = std::env::temp_dir().join(format!(
            "bm-c-stdio-vfs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mf.t");

        c_stdio_io::write_with_mode(
            &file,
            b"initial-long-payload",
            b"wb\0",
            "fopen_wb",
            "fwrite",
            true,
            "test",
        )
        .unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"initial-long-payload");

        // Overwrite with shorter payload must truncate cleanly via `"wb"`.
        c_stdio_io::write_with_mode(&file, b"short", b"wb\0", "fopen_wb", "fwrite", true, "test")
            .unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"short");

        // Append via `"ab"` must preserve prefix and append suffix.
        c_stdio_io::write_with_mode(
            &file,
            b"-tail",
            b"ab\0",
            "fopen_ab",
            "fwrite_append",
            true,
            "test",
        )
        .unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"short-tail");

        // Directory collision must report `fopen_wb(<path>)` with stage preserved.
        let collide = dir.join("dir_collide");
        fs::create_dir(&collide).unwrap();
        let err = c_stdio_io::write_with_mode(
            &collide,
            b"x",
            b"wb\0",
            "fopen_wb",
            "fwrite",
            true,
            "embedded_store_manifest",
        )
        .unwrap_err();
        assert_eq!(err.stage(), "embedded_store_manifest");
        assert!(err.to_string().contains("fopen_wb("));

        let _ = fs::remove_dir_all(&dir);
    }
}
