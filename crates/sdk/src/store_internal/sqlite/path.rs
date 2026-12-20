use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SqliteFileIdentity {
    pub(super) canonical_path: PathBuf,
    pub(super) length: u64,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    windows: WindowsSqliteFileIdentity,
    #[cfg(not(any(unix, windows)))]
    created_nanos: Option<u128>,
}

impl SqliteFileIdentity {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn object(&self) -> (u64, u64) {
        (self.device, self.inode)
    }
    pub(super) fn same_file_object(&self, other: &Self) -> bool {
        #[cfg(unix)]
        {
            self.device == other.device && self.inode == other.inode
        }
        #[cfg(windows)]
        {
            self.windows == other.windows
        }
        #[cfg(not(any(unix, windows)))]
        {
            self.canonical_path == other.canonical_path
                && self.created_nanos.is_some()
                && self.created_nanos == other.created_nanos
        }
    }
}

#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct WindowsSqliteFileIdentity {
    volume_serial_number: u64,
    file_id: [u8; 16],
}

pub(super) struct FreshSqlitePlaceholder {
    path: PathBuf,
    pub(super) identity: SqliteFileIdentity,
    armed: bool,
}

impl FreshSqlitePlaceholder {
    pub(super) fn create(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| {
                Error::io(
                    "sqlite_store_open_preflight",
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        std::io::Error::new(
                            error.kind(),
                            "SQLite main database appeared during fresh-store admission",
                        )
                    } else {
                        error
                    },
                )
            })?;
        let identity = sqlite_file_identity_from_open_file(path, &file)?;
        let placeholder = Self {
            path: path.to_path_buf(),
            identity,
            armed: true,
        };
        placeholder.require_current()?;
        Ok(placeholder)
    }

    fn require_current(&self) -> Result<()> {
        require_sqlite_file_identity(&self.path, &self.identity)
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }

    pub(super) fn cleanup_if_current(&mut self) -> Result<()> {
        if !self.armed {
            return Ok(());
        }
        let current = sqlite_file_identity(&self.path)?;
        if current
            .as_ref()
            .is_some_and(|current| current.same_file_object(&self.identity))
        {
            std::fs::remove_file(&self.path)
                .map_err(|error| Error::io("sqlite_store_open_preflight", error))?;
        }
        self.disarm();
        Ok(())
    }
}

impl Drop for FreshSqlitePlaceholder {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = self.cleanup_if_current();
    }
}

#[cfg(windows)]
fn sqlite_windows_file_identity(file: &std::fs::File) -> Result<WindowsSqliteFileIdentity> {
    use std::mem::MaybeUninit;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };

    let mut info = MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: file owns a live handle and info has the exact layout required by
    // FileIdInfo.
    let status = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if status == 0 {
        return Err(Error::io(
            "sqlite_store_open_preflight",
            std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: a successful GetFileInformationByHandleEx initialized info.
    let info = unsafe { info.assume_init() };
    Ok(WindowsSqliteFileIdentity {
        volume_serial_number: info.VolumeSerialNumber,
        file_id: info.FileId.Identifier,
    })
}

pub(super) fn sqlite_file_identity_from_open_file(
    path: &Path,
    file: &std::fs::File,
) -> Result<SqliteFileIdentity> {
    let metadata = file
        .metadata()
        .map_err(|error| Error::io("sqlite_store_open_preflight", error))?;
    sqlite_file_identity_from_metadata(
        path,
        &metadata,
        #[cfg(windows)]
        sqlite_windows_file_identity(file)?,
    )
}

fn sqlite_file_identity_from_metadata(
    path: &Path,
    metadata: &std::fs::Metadata,
    #[cfg(windows)] windows: WindowsSqliteFileIdentity,
) -> Result<SqliteFileIdentity> {
    #[cfg(unix)]
    if metadata.nlink() != 1 {
        return Err(Error::config_code(
            "sqlite_store_open_preflight",
            "multiply_linked_database",
        ));
    }
    if !metadata.is_file() {
        return Err(Error::config(
            "sqlite_store_open_preflight",
            "SQLite main database path must be a regular file",
        ));
    }
    Ok(SqliteFileIdentity {
        canonical_path: std::fs::canonicalize(path)
            .map_err(|error| Error::io("sqlite_store_open_preflight", error))?,
        length: metadata.len(),
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
        #[cfg(windows)]
        windows,
        #[cfg(not(any(unix, windows)))]
        created_nanos: metadata
            .created()
            .ok()
            .and_then(|created| created.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos()),
    })
}

fn if_file_exists<T>(result: std::io::Result<T>, stage: &'static str) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(stage, error)),
    }
}

pub(super) fn sqlite_file_identity(path: &Path) -> Result<Option<SqliteFileIdentity>> {
    let Some(metadata) = if_file_exists(
        std::fs::symlink_metadata(path),
        "sqlite_store_open_preflight",
    )?
    else {
        return Ok(None);
    };
    if metadata.file_type().is_symlink() {
        return Err(Error::config(
            "sqlite_store_open_preflight",
            "SQLite main database path must not be a symbolic link",
        ));
    }
    #[cfg(windows)]
    {
        let file = std::fs::File::open(path)
            .map_err(|error| Error::io("sqlite_store_open_preflight", error))?;
        sqlite_file_identity_from_open_file(path, &file).map(Some)
    }
    #[cfg(not(windows))]
    sqlite_file_identity_from_metadata(path, &metadata).map(Some)
}

pub(super) fn sqlite_journal_identity(path: &Path) -> Result<Option<SqliteFileIdentity>> {
    const STAGE: &str = "sqlite_store_recovery_required";
    #[cfg(windows)]
    let (file, metadata) = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        let handle = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path);
        let Some(file) = if_file_exists(handle, STAGE)? else {
            return Ok(None);
        };
        let metadata = file.metadata().map_err(|error| Error::io(STAGE, error))?;
        (file, metadata)
    };
    #[cfg(not(windows))]
    let Some(metadata) = if_file_exists(std::fs::symlink_metadata(path), STAGE)?
    else {
        return Ok(None);
    };
    if !metadata.is_file() {
        return Err(Error::config_code(
            "sqlite_store_open_preflight",
            "unsafe_journal_path",
        ));
    }
    #[cfg(unix)]
    let links = metadata.nlink();
    #[cfg(windows)]
    let links = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
        };
        let mut info = FILE_STANDARD_INFO::default();
        // SAFETY: the identity and link count refer to this same live, no-follow handle.
        let status = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStandardInfo,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
            )
        };
        if status == 0 {
            return Err(Error::io(STAGE, std::io::Error::last_os_error()));
        }
        info.NumberOfLinks
    };
    #[cfg(any(unix, windows))]
    if links != 1 {
        return Err(Error::config_code(STAGE, "multiply_linked_journal"));
    }
    sqlite_file_identity_from_metadata(
        path,
        &metadata,
        #[cfg(windows)]
        sqlite_windows_file_identity(&file)?,
    )
    .map(Some)
}

pub(super) fn require_sqlite_file_identity(
    path: &Path,
    expected: &SqliteFileIdentity,
) -> Result<()> {
    if sqlite_file_identity(path)?.as_ref() != Some(expected) {
        return Err(Error::config(
            "sqlite_store_open_preflight",
            "SQLite main database identity changed during open admission",
        ));
    }
    Ok(())
}

pub(super) fn validate_sqlite_sidecar_absence(path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar = PathBuf::from(sidecar);
        match std::fs::symlink_metadata(&sidecar) {
            Ok(_) => {
                return Err(Error::config(
                    "sqlite_store_open_preflight",
                    format!(
                        "SQLite sidecar {} must be absent for this operation",
                        sidecar.display()
                    ),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io("sqlite_store_open_preflight", error)),
        }
    }
    Ok(())
}

pub(in crate::store_internal) fn validate_sqlite_physical_open_preflight(
    path: &Path,
) -> Result<()> {
    if matches!(std::fs::symlink_metadata(path), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        && matches!(std::fs::symlink_metadata(recovery::sidecar(path,".bm-lock")), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
    {
        return validate_sqlite_sidecar_absence(path);
    }
    let _lease = maintenance::Lease::shared(path, std::time::Duration::ZERO)?;
    validate_sqlite_sidecar_absence(path)?;
    let Some(identity) = sqlite_file_identity(path)? else {
        return Ok(());
    };
    validate_rollback_header(path, &identity)
}

pub(super) fn validate_rollback_header(path: &Path, identity: &SqliteFileIdentity) -> Result<()> {
    checked_header(path, identity).map(|_| ())
}

pub(super) fn checked_header(path: &Path, identity: &SqliteFileIdentity) -> Result<[u8; 100]> {
    if identity.length == 0 {
        return Err(Error::config(
            "sqlite_store_open_preflight",
            "an existing SQLite database must contain a complete SQLite header",
        ));
    }
    if identity.length < 100 {
        return Err(Error::config(
            "sqlite_store_open_preflight",
            "SQLite database header is truncated",
        ));
    }
    let header = physical_header::read(&identity.canonical_path)?;
    require_sqlite_file_identity(path, identity)?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err(Error::config(
            "sqlite_store_open_preflight",
            "SQLite database header signature is invalid",
        ));
    }
    if header[18] != 1 || header[19] != 1 {
        return Err(Error::config(
            "sqlite_store_open_preflight",
            "WAL-mode SQLite headers are not admitted by the rollback-journal store contract",
        ));
    }
    Ok(header)
}

pub(super) fn validate_store_format(header: &[u8; 100]) -> Result<()> {
    if u32::from_be_bytes(header[68..72].try_into().unwrap()) != store_root::APPLICATION_ID
        || u32::from_be_bytes(header[60..64].try_into().unwrap()) != STORE_SCHEMA_VERSION
    {
        return Err(Error::config_code(
            "store_rebuild_required",
            "unsupported_sqlite_store_format",
        ));
    }
    Ok(())
}
