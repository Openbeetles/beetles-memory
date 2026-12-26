use super::*;
use std::sync::{Mutex, MutexGuard};

static P7_ENV_LOCK: Mutex<()> = Mutex::new(());

struct P7EnvGuard {
    entries: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _guard: MutexGuard<'static, ()>,
}

impl P7EnvGuard {
    fn acquire(keys: &[&'static str]) -> Self {
        let guard = P7_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entries = keys
            .iter()
            .map(|&key| (key, std::env::var_os(key)))
            .collect();
        Self {
            entries,
            _guard: guard,
        }
    }
}

impl Drop for P7EnvGuard {
    fn drop(&mut self) {
        for (key, old) in &self.entries {
            match old {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn p7_retained_launcher_replaces_reserved_execution_authority_environment() {
    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let output = Command::new(&executable)
        .args([
            "p7_secure_fs::tests::p7_reserved_environment_replacement_worker",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env(P7_RETAINED_EXECUTABLE_FD_ENV, "999999")
        .env(P7_RETAINED_EXECUTABLE_PATH_ENV, "/forged/publisher")
        .env(P7_RETAINED_EXECUTABLE_SHA256_ENV, "0".repeat(64))
        .output()
        .expect("run retained environment replacement worker");
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn p7_concurrent_execution_authority_claim_is_serialized_and_one_time() {
    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let output = Command::new(&executable)
        .args([
            "p7_secure_fs::tests::p7_concurrent_execution_authority_worker",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .expect("run concurrent authority worker");
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "subprocess worker"]
fn p7_concurrent_execution_authority_worker() {
    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let mut retained =
        P7RetainedFile::open_executable(&executable).expect("retain concurrent worker");
    let args = vec![
        "p7_secure_fs::tests::p7_concurrent_execution_authority_child".to_string(),
        "--exact".to_string(),
        "--ignored".to_string(),
        "--nocapture".to_string(),
    ];
    let (mut command, guard, _) = retained
        .executable_command(&args)
        .expect("build concurrent sealed child command");
    let output = command.output().expect("run concurrent sealed child");
    drop(guard);
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "subprocess child"]
fn p7_concurrent_execution_authority_child() {
    use std::sync::{Arc, Barrier};

    let inherited_fd = std::env::var(P7_RETAINED_EXECUTABLE_FD_ENV)
        .expect("concurrent inherited FD")
        .parse::<i32>()
        .expect("numeric concurrent inherited FD");
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let barrier = Arc::clone(&barrier);
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            P7ProcessExecutionAuthority::claim()
        }));
    }
    barrier.wait();

    let mut admitted = None;
    let mut rejected = Vec::new();
    for worker in workers {
        match worker.join().expect("authority claim thread") {
            Ok(authority) => {
                assert!(
                    admitted.replace(authority).is_none(),
                    "two claims succeeded"
                )
            }
            Err(error) => rejected.push(error),
        }
    }
    let mut admitted = admitted.expect("exactly one concurrent claim must succeed");
    assert_eq!(rejected.len(), 1, "exactly one claim must fail");
    assert!(rejected[0].to_string().contains("already consumed"));
    admitted
        .verify_retained()
        .expect("winning authority remains valid");
    assert_inherited_authority_revoked(inherited_fd);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "subprocess worker"]
fn p7_reserved_environment_replacement_worker() {
    assert_eq!(
        std::env::var(P7_RETAINED_EXECUTABLE_FD_ENV).as_deref(),
        Ok("999999")
    );
    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let mut retained = P7RetainedFile::open_executable(&executable)
        .expect("retain environment replacement worker");
    let args = vec![
        "p7_secure_fs::tests::p7_reserved_environment_replacement_child".to_string(),
        "--exact".to_string(),
        "--ignored".to_string(),
        "--nocapture".to_string(),
    ];
    let (mut command, guard, _) = retained
        .executable_command(&args)
        .expect("build sealed child command");
    let output = command.output().expect("run sealed child command");
    drop(guard);
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "subprocess child"]
fn p7_reserved_environment_replacement_child() {
    let _env_guard = P7EnvGuard::acquire(&P7_RETAINED_EXECUTABLE_AUTHORITY_ENV);
    let raw_environment = fs::read("/proc/self/environ").expect("read child environment");
    for key in P7_RETAINED_EXECUTABLE_AUTHORITY_ENV {
        let prefix = format!("{key}=").into_bytes();
        let count = raw_environment
            .split(|byte| *byte == 0)
            .filter(|field| field.starts_with(&prefix))
            .count();
        assert_eq!(count, 1, "reserved authority key {key} must be unique");
    }
    assert_ne!(
        std::env::var(P7_RETAINED_EXECUTABLE_FD_ENV).as_deref(),
        Ok("999999")
    );
    assert_ne!(
        std::env::var(P7_RETAINED_EXECUTABLE_PATH_ENV).as_deref(),
        Ok("/forged/publisher")
    );
    assert_ne!(
        std::env::var(P7_RETAINED_EXECUTABLE_SHA256_ENV).as_deref(),
        Ok("0000000000000000000000000000000000000000000000000000000000000000")
    );
    let expected_sha256 =
        std::env::var(P7_RETAINED_EXECUTABLE_SHA256_ENV).expect("sealed child SHA256");
    let inherited_fd = std::env::var(P7_RETAINED_EXECUTABLE_FD_ENV)
        .expect("sealed child inherited FD")
        .parse::<i32>()
        .expect("numeric sealed child inherited FD");
    let mut authority = P7RetainedFile::inherited_execution_authority()
        .expect("sealed child authority must validate");
    assert_inherited_authority_revoked(inherited_fd);
    let identity = authority
        .verify()
        .expect("sealed child bytes must match authority");
    assert_eq!(identity.sha256, expected_sha256);
    std::env::set_var(P7_RETAINED_EXECUTABLE_FD_ENV, "999999");
    std::env::set_var(P7_RETAINED_EXECUTABLE_PATH_ENV, "/forged/repeated");
    std::env::set_var(P7_RETAINED_EXECUTABLE_SHA256_ENV, "f".repeat(64));
    let repeated = P7RetainedFile::inherited_execution_authority()
        .err()
        .expect("execution authority must be one-time");
    assert!(repeated.to_string().contains("already consumed"));
    for key in P7_RETAINED_EXECUTABLE_AUTHORITY_ENV {
        assert!(
            std::env::var_os(key).is_none(),
            "repeated claim must clear reserved environment key {key}"
        );
    }
}

#[test]
fn p7_inherited_execution_authority_rejects_partial_seals_and_wrong_sha() {
    assert_eq!(
        p7_required_execution_seals(),
        crate::sealed_execution::required_linux_seals()
    );

    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    for worker in [
        "p7_secure_fs::tests::p7_partial_seal_execution_authority_worker",
        "p7_secure_fs::tests::p7_wrong_sha_execution_authority_worker",
    ] {
        let output = Command::new(&executable)
            .args([worker, "--exact", "--ignored", "--nocapture"])
            .output()
            .expect("run malformed authority worker");
        assert!(
            output.status.success(),
            "worker={worker} status={:?} stdout={} stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
#[ignore = "subprocess worker"]
fn p7_partial_seal_execution_authority_worker() {
    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let mut retained =
        P7RetainedFile::open_executable(&executable).expect("retain partial-seal worker");
    let args = vec![
        "p7_secure_fs::tests::p7_partial_seal_execution_authority_child".to_string(),
        "--exact".to_string(),
        "--ignored".to_string(),
        "--nocapture".to_string(),
    ];
    let partial_seals = p7_required_execution_seals() & !libc::F_SEAL_SEAL;
    let (mut command, guard, _) = retained
        .executable_command_with_test_seals(&args, partial_seals)
        .expect("build partial-seal child command");
    let output = command.output().expect("run partial-seal child");
    drop(guard);
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "subprocess child"]
fn p7_partial_seal_execution_authority_child() {
    let inherited_fd = std::env::var(P7_RETAINED_EXECUTABLE_FD_ENV)
        .expect("partial-seal inherited FD")
        .parse::<i32>()
        .expect("numeric partial-seal inherited FD");
    let error = P7RetainedFile::inherited_execution_authority()
        .err()
        .expect("partial-sealed current execution object must fail closed");
    assert!(
        error.to_string().contains("missing required seals"),
        "{error:?}"
    );
    assert_inherited_authority_revoked(inherited_fd);
}

#[test]
#[ignore = "subprocess worker"]
fn p7_wrong_sha_execution_authority_worker() {
    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let mut retained =
        P7RetainedFile::open_executable(&executable).expect("retain wrong-SHA worker");
    let args = vec![
        "p7_secure_fs::tests::p7_wrong_sha_execution_authority_child".to_string(),
        "--exact".to_string(),
        "--ignored".to_string(),
        "--nocapture".to_string(),
    ];
    let (mut command, guard, _) = retained
        .executable_command(&args)
        .expect("build wrong-SHA sealed child command");
    let output = command.output().expect("run wrong-SHA sealed child");
    drop(guard);
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "subprocess child"]
fn p7_wrong_sha_execution_authority_child() {
    let _env_guard = P7EnvGuard::acquire(&P7_RETAINED_EXECUTABLE_AUTHORITY_ENV);
    let inherited_fd = std::env::var(P7_RETAINED_EXECUTABLE_FD_ENV)
        .expect("wrong-SHA inherited FD")
        .parse::<i32>()
        .expect("numeric wrong-SHA inherited FD");
    std::env::set_var(P7_RETAINED_EXECUTABLE_SHA256_ENV, "0".repeat(64));
    let mut authority = P7RetainedFile::inherited_execution_authority()
        .expect("current sealed execution authority");
    let error = authority
        .verify()
        .expect_err("wrong launcher SHA must fail closed");
    assert!(error.to_string().contains("sealed identity"), "{error:?}");
    assert_inherited_authority_revoked(inherited_fd);
}

#[cfg(target_os = "linux")]
#[test]
fn p7_inherited_execution_authority_rejects_direct_path_and_foreign_fd() {
    use std::os::fd::AsRawFd;

    let executable = std::fs::canonicalize(std::env::current_exe().expect("test executable"))
        .expect("canonical test executable");
    let direct_file = fs::File::open(&executable).expect("open direct executable");
    let direct_fd = duplicate_inheritable_file(&direct_file).expect("inherit direct executable");
    assert_authority_rejected_by_direct_child(
        &executable,
        direct_fd.as_raw_fd(),
        &"0".repeat(64),
        "not a sealed memfd",
    );
    assert_authority_rejected_by_direct_child(
        &executable,
        direct_fd.as_raw_fd(),
        "invalid",
        "SHA256 is invalid",
    );

    let foreign_memfd = sealed_test_memfd(&executable);
    let foreign_fd =
        duplicate_inheritable_file(&foreign_memfd).expect("inherit foreign sealed memfd");
    assert_authority_rejected_by_direct_child(
        &executable,
        foreign_fd.as_raw_fd(),
        &"0".repeat(64),
        "not the current execution object",
    );
}

#[cfg(target_os = "linux")]
fn assert_authority_rejected_by_direct_child(
    executable: &Path,
    inherited_fd: i32,
    sha256: &str,
    expected_error: &str,
) {
    let output = Command::new(executable)
        .args([
            "p7_secure_fs::tests::p7_direct_execution_authority_rejection_child",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env(P7_RETAINED_EXECUTABLE_FD_ENV, inherited_fd.to_string())
        .env(P7_RETAINED_EXECUTABLE_PATH_ENV, executable)
        .env(P7_RETAINED_EXECUTABLE_SHA256_ENV, sha256)
        .env("BM_P7_EXPECTED_AUTHORITY_ERROR", expected_error)
        .output()
        .expect("run direct authority rejection child");
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "subprocess child"]
fn p7_direct_execution_authority_rejection_child() {
    let inherited_fd = std::env::var(P7_RETAINED_EXECUTABLE_FD_ENV)
        .expect("direct inherited FD")
        .parse::<i32>()
        .expect("numeric direct inherited FD");
    let expected =
        std::env::var("BM_P7_EXPECTED_AUTHORITY_ERROR").expect("expected authority error fragment");
    let error = P7RetainedFile::inherited_execution_authority()
        .err()
        .expect("direct execution authority must fail closed");
    assert!(
        error.to_string().contains(&expected),
        "error={error:?} expected={expected}"
    );
    assert_inherited_authority_revoked(inherited_fd);
}

fn assert_inherited_authority_revoked(inherited_fd: i32) {
    for key in P7_RETAINED_EXECUTABLE_AUTHORITY_ENV {
        assert!(
            std::env::var_os(key).is_none(),
            "failed authority must clear reserved environment key {key}"
        );
    }
    // SAFETY: F_GETFD only probes whether the inherited descriptor remains open.
    assert_eq!(unsafe { libc::fcntl(inherited_fd, libc::F_GETFD) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EBADF));
}

#[cfg(target_os = "linux")]
fn sealed_test_memfd(source_path: &Path) -> fs::File {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let name = CString::new("bm-p7-foreign-test").expect("static memfd name");
    // SAFETY: name is a valid C string and the returned descriptor is uniquely owned.
    let raw = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        ) as libc::c_int
    };
    assert!(
        raw >= 0,
        "create foreign memfd: {}",
        io::Error::last_os_error()
    );
    // SAFETY: successful memfd_create returned a new owned descriptor.
    let owned = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut target = fs::File::from(owned);
    let mut source = fs::File::open(source_path).expect("open foreign memfd source");
    io::copy(&mut source, &mut target).expect("copy foreign memfd source");
    target.sync_all().expect("sync foreign memfd");
    // SAFETY: target is a live anonymous regular file descriptor owned by this test.
    assert_eq!(unsafe { libc::fchmod(target.as_raw_fd(), 0o500) }, 0);
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: F_ADD_SEALS applies to the live test memfd.
    assert_eq!(
        unsafe { libc::fcntl(target.as_raw_fd(), libc::F_ADD_SEALS, seals) },
        0
    );
    target
}
