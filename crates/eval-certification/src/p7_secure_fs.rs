use std::{
    fs, io,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Command,
};

use crate::retained_artifact_fs::{DirectoryHandle, HashingReader, StreamContentDigest};
use crate::sealed_execution::SealedLaunchGuard;
#[cfg(target_os = "linux")]
use crate::sealed_execution::{
    ClaimedSealedExecution, RetainedExecutable as GenerationNeutralRetainedExecutable,
    SealedClaimFailure, SealedExecutionDomain, SealedObservationFailure,
};

#[cfg(target_os = "linux")]
const P7_RETAINED_EXECUTABLE_FD_ENV: &str = "BM_P7_RETAINED_EXECUTABLE_FD";
#[cfg(target_os = "linux")]
const P7_RETAINED_EXECUTABLE_PATH_ENV: &str = "BM_P7_RETAINED_EXECUTABLE_PATH";
#[cfg(target_os = "linux")]
const P7_RETAINED_EXECUTABLE_SHA256_ENV: &str = "BM_P7_RETAINED_EXECUTABLE_SHA256";
#[cfg(all(test, target_os = "linux"))]
const P7_RETAINED_EXECUTABLE_AUTHORITY_ENV: [&str; 3] = [
    P7_RETAINED_EXECUTABLE_FD_ENV,
    P7_RETAINED_EXECUTABLE_PATH_ENV,
    P7_RETAINED_EXECUTABLE_SHA256_ENV,
];
#[cfg(target_os = "linux")]
const P7_SEALED_EXECUTION_DOMAIN: SealedExecutionDomain = SealedExecutionDomain::new(
    "bm-p7-sealed-executable",
    "beetle-memory-p7-sealed",
    P7_RETAINED_EXECUTABLE_FD_ENV,
    P7_RETAINED_EXECUTABLE_PATH_ENV,
    P7_RETAINED_EXECUTABLE_SHA256_ENV,
    &[],
);
fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn validate_run_id(run_id: &str) -> io::Result<()> {
    if run_id.is_empty()
        || matches!(run_id, "." | "..")
        || !run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(invalid_input("P7 run_id must match ASCII [A-Za-z0-9._-]+"));
    }
    Ok(())
}

fn validate_component(component: &str) -> io::Result<()> {
    crate::retained_artifact_fs::validate_component(component)
}

fn validate_staged_component(component: &str) -> io::Result<()> {
    validate_component(component)?;
    if !component.starts_with('.') && !component.contains(".tmp") {
        return Err(invalid_input(
            "P7 staged artifact name must be hidden or contain .tmp",
        ));
    }
    Ok(())
}

pub struct P7RetainedDirectoryOwner {
    pub(super) path: PathBuf,
    pub(super) directory: DirectoryHandle,
}

impl P7RetainedDirectoryOwner {
    pub fn open_root(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            directory: DirectoryHandle::open_root(path)?,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn open_directory(&self, component: &str) -> io::Result<Self> {
        validate_component(component)?;
        Ok(Self {
            path: self.path.join(component),
            directory: self.directory.open_directory(component)?,
        })
    }

    pub fn open_existing_file(&self, file_name: &str) -> io::Result<fs::File> {
        validate_component(file_name)?;
        self.directory.open_existing_file(file_name)
    }

    pub fn open_existing_executable(&self, file_name: &str) -> io::Result<fs::File> {
        validate_component(file_name)?;
        self.directory.open_existing_executable(file_name)
    }

    pub fn try_open_existing_file(&self, file_name: &str) -> io::Result<Option<fs::File>> {
        match self.open_existing_file(file_name) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn verify_unchanged(&self) -> io::Result<()> {
        self.directory.verify_path(&self.path)
    }

    pub fn verify_file_identity(&self, file_name: &str, file: &fs::File) -> io::Result<()> {
        validate_component(file_name)?;
        self.directory.verify_file(file_name, file)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P7ContentIdentity {
    pub byte_len: u64,
    pub sha256: String,
}

impl From<StreamContentDigest> for P7ContentIdentity {
    fn from(digest: StreamContentDigest) -> Self {
        Self {
            byte_len: digest.byte_len,
            sha256: digest.sha256,
        }
    }
}

pub struct P7RetainedFile {
    path: PathBuf,
    file_name: String,
    file: fs::File,
    owner: P7RetainedDirectoryOwner,
    admitted_len: u64,
}

struct P7InheritedExecutionAuthority {
    #[cfg(target_os = "linux")]
    claimed: ClaimedSealedExecution,
}

pub struct P7ProcessExecutionAuthority {
    inherited_execution: P7InheritedExecutionAuthority,
    release_executable: P7RetainedFile,
    execution_identity: P7ContentIdentity,
}

pub(crate) trait P7ExternalWriteAuthority {
    fn verify_external_write_authority(&mut self) -> io::Result<()>;
    fn process_execution_authority(&mut self) -> &mut P7ProcessExecutionAuthority;
}

impl P7InheritedExecutionAuthority {
    fn locator(&self) -> &Path {
        #[cfg(target_os = "linux")]
        {
            self.claimed.locator()
        }
        #[cfg(not(target_os = "linux"))]
        {
            unreachable!("non-Linux cannot construct P7 inherited execution authority")
        }
    }

    fn copy_and_verify(&mut self, destination: &mut dyn Write) -> io::Result<P7ContentIdentity> {
        #[cfg(target_os = "linux")]
        {
            let identity = self
                .claimed
                .copy_to_typed(destination)
                .map_err(map_p7_observation_failure)?;
            Ok(P7ContentIdentity {
                byte_len: identity.byte_len(),
                sha256: identity.sha256().to_string(),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = destination;
            unreachable!("non-Linux cannot construct P7 inherited execution authority")
        }
    }

    fn verify(&mut self) -> io::Result<P7ContentIdentity> {
        #[cfg(target_os = "linux")]
        {
            self.claimed
                .verify_typed()
                .map_err(map_p7_observation_failure)?;
            let identity = self.claimed.identity();
            Ok(P7ContentIdentity {
                byte_len: identity.byte_len(),
                sha256: identity.sha256().to_string(),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            unreachable!("non-Linux cannot construct P7 inherited execution authority")
        }
    }
}

impl P7ProcessExecutionAuthority {
    pub fn claim() -> io::Result<Self> {
        let mut inherited_execution = P7RetainedFile::inherited_execution_authority()?;
        let locator = inherited_execution.locator().to_path_buf();
        let execution_identity = inherited_execution.verify()?;
        let mut release_executable = P7RetainedFile::open_executable(&locator)?;
        release_executable.verify_content(&execution_identity)?;
        Ok(Self {
            inherited_execution,
            release_executable,
            execution_identity,
        })
    }

    pub fn locator(&self) -> &Path {
        self.release_executable.path()
    }

    pub fn execution_identity(&self) -> &P7ContentIdentity {
        &self.execution_identity
    }

    pub fn verify_retained(&mut self) -> io::Result<()> {
        let current_execution = self.inherited_execution.verify()?;
        if current_execution != self.execution_identity {
            return Err(invalid_data(
                "P7 sealed execution identity changed after admission",
            ));
        }
        self.release_executable
            .verify_content(&self.execution_identity)
    }

    pub(crate) fn copy_execution_to(
        &mut self,
        destination: &mut dyn Write,
    ) -> io::Result<P7ContentIdentity> {
        let copied = self.inherited_execution.copy_and_verify(destination)?;
        if copied != self.execution_identity {
            return Err(invalid_data(
                "P7 sealed execution identity changed while being copied",
            ));
        }
        self.release_executable
            .verify_content(&self.execution_identity)?;
        Ok(copied)
    }

    pub fn initialize_cohort<'authority>(
        &'authority mut self,
        root: &Path,
        run_id: &str,
    ) -> io::Result<P7AuthorityBoundArtifactTransaction<'authority>> {
        let owner = initialize_p7_cohort_with_authority(self, root, run_id)?;
        Ok(P7AuthorityBoundArtifactTransaction::new(self, owner))
    }

    pub fn open_cohort<'authority>(
        &'authority mut self,
        root: &Path,
        run_id: &str,
    ) -> io::Result<P7AuthorityBoundArtifactTransaction<'authority>> {
        let owner = open_p7_cohort_artifact_owner_with_authority(self, root, run_id)?;
        Ok(P7AuthorityBoundArtifactTransaction::new(self, owner))
    }

    pub fn begin_runner_release<'authority>(
        &'authority mut self,
        root: &Path,
    ) -> io::Result<P7AuthorityBoundReleaseTransaction<'authority>> {
        let releases = open_or_create_p7_release_store_with_authority(self, root)?;
        P7AuthorityBoundReleaseTransaction::new(self, releases, ".staging-pending", None)
    }

    pub fn begin_runner_authority_probe<'authority>(
        &'authority mut self,
        root: &Path,
    ) -> io::Result<P7AuthorityBoundReleaseTransaction<'authority>> {
        let releases = open_or_create_p7_runner_authority_probe_store_with_authority(self, root)?;
        P7AuthorityBoundReleaseTransaction::new(self, releases, ".staging-pending", None)
    }

    pub fn begin_verifier_release<'authority>(
        &'authority mut self,
        root: &Path,
    ) -> io::Result<P7AuthorityBoundReleaseTransaction<'authority>> {
        let releases = open_or_create_p7_verifier_release_store_with_authority(self, root)?;
        P7AuthorityBoundReleaseTransaction::new(
            self,
            releases,
            ".staging-verifier",
            Some(".verifier-release-publish.lock"),
        )
    }
}

impl P7ExternalWriteAuthority for P7ProcessExecutionAuthority {
    fn verify_external_write_authority(&mut self) -> io::Result<()> {
        self.verify_retained()
    }

    fn process_execution_authority(&mut self) -> &mut P7ProcessExecutionAuthority {
        self
    }
}

#[cfg(target_os = "linux")]
fn map_p7_claim_failure(failure: SealedClaimFailure) -> io::Error {
    match failure {
        SealedClaimFailure::AlreadyConsumed => {
            invalid_data("P7 inherited execution authority was already consumed")
        }
        SealedClaimFailure::DescriptorMissing => {
            invalid_data("P7 retained executable descriptor is missing")
        }
        SealedClaimFailure::DescriptorInvalid => {
            invalid_data("P7 retained executable descriptor is invalid")
        }
        SealedClaimFailure::DescriptorReserved => {
            invalid_data("P7 retained executable descriptor is reserved or invalid")
        }
        SealedClaimFailure::LocatorMissing => {
            invalid_data("P7 retained executable locator is missing")
        }
        SealedClaimFailure::LocatorNotAbsolute => {
            invalid_data("P7 retained executable locator must be absolute")
        }
        SealedClaimFailure::Sha256Missing => {
            invalid_data("P7 retained executable SHA256 is missing")
        }
        SealedClaimFailure::Sha256Invalid => {
            invalid_data("P7 retained executable SHA256 is invalid")
        }
        SealedClaimFailure::NotExecutable => {
            invalid_data("P7 retained executable descriptor is not an executable regular file")
        }
        SealedClaimFailure::SealQueryFailed => {
            invalid_data("P7 retained executable descriptor is not a sealed memfd")
        }
        SealedClaimFailure::MissingRequiredSeals => {
            invalid_data("P7 retained executable descriptor is missing required seals")
        }
        SealedClaimFailure::NotCurrentExecutionObject => {
            invalid_data("P7 retained executable descriptor is not the current execution object")
        }
        SealedClaimFailure::Io(error) => error,
    }
}

#[cfg(target_os = "linux")]
fn map_p7_observation_failure(failure: SealedObservationFailure) -> io::Error {
    match failure {
        SealedObservationFailure::IdentityMismatch => {
            invalid_data("P7 inherited executable differs from its sealed identity")
        }
        SealedObservationFailure::Io(error) => error,
    }
}

#[cfg(target_os = "linux")]
fn p7_required_execution_seals() -> libc::c_int {
    crate::sealed_execution::required_linux_seals()
}

impl P7RetainedFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_with(path, false)
    }

    pub fn open_executable(path: &Path) -> io::Result<Self> {
        Self::open_with(path, true)
    }

    fn open_with(path: &Path, executable: bool) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(invalid_input("P7 retained file path must be absolute"));
        }
        let parent = path
            .parent()
            .ok_or_else(|| invalid_input("P7 retained file has no parent directory"))?;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid_input("P7 retained file name must be valid UTF-8"))?
            .to_string();
        validate_component(&file_name)?;
        let owner = P7RetainedDirectoryOwner::open_root(parent)?;
        let file = owner.open_existing_file(&file_name)?;
        if executable {
            let executable_file = owner.open_existing_executable(&file_name)?;
            owner.verify_file_identity(&file_name, &executable_file)?;
        }
        let admitted_len = file.metadata()?.len();
        owner.verify_file_identity(&file_name, &file)?;
        Ok(Self {
            path: path.to_path_buf(),
            file_name,
            file,
            owner,
            admitted_len,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn admitted_len(&self) -> u64 {
        self.admitted_len
    }

    pub fn metadata(&self) -> io::Result<fs::Metadata> {
        self.file.metadata()
    }

    pub fn verify_unchanged(&self) -> io::Result<()> {
        self.owner
            .verify_file_identity(&self.file_name, &self.file)?;
        if self.file.metadata()?.len() != self.admitted_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "P7 retained file changed length",
            ));
        }
        self.owner.verify_unchanged()
    }

    pub fn verify_content(&mut self, expected: &P7ContentIdentity) -> io::Result<()> {
        let actual = self.hash_for_launch()?;
        if &actual != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "P7 retained file content changed after admission",
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn executable_command(
        &mut self,
        args: &[String],
    ) -> io::Result<(Command, P7ExecutableLaunchGuard, P7ContentIdentity)> {
        self.linux_executable_command_with_seals(args, p7_required_execution_seals())
    }

    #[cfg(all(test, target_os = "linux"))]
    fn executable_command_with_test_seals(
        &mut self,
        args: &[String],
        seals: libc::c_int,
    ) -> io::Result<(Command, P7ExecutableLaunchGuard, P7ContentIdentity)> {
        self.linux_executable_command_with_seals(args, seals)
    }

    #[cfg(target_os = "linux")]
    fn linux_executable_command_with_seals(
        &mut self,
        args: &[String],
        seals: libc::c_int,
    ) -> io::Result<(Command, P7ExecutableLaunchGuard, P7ContentIdentity)> {
        self.verify_unchanged()?;
        let mut executable = GenerationNeutralRetainedExecutable::from_retained_file(
            &self.path,
            self.file.try_clone()?,
            self.admitted_len,
        )?;
        let prepared = executable.prepare_with_linux_seals_for_legacy_p7_contract(
            P7_SEALED_EXECUTION_DOMAIN,
            args,
            seals,
        )?;
        let (command, guard, identity) = prepared.into_parts();
        let identity = P7ContentIdentity {
            byte_len: identity.byte_len(),
            sha256: identity.sha256().to_string(),
        };
        self.verify_content(&identity)?;
        Ok((command, P7ExecutableLaunchGuard { guard }, identity))
    }

    #[cfg(target_os = "linux")]
    fn inherited_execution_authority() -> io::Result<P7InheritedExecutionAuthority> {
        Ok(P7InheritedExecutionAuthority {
            claimed: ClaimedSealedExecution::claim_typed(P7_SEALED_EXECUTION_DOMAIN)
                .map_err(map_p7_claim_failure)?,
        })
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn executable_command(
        &mut self,
        _args: &[String],
    ) -> io::Result<(Command, P7ExecutableLaunchGuard, P7ContentIdentity)> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "P7 sealed execution on macOS requires an independently owned execution broker; Darwin pathname exec and /dev/fd exec are not an immutable byte boundary",
        ))
    }

    #[cfg(windows)]
    pub(crate) fn executable_command(
        &mut self,
        _args: &[String],
    ) -> io::Result<(Command, P7ExecutableLaunchGuard, P7ContentIdentity)> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "P7 sealed execution on Windows requires an independently owned execution broker; pathname spawn is not an immutable byte boundary",
        ))
    }

    #[cfg(not(target_os = "linux"))]
    fn inherited_execution_authority() -> io::Result<P7InheritedExecutionAuthority> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "P7 inherited sealed execution authority is available only on Linux",
        ))
    }

    fn hash_for_launch(&mut self) -> io::Result<P7ContentIdentity> {
        self.file.seek(SeekFrom::Start(0))?;
        let limit = self
            .admitted_len
            .checked_add(1)
            .ok_or_else(|| invalid_input("P7 retained executable read limit overflow"))?;
        let mut reader = HashingReader::new((&mut self.file).take(limit));
        io::copy(&mut reader, &mut io::sink())?;
        let identity: P7ContentIdentity = reader.finish().into();
        self.file.seek(SeekFrom::Start(0))?;
        if identity.byte_len != self.admitted_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "P7 retained executable changed length while being hashed",
            ));
        }
        self.verify_unchanged()?;
        Ok(identity)
    }

    pub fn consume_once<T>(
        self,
        consume: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> io::Result<(T, P7ContentIdentity)> {
        self.consume_once_boxed(|reader| {
            consume(reader).map_err(|error| Box::new(error) as Box<dyn std::error::Error>)
        })
        .map_err(|error| io::Error::other(error.to_string()))
    }

    pub fn consume_once_boxed<T>(
        mut self,
        consume: impl FnOnce(&mut dyn Read) -> Result<T, Box<dyn std::error::Error>>,
    ) -> Result<(T, P7ContentIdentity), Box<dyn std::error::Error>> {
        let limit = self
            .admitted_len
            .checked_add(1)
            .ok_or_else(|| invalid_input("P7 retained file read limit overflow"))?;
        let mut reader = HashingReader::new((&mut self.file).take(limit));
        let value = consume(&mut reader)?;
        io::copy(&mut reader, &mut io::sink())?;
        let identity: P7ContentIdentity = reader.finish().into();
        if identity.byte_len != self.admitted_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "P7 retained file changed length while being consumed",
            )
            .into());
        }
        self.verify_unchanged()?;
        Ok((value, identity))
    }

    pub fn hash_once(self) -> io::Result<P7ContentIdentity> {
        self.consume_once(|reader| io::copy(reader, &mut io::sink()))
            .map(|(_, identity)| identity)
    }

    pub fn copy_and_hash_once(self, writer: &mut dyn Write) -> io::Result<P7ContentIdentity> {
        self.consume_once(|reader| io::copy(reader, writer))
            .map(|(_, identity)| identity)
    }
}

#[cfg(all(test, target_os = "linux"))]
fn duplicate_inheritable_file(file: &fs::File) -> io::Result<fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};

    // SAFETY: F_DUPFD validates the live source descriptor and returns a new descriptor without
    // FD_CLOEXEC, allowing the sealed child to attest and republish the exact execution object.
    let duplicate = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 3) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fcntl returned a new descriptor uniquely owned by this File.
    Ok(unsafe { fs::File::from_raw_fd(duplicate) })
}

pub(crate) struct P7ExecutableLaunchGuard {
    #[allow(dead_code)]
    guard: SealedLaunchGuard,
}

#[path = "p7_secure_fs/transactions.rs"]
mod transactions;

#[cfg(all(test, unix))]
use transactions::inject_p7_directory_install_post_commit_failure;
pub(crate) use transactions::{
    initialize_authority_bound_p7_cohort, open_authority_bound_p7_cohort,
};
#[cfg(all(test, unix))]
pub(crate) use transactions::{initialize_p7_cohort, open_or_create_p7_verifier_release_store};
use transactions::{
    initialize_p7_cohort_with_authority, open_or_create_p7_release_store_with_authority,
    open_or_create_p7_runner_authority_probe_store_with_authority,
    open_or_create_p7_verifier_release_store_with_authority,
    open_p7_cohort_artifact_owner_with_authority,
};
pub use transactions::{
    P7ArtifactPublishOutcome, P7AuthorityBoundArtifactTransaction,
    P7AuthorityBoundReleaseTransaction, P7BundleWriteGuard, P7DirectoryInstallError,
};

#[cfg(not(any(unix, windows)))]
compile_error!("P7 secure cohort ownership requires Unix or Windows handle-relative APIs");

#[cfg(all(test, unix))]
#[path = "p7_secure_fs/directory_install_tests.rs"]
mod directory_install_error_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "p7_secure_fs/linux_authority_tests.rs"]
mod tests;
