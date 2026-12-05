//! Scratch space and archive output live on the destination volume, which may differ from the Store.
use bm_core::budget::FilesystemHeadroom;
use std::io;
use std::path::Path;

#[cfg(unix)]
fn sample(path: &Path) -> io::Result<(u64, u64, u64)> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut info = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is terminated and the OS initializes info on success.
    if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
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
fn sample(path: &Path) -> io::Result<(u64, u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetVolumePathNameW,
    };
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut root = vec![0u16; wide.len().max(261) + 1];
    let (mut total, mut available) = (0, 0);
    let (mut sectors, mut bytes, mut clusters, mut available_clusters) = (0, 0, 0, 0);
    // GetDiskFreeSpaceW requires the root of the mounted volume, including nested mount points.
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
fn sample(_: &Path) -> io::Result<(u64, u64, u64)> {
    Err(io::Error::other("volume sampling unavailable"))
}

pub(crate) fn allowance(path: &Path) -> io::Result<(u64, u64)> {
    let (total, available, unit) = sample(path)?;
    let room = FilesystemHeadroom::from_volume_bytes(total, available)
        .filter(|_| unit > 0)
        .ok_or_else(|| io::Error::other("archive volume headroom unavailable"))?;
    Ok((room.writable_growth_bytes, unit))
}
