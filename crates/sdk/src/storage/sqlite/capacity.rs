//! Cross-platform filesystem headroom and real SQLite file-size observation (no custom VFS).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bm_core::budget::{FilesystemHeadroom, RuntimeBudgetAuthority};
use bm_core::{Error, Result};

use crate::storage::error::STORE_MEDIUM_CAPACITY_STAGE;
use crate::storage::types::{Mutation, StoreSnapshot, WriteBatch};

#[cfg(unix)]
fn sample_volume(path: &Path) -> io::Result<(u64, u64, u64)> {
    use std::ffi::CString;
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;

    let probe_path = existing_ancestor(path);
    let c_path = CString::new(probe_path.as_os_str().as_bytes())?;
    let mut info = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `libc::statvfs` writes into `info` on success.
    if unsafe { libc::statvfs(c_path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    let unit = info.f_frsize as u64;
    Ok((
        (info.f_blocks as u64).saturating_mul(unit),
        (info.f_bavail as u64).saturating_mul(unit),
        unit,
    ))
}

#[cfg(windows)]
fn sample_volume(path: &Path) -> io::Result<(u64, u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetVolumePathNameW,
    };

    let probe_path = existing_ancestor(path);
    let wide: Vec<u16> = probe_path.as_os_str().encode_wide().chain([0]).collect();
    let mut root = vec![0u16; wide.len().max(261) + 1];
    let (mut total, mut available) = (0u64, 0u64);
    let (mut sectors, mut bytes, mut clusters, mut available_clusters) = (0u32, 0u32, 0u32, 0u32);
    let size: u32 = root
        .len()
        .try_into()
        .map_err(|_| io::Error::other("volume path too long"))?;
    if unsafe {
        GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), size) == 0
            || GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                &mut total,
                std::ptr::null_mut(),
            ) == 0
            || GetDiskFreeSpaceW(
                root.as_ptr(),
                &mut sectors,
                &mut bytes,
                &mut available_clusters,
                &mut clusters,
            ) == 0
    } {
        return Err(io::Error::last_os_error());
    }
    Ok((total, available, u64::from(sectors) * u64::from(bytes)))
}

#[cfg(not(any(unix, windows)))]
fn sample_volume(_path: &Path) -> io::Result<(u64, u64, u64)> {
    Err(io::Error::other("volume sampling unavailable"))
}

fn existing_ancestor(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        cur = parent.to_path_buf();
    }
    cur
}

pub(crate) fn volume_growth_allowance_with_unit(path: &Path) -> Result<(u64, u64)> {
    let (total, available, unit) =
        sample_volume(path).map_err(|e| Error::io(STORE_MEDIUM_CAPACITY_STAGE, e))?;
    let headroom = FilesystemHeadroom::from_volume_bytes(total, available)
        .filter(|_| unit > 0)
        .ok_or_else(|| {
            Error::config_code(STORE_MEDIUM_CAPACITY_STAGE, "volume_headroom_unavailable")
        })?;
    Ok((headroom.writable_growth_bytes, unit))
}

pub(crate) fn volume_growth_allowance(path: &Path) -> Result<u64> {
    Ok(volume_growth_allowance_with_unit(path)?.0)
}

pub(crate) fn sidecar_path(main_path: &Path, suffix: &str) -> PathBuf {
    let mut os = main_path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn file_len_no_follow(path: &Path) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .unwrap_or(0)
}

pub(crate) fn observe_sqlite_file_sizes(main_path: &Path) -> (u64, u64) {
    (
        file_len_no_follow(main_path),
        file_len_no_follow(&sidecar_path(main_path, "-wal")),
    )
}

pub(crate) fn observe_sqlite_disk_bytes(main_path: &Path) -> u64 {
    let (main, wal) = observe_sqlite_file_sizes(main_path);
    let shm = file_len_no_follow(&sidecar_path(main_path, "-shm"));
    let journal = file_len_no_follow(&sidecar_path(main_path, "-journal"));
    main.saturating_add(wal)
        .saturating_add(shm)
        .saturating_add(journal)
}

pub(crate) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn authority_growth_allowance(
    authority: &RuntimeBudgetAuthority,
    db_path: &Path,
) -> Result<u64> {
    let report = authority.current_report(now_unix_secs());
    let headroom = report.filesystem_headroom.ok_or_else(|| {
        Error::config_code(
            STORE_MEDIUM_CAPACITY_STAGE,
            "filesystem_headroom_unavailable",
        )
    })?;
    let sampled = report
        .resource_snapshot
        .sampled_store_file_bytes
        .unwrap_or(0);
    let consumed = observe_sqlite_disk_bytes(db_path).saturating_sub(sampled);
    let auth_growth = headroom.writable_growth_bytes.saturating_sub(consumed);
    Ok(auth_growth.min(volume_growth_allowance(db_path)?))
}

fn json_len(v: &impl serde::Serialize) -> u64 {
    serde_json::to_vec(v).map(|b| b.len() as u64).unwrap_or(0)
}

fn scale_write_estimate(payload: u64) -> u64 {
    if payload == 0 {
        0
    } else {
        payload.saturating_mul(2).saturating_add(16 * 1024)
    }
}

pub(crate) fn estimate_batch_write_bytes(batch: &WriteBatch) -> u64 {
    let mut payload = batch
        .idempotency
        .as_ref()
        .map(|i| i.receipt_storage_key.len() as u64 + json_len(&i.receipt))
        .unwrap_or(0);
    for m in &batch.mutations {
        let delta = match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => (namespace.len() + key.len()) as u64 + json_len(value),
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } => (namespace.len() + key.len() + bytes.len() + 32) as u64,
            Mutation::AppendEvent(ev) => json_len(ev),
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key }
            | Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key } => {
                (namespace.len() + key.len() + 64) as u64
            }
            Mutation::DeleteEventIfPresent { event_id } => (event_id.len() + 64) as u64,
        };
        payload = payload.saturating_add(delta);
    }
    scale_write_estimate(payload)
}

pub(crate) fn estimate_snapshot_write_bytes(snapshot: &StoreSnapshot) -> u64 {
    let mut payload = 0u64;
    for (ns, rows) in &snapshot.json {
        for (k, v) in rows {
            payload = payload.saturating_add((ns.len() + k.len()) as u64 + json_len(v));
        }
    }
    for (ns, rows) in &snapshot.blobs {
        for (k, b) in rows {
            payload = payload.saturating_add((ns.len() + k.len() + b.len() + 32) as u64);
        }
    }
    for ev in &snapshot.events {
        payload = payload.saturating_add(json_len(ev));
    }
    scale_write_estimate(payload)
}
