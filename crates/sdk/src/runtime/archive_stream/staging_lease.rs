//! Only the holder of the destination's lease may reclaim an unpublished workspace.
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MARKER: &str = "beetle-archive-lease";

pub(super) fn directory_for(destination: &Path) -> io::Result<PathBuf> {
    let name = destination
        .file_name()
        .ok_or_else(|| io::Error::other("missing destination name"))?;
    let digest = Sha256::digest(name.as_encoded_bytes());
    Ok(destination.with_file_name(format!(".bm-archive-{digest:x}")))
}

fn stamp(dir: &Path) -> String {
    format!(
        "beetle.memory.archive-workspace.v1\n{}\n",
        dir.file_name().and_then(OsStr::to_str).unwrap_or_default()
    )
}

fn private_directory(dir: &Path) -> io::Result<bool> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid reads the calling process's effective UID.
        return Ok(meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0);
    }
    #[cfg(not(unix))]
    Ok(true)
}

pub(super) fn create(dir: &Path) -> io::Result<fs::File> {
    if !private_directory(dir)? {
        return Err(io::Error::other("private workspace required"));
    }
    let mut options = fs::OpenOptions::new();
    options.create_new(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut lease = options.open(dir.join(MARKER))?;
    lease.try_lock().map_err(io::Error::from)?;
    lease.write_all(stamp(dir).as_bytes())?;
    lease.sync_all()?;
    Ok(lease)
}

/// A foreign directory, an incomplete marker, and a live owner all remain untouched.
pub(super) fn acquire_orphan(dir: &Path) -> io::Result<Option<fs::File>> {
    if !private_directory(dir)? {
        return Ok(None);
    }
    let path = dir.join(MARKER);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let stamp = stamp(dir);
    if !meta.is_file() || meta.len() != stamp.len() as u64 {
        return Ok(None);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(error)) => return Err(error),
    }
    let mut bytes = vec![0; stamp.len()];
    file.read_exact(&mut bytes)?;
    Ok((bytes == stamp.as_bytes()).then_some(file))
}

fn owns_file(name: &str) -> bool {
    if matches!(
        name,
        "payload" | "payload-journal" | "payload-wal" | "payload-shm"
    ) {
        return true;
    }
    let name = name.strip_suffix("-journal").unwrap_or(name);
    name.strip_prefix("documents-")
        .and_then(|s| s.strip_suffix(".sqlite"))
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Validate the entire inventory before unlinking only files created by the archive pipeline.
pub(super) fn clear_payload(dir: &Path) -> io::Result<bool> {
    let mut owned = Vec::new();
    let mut payload_lock = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() == MARKER {
            continue;
        }
        // Only unpublished databases in this private, leased workspace
        // retire their lock alongside the entire workspace.
        if entry.file_name() == "payload.bm-lock" && entry.file_type()?.is_file() {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(entry.path())?;
            if file.metadata()?.len() != 0 || file.try_lock().is_err() {
                return Ok(false);
            }
            payload_lock = Some((entry.path(), file));
            continue;
        }
        if !entry.file_type()?.is_file() || !entry.file_name().to_str().is_some_and(owns_file) {
            return Ok(false);
        }
        owned.push(entry.path());
    }
    for path in owned {
        fs::remove_file(path)?;
    }
    if let Some((path, _file)) = payload_lock {
        fs::remove_file(path)?;
    }
    Ok(true)
}

pub(super) fn release(dir: &Path, lease: fs::File) -> io::Result<()> {
    if clear_payload(dir)? {
        fs::remove_file(dir.join(MARKER))?;
        drop(lease);
        fs::remove_dir(dir)?;
    }
    Ok(())
}
