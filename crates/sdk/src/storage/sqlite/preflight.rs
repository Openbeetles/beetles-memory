//! Unified cross-platform SQLite path, sidecar, and 100-byte header preflight.
//!
//! Shared by online `SqliteBackend::open`, offline maintenance (`verify`/`repair`/`compact`),
//! and read-only SQLite metric event reads so every entry point fails closed before `rusqlite`
//! touches disk or creates `-wal`/`-shm` sidecars.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use bm_core::{Error, Result};

use crate::storage::schema::STORE_SCHEMA_VERSION;
use crate::storage::sqlite::capacity::sidecar_path;
use crate::storage::sqlite::ddl::SQLITE_APPLICATION_ID;
use crate::storage::sqlite::maintenance::remove_file_if_present;

pub(crate) const SQLITE_PREFLIGHT_STAGE: &str = "sqlite_store_open_preflight";
const SQLITE_OPEN_STAGE: &str = "storage_sqlite_open";
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SqlitePreflightMode {
    OnlineOpen,
    OfflineMaintenance,
    MetricSource,
}

#[derive(Clone, Debug)]
pub(crate) struct VerifiedSqliteFile {
    pub(crate) canonical_path: PathBuf,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

#[derive(Clone, Debug)]
pub(crate) enum SqlitePreflightOutcome {
    CreateNew { canonical_path: PathBuf },
    Existing(VerifiedSqliteFile),
}

pub(crate) fn cleanup_sqlite_files(path: &Path) {
    for p in [
        path.to_path_buf(),
        sidecar_path(path, "-wal"),
        sidecar_path(path, "-shm"),
        sidecar_path(path, "-journal"),
    ] {
        let _ = remove_file_if_present(&p, SQLITE_OPEN_STAGE);
    }
}

fn check_sidecars(path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = sidecar_path(path, suffix);
        match fs::symlink_metadata(&sidecar) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(Error::config(
                        SQLITE_PREFLIGHT_STAGE,
                        format!(
                            "SQLite sidecar path {} must not be a symbolic link",
                            sidecar.display()
                        ),
                    ));
                }
                if !meta.file_type().is_file() {
                    return Err(Error::config(
                        SQLITE_PREFLIGHT_STAGE,
                        format!(
                            "SQLite sidecar path {} must be a regular file",
                            sidecar.display()
                        ),
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(Error::io(SQLITE_PREFLIGHT_STAGE, err)),
        }
    }
    Ok(())
}

fn canonicalize_parent_join<'a>(path: &'a Path) -> Result<(&'a Path, &'a std::ffi::OsStr)> {
    let raw_parent = path.parent().ok_or_else(|| {
        Error::config(
            SQLITE_PREFLIGHT_STAGE,
            format!("SQLite database path {} must have a parent", path.display()),
        )
    })?;
    let parent = if raw_parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        raw_parent
    };
    let file_name = path.file_name().ok_or_else(|| {
        Error::config(
            SQLITE_PREFLIGHT_STAGE,
            format!(
                "SQLite database path {} must have a file name",
                path.display()
            ),
        )
    })?;
    Ok((parent, file_name))
}

pub(crate) fn preflight_sqlite_path(
    path: &Path,
    mode: SqlitePreflightMode,
) -> Result<SqlitePreflightOutcome> {
    check_sidecars(path)?;

    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return match mode {
                SqlitePreflightMode::OnlineOpen => {
                    let (parent, file_name) = canonicalize_parent_join(path)?;
                    if !parent.exists() {
                        fs::create_dir_all(parent).map_err(|e| Error::io(SQLITE_OPEN_STAGE, e))?;
                    }
                    let canonical_parent = fs::canonicalize(parent)
                        .map_err(|e| Error::io(SQLITE_PREFLIGHT_STAGE, e))?;
                    Ok(SqlitePreflightOutcome::CreateNew {
                        canonical_path: canonical_parent.join(file_name),
                    })
                }
                SqlitePreflightMode::OfflineMaintenance => Err(Error::config(
                    SQLITE_PREFLIGHT_STAGE,
                    format!("SQLite database path {} does not exist", path.display()),
                )),
                SqlitePreflightMode::MetricSource => Err(Error::config(
                    "runtime_metrics_event_store_root",
                    "SQLite metric source is missing",
                )),
            };
        }
        Err(err) => return Err(Error::storage(SQLITE_PREFLIGHT_STAGE, err)),
    };

    if meta.file_type().is_symlink() {
        return Err(Error::config(
            SQLITE_PREFLIGHT_STAGE,
            format!(
                "SQLite database path {} must not be a symbolic link",
                path.display()
            ),
        ));
    }
    if !meta.file_type().is_file() {
        return Err(Error::config(
            SQLITE_PREFLIGHT_STAGE,
            format!(
                "SQLite database path {} must be a regular file",
                path.display()
            ),
        ));
    }

    let (parent, file_name) = canonicalize_parent_join(path)?;
    let canonical_parent =
        fs::canonicalize(parent).map_err(|e| Error::storage(SQLITE_PREFLIGHT_STAGE, e))?;
    let canonical_path = canonical_parent.join(file_name);

    let mut file =
        File::open(&canonical_path).map_err(|e| Error::storage(SQLITE_PREFLIGHT_STAGE, e))?;
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        let open_meta = file
            .metadata()
            .map_err(|e| Error::storage(SQLITE_PREFLIGHT_STAGE, e))?;
        if open_meta.dev() != meta.dev() || open_meta.ino() != meta.ino() {
            return Err(Error::config(
                SQLITE_PREFLIGHT_STAGE,
                "SQLite database file changed during preflight",
            ));
        }
        (meta.dev(), meta.ino())
    };

    let mut header = [0u8; 100];
    file.read_exact(&mut header).map_err(|_| {
        Error::config(
            SQLITE_PREFLIGHT_STAGE,
            format!(
                "SQLite database file {} is shorter than a valid 100-byte SQLite header",
                path.display()
            ),
        )
    })?;
    if &header[0..16] != SQLITE_MAGIC || !matches!((header[18], header[19]), (1, 1) | (2, 2)) {
        return Err(Error::config(
            SQLITE_PREFLIGHT_STAGE,
            "SQLite header magic or format version is invalid",
        ));
    }

    let user_version = u32::from_be_bytes([header[60], header[61], header[62], header[63]]);
    let app_id = i32::from_be_bytes([header[68], header[69], header[70], header[71]]);
    if app_id != SQLITE_APPLICATION_ID || user_version != STORE_SCHEMA_VERSION {
        return match mode {
            SqlitePreflightMode::OnlineOpen => Err(Error::config_code(
                SQLITE_OPEN_STAGE,
                "unsupported_store_schema_version",
            )),
            SqlitePreflightMode::OfflineMaintenance => Err(Error::config_code(
                "store_schema",
                "unsupported_store_schema_version",
            )),
            SqlitePreflightMode::MetricSource => Err(Error::config(
                SQLITE_PREFLIGHT_STAGE,
                format!(
                    "unsupported SQLite application_id/user_version ({app_id:#x}, v{user_version})"
                ),
            )),
        };
    }

    Ok(SqlitePreflightOutcome::Existing(VerifiedSqliteFile {
        canonical_path,
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
    }))
}

pub(crate) fn preflight_sqlite_existing(
    path: &Path,
    mode: SqlitePreflightMode,
) -> Result<VerifiedSqliteFile> {
    match preflight_sqlite_path(path, mode)? {
        SqlitePreflightOutcome::Existing(verified) => Ok(verified),
        SqlitePreflightOutcome::CreateNew { .. } => Err(Error::config(
            SQLITE_PREFLIGHT_STAGE,
            format!("SQLite database path {} does not exist", path.display()),
        )),
    }
}

pub(crate) fn verify_unchanged_identity(path: &Path, expected: &VerifiedSqliteFile) -> Result<()> {
    let meta = fs::symlink_metadata(path).map_err(|e| Error::storage(SQLITE_PREFLIGHT_STAGE, e))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(Error::config(
            SQLITE_PREFLIGHT_STAGE,
            "SQLite database path changed to non-regular file during read",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.dev() != expected.dev || meta.ino() != expected.ino {
            return Err(Error::config(
                SQLITE_PREFLIGHT_STAGE,
                "SQLite database identity changed during read",
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = expected;
    Ok(())
}
