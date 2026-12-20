use super::*;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

fn cpath(p: &Path) -> Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| invalid("invalid_path"))
}

#[cfg(target_os = "macos")]
fn require_no_acl(path: &Path) -> Result<()> {
    unsafe extern "C" {
        fn acl_get_file(path: *const libc::c_char, kind: libc::c_int) -> *mut libc::c_void;
        fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
    }
    let path = cpath(path)?;
    // SAFETY: NUL-terminated pathname, ACL_TYPE_EXTENDED from Darwin sys/acl.h.
    // An explicit ACL is rejected rather than reproduced incompletely.
    unsafe {
        let acl = acl_get_file(path.as_ptr(), 0x100);
        if !acl.is_null() {
            acl_free(acl);
            return Err(invalid("explicit_acl_present"));
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ENOENT) {
            return Err(io(e));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn require_no_acl(path: &Path) -> Result<()> {
    let path = cpath(path)?;
    for name in [c"system.posix_acl_access", c"system.posix_acl_default"] {
        // SAFETY: both names are NUL-terminated and a zero-size probe writes no data.
        let n = unsafe { libc::lgetxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
        if n >= 0 {
            return Err(invalid("explicit_acl_present"));
        }
        let e = std::io::Error::last_os_error();
        if !matches!(e.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
            return Err(io(e));
        }
    }
    Ok(())
}

fn trusted(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path).map_err(io)?;
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
        return Err(invalid("untrusted_maintenance_path"));
    }
    require_no_acl(path)?;
    Ok(meta)
}

pub(super) fn check_file(path: &Path, private: bool) -> Result<()> {
    let meta = trusted(path)?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.mode() & 0o600 != 0o600
        || private && meta.mode() & 0o777 != 0o600
    {
        return Err(invalid("unsafe_maintenance_file"));
    }
    Ok(())
}

pub(super) fn admit(path: &Path, lease: &Lease) -> Result<()> {
    let dir = path.parent().ok_or_else(|| invalid("missing_parent"))?;
    if !trusted(dir)?.is_dir() {
        return Err(invalid("untrusted_directory"));
    }
    check_file(path, false)?;
    let lock = recovery::sidecar(path, ".bm-lock");
    check_file(&lock, true)?;
    let opened = path::sqlite_file_identity_from_open_file(&lock, &lease.0)?;
    require_sqlite_file_identity(&lock, &opened)?;
    let name = cpath(dir)?;
    let mut fs = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: statfs initializes the complete buffer when it returns zero.
    let info = unsafe {
        if libc::statfs(name.as_ptr(), fs.as_mut_ptr()) != 0 {
            return Err(io(std::io::Error::last_os_error()));
        }
        fs.assume_init()
    };
    #[cfg(target_os = "macos")]
    let supported = {
        let required = (libc::MNT_LOCAL | libc::MNT_JOURNALED) as u32;
        info.f_flags & required == required && info.f_flags & (libc::MNT_RDONLY as u32) == 0
    };
    #[cfg(target_os = "linux")]
    let supported = matches!(
        info.f_type as u32,
        0xef53 | 0x58465342 | 0x9123683e | 0x01021994 | 0x794c7630
    );
    if !supported {
        return Err(invalid("unproven_atomic_filesystem"));
    }
    Ok(())
}
