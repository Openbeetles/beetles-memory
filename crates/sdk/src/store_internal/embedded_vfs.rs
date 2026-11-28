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

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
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
        out.extend_from_slice(&chunk[..n]);
        if out.len() > max_bytes {
            return Err(store_budget_error(format!(
                "{stage} file {} exceeds max bytes {max_bytes}",
                path.display()
            )));
        }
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

pub(crate) fn append_vfs_file_durable(
    path: &Path,
    data: &[u8],
    fsync: bool,
    stage: &'static str,
) -> Result<()> {
    ensure_parent_vfs_dir(path, stage)?;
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
