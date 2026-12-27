//! Create the unpublished staging directory with a protected owner-only ACL on Windows.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::{fs, io, ptr};

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, GetVolumeInformationByHandleW, FILE_FLAG_BACKUP_SEMANTICS,
};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

pub(super) fn create(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing staging parent"))?;
    let parent = fs::canonicalize(parent)?;
    let directory = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&parent)?;
    let mut flags = 0;
    // SAFETY: the directory handle lives through the call and only flags are requested.
    if unsafe {
        GetVolumeInformationByHandleW(
            directory.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut flags,
            ptr::null_mut(),
            0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "archive staging requires persistent access control",
        ));
    }
    let directory_path = parent.join(
        path.file_name()
            .ok_or_else(|| io::Error::other("missing staging name"))?,
    );
    let wide: Vec<u16> = directory_path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let acl = windows_sys::core::w!("D:P(A;OICI;FA;;;OW)");
    let mut descriptor = ptr::null_mut();
    // SAFETY: the input is a literal terminated UTF-16 string and the out pointer is valid.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl,
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: path and descriptor stay valid through CreateDirectoryW.
    let created = unsafe { CreateDirectoryW(wide.as_ptr(), &security) };
    let result = if created == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    };
    // SAFETY: LocalAlloc buffer transferred on success.
    unsafe {
        LocalFree(descriptor);
    }
    result
}
