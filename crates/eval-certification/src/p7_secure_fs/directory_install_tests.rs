use super::*;

struct TestWriteAuthority {
    verification_attempts: usize,
    reject_on_attempt: Option<usize>,
}

impl TestWriteAuthority {
    fn valid() -> Self {
        Self {
            verification_attempts: 0,
            reject_on_attempt: None,
        }
    }

    fn rejecting(reject_on_attempt: usize) -> Self {
        Self {
            verification_attempts: 0,
            reject_on_attempt: Some(reject_on_attempt),
        }
    }
}

impl P7ExternalWriteAuthority for TestWriteAuthority {
    fn verify_external_write_authority(&mut self) -> io::Result<()> {
        self.verification_attempts += 1;
        if self.reject_on_attempt == Some(self.verification_attempts) {
            return Err(invalid_data("test execution authority changed"));
        }
        Ok(())
    }

    fn process_execution_authority(&mut self) -> &mut P7ProcessExecutionAuthority {
        panic!("artifact transaction tests never copy execution bytes")
    }
}

fn fixture_root(label: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("bm-p7-{label}-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).expect("create P7 transaction fixture root");
    fs::canonicalize(root).expect("canonical P7 transaction fixture root")
}

#[test]
fn directory_install_error_preserves_the_atomic_commit_boundary() {
    let before = P7DirectoryInstallError::before_commit(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "before",
    ));
    assert!(!before.committed());
    assert!(before.cleanup_permitted());
    assert_eq!(before.kind(), io::ErrorKind::AlreadyExists);

    let after = P7DirectoryInstallError::after_commit(io::Error::other("after"));
    assert!(after.committed());
    assert!(!after.cleanup_permitted());
    assert_eq!(after.kind(), io::ErrorKind::Other);
}

#[test]
fn post_commit_install_failure_preserves_the_final_release_directory() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "bm-p7-post-commit-install-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create benchmark root");
    let root = fs::canonicalize(root).expect("canonical benchmark root");
    let releases = open_or_create_p7_verifier_release_store(&root).expect("open verifier releases");
    let staging = releases
        .create_directory(".staging-post-commit")
        .expect("create staging directory");
    staging
        .publish_immutable_bytes(b"release-evidence", ".payload.tmp", "payload")
        .expect("publish staged payload");

    inject_p7_directory_install_post_commit_failure();
    let error = releases
        .install_staged_directory(".staging-post-commit", "content-address")
        .expect_err("injected post-commit verification must fail closed");
    assert!(error.committed());
    assert!(!error.cleanup_permitted());
    assert_eq!(
        fs::read(root.join("verifier/releases/content-address/payload"))
            .expect("read preserved final payload"),
        b"release-evidence"
    );
    assert!(!root.join("verifier/releases/.staging-post-commit").exists());

    fs::remove_dir_all(root).expect("remove owned test root");
}

#[test]
fn authority_bound_artifact_transaction_revalidates_before_final_link() {
    let root = fixture_root("authority-final-link");
    initialize_p7_cohort(&root, "run-1").expect("initialize cohort fixture");
    let mut authority = TestWriteAuthority::rejecting(3);
    let mut transaction = open_authority_bound_p7_cohort(&mut authority, &root, "run-1")
        .expect("open authority-bound cohort");
    let mut staged = transaction
        .create_staged_file("artifact.tmp")
        .expect("create staged artifact");
    staged
        .write_all(b"uncommitted")
        .expect("write staged bytes");
    staged.sync_all().expect("sync staged bytes");

    let error = transaction
        .publish_staged_file(staged, "artifact.tmp", "artifact.json")
        .expect_err("changed authority must block the final link");
    assert!(error
        .to_string()
        .contains("test execution authority changed"));
    assert!(!transaction.path().join("artifact.json").exists());
    assert_eq!(
        fs::read(transaction.path().join("artifact.tmp")).expect("preserved staged evidence"),
        b"uncommitted"
    );
    fs::remove_dir_all(root).expect("remove final-link fixture");
}

#[test]
fn authority_bound_artifact_transaction_only_creates_staged_names() {
    let root = fixture_root("staged-name");
    initialize_p7_cohort(&root, "run-1").expect("initialize cohort fixture");
    let mut authority = TestWriteAuthority::valid();
    let mut transaction = open_authority_bound_p7_cohort(&mut authority, &root, "run-1")
        .expect("open authority-bound cohort");

    let error = transaction
        .create_staged_file("artifact.json")
        .expect_err("final artifact name must not be created through the staged API");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(!transaction.path().join("artifact.json").exists());
    fs::remove_dir_all(root).expect("remove staged-name fixture");
}

#[test]
fn uncommitted_bundle_cleanup_requires_the_matching_bundle_lock() {
    let root = fixture_root("bundle-cleanup-lock");
    initialize_p7_cohort(&root, "run-1").expect("initialize cohort fixture");
    let mut authority = TestWriteAuthority::valid();
    let mut transaction = open_authority_bound_p7_cohort(&mut authority, &root, "run-1")
        .expect("open authority-bound cohort");
    transaction
        .publish_immutable_bytes(b"uncommitted", ".bundle.summary.tmp", "bundle.summary.json")
        .expect("publish uncommitted bundle artifact");
    let wrong_guard = transaction
        .lock_bundle("other.lock")
        .expect("lock unrelated bundle");

    let error = transaction
        .discard_uncommitted_bundle_artifacts(
            &wrong_guard,
            "bundle.commit.json",
            &["bundle.summary.json"],
        )
        .expect_err("unrelated bundle lock must not authorize cleanup");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        fs::read(transaction.path().join("bundle.summary.json"))
            .expect("preserve uncommitted artifact"),
        b"uncommitted"
    );
    fs::remove_dir_all(root).expect("remove bundle-cleanup-lock fixture");
}

#[test]
fn uncommitted_bundle_cleanup_rejects_same_named_lock_from_another_cohort() {
    let root = fixture_root("bundle-cleanup-cohort");
    initialize_p7_cohort(&root, "run-1").expect("initialize first cohort fixture");
    initialize_p7_cohort(&root, "run-2").expect("initialize second cohort fixture");
    let mut first_authority = TestWriteAuthority::valid();
    let mut first = open_authority_bound_p7_cohort(&mut first_authority, &root, "run-1")
        .expect("open first authority-bound cohort");
    let foreign_guard = first
        .lock_bundle("bundle.lock")
        .expect("lock first cohort bundle");
    let mut second_authority = TestWriteAuthority::valid();
    let mut second = open_authority_bound_p7_cohort(&mut second_authority, &root, "run-2")
        .expect("open second authority-bound cohort");
    second
        .publish_immutable_bytes(b"uncommitted", ".bundle.summary.tmp", "bundle.summary.json")
        .expect("publish second cohort artifact");

    let error = second
        .discard_uncommitted_bundle_artifacts(
            &foreign_guard,
            "bundle.commit.json",
            &["bundle.summary.json"],
        )
        .expect_err("foreign cohort lock must not authorize cleanup");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        fs::read(second.path().join("bundle.summary.json"))
            .expect("preserve second cohort artifact"),
        b"uncommitted"
    );
    drop(second);
    drop(foreign_guard);
    drop(first);
    fs::remove_dir_all(root).expect("remove bundle-cleanup-cohort fixture");
}

#[test]
fn uncommitted_bundle_cleanup_rejects_replaced_cohort_at_the_same_path() {
    let root = fixture_root("bundle-cleanup-replaced-cohort");
    initialize_p7_cohort(&root, "run-1").expect("initialize original cohort fixture");
    let mut original_authority = TestWriteAuthority::valid();
    let mut original = open_authority_bound_p7_cohort(&mut original_authority, &root, "run-1")
        .expect("open original authority-bound cohort");
    let stale_guard = original
        .lock_bundle("bundle.lock")
        .expect("lock original cohort bundle");
    drop(original);

    let cohort_path = root.join("results/runs/run-1");
    let displaced_path = root.join("results/runs/run-1-displaced");
    fs::rename(&cohort_path, &displaced_path).expect("displace original cohort directory");
    initialize_p7_cohort(&root, "run-1").expect("initialize replacement cohort fixture");
    let mut replacement_authority = TestWriteAuthority::valid();
    let mut replacement =
        open_authority_bound_p7_cohort(&mut replacement_authority, &root, "run-1")
            .expect("open replacement authority-bound cohort");
    replacement
        .publish_immutable_bytes(b"replacement", ".bundle.summary.tmp", "bundle.summary.json")
        .expect("publish replacement cohort artifact");

    let error = replacement
        .discard_uncommitted_bundle_artifacts(
            &stale_guard,
            "bundle.commit.json",
            &["bundle.summary.json"],
        )
        .expect_err("stale same-path cohort lock must not authorize cleanup");
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        fs::read(replacement.path().join("bundle.summary.json"))
            .expect("preserve replacement cohort artifact"),
        b"replacement"
    );
    drop(replacement);
    drop(stale_guard);
    fs::remove_dir_all(root).expect("remove replaced-cohort fixture");
}

#[test]
fn authority_bound_release_precommit_cleanup_preserves_existing_final() {
    let root = fixture_root("release-precommit");
    let mut authority = TestWriteAuthority::valid();
    let releases = open_or_create_p7_verifier_release_store_with_authority(&mut authority, &root)
        .expect("open verifier releases");
    let mut first =
        P7AuthorityBoundReleaseTransaction::new(&mut authority, releases, ".staging-test", None)
            .expect("begin first release");
    first
        .publish_immutable_bytes(b"first", ".payload.tmp", "payload")
        .expect("publish first staged payload");
    first
        .install("content-address")
        .expect("install first release");
    drop(first);

    let releases = open_or_create_p7_verifier_release_store_with_authority(&mut authority, &root)
        .expect("reopen verifier releases");
    let mut second =
        P7AuthorityBoundReleaseTransaction::new(&mut authority, releases, ".staging-test", None)
            .expect("begin second release");
    second
        .publish_immutable_bytes(b"second", ".payload.tmp", "payload")
        .expect("publish second staged payload");
    let second_staging = second.staging_path().to_path_buf();
    let error = second
        .install("content-address")
        .expect_err("existing content address must fail before commit");
    assert!(!error.committed());
    assert!(error.cleanup_permitted());
    second
        .cleanup_uncommitted()
        .expect("clean only second staging directory");
    assert!(!second_staging.exists());
    assert_eq!(
        fs::read(root.join("verifier/releases/content-address/payload"))
            .expect("read preserved first release"),
        b"first"
    );
    fs::remove_dir_all(root).expect("remove precommit fixture");
}

#[test]
fn authority_bound_release_postcommit_failure_forbids_cleanup() {
    let root = fixture_root("release-postcommit");
    let mut authority = TestWriteAuthority::valid();
    let releases = open_or_create_p7_verifier_release_store_with_authority(&mut authority, &root)
        .expect("open verifier releases");
    let mut transaction =
        P7AuthorityBoundReleaseTransaction::new(&mut authority, releases, ".staging-test", None)
            .expect("begin postcommit release");
    transaction
        .publish_immutable_bytes(b"release", ".payload.tmp", "payload")
        .expect("publish staged release payload");

    inject_p7_directory_install_post_commit_failure();
    let error = transaction
        .install("content-address")
        .expect_err("injected postcommit verification must fail");
    assert!(error.committed());
    assert!(transaction.committed());
    assert!(transaction.cleanup_uncommitted().is_err());
    assert_eq!(
        fs::read(root.join("verifier/releases/content-address/payload"))
            .expect("read preserved committed release"),
        b"release"
    );
    fs::remove_dir_all(root).expect("remove postcommit fixture");
}
