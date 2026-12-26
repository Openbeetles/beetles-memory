use std::{
    fmt, fs, io,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use crate::retained_artifact_fs::{DirectoryHandle, DirectoryInstallError};

use super::{
    invalid_data, invalid_input, validate_component, validate_run_id, validate_staged_component,
    P7ContentIdentity, P7ExternalWriteAuthority, P7RetainedDirectoryOwner,
};

pub(crate) struct P7CohortArtifactOwner {
    retained: P7RetainedDirectoryOwner,
}

pub struct P7AuthorityBoundArtifactTransaction<'authority> {
    authority: &'authority mut dyn P7ExternalWriteAuthority,
    owner: P7CohortArtifactOwner,
}

pub struct P7AuthorityBoundReleaseTransaction<'authority> {
    authority: &'authority mut dyn P7ExternalWriteAuthority,
    releases: P7CohortArtifactOwner,
    staging: P7CohortArtifactOwner,
    staging_name: String,
    tracked_files: Vec<String>,
    committed: bool,
    cleaned: bool,
    _lock: Option<P7BundleWriteGuard>,
}

pub struct P7BundleWriteGuard {
    directory: DirectoryHandle,
    lock_name: String,
    _lock: fs::File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum P7ArtifactPublishOutcome {
    Published,
    ReusedIdentical,
}

#[derive(Debug)]
pub struct P7DirectoryInstallError {
    source: io::Error,
    committed: bool,
}

impl From<DirectoryInstallError> for P7DirectoryInstallError {
    fn from(error: DirectoryInstallError) -> Self {
        let committed = error.committed();
        Self {
            source: error.into_inner(),
            committed,
        }
    }
}

impl P7DirectoryInstallError {
    pub(super) fn before_commit(source: io::Error) -> Self {
        Self {
            source,
            committed: false,
        }
    }

    #[cfg(all(test, unix))]
    pub(super) fn after_commit(source: io::Error) -> Self {
        Self {
            source,
            committed: true,
        }
    }

    pub fn committed(&self) -> bool {
        self.committed
    }

    pub fn cleanup_permitted(&self) -> bool {
        !self.committed
    }

    pub fn kind(&self) -> io::ErrorKind {
        self.source.kind()
    }

    pub fn into_inner(self) -> io::Error {
        self.source
    }
}

impl std::fmt::Display for P7DirectoryInstallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.fmt(formatter)
    }
}

impl std::error::Error for P7DirectoryInstallError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[cfg(all(test, unix))]
thread_local! {
    static P7_FAIL_NEXT_DIRECTORY_INSTALL_AFTER_COMMIT: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
}

#[cfg(all(test, unix))]
pub(super) fn inject_p7_directory_install_post_commit_failure() {
    P7_FAIL_NEXT_DIRECTORY_INSTALL_AFTER_COMMIT.with(|fault| fault.set(true));
}

#[cfg(all(test, unix))]
fn take_p7_directory_install_post_commit_failure() -> bool {
    P7_FAIL_NEXT_DIRECTORY_INSTALL_AFTER_COMMIT.with(|fault| fault.replace(false))
}

impl P7CohortArtifactOwner {
    fn new(path: PathBuf, directory: DirectoryHandle) -> Self {
        Self {
            retained: P7RetainedDirectoryOwner { path, directory },
        }
    }

    pub(crate) fn path(&self) -> &Path {
        self.retained.path()
    }

    pub(crate) fn open_or_create_directory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        let directory = self
            .retained
            .directory
            .open_or_create_directory(component)?;
        Ok(Self::new(self.path().join(component), directory))
    }

    pub(crate) fn create_directory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        let directory = self.retained.directory.create_directory(component)?;
        Ok(Self::new(self.path().join(component), directory))
    }

    pub(crate) fn create_new_file(&self, file_name: &str) -> io::Result<fs::File> {
        validate_component(file_name)?;
        self.retained.directory.create_new_file(file_name)
    }

    pub(crate) fn lock_bundle(&self, lock_name: &str) -> io::Result<P7BundleWriteGuard> {
        validate_component(lock_name)?;
        let directory = self.retained.directory.try_clone()?;
        let lock = self.retained.directory.open_and_lock_file(lock_name)?;
        Ok(P7BundleWriteGuard {
            directory,
            lock_name: lock_name.to_string(),
            _lock: lock,
        })
    }

    pub(crate) fn open_existing_file(&self, file_name: &str) -> io::Result<fs::File> {
        validate_component(file_name)?;
        self.retained.open_existing_file(file_name)
    }

    pub(crate) fn try_open_existing_file(&self, file_name: &str) -> io::Result<Option<fs::File>> {
        self.retained.try_open_existing_file(file_name)
    }

    fn try_open_existing_deletable_file(&self, file_name: &str) -> io::Result<Option<fs::File>> {
        validate_component(file_name)?;
        match self
            .retained
            .directory
            .open_existing_deletable_file(file_name)
        {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn verify_existing_file(&self, file_name: &str, file: &fs::File) -> io::Result<()> {
        self.retained.verify_file_identity(file_name, file)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn publish_staged_file(
        &self,
        mut staged_file: fs::File,
        staged_name: &str,
        final_name: &str,
    ) -> io::Result<P7ArtifactPublishOutcome> {
        validate_component(staged_name)?;
        validate_component(final_name)?;
        if staged_name == final_name {
            return Err(invalid_input(
                "P7 staged and final artifact names must differ",
            ));
        }
        staged_file.sync_all()?;
        match self.retained.directory.publish_staged_file_no_replace(
            &staged_file,
            staged_name,
            final_name,
            || Ok(()),
        ) {
            Ok(()) => Ok(P7ArtifactPublishOutcome::Published),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let comparison = self
                    .open_existing_file(final_name)
                    .and_then(|mut existing| files_equal(&mut staged_file, &mut existing));
                self.retained
                    .directory
                    .discard_same_file(&staged_file, staged_name)?;
                if !comparison? {
                    Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "P7 immutable artifact already exists with different content",
                    ))
                } else {
                    Ok(P7ArtifactPublishOutcome::ReusedIdentical)
                }
            }
            Err(error) => {
                let _ = self
                    .retained
                    .directory
                    .discard_same_file(&staged_file, staged_name);
                Err(error)
            }
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn publish_immutable_bytes(
        &self,
        body: &[u8],
        staged_name: &str,
        final_name: &str,
    ) -> io::Result<P7ArtifactPublishOutcome> {
        validate_component(staged_name)?;
        validate_component(final_name)?;
        if staged_name == final_name {
            return Err(invalid_input(
                "P7 staged and final artifact names must differ",
            ));
        }
        let mut staged_file = self.create_new_file(staged_name)?;
        if let Err(error) = staged_file
            .write_all(body)
            .and_then(|()| staged_file.sync_all())
        {
            let _ = self
                .retained
                .directory
                .discard_same_file(&staged_file, staged_name);
            return Err(error);
        }
        self.publish_staged_file(staged_file, staged_name, final_name)
    }

    pub(crate) fn install_staged_directory(
        &self,
        staged_name: &str,
        final_name: &str,
    ) -> Result<(), P7DirectoryInstallError> {
        validate_component(staged_name).map_err(P7DirectoryInstallError::before_commit)?;
        validate_component(final_name).map_err(P7DirectoryInstallError::before_commit)?;
        if staged_name == final_name {
            return Err(P7DirectoryInstallError::before_commit(invalid_input(
                "P7 staged and final directory names must differ",
            )));
        }
        self.retained
            .directory
            .install_directory_no_replace_checked(staged_name, final_name, || {
                #[cfg(all(test, unix))]
                if take_p7_directory_install_post_commit_failure() {
                    return Err(io::Error::other(
                        "injected P7 post-commit directory verification failure",
                    ));
                }
                Ok(())
            })
            .map_err(P7DirectoryInstallError::from)
    }

    pub(crate) fn discard_empty_directory(
        &self,
        directory_name: &str,
        expected: &P7CohortArtifactOwner,
    ) -> io::Result<()> {
        validate_component(directory_name)?;
        self.retained
            .directory
            .discard_empty_same_directory(directory_name, &expected.retained.directory)
    }
}

impl<'authority> P7AuthorityBoundArtifactTransaction<'authority> {
    pub(super) fn new(
        authority: &'authority mut dyn P7ExternalWriteAuthority,
        owner: P7CohortArtifactOwner,
    ) -> Self {
        Self { authority, owner }
    }

    pub fn path(&self) -> &Path {
        self.owner.path()
    }

    pub fn display(&self) -> impl fmt::Display + '_ {
        self.path().display()
    }

    pub fn lock_bundle(&mut self, lock_name: &str) -> io::Result<P7BundleWriteGuard> {
        self.authority.verify_external_write_authority()?;
        self.owner.lock_bundle(lock_name)
    }

    pub fn create_staged_file(&mut self, file_name: &str) -> io::Result<fs::File> {
        validate_staged_component(file_name)?;
        self.authority.verify_external_write_authority()?;
        self.owner.create_new_file(file_name)
    }

    pub fn publish_staged_file(
        &mut self,
        staged_file: fs::File,
        staged_name: &str,
        final_name: &str,
    ) -> io::Result<P7ArtifactPublishOutcome> {
        publish_staged_file_with_authority(
            self.authority,
            &self.owner,
            staged_file,
            staged_name,
            final_name,
        )
    }

    pub fn publish_immutable_bytes(
        &mut self,
        body: &[u8],
        staged_name: &str,
        final_name: &str,
    ) -> io::Result<P7ArtifactPublishOutcome> {
        validate_staged_component(staged_name)?;
        validate_component(final_name)?;
        if staged_name == final_name {
            return Err(invalid_input(
                "P7 staged and final artifact names must differ",
            ));
        }
        let mut staged_file = self.create_staged_file(staged_name)?;
        if let Err(error) = staged_file
            .write_all(body)
            .and_then(|()| staged_file.sync_all())
        {
            self.authority.verify_external_write_authority()?;
            self.owner
                .retained
                .directory
                .discard_same_file(&staged_file, staged_name)?;
            return Err(error);
        }
        self.publish_staged_file(staged_file, staged_name, final_name)
    }

    pub fn discard_uncommitted_bundle_artifacts(
        &mut self,
        bundle_guard: &P7BundleWriteGuard,
        commit_name: &str,
        artifact_names: &[&str],
    ) -> io::Result<()> {
        validate_component(commit_name)?;
        let stem = commit_name
            .strip_suffix(".commit.json")
            .filter(|stem| !stem.is_empty())
            .ok_or_else(|| invalid_input("P7 bundle commit name must end in .commit.json"))?;
        let expected_lock_name = format!("{stem}.lock");
        if bundle_guard.lock_name != expected_lock_name
            || self
                .owner
                .retained
                .directory
                .verify_same_directory(&bundle_guard.directory)
                .is_err()
        {
            return Err(invalid_input(
                "P7 bundle cleanup requires the matching cohort bundle lock",
            ));
        }
        for artifact_name in artifact_names {
            validate_component(artifact_name)?;
            if !artifact_name.starts_with(stem)
                || !matches!(
                    artifact_name.strip_prefix(stem),
                    Some(".jsonl" | ".summary.json")
                )
            {
                return Err(invalid_input(
                    "P7 uncommitted artifact does not belong to its bundle commit",
                ));
            }
        }
        if self.owner.try_open_existing_file(commit_name)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "P7 committed bundle must never be cleaned or overwritten",
            ));
        }
        for artifact_name in artifact_names {
            let Some(file) = self.owner.try_open_existing_deletable_file(artifact_name)? else {
                continue;
            };
            self.authority.verify_external_write_authority()?;
            self.owner
                .retained
                .directory
                .discard_same_file(&file, artifact_name)?;
        }
        if self.owner.try_open_existing_file(commit_name)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "P7 bundle commit appeared while uncommitted artifacts were cleaned",
            ));
        }
        Ok(())
    }

    pub fn open_existing_file(&self, file_name: &str) -> io::Result<fs::File> {
        self.owner.open_existing_file(file_name)
    }

    pub fn try_open_existing_file(&self, file_name: &str) -> io::Result<Option<fs::File>> {
        self.owner.try_open_existing_file(file_name)
    }

    pub fn verify_existing_file(&self, file_name: &str, file: &fs::File) -> io::Result<()> {
        self.owner.verify_existing_file(file_name, file)
    }

    pub fn into_open_or_create_directory(self, component: &str) -> io::Result<Self> {
        self.authority.verify_external_write_authority()?;
        let owner = self.owner.open_or_create_directory(component)?;
        Ok(Self::new(self.authority, owner))
    }

    pub fn into_create_directory(self, component: &str) -> io::Result<Self> {
        self.authority.verify_external_write_authority()?;
        let owner = self.owner.create_directory(component)?;
        Ok(Self::new(self.authority, owner))
    }
}

impl<'authority> P7AuthorityBoundReleaseTransaction<'authority> {
    pub(super) fn new(
        authority: &'authority mut dyn P7ExternalWriteAuthority,
        releases: P7CohortArtifactOwner,
        staging_prefix: &str,
        lock_name: Option<&str>,
    ) -> io::Result<Self> {
        let _lock = if let Some(lock_name) = lock_name {
            authority.verify_external_write_authority()?;
            Some(releases.lock_bundle(lock_name)?)
        } else {
            None
        };
        let staging_name = format!(
            "{staging_prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos()
        );
        authority.verify_external_write_authority()?;
        let staging = releases.create_directory(&staging_name)?;
        Ok(Self {
            authority,
            releases,
            staging,
            staging_name,
            tracked_files: Vec::new(),
            committed: false,
            cleaned: false,
            _lock,
        })
    }

    pub fn releases_path(&self) -> &Path {
        self.releases.path()
    }

    pub fn staging_path(&self) -> &Path {
        self.staging.path()
    }

    pub fn copy_execution(
        &mut self,
        file_name: &str,
        #[cfg_attr(not(unix), allow(unused_variables))] unix_mode: u32,
    ) -> io::Result<P7ContentIdentity> {
        self.authority.verify_external_write_authority()?;
        let mut destination = self.staging.create_new_file(file_name)?;
        self.tracked_files.push(file_name.to_string());
        let copied = self
            .authority
            .process_execution_authority()
            .copy_execution_to(&mut destination)?;
        destination.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            destination.set_permissions(fs::Permissions::from_mode(unix_mode))?;
            destination.sync_all()?;
        }
        Ok(copied)
    }

    pub fn publish_immutable_bytes(
        &mut self,
        body: &[u8],
        staged_name: &str,
        final_name: &str,
    ) -> io::Result<P7ArtifactPublishOutcome> {
        self.authority.verify_external_write_authority()?;
        let mut staged_file = self.staging.create_new_file(staged_name)?;
        if let Err(error) = staged_file
            .write_all(body)
            .and_then(|()| staged_file.sync_all())
        {
            self.authority.verify_external_write_authority()?;
            self.staging
                .retained
                .directory
                .discard_same_file(&staged_file, staged_name)?;
            return Err(error);
        }
        let outcome = publish_staged_file_with_authority(
            self.authority,
            &self.staging,
            staged_file,
            staged_name,
            final_name,
        )?;
        self.tracked_files.push(final_name.to_string());
        Ok(outcome)
    }

    pub fn install(&mut self, final_name: &str) -> Result<(), P7DirectoryInstallError> {
        if let Err(source) = self.authority.verify_external_write_authority() {
            return Err(P7DirectoryInstallError::before_commit(source));
        }
        let result = self
            .releases
            .install_staged_directory(&self.staging_name, final_name);
        if result.is_ok() || result.as_ref().is_err_and(|error| error.committed()) {
            self.committed = true;
        }
        result
    }

    pub fn committed(&self) -> bool {
        self.committed
    }

    pub fn cleanup_uncommitted(&mut self) -> io::Result<()> {
        if self.committed {
            return Err(invalid_data(
                "committed P7 release transaction cannot clean the final directory",
            ));
        }
        if self.cleaned {
            return Ok(());
        }
        for file_name in self.tracked_files.iter().rev() {
            let Some(file) = self.staging.try_open_existing_deletable_file(file_name)? else {
                continue;
            };
            self.authority.verify_external_write_authority()?;
            self.staging
                .retained
                .directory
                .discard_same_file(&file, file_name)?;
        }
        self.authority.verify_external_write_authority()?;
        self.releases
            .discard_empty_directory(&self.staging_name, &self.staging)?;
        self.cleaned = true;
        Ok(())
    }
}

fn publish_staged_file_with_authority(
    authority: &mut dyn P7ExternalWriteAuthority,
    owner: &P7CohortArtifactOwner,
    mut staged_file: fs::File,
    staged_name: &str,
    final_name: &str,
) -> io::Result<P7ArtifactPublishOutcome> {
    validate_staged_component(staged_name)?;
    validate_component(final_name)?;
    if staged_name == final_name {
        return Err(invalid_input(
            "P7 staged and final artifact names must differ",
        ));
    }
    staged_file.sync_all()?;
    authority.verify_external_write_authority()?;
    match owner.retained.directory.publish_staged_file_no_replace(
        &staged_file,
        staged_name,
        final_name,
        || authority.verify_external_write_authority(),
    ) {
        Ok(()) => Ok(P7ArtifactPublishOutcome::Published),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let comparison = owner
                .open_existing_file(final_name)
                .and_then(|mut existing| files_equal(&mut staged_file, &mut existing));
            authority.verify_external_write_authority()?;
            owner
                .retained
                .directory
                .discard_same_file(&staged_file, staged_name)?;
            if !comparison? {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "P7 immutable artifact already exists with different content",
                ))
            } else {
                Ok(P7ArtifactPublishOutcome::ReusedIdentical)
            }
        }
        Err(error) => {
            authority.verify_external_write_authority()?;
            owner
                .retained
                .directory
                .discard_same_file(&staged_file, staged_name)?;
            Err(error)
        }
    }
}

fn files_equal(left: &mut fs::File, right: &mut fs::File) -> io::Result<bool> {
    if left.metadata()?.len() != right.metadata()?.len() {
        return Ok(false);
    }
    left.seek(SeekFrom::Start(0))?;
    right.seek(SeekFrom::Start(0))?;
    let mut left_buffer = [0_u8; 64 * 1024];
    let mut right_buffer = [0_u8; 64 * 1024];
    loop {
        let left_read = left.read(&mut left_buffer)?;
        let right_read = right.read(&mut right_buffer)?;
        if left_read != right_read || left_buffer[..left_read] != right_buffer[..right_read] {
            return Ok(false);
        }
        if left_read == 0 {
            return Ok(true);
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) fn initialize_p7_cohort(root: &Path, run_id: &str) -> io::Result<P7CohortArtifactOwner> {
    validate_run_id(run_id)?;
    let root_owner = DirectoryHandle::open_root(root)?;
    let results = root_owner.open_or_create_directory("results")?;
    let runs = results.open_or_create_directory("runs")?;
    let cohort = runs.create_directory(run_id)?;
    Ok(P7CohortArtifactOwner::new(
        root.join("results/runs").join(run_id),
        cohort,
    ))
}

pub(crate) fn open_p7_cohort_artifact_owner(
    root: &Path,
    run_id: &str,
) -> io::Result<P7CohortArtifactOwner> {
    validate_run_id(run_id)?;
    let root_owner = DirectoryHandle::open_root(root)?;
    let results = root_owner.open_directory("results")?;
    let runs = results.open_directory("runs")?;
    let cohort = runs.open_directory(run_id)?;
    Ok(P7CohortArtifactOwner::new(
        root.join("results/runs").join(run_id),
        cohort,
    ))
}

#[cfg(all(test, unix))]
pub(crate) fn open_or_create_p7_verifier_release_store(
    root: &Path,
) -> io::Result<P7CohortArtifactOwner> {
    let root_owner = DirectoryHandle::open_root(root)?;
    let verifier = root_owner.open_or_create_directory("verifier")?;
    let releases = verifier.open_or_create_directory("releases")?;
    Ok(P7CohortArtifactOwner::new(
        root.join("verifier/releases"),
        releases,
    ))
}

pub(super) fn initialize_p7_cohort_with_authority(
    authority: &mut dyn P7ExternalWriteAuthority,
    root: &Path,
    run_id: &str,
) -> io::Result<P7CohortArtifactOwner> {
    validate_run_id(run_id)?;
    authority.verify_external_write_authority()?;
    let root_owner = DirectoryHandle::open_root(root)?;
    authority.verify_external_write_authority()?;
    let results = root_owner.open_or_create_directory("results")?;
    authority.verify_external_write_authority()?;
    let runs = results.open_or_create_directory("runs")?;
    authority.verify_external_write_authority()?;
    let cohort = runs.create_directory(run_id)?;
    Ok(P7CohortArtifactOwner::new(
        root.join("results/runs").join(run_id),
        cohort,
    ))
}

pub(crate) fn initialize_authority_bound_p7_cohort<'authority>(
    authority: &'authority mut dyn P7ExternalWriteAuthority,
    root: &Path,
    run_id: &str,
) -> io::Result<P7AuthorityBoundArtifactTransaction<'authority>> {
    let owner = initialize_p7_cohort_with_authority(authority, root, run_id)?;
    Ok(P7AuthorityBoundArtifactTransaction::new(authority, owner))
}

pub(super) fn open_p7_cohort_artifact_owner_with_authority(
    authority: &mut dyn P7ExternalWriteAuthority,
    root: &Path,
    run_id: &str,
) -> io::Result<P7CohortArtifactOwner> {
    validate_run_id(run_id)?;
    authority.verify_external_write_authority()?;
    open_p7_cohort_artifact_owner(root, run_id)
}

pub(crate) fn open_authority_bound_p7_cohort<'authority>(
    authority: &'authority mut dyn P7ExternalWriteAuthority,
    root: &Path,
    run_id: &str,
) -> io::Result<P7AuthorityBoundArtifactTransaction<'authority>> {
    let owner = open_p7_cohort_artifact_owner_with_authority(authority, root, run_id)?;
    Ok(P7AuthorityBoundArtifactTransaction::new(authority, owner))
}

pub(super) fn open_or_create_p7_release_store_with_authority(
    authority: &mut dyn P7ExternalWriteAuthority,
    root: &Path,
) -> io::Result<P7CohortArtifactOwner> {
    authority.verify_external_write_authority()?;
    let root_owner = DirectoryHandle::open_root(root)?;
    authority.verify_external_write_authority()?;
    let runner = root_owner.open_or_create_directory("runner")?;
    authority.verify_external_write_authority()?;
    let releases = runner.open_or_create_directory("releases")?;
    Ok(P7CohortArtifactOwner::new(
        root.join("runner/releases"),
        releases,
    ))
}

pub(super) fn open_or_create_p7_runner_authority_probe_store_with_authority(
    authority: &mut dyn P7ExternalWriteAuthority,
    root: &Path,
) -> io::Result<P7CohortArtifactOwner> {
    authority.verify_external_write_authority()?;
    let root_owner = DirectoryHandle::open_root(root)?;
    authority.verify_external_write_authority()?;
    let runner = root_owner.open_or_create_directory("runner")?;
    authority.verify_external_write_authority()?;
    let probes = runner.open_or_create_directory("authority-probes")?;
    Ok(P7CohortArtifactOwner::new(
        root.join("runner/authority-probes"),
        probes,
    ))
}

pub(super) fn open_or_create_p7_verifier_release_store_with_authority(
    authority: &mut dyn P7ExternalWriteAuthority,
    root: &Path,
) -> io::Result<P7CohortArtifactOwner> {
    authority.verify_external_write_authority()?;
    let root_owner = DirectoryHandle::open_root(root)?;
    authority.verify_external_write_authority()?;
    let verifier = root_owner.open_or_create_directory("verifier")?;
    authority.verify_external_write_authority()?;
    let releases = verifier.open_or_create_directory("releases")?;
    Ok(P7CohortArtifactOwner::new(
        root.join("verifier/releases"),
        releases,
    ))
}
