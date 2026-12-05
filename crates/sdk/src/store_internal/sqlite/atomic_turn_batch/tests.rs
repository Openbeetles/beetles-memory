use super::*;
use crate::StorePlatform;

#[test]
fn private_writes_roll_back_and_publish_to_peer_only_after_commit() {
    let root = std::env::temp_dir().join(format!(
        "bm-sqlite-turn-batch-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = root.join("memory.db");
    let config =
        StoreBackendConfig::sqlite(&path, crate::ProfileId::native_dev_full().unwrap()).unwrap();
    let store = StorePlatform::open(config.clone()).unwrap();
    let other_store = StorePlatform::open(config).unwrap();
    let writer = store.sqlite_archive_source().unwrap();
    let peer = other_store.sqlite_archive_source().unwrap();
    let admission = store.current_store_transaction_admission().unwrap();
    let write = |engine: &dyn StoreEngine, key: &str, byte: u8| {
        engine.commit_transaction_admitted(
            &StoreTransactionRequest::new(
                format!("put-{key}"),
                vec![],
                vec![StoreEngineMutation::PutBlob {
                    namespace: "state_fs".into(),
                    key: key.into(),
                    value: vec![byte; 128],
                }],
                None,
            ),
            &admission,
        )
    };

    let mut retained = None;
    let err = writer
        .with_atomic_turn_batch(&mut |view| {
            write(view.as_ref(), "a", 1)?;
            assert_eq!(view.get_blob("state_fs", "a")?, Some(vec![1; 128]));
            assert_eq!(peer.get_blob("state_fs", "a")?, None);
            // A consistent sub-read uses the same native transaction.
            let keys = [("state_fs".into(), "a".into())];
            let read =
                view.read_consistent_known_keys(&[], &keys, false, admission.operation_capacity())?;
            assert_eq!(read.blobs[0].value, Some(vec![1; 128]));
            retained = Some(view);
            Err(Error::config_code("batch_test", "second_item_failed"))
        })
        .unwrap_err();
    assert_eq!(err.stage(), "batch_test");
    assert!(retained.unwrap().get_blob("state_fs", "a").is_err());
    assert_eq!(writer.get_blob("state_fs", "a").unwrap(), None);
    assert_eq!(peer.get_blob("state_fs", "a").unwrap(), None);

    // Even if a caller catches a failed logical write, the batch must abort.
    let refused = writer
        .with_atomic_turn_batch(&mut |view| {
            write(view.as_ref(), "a", 1)?;
            let invalid = StoreTransactionRequest::new(
                "conflict",
                vec![],
                vec![StoreEngineMutation::PutBlob {
                    namespace: "state_fs".into(),
                    key: "b".into(),
                    value: vec![2; 128],
                }],
                None,
            )
            .with_blob_preconditions(vec![crate::StoreBlobPrecondition::Absent {
                namespace: "state_fs".into(),
                key: "a".into(),
            }]);
            let error = view
                .commit_transaction_admitted(&invalid, &admission)
                .unwrap_err();
            assert_eq!(
                error.stage(),
                "memory_write_transaction_precondition_failed"
            );
            Ok(())
        })
        .unwrap_err();
    assert_eq!(refused.stage(), STAGE);
    assert_eq!(peer.get_blob("state_fs", "a").unwrap(), None);

    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = writer.with_atomic_turn_batch(&mut |view| {
            write(view.as_ref(), "a", 1)?;
            panic!("interrupt the planner after a private write");
        });
    }));
    assert!(interrupted.is_err());
    assert_eq!(writer.get_blob("state_fs", "a").unwrap(), None);

    writer
        .with_atomic_turn_batch(&mut |view| {
            write(view.as_ref(), "a", 2)?;
            write(view.as_ref(), "b", 3)?;
            assert_eq!(peer.get_blob("state_fs", "b")?, None);
            Ok(())
        })
        .unwrap();
    assert_eq!(peer.get_blob("state_fs", "a").unwrap(), Some(vec![2; 128]));
    assert_eq!(peer.get_blob("state_fs", "b").unwrap(), Some(vec![3; 128]));
    drop(other_store);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}
