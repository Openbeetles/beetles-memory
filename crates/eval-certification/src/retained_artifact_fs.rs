//! Generation-neutral retained artifact filesystem primitives.
//!
//! This module owns only stable directory/file handles, exact same-node discard, terminal
//! no-replace publication, and single-pass hashing streams. It contains no P7/P8 schema, cohort,
//! release, or benchmark semantics.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

#[path = "retained_artifact_fs/hashing_reader.rs"]
mod hashing_reader;
#[cfg(unix)]
#[path = "retained_artifact_fs/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "retained_artifact_fs/windows.rs"]
mod platform;
#[cfg(not(any(unix, windows)))]
#[path = "retained_artifact_fs/unsupported.rs"]
mod platform;

pub(crate) use hashing_reader::{HashingReader, StreamContentDigest};
pub(crate) use platform::DirectoryHandle;

#[derive(Debug)]
pub(crate) struct DirectoryInstallError {
    source: io::Error,
    committed: bool,
}

impl DirectoryInstallError {
    pub(crate) fn before_commit(source: io::Error) -> Self {
        Self {
            source,
            committed: false,
        }
    }

    pub(crate) fn after_commit(source: io::Error) -> Self {
        Self {
            source,
            committed: true,
        }
    }

    pub(crate) fn committed(&self) -> bool {
        self.committed
    }

    pub(crate) fn cleanup_permitted(&self) -> bool {
        !self.committed
    }

    pub(crate) fn kind(&self) -> io::ErrorKind {
        self.source.kind()
    }

    pub(crate) fn into_inner(self) -> io::Error {
        self.source
    }
}

impl fmt::Display for DirectoryInstallError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.source.fmt(formatter)
    }
}

impl std::error::Error for DirectoryInstallError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(crate) fn validate_component(component: &str) -> io::Result<()> {
    if component.is_empty()
        || matches!(component, "." | "..")
        || component
            .bytes()
            .any(|byte| matches!(byte, b'/' | b'\\' | b':' | 0))
    {
        return Err(invalid_input(
            "retained artifact name must be one non-empty path component",
        ));
    }
    let mut components = Path::new(component).components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return Err(invalid_input(
            "retained artifact name must be one non-empty path component",
        ));
    }
    Ok(())
}

pub(super) fn validate_canonical_root(root: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid_input(
            "retained artifact root must be a real directory",
        ));
    }
    if fs::canonicalize(root)? != root {
        return Err(invalid_input("retained artifact root must be canonical"));
    }
    Ok(())
}

pub(crate) struct RetainedArtifactDirectory {
    path: PathBuf,
    directory: DirectoryHandle,
}

impl RetainedArtifactDirectory {
    pub(crate) fn open_root(path: &Path) -> io::Result<Self> {
        validate_canonical_root(path)?;
        let directory = DirectoryHandle::open_root(path)?;
        let value = Self {
            path: path.to_path_buf(),
            directory,
        };
        value.verify_unchanged()?;
        Ok(value)
    }

    #[cfg(unix)]
    pub(crate) fn from_retained_directory_file(path: &Path, file: File) -> io::Result<Self> {
        validate_canonical_root(path)?;
        let directory = DirectoryHandle::from_file(file)?;
        let value = Self {
            path: path.to_path_buf(),
            directory,
        };
        value.verify_unchanged()?;
        Ok(value)
    }

    #[cfg(unix)]
    pub(crate) fn try_clone_directory_file(&self) -> io::Result<File> {
        self.verify_unchanged()?;
        self.directory.try_clone_file()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn inheritable_directory_file(&self) -> io::Result<File> {
        use std::os::fd::AsRawFd as _;

        let file = self.try_clone_directory_file()?;
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
        if flags < 0
            || unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, flags & !libc::FD_CLOEXEC) }
                != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn retained_observation_path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.directory.raw_fd()))
    }

    #[cfg(unix)]
    pub(crate) fn unix_physical_identity(&self) -> io::Result<(u64, u64)> {
        self.verify_unchanged()?;
        self.directory.physical_identity()
    }

    #[cfg(not(unix))]
    pub(crate) fn unix_physical_identity(&self) -> io::Result<(u64, u64)> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Unix retained directory identity is unavailable",
        ))
    }

    pub(crate) fn open_existing_read_stable_file(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        self.verify_unchanged()?;
        let file = self.directory.open_existing_read_stable_file(file_name)?;
        self.directory.verify_file(file_name, &file)?;
        self.verify_unchanged()?;
        Ok(file)
    }

    pub(crate) fn open_existing_terminal_stage(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        self.verify_unchanged()?;
        let file = self.directory.open_existing_terminal_stage(file_name)?;
        self.directory.verify_file(file_name, &file)?;
        self.verify_unchanged()?;
        Ok(file)
    }

    pub(crate) fn create_new_terminal_stage(&self, file_name: &str) -> io::Result<File> {
        validate_component(file_name)?;
        self.verify_unchanged()?;
        let file = self.directory.create_new_terminal_stage(file_name)?;
        self.directory.verify_file(file_name, &file)?;
        self.verify_unchanged()?;
        Ok(file)
    }

    pub(crate) fn verify_file_identity(&self, file_name: &str, file: &File) -> io::Result<()> {
        validate_component(file_name)?;
        self.verify_unchanged()?;
        self.directory.verify_file(file_name, file)?;
        self.verify_unchanged()
    }

    pub(crate) fn exact_regular_file_names(&self) -> io::Result<BTreeSet<String>> {
        self.verify_unchanged()?;
        let names = self.directory.exact_regular_file_names()?;
        self.verify_unchanged()?;
        Ok(names)
    }

    pub(crate) fn verify_unchanged(&self) -> io::Result<()> {
        self.directory.verify_path(&self.path)
    }

    #[cfg(unix)]
    pub(crate) fn create_new_subdirectory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        self.verify_unchanged()?;
        let directory = self.directory.create_directory(component)?;
        let value = Self {
            path: self.path.join(component),
            directory,
        };
        value.verify_unchanged()?;
        self.verify_unchanged()?;
        Ok(value)
    }

    #[cfg(unix)]
    pub(crate) fn open_existing_subdirectory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        self.verify_unchanged()?;
        let directory = self.directory.open_directory(component)?;
        let value = Self {
            path: self.path.join(component),
            directory,
        };
        value.verify_unchanged()?;
        self.verify_unchanged()?;
        Ok(value)
    }

    #[cfg(unix)]
    pub(crate) fn verify_subdirectory_absent(&self, component: &str) -> io::Result<()> {
        validate_component(component)?;
        self.verify_unchanged()?;
        match self.directory.open_directory(component) {
            Ok(_) => Err(invalid_input(
                "retained artifact subdirectory unexpectedly exists",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => self.verify_unchanged(),
            Err(error) => Err(error),
        }
    }

    #[cfg(not(unix))]
    pub(crate) fn open_existing_subdirectory(&self, _component: &str) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "retained directory transaction is currently available only on Unix",
        ))
    }

    #[cfg(not(unix))]
    pub(crate) fn verify_subdirectory_absent(&self, _component: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "retained directory absence verification is currently available only on Unix",
        ))
    }

    #[cfg(not(unix))]
    pub(crate) fn create_new_subdirectory(&self, _component: &str) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "retained directory transaction is currently available only on Unix",
        ))
    }

    pub(crate) fn sync_exact_regular_files(&self) -> io::Result<BTreeSet<String>> {
        let names = self.exact_regular_file_names()?;
        for name in &names {
            let file = self.open_existing_read_stable_file(name)?;
            file.sync_all()?;
            self.verify_file_identity(name, &file)?;
        }
        #[cfg(unix)]
        self.directory.sync_all()?;
        self.verify_unchanged()?;
        Ok(names)
    }

    #[cfg(unix)]
    pub(crate) fn install_directory_no_replace_terminal(
        &self,
        staged: &mut Self,
        staged_name: &str,
        final_name: &str,
        mut verify_before_commit: impl FnMut(&Self) -> io::Result<()>,
    ) -> io::Result<()> {
        validate_component(staged_name)?;
        validate_component(final_name)?;
        if staged_name == final_name
            || staged.path != self.path.join(staged_name)
            || staged
                .path
                .parent()
                .is_none_or(|parent| parent != self.path)
        {
            return Err(invalid_input(
                "staged retained directory is not an exact child of its publisher",
            ));
        }
        staged.sync_exact_regular_files()?;
        self.verify_unchanged()?;
        self.directory
            .verify_directory(staged_name, &staged.directory)?;
        verify_before_commit(staged)?;
        staged.verify_unchanged()?;
        self.directory
            .verify_directory(staged_name, &staged.directory)?;
        verify_before_commit(staged)?;
        self.directory
            .install_directory_no_replace(staged_name, final_name)?;
        staged.path = self.path.join(final_name);
        staged.verify_unchanged()?;
        self.directory.sync_all()?;
        self.verify_unchanged()
    }

    #[cfg(not(unix))]
    pub(crate) fn install_directory_no_replace_terminal(
        &self,
        _staged: &mut Self,
        _staged_name: &str,
        _final_name: &str,
        _verify_before_commit: impl FnMut(&Self) -> io::Result<()>,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "retained directory transaction is currently available only on Unix",
        ))
    }

    #[cfg(unix)]
    pub(crate) fn discard_empty_same_directory(
        &self,
        staged: &Self,
        staged_name: &str,
    ) -> io::Result<()> {
        validate_component(staged_name)?;
        if staged.path != self.path.join(staged_name)
            || !staged.exact_regular_file_names()?.is_empty()
        {
            return Err(invalid_input(
                "discarded retained directory is not the expected empty child",
            ));
        }
        self.verify_unchanged()?;
        self.directory
            .verify_directory(staged_name, &staged.directory)?;
        self.directory
            .discard_empty_same_directory(staged_name, &staged.directory)?;
        self.verify_unchanged()
    }

    #[cfg(not(unix))]
    pub(crate) fn discard_empty_same_directory(
        &self,
        _staged: &Self,
        _staged_name: &str,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "retained directory transaction is currently available only on Unix",
        ))
    }

    pub(crate) fn install_file_no_replace_terminal(
        &self,
        staged_file: &File,
        staged_name: &str,
        final_name: &str,
        mut verify_content_before_binding: impl FnMut() -> io::Result<()>,
        verify_before_commit: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        validate_component(staged_name)?;
        validate_component(final_name)?;
        if staged_name == final_name {
            return Err(invalid_input("staged and final artifact names must differ"));
        }
        staged_file.sync_all()?;
        self.verify_unchanged()?;
        verify_content_before_binding()?;
        self.directory.install_file_no_replace_terminal(
            staged_file,
            staged_name,
            final_name,
            verify_before_commit,
        )
    }

    pub(crate) fn discard_same_file(
        &self,
        staged_file: &File,
        staged_name: &str,
    ) -> io::Result<()> {
        validate_component(staged_name)?;
        self.verify_unchanged()?;
        self.directory.discard_same_file(staged_file, staged_name)?;
        self.verify_unchanged()
    }
}

#[cfg(test)]
#[path = "retained_artifact_fs/tests.rs"]
mod directory_transaction_tests;
