//! Stage S-3a-3a tests for offline SQLite repair/compact, monotonic engine IDs,
//! and `NonproductionStorePreparation::open_with_benchmark_store_capacity`.

use crate::storage::config::StoreBackendConfig;
use crate::storage::tests::native_persistent_profile;
use crate::storage::MemoryStorage;

#[test]
fn mounted_engine_id_is_monotonic_and_distinct_across_in_memory_stores() {
    let profile = native_persistent_profile();
    let a = MemoryStorage::open(StoreBackendConfig::in_memory(profile).unwrap()).unwrap();
    let b = MemoryStorage::open(StoreBackendConfig::in_memory(profile).unwrap()).unwrap();
    assert_ne!(a.mounted_engine_id(), b.mounted_engine_id());
    assert!(b.mounted_engine_id() > a.mounted_engine_id());
}

#[cfg(feature = "sqlite-store")]
#[test]
fn offline_repair_and_compact_roundtrip_and_reject_unverified_store() {
    use std::fs;

    use serde_json::json;

    use crate::storage::error::SqliteJournalMode;
    use crate::storage::schema::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE;
    use crate::storage::tests::temp_dir;
    use crate::storage::types::{Mutation, WriteBatch};

    let dir = temp_dir("s3a3a-offline-maint");
    let db_path = dir.join("memory.sqlite3");
    let profile = native_persistent_profile();
    let cfg = StoreBackendConfig::sqlite(&db_path, profile)
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal);

    let storage = MemoryStorage::open(cfg.clone()).unwrap();
    storage
        .commit(WriteBatch::new("tx-seed").with_mutation(Mutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
            key: "turn-1:item-1".to_string(),
            value: json!({"text": "hello offline maintenance"}),
        }))
        .unwrap();
    drop(storage);

    let repaired = MemoryStorage::repair_sqlite_offline(&cfg, None).unwrap();
    assert!(repaired.verification.is_valid());

    let compacted = MemoryStorage::compact_sqlite_offline(&cfg, None).unwrap();
    assert!(compacted.after_bytes > 0);

    // Non-SQLite config must be rejected explicitly.
    let mem_cfg = StoreBackendConfig::in_memory(profile).unwrap();
    assert!(MemoryStorage::repair_sqlite_offline(&mem_cfg, None)
        .unwrap_err()
        .to_string()
        .contains("sqlite_store_required"));
    assert!(MemoryStorage::compact_sqlite_offline(&mem_cfg, None)
        .unwrap_err()
        .to_string()
        .contains("sqlite_store_required"));

    // Inject an unverified domain hook failure and confirm `compact_sqlite_offline` fails closed.
    struct AlwaysFailHook;
    impl crate::storage::backend::DomainMaintenanceHook for AlwaysFailHook {
        fn verify_domain(
            &self,
            _snapshot: &dyn crate::storage::backend::StorageSnapshot,
        ) -> bm_core::Result<Vec<crate::storage::error::SqliteVerificationFinding>> {
            Ok(vec![crate::storage::error::SqliteVerificationFinding {
                stage: "test_corrupt_domain",
                namespace: Some("test".into()),
                row_id: Some(1),
                derived_index: false,
            }])
        }
    }
    let fail_err = MemoryStorage::compact_sqlite_offline(&cfg, Some(&AlwaysFailHook)).unwrap_err();
    assert!(fail_err
        .to_string()
        .contains("sqlite_compaction_requires_verified_store"));

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn nonproduction_preparation_expands_capacity_and_rejects_contraction() {
    let profile = native_persistent_profile();
    let cfg = StoreBackendConfig::in_memory(profile).unwrap();

    let prep_expand = MemoryStorage::prepare_for_nonproduction_harness(cfg.clone()).unwrap();
    let mut expanded = prep_expand.runtime_budget().store_budget;
    expanded.kv_max_entries = expanded.kv_max_entries.saturating_add(128);
    let opened = prep_expand
        .open_with_benchmark_store_capacity(expanded)
        .unwrap();
    assert_eq!(opened.capacity().kv_max_entries, expanded.kv_max_entries);

    let prep_shrink = MemoryStorage::prepare_for_nonproduction_harness(cfg).unwrap();
    let mut shrunk = prep_shrink.runtime_budget().store_budget;
    shrunk.kv_max_entries = shrunk.kv_max_entries.saturating_sub(1);
    let err = prep_shrink
        .open_with_benchmark_store_capacity(shrunk)
        .err()
        .expect("contraction must fail");
    assert!(err
        .to_string()
        .contains("capacity_is_below_runtime_store_budget"));
}
