//! Injectable relative-path storage I/O port for Embedded store backends.
//!
//! Per `AGENTS.md`, `EmbeddedStorageIo` intentionally omits `: Send` and `: Sync`
//! supertrait bounds so single-threaded embedded callers never need `unsafe impl Send`
//! when borrowing or driving local storage adapters. Cross-thread containers such as
//! [`crate::StoreBackendConfig`] bind `Arc<dyn EmbeddedStorageIo + Send + Sync>` at
//! the ownership boundary.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bm_core::{Error, Result};

use crate::store_internal::embedded_vfs::{
    append_vfs_file_durable, ensure_vfs_dir, io_path_err, io_rename_err, normalize_vfs_path,
    read_vfs_dir_optional, read_vfs_file_bounded, remove_vfs_file_if_present,
    write_vfs_file_durable,
};

/// Facts for a single compact-store file operation on the mounted volume.
/// Both numbers use the accounting domain of the firmware volume probe. The
/// bound includes allocation rounding, metadata, atomic replacement and any
/// transient copy required to persist the file and later retire it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmbeddedFileWriteCost {
    pub available_bytes: u64,
    pub max_additional_bytes: u64,
}

/// Host-injectable storage I/O contract for `StoreBackendKind::Embedded`.
///
/// All relative paths are store-root-relative (`""` for the store root directory itself,
/// `"mf.j"`, `"snap.b"`, `"wal.log"`, `"b/<digest>.b"`, etc.).
pub trait EmbeddedStorageIo {
    /// Observe current allocatable bytes and bound one new durable file.
    /// Generic ESP VFS cannot determine the allocator or its COW/GC overhead.
    /// Adapters with no verified upper bound can still read an existing store.
    fn file_write_cost(&self, _file_bytes: usize) -> Result<Option<EmbeddedFileWriteCost>> {
        Ok(None)
    }

    fn ensure_dir(&self, rel_path: &str) -> Result<()>;

    fn file_exists(&self, rel_path: &str) -> Result<bool>;

    fn read_file_optional(&self, rel_path: &str, max_bytes: usize) -> Result<Option<Vec<u8>>>;

    fn write_file_durable(&self, rel_path: &str, bytes: &[u8], fsync: bool) -> Result<()>;

    fn write_file_atomic(
        &self,
        staging_rel: &str,
        final_rel: &str,
        bytes: &[u8],
        fsync: bool,
    ) -> Result<()>;

    fn append_file_durable(&self, rel_path: &str, bytes: &[u8], fsync: bool) -> Result<()>;

    fn remove_file_if_present(&self, rel_path: &str) -> Result<()>;

    fn list_files_optional(&self, rel_dir: &str) -> Result<Vec<String>>;
}

/// Default VFS-backed [`EmbeddedStorageIo`] using `embedded_vfs` (native C `fopen` on `espidf`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultVfsStorageIo {
    root: PathBuf,
}

impl DefaultVfsStorageIo {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: normalize_vfs_path(&root.into()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn resolve(&self, rel_path: &str) -> PathBuf {
        if rel_path.is_empty() {
            self.root.clone()
        } else {
            self.root.join(rel_path)
        }
    }
}

impl EmbeddedStorageIo for DefaultVfsStorageIo {
    fn ensure_dir(&self, rel_path: &str) -> Result<()> {
        let dir = self.resolve(rel_path);
        ensure_vfs_dir(&dir, "embedded_storage_io")
    }

    fn file_exists(&self, rel_path: &str) -> Result<bool> {
        let path = self.resolve(rel_path);
        match fs::metadata(&path) {
            Ok(meta) => Ok(meta.is_file()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(io_path_err("embedded_storage_io", "metadata", &path, err)),
        }
    }

    fn read_file_optional(&self, rel_path: &str, max_bytes: usize) -> Result<Option<Vec<u8>>> {
        let path = self.resolve(rel_path);
        read_vfs_file_bounded(&path, max_bytes, "embedded_storage_io")
    }

    fn write_file_durable(&self, rel_path: &str, bytes: &[u8], fsync: bool) -> Result<()> {
        let path = self.resolve(rel_path);
        write_vfs_file_durable(&path, bytes, fsync, "embedded_storage_io")
    }

    fn write_file_atomic(
        &self,
        staging_rel: &str,
        final_rel: &str,
        bytes: &[u8],
        fsync: bool,
    ) -> Result<()> {
        let staging = self.resolve(staging_rel);
        let target = self.resolve(final_rel);
        write_vfs_file_durable(&staging, bytes, fsync, "embedded_storage_io")?;
        if let Some(parent) = target.parent() {
            ensure_vfs_dir(parent, "embedded_storage_io")?;
        }
        fs::rename(&staging, &target)
            .map_err(|err| io_rename_err("embedded_storage_io", &staging, &target, err))
    }

    fn append_file_durable(&self, rel_path: &str, bytes: &[u8], fsync: bool) -> Result<()> {
        let path = self.resolve(rel_path);
        append_vfs_file_durable(&path, bytes, fsync, "embedded_storage_io")
    }

    fn remove_file_if_present(&self, rel_path: &str) -> Result<()> {
        let path = self.resolve(rel_path);
        remove_vfs_file_if_present(&path, "embedded_storage_io")
    }

    fn list_files_optional(&self, rel_dir: &str) -> Result<Vec<String>> {
        let dir = self.resolve(rel_dir);
        let Some(entries) = read_vfs_dir_optional(&dir, "embedded_storage_io")? else {
            return Ok(Vec::new());
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|e| io_path_err("embedded_storage_io", "read_dir_entry", &dir, e))?;
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_owned());
            } else {
                return Err(Error::config_code(
                    "embedded_storage_io",
                    "non_utf8_embedded_filename",
                ));
            }
        }
        bm_core::compact_runtime::CompactSortExt::compact_sort(names.as_mut_slice());
        Ok(names)
    }
}

#[derive(Clone)]
pub(crate) struct EmbeddedStorageIoHandle(pub Arc<dyn EmbeddedStorageIo + Send + Sync>);

impl fmt::Debug for EmbeddedStorageIoHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EmbeddedStorageIoHandle(..)")
    }
}

impl PartialEq for EmbeddedStorageIoHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for EmbeddedStorageIoHandle {}
