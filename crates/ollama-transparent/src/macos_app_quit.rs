//! macOS-native official `Ollama.app` verification and graceful termination.
//!
//! Uses `CoreFoundation` (`CFBundle`) for bundle identity checks, `AppKit`
//! `NSRunningApplication.terminate()` for graceful Cmd+Q shutdown without
//! triggering TCC Automation prompts or spawning `osascript`, and
//! `libc::proc_pidinfo(PROC_PIDTBSDINFO)` for immutable UTC start timestamps
//! and process-tree ancestry verification. Never invokes raw `kill(pid)`.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};

use crate::runner::secure_open_directory;
use crate::{OllamaTransparentConfig, OllamaTransparentError, Result};

const OFFICIAL_OLLAMA_BUNDLE_IDS: &[&str] = &["com.electron.ollama"];
const MAX_ANCESTOR_HOPS: usize = 16;

type CFAllocatorRef = *const c_void;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFURLRef = *const c_void;
type CFBundleRef = *const c_void;
type CFIndex = isize;
type CFStringEncoding = u32;
type CFURLPathStyle = isize;

const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
const K_CF_URL_POSIX_PATH_STYLE: CFURLPathStyle = 0;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: CFStringEncoding,
    ) -> CFStringRef;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: CFIndex,
        encoding: CFStringEncoding,
    ) -> u8;
    fn CFURLCreateWithFileSystemPath(
        allocator: CFAllocatorRef,
        file_path: CFStringRef,
        path_style: CFURLPathStyle,
        is_directory: u8,
    ) -> CFURLRef;
    fn CFBundleCreate(allocator: CFAllocatorRef, bundle_url: CFURLRef) -> CFBundleRef;
    /// CoreFoundation Get Rule: returned `CFStringRef` is borrowed; MUST NOT be `CFRelease`d.
    fn CFBundleGetIdentifier(bundle: CFBundleRef) -> CFStringRef;
}

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    #[link_name = "OBJC_CLASS_$_NSRunningApplication"]
    static OBJC_CLASS_NSRunningApplication: c_void;
}

#[link(name = "objc")]
extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

struct OwnedCf(CFTypeRef);

impl OwnedCf {
    fn new(ptr: CFTypeRef) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct AutoreleasePoolGuard(*mut c_void);

impl AutoreleasePoolGuard {
    fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePoolGuard {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

pub(crate) fn macos_proc_bsdinfo(pid: u32) -> Option<libc::proc_bsdinfo> {
    if pid == 0 {
        return None;
    }
    let mut info = unsafe { std::mem::zeroed::<libc::proc_bsdinfo>() };
    let expected = std::mem::size_of::<libc::proc_bsdinfo>() as c_int;
    let written = unsafe {
        libc::proc_pidinfo(
            pid as c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast::<c_void>(),
            expected,
        )
    };
    if written == expected && info.pbi_pid == pid {
        Some(info)
    } else {
        None
    }
}

pub(crate) fn macos_process_start_identity(pid: u32) -> Option<String> {
    let info = macos_proc_bsdinfo(pid)?;
    Some(format!(
        "macos:utc:{}.{:06}",
        info.pbi_start_tvsec, info.pbi_start_tvusec
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerifiedMacosOfficialApp {
    pub(crate) app_pid: u32,
    pub(crate) app_start_identity: String,
    pub(crate) bundle_id: String,
}

pub(crate) fn inspect_macos_official_app_authority(
    config: &OllamaTransparentConfig,
    listener_pid: u32,
) -> Result<Option<VerifiedMacosOfficialApp>> {
    let Some((canonical_bundle, bundle_id)) = verified_bundle_identity(&config.app_bundle_path)?
    else {
        return Ok(None);
    };
    let _pool = AutoreleasePoolGuard::new();
    let Some(app_obj) = find_matching_running_app(&canonical_bundle, &bundle_id, listener_pid)
    else {
        return Ok(None);
    };
    Ok(Some(VerifiedMacosOfficialApp {
        app_pid: app_obj.pid,
        app_start_identity: app_obj.start_identity,
        bundle_id,
    }))
}

pub(crate) fn is_verified_app_still_running(app: &VerifiedMacosOfficialApp) -> bool {
    const SZOMB: u32 = 5;
    let Some(info) = macos_proc_bsdinfo(app.app_pid) else {
        return false;
    };
    if info.pbi_status == SZOMB {
        return false;
    }
    let current_start = format!(
        "macos:utc:{}.{:06}",
        info.pbi_start_tvsec, info.pbi_start_tvusec
    );
    current_start == app.app_start_identity
}

pub(crate) fn terminate_verified_macos_official_app(
    config: &OllamaTransparentConfig,
    listener_pid: u32,
) -> Result<VerifiedMacosOfficialApp> {
    let Some((canonical_bundle, bundle_id)) = verified_bundle_identity(&config.app_bundle_path)?
    else {
        return Err(OllamaTransparentError::process_action_failed(
            "official Ollama.app bundle identity could not be verified before graceful quit",
        ));
    };
    let _pool = AutoreleasePoolGuard::new();
    let Some(app_obj) = find_matching_running_app(&canonical_bundle, &bundle_id, listener_pid)
    else {
        return Err(OllamaTransparentError::process_action_failed(format!(
            "listener pid {listener_pid} is not owned by a verified running Ollama.app instance; close the external ollama process manually"
        )));
    };
    let terminate_sel = unsafe { sel_registerName(c"terminate".as_ptr()) };
    let send_terminate: unsafe extern "C" fn(*mut c_void, *const c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let accepted = unsafe { send_terminate(app_obj.raw_app, terminate_sel) } != 0;
    if !accepted {
        return Err(OllamaTransparentError::process_action_failed(format!(
            "NSRunningApplication.terminate() rejected graceful quit for Ollama.app pid {}",
            app_obj.pid
        )));
    }
    Ok(VerifiedMacosOfficialApp {
        app_pid: app_obj.pid,
        app_start_identity: app_obj.start_identity,
        bundle_id,
    })
}

fn verified_bundle_identity(bundle_path: &Path) -> Result<Option<(PathBuf, String)>> {
    if !bundle_path.exists() {
        return Ok(None);
    }
    // Reject symlinked or non-directory bundle paths before consulting CoreFoundation.
    let Ok(_dir) = secure_open_directory(bundle_path, false) else {
        return Ok(None);
    };
    let canonical = std::fs::canonicalize(bundle_path).map_err(|error| {
        OllamaTransparentError::process_action_failed(format!(
            "failed to canonicalize Ollama.app bundle path: {error}"
        ))
    })?;
    let Some(path_str) = canonical.to_str() else {
        return Ok(None);
    };
    let Ok(c_path) = CString::new(path_str) else {
        return Ok(None);
    };
    let Some(cf_path) = OwnedCf::new(unsafe {
        CFStringCreateWithCString(std::ptr::null(), c_path.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    }) else {
        return Ok(None);
    };
    let Some(cf_url) = OwnedCf::new(unsafe {
        CFURLCreateWithFileSystemPath(
            std::ptr::null(),
            cf_path.as_ptr(),
            K_CF_URL_POSIX_PATH_STYLE,
            1,
        )
    }) else {
        return Ok(None);
    };
    let Some(cf_bundle) =
        OwnedCf::new(unsafe { CFBundleCreate(std::ptr::null(), cf_url.as_ptr()) })
    else {
        return Ok(None);
    };
    // CF Get Rule: borrowed reference; must not be passed to CFRelease.
    let cf_bundle_id = unsafe { CFBundleGetIdentifier(cf_bundle.as_ptr()) };
    let Some(bundle_id) = cf_string_to_rust(cf_bundle_id) else {
        return Ok(None);
    };
    if !OFFICIAL_OLLAMA_BUNDLE_IDS.contains(&bundle_id.as_str()) {
        return Ok(None);
    }
    Ok(Some((canonical, bundle_id)))
}

struct MatchedRunningApp {
    raw_app: *mut c_void,
    pid: u32,
    start_identity: String,
}

fn find_matching_running_app(
    canonical_bundle: &Path,
    bundle_id: &str,
    listener_pid: u32,
) -> Option<MatchedRunningApp> {
    let c_bundle_id = CString::new(bundle_id).ok()?;
    let cf_bundle_id = OwnedCf::new(unsafe {
        CFStringCreateWithCString(
            std::ptr::null(),
            c_bundle_id.as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        )
    })?;

    let cls = (&raw const OBJC_CLASS_NSRunningApplication) as *mut c_void;
    let running_sel =
        unsafe { sel_registerName(c"runningApplicationsWithBundleIdentifier:".as_ptr()) };
    let send_running: unsafe extern "C" fn(*mut c_void, *const c_void, CFStringRef) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let apps_array = unsafe { send_running(cls, running_sel, cf_bundle_id.as_ptr()) };
    if apps_array.is_null() {
        return None;
    }

    let count_sel = unsafe { sel_registerName(c"count".as_ptr()) };
    let send_count: unsafe extern "C" fn(*mut c_void, *const c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let obj_at_sel = unsafe { sel_registerName(c"objectAtIndex:".as_ptr()) };
    let send_obj_at: unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let terminated_sel = unsafe { sel_registerName(c"isTerminated".as_ptr()) };
    let send_bool: unsafe extern "C" fn(*mut c_void, *const c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let pid_sel = unsafe { sel_registerName(c"processIdentifier".as_ptr()) };
    let send_pid: unsafe extern "C" fn(*mut c_void, *const c_void) -> libc::pid_t =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let bundle_url_sel = unsafe { sel_registerName(c"bundleURL".as_ptr()) };
    let path_sel = unsafe { sel_registerName(c"path".as_ptr()) };
    let utf8_sel = unsafe { sel_registerName(c"UTF8String".as_ptr()) };
    let send_ptr: unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    let send_cstr: unsafe extern "C" fn(*mut c_void, *const c_void) -> *const c_char =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };

    let current_euid = unsafe { libc::geteuid() };
    let count = unsafe { send_count(apps_array, count_sel) };
    for index in 0..count {
        let app = unsafe { send_obj_at(apps_array, obj_at_sel, index) };
        if app.is_null() {
            continue;
        }
        if unsafe { send_bool(app, terminated_sel) } != 0 {
            continue;
        }
        let raw_pid = unsafe { send_pid(app, pid_sel) };
        if raw_pid <= 0 {
            continue;
        }
        let app_pid = raw_pid as u32;
        let bundle_url = unsafe { send_ptr(app, bundle_url_sel) };
        if bundle_url.is_null() {
            continue;
        }
        let ns_path = unsafe { send_ptr(bundle_url, path_sel) };
        if ns_path.is_null() {
            continue;
        }
        let utf8_ptr = unsafe { send_cstr(ns_path, utf8_sel) };
        if utf8_ptr.is_null() {
            continue;
        }
        let Ok(app_bundle_str) = unsafe { CStr::from_ptr(utf8_ptr) }.to_str() else {
            continue;
        };
        let Ok(app_bundle_canon) = std::fs::canonicalize(app_bundle_str) else {
            continue;
        };
        if app_bundle_canon != canonical_bundle {
            continue;
        }
        let Some(bsd) = macos_proc_bsdinfo(app_pid) else {
            continue;
        };
        if bsd.pbi_uid != current_euid {
            continue;
        }
        if !is_same_or_ancestor_pid(listener_pid, app_pid) {
            continue;
        }
        let start_identity = format!(
            "macos:utc:{}.{:06}",
            bsd.pbi_start_tvsec, bsd.pbi_start_tvusec
        );
        return Some(MatchedRunningApp {
            raw_app: app,
            pid: app_pid,
            start_identity,
        });
    }
    None
}

fn is_same_or_ancestor_pid(listener_pid: u32, candidate_ancestor_pid: u32) -> bool {
    let mut current = listener_pid;
    for _ in 0..=MAX_ANCESTOR_HOPS {
        if current == candidate_ancestor_pid {
            return true;
        }
        let Some(info) = macos_proc_bsdinfo(current) else {
            return false;
        };
        let parent = info.pbi_ppid;
        if parent <= 1 || parent == current {
            return false;
        }
        current = parent;
    }
    false
}

fn cf_string_to_rust(cf_str: CFStringRef) -> Option<String> {
    if cf_str.is_null() {
        return None;
    }
    let mut buf = [0u8; 512];
    let ok = unsafe {
        CFStringGetCString(
            cf_str,
            buf.as_mut_ptr().cast::<c_char>(),
            buf.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return None;
    }
    let cstr = unsafe { CStr::from_ptr(buf.as_ptr().cast::<c_char>()) };
    cstr.to_str().ok().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_proc_bsdinfo_and_ancestor_walk_handle_self_process() {
        let pid = std::process::id();
        let info = macos_proc_bsdinfo(pid).expect("current process bsdinfo");
        assert_eq!(info.pbi_pid, pid);
        assert!(is_same_or_ancestor_pid(pid, pid));
        if info.pbi_ppid > 1 {
            assert!(is_same_or_ancestor_pid(pid, info.pbi_ppid));
        }
        let start = macos_process_start_identity(pid).expect("start identity");
        assert!(start.starts_with("macos:utc:"), "{start}");
    }
}
