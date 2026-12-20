//! A SQLite pager lock only covers one inode. Keep a separate, permanent
//! rendezvous file across replacement, including while SQLite is closed.
use super::*;
use std::fs::{File, TryLockError};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const STAGE: &str = "sqlite_store_maintenance";

#[derive(Clone, Debug)]
pub(in crate::store_internal) struct Lease(pub(super) Arc<File>);

impl Lease {
    fn wait(file: &File, exclusive: bool, timeout: Duration, started: Instant) -> Result<()> {
        loop {
            match if exclusive {
                file.try_lock()
            } else {
                file.try_lock_shared()
            } {
                Ok(()) => return Ok(()),
                Err(TryLockError::Error(e)) => return Err(Error::io(STAGE, e)),
                Err(TryLockError::WouldBlock) => {
                    let remaining = timeout.saturating_sub(started.elapsed());
                    if remaining.is_zero() {
                        return Err(Error::conflict(STAGE, "sqlite_maintenance_busy"));
                    }
                    std::thread::sleep(remaining.min(Duration::from_millis(10)));
                }
            }
        }
    }

    fn take(path: &Path, exclusive: bool, timeout: Duration, mount: bool) -> Result<Self> {
        let started = Instant::now();
        let lock_path = recovery::sidecar(path, ".bm-lock");
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .mode(0o600);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = match options.write(exclusive).open(&lock_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // No rendezvous file exists for a foreign or copied store.
                // Hold the parent until opening the first stable lease. A
                // read-only probe must never leave artifacts on invalid input.
                #[cfg(unix)]
                let bootstrap = {
                    let parent = lock_path.parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or(Path::new("."));
                    let dir = File::open(parent).map_err(|e| Error::io(STAGE, e))?;
                    Self::wait(&dir, exclusive || mount, timeout, started)?;
                    dir
                };
                if matches!(std::fs::symlink_metadata(&lock_path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                    #[cfg(unix)]
                    if !exclusive && !mount {
                        return Ok(Self(Arc::new(bootstrap)));
                    }
                    if let Some(existing) = admission::ExistingDatabase::inspect(path)? {
                        validate_store_format(&checked_header(path, &existing.main)?)?;
                    } else if !mount {
                        return Err(Error::config_code(STAGE, "missing_store"));
                    }
                }
                options.write(true).create(true).open(&lock_path)
            }
            result => result,
        }
        .map_err(|e| Error::io(STAGE, e))?;
        let identity = path::sqlite_file_identity_from_open_file(&lock_path, &file)?;
        Self::wait(&file, exclusive, timeout, started)?;
        if !sqlite_file_identity(&lock_path)?.is_some_and(|i| i.same_file_object(&identity)) {
            return Err(Error::config_code(STAGE, "maintenance_lock_replaced"));
        }
        Ok(Self(Arc::new(file)))
    }

    pub(super) fn shared(path: &Path, timeout: Duration) -> Result<Self> {
        let lease = Self::take(path, false, timeout, false)?;
        if lease.pending()? {
            return Err(Error::config_code(STAGE, "pending_sqlite_maintenance"));
        }
        Ok(lease)
    }

    pub(super) fn exclusive(path: &Path, timeout: Duration) -> Result<Self> {
        Self::take(path, true, timeout, false)
    }

    pub(super) fn pending(&self) -> Result<bool> {
        let meta = self.0.metadata().map_err(|e| Error::io(STAGE, e))?;
        Ok(meta.is_file() && meta.len() != 0)
    }

    pub(super) fn mount(
        path: &Path,
        config: &StoreBackendConfig,
        preflight: &StoreOpenPreflight,
    ) -> Result<Self> {
        let start = Instant::now();
        let remaining = || config.lock_timeout.saturating_sub(start.elapsed());
        let lease = Self::take(path, false, remaining(), true)?;
        if !lease.pending()? {
            return Ok(lease);
        }
        drop(lease);
        {
            let maintenance = Self::exclusive(path, remaining())?;
            compact::recover(&maintenance, path, config, preflight)?;
        }
        Self::shared(path, remaining())
    }
}
