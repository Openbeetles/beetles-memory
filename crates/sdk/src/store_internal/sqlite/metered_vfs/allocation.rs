//! The allocation unit of the volume holding SQLite's native main file.
use std::ffi::CStr;
use std::num::NonZeroU64;

#[cfg(unix)]
pub(super) fn unit(filename: &CStr) -> Option<NonZeroU64> {
    use std::ffi::{CString, OsStr};
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    use std::path::Path;

    let main = Path::new(OsStr::from_bytes(filename.to_bytes()));
    let parent = main.parent()?;
    // On Unix a single regular file can itself be a bind mount. A journal
    // in its parent directory must spend the same volume's allowance.
    if main.metadata().ok()?.dev() != parent.metadata().ok()?.dev() {
        return None;
    }
    let parent = CString::new(parent.as_os_str().as_bytes()).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // statvfs reports the same fundamental block used for f_blocks/f_bavail.
    // Query the directory so no raw database descriptor affects POSIX locks.
    let result = unsafe { libc::statvfs(parent.as_ptr(), info.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    NonZeroU64::new(info.f_frsize as u64)
}

#[cfg(windows)]
pub(super) fn unit(filename: &CStr) -> Option<NonZeroU64> {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumePathNameW};

    // SQLite's native Windows VFS receives the filename in UTF-8. Resolve
    // its volume mount point, including volumes mounted below a drive root.
    let path: Vec<_> = filename.to_str().ok()?.encode_utf16().chain([0]).collect();
    let mut volume = vec![0_u16; path.len().max(261) + 1];
    let success = unsafe {
        GetVolumePathNameW(
            path.as_ptr(),
            volume.as_mut_ptr(),
            volume.len().try_into().ok()?,
        )
    };
    if success == 0 {
        return None;
    }
    let mut sectors = 0;
    let mut bytes = 0;
    let mut free_clusters = 0;
    let mut total_clusters = 0;
    let success = unsafe {
        GetDiskFreeSpaceW(
            volume.as_ptr(),
            &mut sectors,
            &mut bytes,
            &mut free_clusters,
            &mut total_clusters,
        )
    };
    (success != 0)
        .then(|| NonZeroU64::new(u64::from(sectors) * u64::from(bytes)))
        .flatten()
}

#[cfg(not(any(unix, windows)))]
pub(super) fn unit(_: &CStr) -> Option<NonZeroU64> {
    None
}
