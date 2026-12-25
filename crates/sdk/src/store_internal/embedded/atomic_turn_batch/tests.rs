use super::*;
use crate::store_internal::wal_log::decode_wal_stream;
use crate::{ProfileId, StoreEngineMutation};

#[test]
fn private_blob_updates_publish_one_frame_and_rollback_survives_reopen() {
    let root = std::env::temp_dir().join(format!(
        "bm-thick-embedded-batch-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cfg = StoreBackendConfig::embedded_persistent(&root, ProfileId::EspEmbeddedSdk).unwrap();
    let open = || {
        EmbeddedStoreEngine::open_with_capacity_and_authority(
            &cfg,
            StoreCapacityBudget::embedded_sdk(),
            StoreAdmissionAuthority::new(),
            None,
            1,
        )
        .unwrap()
        .0
    };
    let store = open();
    let write = |view: &dyn StoreEngine, key: &str, byte| {
        view.commit_transaction(&StoreTransactionRequest::new(
            format!("put-{key}"),
            vec![],
            vec![StoreEngineMutation::PutBlob {
                namespace: "state_fs".into(),
                key: key.into(),
                value: vec![byte],
            }],
            None,
        ))
        .map(|_| ())
    };
    let frame_count = || {
        decode_wal_stream(&std::fs::read(root.join("wal.log")).unwrap())
            .unwrap()
            .frames
            .len()
    };
    write(&store, "a", 1).unwrap();
    let original_frames = frame_count();
    let update = |view: &dyn StoreEngine| -> Result<()> {
        assert_eq!(view.get_blob("state_fs", "a")?, Some(vec![1]));
        write(view, "a", 2)?;
        write(view, "b", 3)?;
        assert_eq!(view.get_blob("state_fs", "a")?, Some(vec![2]));
        assert_eq!(frame_count(), original_frames);
        Ok(())
    };
    let mut retained = None;
    let failure = store
        .with_atomic_write(&mut |view| {
            update(view.as_ref())?;
            retained = Some(view);
            Err(Error::config_code("test_second_turn", "late_failure"))
        })
        .unwrap_err();
    assert_eq!(failure.stage(), "test_second_turn");
    assert!(retained.unwrap().get_blob("state_fs", "a").is_err());
    drop(store);

    let store = open();
    assert_eq!(frame_count(), original_frames);
    assert_eq!(store.get_blob("state_fs", "a").unwrap(), Some(vec![1]));
    assert_eq!(store.get_blob("state_fs", "b").unwrap(), None);
    store
        .with_atomic_write(&mut |view| update(view.as_ref()))
        .unwrap();
    assert_eq!(frame_count(), original_frames + 1);
    drop(store);

    let store = open();
    assert_eq!(store.get_blob("state_fs", "a").unwrap(), Some(vec![2]));
    assert_eq!(store.get_blob("state_fs", "b").unwrap(), Some(vec![3]));
    // Force a real append I/O failure after staging the replacement for an existing blob.
    let wal = root.join("wal.log");
    let saved_wal = root.join("saved-wal");
    std::fs::rename(&wal, &saved_wal).unwrap();
    std::fs::create_dir(&wal).unwrap();
    assert!(store
        .with_atomic_write(&mut |view| write(view.as_ref(), "a", 4))
        .is_err());
    std::fs::remove_dir(&wal).unwrap();
    std::fs::rename(&saved_wal, &wal).unwrap();
    drop(store);
    let store = open();
    assert_eq!(store.get_blob("state_fs", "a").unwrap(), Some(vec![2]));
    assert_eq!(frame_count(), original_frames + 1);

    let peer = open();
    let failed = store
        .with_atomic_write(&mut |view| {
            write(view.as_ref(), "a", 5)?;
            write(&peer, "a", 6)
        })
        .unwrap_err();
    assert_eq!(failed.stage(), "embedded_store_generation");
    assert_eq!(frame_count(), original_frames + 2);
    drop(store);
    drop(peer);
    let store = open();
    assert_eq!(store.get_blob("state_fs", "a").unwrap(), Some(vec![6]));
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[derive(Default)]
struct Faults {
    append_error_after_write: std::sync::atomic::AtomicBool,
    blob_materialization_error: std::sync::atomic::AtomicBool,
}

struct InjectedIo {
    files: crate::DefaultVfsStorageIo,
    faults: Faults,
}

impl crate::EmbeddedStorageIo for InjectedIo {
    fn ensure_dir(&self, path: &str) -> Result<()> {
        self.files.ensure_dir(path)
    }
    fn file_exists(&self, path: &str) -> Result<bool> {
        self.files.file_exists(path)
    }
    fn read_file_optional(&self, path: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        self.files.read_file_optional(path, limit)
    }
    fn write_file_durable(&self, path: &str, bytes: &[u8], sync: bool) -> Result<()> {
        if path.starts_with("b/")
            && self
                .faults
                .blob_materialization_error
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::config_code("injected_blob_write", "io_failure"));
        }
        self.files.write_file_durable(path, bytes, sync)
    }
    fn write_file_atomic(&self, staging: &str, path: &str, bytes: &[u8], sync: bool) -> Result<()> {
        if path.starts_with("b/")
            && self
                .faults
                .blob_materialization_error
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::config_code("injected_blob_write", "io_failure"));
        }
        self.files.write_file_atomic(staging, path, bytes, sync)
    }
    fn append_file_durable(&self, path: &str, bytes: &[u8], sync: bool) -> Result<()> {
        self.files.append_file_durable(path, bytes, sync)?;
        if self
            .faults
            .append_error_after_write
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::config_code("injected_wal_append", "sync_failure"));
        }
        Ok(())
    }
    fn remove_file_if_present(&self, path: &str) -> Result<()> {
        self.files.remove_file_if_present(path)
    }
    fn list_files_optional(&self, dir: &str) -> Result<Vec<String>> {
        self.files.list_files_optional(dir)
    }
}

#[test]
fn durable_frame_orders_blob_publication_and_recovers_append_errors() {
    use std::sync::atomic::Ordering;
    let root = std::env::temp_dir().join(format!(
        "bm-embedded-wal-fault-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let io = Arc::new(InjectedIo {
        files: crate::DefaultVfsStorageIo::new(root.clone()),
        faults: Faults::default(),
    });
    let cfg = StoreBackendConfig::embedded_persistent(&root, ProfileId::EspEmbeddedSdk)
        .unwrap()
        .with_embedded_storage_io(io.clone());
    let open = || {
        EmbeddedStoreEngine::open_with_capacity_and_authority(
            &cfg,
            StoreCapacityBudget::embedded_sdk(),
            StoreAdmissionAuthority::new(),
            None,
            1,
        )
        .unwrap()
        .0
    };
    let update = |engine: &EmbeddedStoreEngine, value: u8| {
        engine.with_atomic_write(&mut |view| {
            view.commit_transaction(&StoreTransactionRequest::new(
                "set",
                vec![],
                vec![StoreEngineMutation::PutBlob {
                    namespace: "state_fs".into(),
                    key: "a".into(),
                    value: vec![value],
                }],
                None,
            ))
            .map(|_| ())
        })
    };
    let engine = open();
    update(&engine, 1).unwrap();
    io.faults
        .append_error_after_write
        .store(true, Ordering::SeqCst);
    assert_eq!(
        update(&engine, 2).unwrap_err().stage(),
        "injected_wal_append"
    );
    drop(engine);
    let engine = open();
    assert_eq!(engine.get_blob("state_fs", "a").unwrap(), Some(vec![1]));
    io.faults
        .blob_materialization_error
        .store(true, Ordering::SeqCst);
    update(&engine, 3).unwrap();
    assert_eq!(engine.get_blob("state_fs", "a").unwrap(), Some(vec![3]));
    io.faults
        .blob_materialization_error
        .store(false, Ordering::SeqCst);
    drop(engine);
    let engine = open();
    assert_eq!(engine.get_blob("state_fs", "a").unwrap(), Some(vec![3]));
    drop(engine);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn bmsnp_v2_replace_failure_preserves_old_blobs_and_sweeps_orphans_without_resurrection() {
    use std::sync::atomic::Ordering;
    let root = std::env::temp_dir().join(format!(
        "bm-embedded-bmsnp2-atomicity-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let io = Arc::new(InjectedIo {
        files: crate::DefaultVfsStorageIo::new(root.clone()),
        faults: Faults::default(),
    });
    let cfg = StoreBackendConfig::embedded_persistent(&root, ProfileId::EspEmbeddedSdk)
        .unwrap()
        .with_embedded_storage_io(io.clone());
    let open = || {
        EmbeddedStoreEngine::open_with_capacity_and_authority(
            &cfg,
            StoreCapacityBudget::embedded_sdk(),
            StoreAdmissionAuthority::new(),
            None,
            1,
        )
        .unwrap()
    };

    let (engine, _, _) = open();
    engine.put_blob("state_fs", "keep", b"v1-original").unwrap();
    engine
        .put_blob("state_fs", "gone", b"to-be-deleted")
        .unwrap();
    assert!(engine.delete_blob("state_fs", "gone").unwrap());

    // Inject blob write failure during replace_snapshot: old blob in RAM and on disk must survive.
    io.faults
        .blob_materialization_error
        .store(true, Ordering::SeqCst);
    let replace_err = engine
        .replace_snapshot(
            &[],
            &["state_fs"],
            &[],
            &[StoreSnapshotBlob {
                namespace: "state_fs".into(),
                key: "keep".into(),
                value: b"v2-replacement".to_vec(),
            }],
            &[],
        )
        .unwrap_err();
    assert_eq!(replace_err.stage(), "injected_blob_write");
    io.faults
        .blob_materialization_error
        .store(false, Ordering::SeqCst);
    assert_eq!(
        engine.get_blob("state_fs", "keep").unwrap(),
        Some(b"v1-original".to_vec())
    );
    assert_eq!(engine.get_blob("state_fs", "gone").unwrap(), None);
    drop(engine);

    // Plant an unreferenced orphan file in `b/` and verify reopen sweeps it without resurrecting deleted blobs.
    let orphan_path = root.join("b").join("deadbeefdeadbeefdead.b");
    std::fs::write(&orphan_path, b"stale-orphan-payload").unwrap();
    assert!(orphan_path.exists());

    let (reopened, repair, _) = open();
    assert!(repair.repaired);
    assert!(repair
        .findings
        .contains(&"swept_unreferenced_blob_files".to_string()));
    assert!(!orphan_path.exists());
    assert_eq!(
        reopened.get_blob("state_fs", "keep").unwrap(),
        Some(b"v1-original".to_vec())
    );
    assert_eq!(reopened.get_blob("state_fs", "gone").unwrap(), None);

    // Write a new WAL frame, then perform a clean replace_snapshot: `wal.log` must be
    // cleared and reopening must observe only the replacement snapshot, never stale WAL data.
    reopened
        .put_blob("state_fs", "stale_wal", b"old-wal")
        .unwrap();
    assert!(root.join("wal.log").exists());
    reopened
        .replace_snapshot(
            &[],
            &["state_fs"],
            &[],
            &[StoreSnapshotBlob {
                namespace: "state_fs".into(),
                key: "fresh".into(),
                value: b"v2-clean".to_vec(),
            }],
            &[],
        )
        .unwrap();
    assert!(!root.join("wal.log").exists());
    drop(reopened);

    let (final_reopen, final_repair, _) = open();
    assert!(!final_repair.repaired);
    assert_eq!(
        final_reopen.get_blob("state_fs", "fresh").unwrap(),
        Some(b"v2-clean".to_vec())
    );
    assert_eq!(
        final_reopen.get_blob("state_fs", "stale_wal").unwrap(),
        None
    );
    assert_eq!(final_reopen.get_blob("state_fs", "keep").unwrap(), None);
    drop(final_reopen);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn poisoned_embedded_state_lock_fails_closed() {
    let engine = EmbeddedStoreEngine::new(StoreCapacityBudget::embedded_sdk());
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = engine.state.lock().unwrap();
        panic!("intentional embedded poison");
    }));
    let err = engine.get_blob("state_fs", "a").unwrap_err();
    assert!(err.to_string().contains("embedded_store_lock_poisoned"));

    let engine2 = EmbeddedStoreEngine::new(StoreCapacityBudget::embedded_sdk());
    engine2.state.lock().unwrap().poisoned = true;
    let err2 = engine2.get_blob("state_fs", "a").unwrap_err();
    assert!(err2.to_string().contains("embedded_store_state_poisoned"));
}
