use super::*;
use std::io::Read as _;

#[test]
fn hashing_reader_matches_golden_vectors() {
    let mut empty = HashingReader::new(io::Cursor::new(b"".as_slice()));
    let mut sink = Vec::new();
    empty.read_to_end(&mut sink).expect("read empty stream");
    let empty_digest = empty.finish();
    assert_eq!(empty_digest.byte_len, 0);
    assert_eq!(
        empty_digest.sha256,
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );

    let payload = b"beetle-memory-retained-artifact-v1";
    let mut reader = HashingReader::new(io::Cursor::new(payload.as_slice()));
    sink.clear();
    reader.read_to_end(&mut sink).expect("read golden stream");
    assert_eq!(sink, payload);
    let digest = reader.finish();
    assert_eq!(digest.byte_len, 34);
    assert_eq!(
        digest.sha256,
        "c09cee25aa81740cbbeff3e072292e0991bc5bff0f9f37928824552a3f2e3ee8"
    );
}

#[test]
fn validate_component_rejects_traversal_separators_ads_and_nul() {
    for invalid in ["", ".", "..", "a/b", "a\\b", "file:ads", "bad\0name"] {
        let error = validate_component(invalid)
            .expect_err(&format!("component {invalid:?} must be rejected"));
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
    for valid in ["manifest.json", ".stage-first", "artifact.tmp"] {
        validate_component(valid).expect("valid single path component");
    }
}

#[test]
fn directory_install_error_distinguishes_pre_and_post_commit() {
    let before =
        DirectoryInstallError::before_commit(io::Error::new(io::ErrorKind::AlreadyExists, "pre"));
    assert!(!before.committed());
    assert!(before.cleanup_permitted());
    assert_eq!(before.kind(), io::ErrorKind::AlreadyExists);

    let after = DirectoryInstallError::after_commit(io::Error::other("post"));
    assert!(after.committed());
    assert!(!after.cleanup_permitted());
    assert_eq!(after.kind(), io::ErrorKind::Other);
}

#[cfg(unix)]
mod unix_tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture_root(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("wall clock")
            .as_nanos();
        fs::canonicalize(std::env::temp_dir())
            .expect("canonical temp root")
            .join(format!(
                "bm-retained-directory-{label}-{}-{nonce}",
                std::process::id()
            ))
    }

    #[test]
    fn directory_publish_is_no_replace_and_preserves_the_first_winner() {
        let root = fixture_root("no-replace");
        fs::create_dir(&root).expect("create root");
        let parent = RetainedArtifactDirectory::open_root(&root).expect("retain root");

        let mut first = parent
            .create_new_subdirectory(".stage-first")
            .expect("create first stage");
        fs::write(first.path.join("manifest.json"), b"first").expect("write first manifest");
        parent
            .install_directory_no_replace_terminal(
                &mut first,
                ".stage-first",
                "release-address",
                |_| Ok(()),
            )
            .expect("publish first");
        assert_eq!(
            fs::read(root.join("release-address/manifest.json")).expect("read winner"),
            b"first"
        );

        let mut second = parent
            .create_new_subdirectory(".stage-second")
            .expect("create second stage");
        fs::write(second.path.join("manifest.json"), b"second").expect("write second manifest");
        assert!(parent
            .install_directory_no_replace_terminal(
                &mut second,
                ".stage-second",
                "release-address",
                |_| Ok(()),
            )
            .is_err());
        assert_eq!(
            fs::read(root.join("release-address/manifest.json")).expect("read preserved winner"),
            b"first"
        );
        assert_eq!(
            fs::read(root.join(".stage-second/manifest.json")).expect("read losing stage"),
            b"second"
        );

        fs::remove_dir_all(&root).expect("remove fixture");
    }

    #[test]
    fn open_root_and_open_directory_reject_symlinks() {
        let root = fixture_root("symlink-reject");
        let real_parent = root.join("real");
        let real_child = real_parent.join("child");
        fs::create_dir_all(&real_child).expect("create real hierarchy");
        let link_parent = root.join("link");
        symlink(&real_parent, &link_parent).expect("create intermediate symlink");

        let intermediate_path = link_parent.join("child");
        assert!(RetainedArtifactDirectory::open_root(&intermediate_path).is_err());

        let retained_root = RetainedArtifactDirectory::open_root(&root).expect("retain root");
        assert!(retained_root.open_existing_subdirectory("link").is_err());

        fs::remove_dir_all(&root).expect("remove symlink fixture");
    }

    #[test]
    fn open_and_lock_file_returns_would_block_on_concurrent_lock() {
        let root = fixture_root("flock-contention");
        fs::create_dir(&root).expect("create flock fixture");
        let handle = DirectoryHandle::open_root(&root).expect("open root handle");
        let first_lock = handle
            .open_and_lock_file("bundle.lock")
            .expect("acquire first lock");
        let error = handle
            .open_and_lock_file("bundle.lock")
            .expect_err("second non-blocking lock must fail");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        drop(first_lock);
        let relocked = handle
            .open_and_lock_file("bundle.lock")
            .expect("reacquire released lock");
        drop(relocked);
        fs::remove_dir_all(&root).expect("remove flock fixture");
    }

    #[test]
    fn install_directory_no_replace_checked_preserves_commit_boundary() {
        let root = fixture_root("checked-commit");
        fs::create_dir(&root).expect("create checked-commit fixture");
        let handle = DirectoryHandle::open_root(&root).expect("open root handle");
        let _first = handle.create_directory(".stage-a").expect("create stage-a");
        fs::write(root.join(".stage-a/data.txt"), b"winner").expect("write stage-a payload");
        let err = handle
            .install_directory_no_replace_checked(".stage-a", "final-dir", || {
                Err(io::Error::other("injected post-commit error"))
            })
            .expect_err("post-commit callback failure must return error");
        assert!(err.committed());
        assert!(!err.cleanup_permitted());
        assert_eq!(
            fs::read(root.join("final-dir/data.txt")).expect("preserved committed payload"),
            b"winner"
        );

        let _second = handle.create_directory(".stage-b").expect("create stage-b");
        let conflict = handle
            .install_directory_no_replace_checked(".stage-b", "final-dir", || Ok(()))
            .expect_err("duplicate target must fail pre-commit");
        assert!(!conflict.committed());
        assert!(conflict.cleanup_permitted());
        assert_eq!(conflict.kind(), io::ErrorKind::AlreadyExists);

        fs::remove_dir_all(&root).expect("remove checked-commit fixture");
    }
}
