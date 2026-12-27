//! Same-volume private staging keeps incomplete archives and databases out of destination paths.

use std::fs;
use std::path::{Path, PathBuf};

use bm_core::{Error, Result};

use crate::storage::sqlite::capacity::sidecar_path;

const STAGING_STAGE: &str = "memory_space_archive_staging";

pub(crate) fn validate_archive_destination_preflight(path: &Path) -> Result<()> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err(Error::config_code(
            STAGING_STAGE,
            "absolute_file_path_required",
        ));
    }
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(STAGING_STAGE, e)),
        Ok(_) => return Err(Error::conflict(STAGING_STAGE, "destination already exists")),
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = sidecar_path(path, suffix);
        match fs::symlink_metadata(&sidecar) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::io(STAGING_STAGE, e)),
            Ok(_) => {
                return Err(Error::conflict(
                    STAGING_STAGE,
                    format!("destination has lingering sqlite sidecar {suffix}"),
                ));
            }
        }
    }
    Ok(())
}

pub(super) struct Staging {
    directory: PathBuf,
    lease: Option<fs::File>,
    destination: PathBuf,
}

impl Staging {
    pub(super) fn new(destination: &Path) -> Result<Self> {
        validate_archive_destination_preflight(destination)?;
        Self::beside(destination)
    }

    pub(super) fn beside(destination: &Path) -> Result<Self> {
        let directory = super::staging_lease::directory_for(destination)
            .map_err(|e| Error::io(STAGING_STAGE, e))?;
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&directory)
        };
        #[cfg(windows)]
        let created = super::private_dir_windows::create(&directory);
        #[cfg(not(any(windows, unix)))]
        let created = Err(std::io::Error::other("private directory unavailable"));
        let lease = match created {
            Ok(()) => {
                super::staging_lease::create(&directory).map_err(|e| Error::io(STAGING_STAGE, e))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let file = super::staging_lease::acquire_orphan(&directory)
                    .map_err(|e| Error::io(STAGING_STAGE, e))?
                    .ok_or_else(|| {
                        Error::conflict(
                            STAGING_STAGE,
                            "destination workspace is busy or unrecognized",
                        )
                    })?;
                if !super::staging_lease::clear_payload(&directory)
                    .map_err(|e| Error::io(STAGING_STAGE, e))?
                {
                    return Err(Error::conflict(
                        STAGING_STAGE,
                        "destination workspace contains unrecognized files",
                    ));
                }
                file
            }
            Err(e) => return Err(Error::io(STAGING_STAGE, e)),
        };
        Ok(Self {
            directory,
            lease: Some(lease),
            destination: destination.to_owned(),
        })
    }

    pub(crate) fn reclaim(destination: &Path) -> Result<()> {
        let directory = super::staging_lease::directory_for(destination)
            .map_err(|e| Error::io(STAGING_STAGE, e))?;
        let lease = match super::staging_lease::acquire_orphan(&directory) {
            Ok(lease) => lease,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::io(STAGING_STAGE, e)),
        };
        if let Some(lease) = lease {
            super::staging_lease::release(&directory, lease)
                .map_err(|e| Error::io(STAGING_STAGE, e))?;
        }
        Ok(())
    }

    pub(super) fn workspace(&self) -> &Path {
        &self.directory
    }

    pub(super) fn payload(&self) -> PathBuf {
        self.directory.join("payload")
    }

    pub(super) fn create_archive(&self) -> Result<fs::File> {
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(self.payload())
            .map_err(|e| Error::io(STAGING_STAGE, e))
    }

    pub(super) fn seal_database(&self) -> Result<()> {
        let payload = self.payload();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&payload, fs::Permissions::from_mode(0o600))
                .map_err(|e| Error::io("memory_space_archive_seal", e))?;
        }
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(payload)
            .and_then(|file| file.sync_all())
            .map_err(|e| Error::io("memory_space_archive_seal", e))
    }

    pub(super) fn publish(&self) -> Result<()> {
        fs::hard_link(self.payload(), &self.destination)
            .map_err(|e| Error::io("memory_space_archive_publish", e))
    }

    #[cfg(test)]
    pub(super) fn abandon_without_cleanup(mut self) -> PathBuf {
        let _ = self.lease.take();
        self.directory.clone()
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            let _ = super::staging_lease::release(&self.directory, lease);
        }
    }
}

pub(crate) fn reclaim_workspace_for(destination: &Path) -> Result<()> {
    Staging::reclaim(destination)
}
