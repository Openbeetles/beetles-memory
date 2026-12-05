//! Same-volume private staging keeps incomplete archives and databases out
//! of the destination namespace. Publishing never replaces an existing file.
use bm_core::{Error, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Staging {
    directory: PathBuf,
    lease: Option<fs::File>,
    destination: PathBuf,
}

impl Staging {
    pub(super) fn new(destination: &Path) -> Result<Self> {
        const STAGE: &str = "memory_space_archive_staging";
        if !destination.is_absolute() || destination.file_name().is_none() {
            return Err(Error::config_code(STAGE, "absolute_file_path_required"));
        }
        match fs::symlink_metadata(destination) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io(STAGE, error)),
            Ok(_) => return Err(Error::conflict(STAGE, "destination already exists")),
        }
        Self::beside(destination)
    }

    /// Private work on the destination volume. Mounted restores never publish a file.
    pub(super) fn beside(destination: &Path) -> Result<Self> {
        const STAGE: &str = "memory_space_archive_staging";
        let directory =
            super::staging_lease::directory_for(destination).map_err(|e| Error::io(STAGE, e))?;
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
            Ok(()) => super::staging_lease::create(&directory).map_err(|e| Error::io(STAGE, e))?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let file = super::staging_lease::acquire_orphan(&directory)
                    .map_err(|e| Error::io(STAGE, e))?
                    .ok_or_else(|| {
                        Error::conflict(STAGE, "destination workspace is busy or unrecognized")
                    })?;
                if !super::staging_lease::clear_payload(&directory)
                    .map_err(|e| Error::io(STAGE, e))?
                {
                    return Err(Error::conflict(
                        STAGE,
                        "destination workspace contains unrecognized files",
                    ));
                }
                file
            }
            Err(error) => return Err(Error::io(STAGE, error)),
        };
        Ok(Self {
            directory,
            lease: Some(lease),
            destination: destination.to_owned(),
        })
    }

    pub(super) fn reclaim(destination: &Path) -> Result<()> {
        const STAGE: &str = "memory_space_archive_staging";
        let directory =
            super::staging_lease::directory_for(destination).map_err(|e| Error::io(STAGE, e))?;
        let lease = match super::staging_lease::acquire_orphan(&directory) {
            Ok(lease) => lease,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(Error::io(STAGE, error)),
        };
        if let Some(lease) = lease {
            super::staging_lease::release(&directory, lease).map_err(|e| Error::io(STAGE, e))?;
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
            .map_err(|e| Error::io("memory_space_archive_staging", e))
    }

    pub(super) fn seal_database(&self) -> Result<()> {
        // SQLite may have created this file with volume defaults inside the
        // private directory. The published hard link must remain owner-only.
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
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            let _ = super::staging_lease::release(&self.directory, lease);
        }
    }
}
