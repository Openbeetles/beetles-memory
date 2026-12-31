//! SQLite-specific Stage S-1 contract tests: CJK prefix upper bounds, live-reader WAL compaction,
//! zero-residue DeleteRaw, ReadPool fail-fast, DeleteStrict `secure_delete=ON`, triggers, and repair.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use bm_core::memory::{MemoryMutationOperationKind, MEMORY_MUTATION_RECEIPT_NAMESPACE};
use bm_core::{ErrorClass, Result};
use serde_json::json;

use crate::storage::backend::{DomainMaintenanceHook, StorageSnapshot};
use crate::storage::config::{StoreBackendConfig, StoreCapacityBudget};
use crate::storage::error::{SqliteJournalMode, SqliteVerificationFinding};
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, MESSAGE_INDEX_NAMESPACE,
    TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::sqlite::queries::prefix_upper_bound;
use crate::storage::tests::{
    native_persistent_profile, run_core_invariants_on_storage, sample_receipt_with_kind, temp_dir,
};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
};
use crate::storage::MemoryStorage;

#[test]
fn prefix_upper_bound_handles_multibyte_utf8_scalars_exactly() {
    // Regression for G5/G2: trailing 0xBF / 0x7F bytes must advance Unicode scalar, never parent byte.
    assert_eq!(
        prefix_upper_bound("a\u{4E3F}"),
        Some("a\u{4E40}".to_string())
    );
    assert_eq!(
        prefix_upper_bound("space:中\u{4E3F}"),
        Some("space:中\u{4E40}".to_string())
    );
    assert_eq!(prefix_upper_bound("\u{4E3F}"), Some("\u{4E40}".to_string()));
    assert_eq!(prefix_upper_bound("a\x7f"), Some("a\u{0080}".to_string()));
    assert_eq!(
        prefix_upper_bound("a\u{D7FF}"),
        Some("a\u{E000}".to_string())
    );
    assert_eq!(prefix_upper_bound("\u{10FFFF}"), None);
    assert_eq!(prefix_upper_bound("a\u{10FFFF}"), Some("b".to_string()));
}

#[test]
fn sqlite_wal_live_reader_compaction_cjk_attach_and_read_pool_fail_fast() {
    let dir = temp_dir("sqlite-wal-full");
    let db_path = dir.join("memory.sqlite3");
    let profile = native_persistent_profile();
    let cfg = StoreBackendConfig::sqlite(&db_path, profile)
        .unwrap()
        .with_sqlite_journal_mode(SqliteJournalMode::Wal)
        .with_sqlite_reader_pool_size(4);

    let storage = MemoryStorage::open(cfg).unwrap();
    // WAL with fsync=true (default) must enforce PRAGMA synchronous = FULL (2).
    assert_eq!(
        storage.test_query_sqlite_pragma_i64("synchronous").unwrap(),
        2
    );
    let original_store_id = storage.open_report().physical_store_id().unwrap();
    run_core_invariants_on_storage(&storage);

    // Negative 9 + Negative 5 + Golden Vector 3:
    // Seed plaintext sentinel, delete it, then run `compact_sqlite` WHILE 4 reader threads are
    // actively hammering `with_snapshot` concurrently!
    let sentinel = "SECRET_SENTINEL_MUST_NOT_SURVIVE_COMPACTION_987654321";
    storage
        .commit(
            WriteBatch::new("tx-secret").with_mutation(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: "turn-1:item-1".to_string(),
                value: json!({"text": sentinel}),
            }),
        )
        .unwrap();
    storage
        .commit(
            WriteBatch::new("tx-secret-del").with_mutation(Mutation::DeleteJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: "turn-1:item-1".to_string(),
            }),
        )
        .unwrap();

    let storage_arc = Arc::new(storage);
    let stop = Arc::new(AtomicBool::new(false));
    let started = Arc::new(Barrier::new(5));
    let mut readers = Vec::new();
    for reader_idx in 0..4 {
        let s = Arc::clone(&storage_arc);
        let flag = Arc::clone(&stop);
        let b = Arc::clone(&started);
        readers.push(thread::spawn(move || {
            b.wait();
            let mut reads = 0usize;
            while !flag.load(Ordering::Relaxed) || reads < 15 {
                let val = s
                    .with_snapshot(|snap| snap.get_json("world_sense", "k1"))
                    .unwrap_or_else(|e| {
                        panic!("reader {reader_idx} failed during compaction: {e}")
                    });
                assert!(val.is_some());
                reads += 1;
            }
            reads
        }));
    }

    // Trigger compaction + concurrent writes WHILE all 4 readers are actively looping.
    started.wait();
    let compact_report = storage_arc.compact_sqlite(None).unwrap();
    assert!(compact_report.checkpointed);
    assert_eq!(compact_report.physical_store_id, original_store_id);

    storage_arc
        .commit(
            WriteBatch::new("tx-post-compact").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "after-compact".to_string(),
                value: json!({"alive": true}),
            }),
        )
        .unwrap();
    stop.store(true, Ordering::Relaxed);
    for h in readers {
        assert!(h.join().unwrap() >= 15);
    }

    // Second compaction flushes `after-compact` into main file; verify zero sentinel in main & sidecars.
    storage_arc.compact_sqlite(None).unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let p = dir.join(format!("memory.sqlite3{suffix}"));
        if p.exists() {
            let raw = fs::read(&p).unwrap();
            assert!(
                !raw.windows(sentinel.len())
                    .any(|w| w == sentinel.as_bytes()),
                "deleted plaintext sentinel leaked into {}",
                p.display()
            );
        }
    }

    // Single-file copy (without -wal/-shm) reopens cleanly with identical store_id & data.
    let copy_path = dir.join("copied_main_only.sqlite3");
    fs::copy(&db_path, &copy_path).unwrap();
    let copied = MemoryStorage::open(
        StoreBackendConfig::sqlite(&copy_path, profile)
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::Wal),
    )
    .unwrap();
    assert_eq!(
        copied.open_report().physical_store_id().unwrap(),
        original_store_id
    );
    assert_eq!(
        copied.get_json("world_sense", "after-compact").unwrap(),
        Some(json!({"alive": true}))
    );
    drop(copied);

    // Negative 10 + CJK UTF-8 boundary + exact-address SQLite ATTACH swap:
    // Prefix scan for "a丿" (trailing 0xBF scalar) MUST return ONLY "a丿:old", never sibling "a乀:sibling".
    let soul_receipt = sample_receipt_with_kind(
        "op-attach-soul",
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        MemoryMutationOperationKind::SoulRevision,
    );
    let pub_receipt = sample_receipt_with_kind(
        "op-attach-pub",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        MemoryMutationOperationKind::Write,
    );
    let ev_old = MemoryStoreEvent::new(
        "ev-swap-old",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("a", "o", "cli", "chat")
            .with_memory_space("space-1")
            .with_subject("subj-a"),
        10,
    );
    let ev_sibling = MemoryStoreEvent::new(
        "ev-swap-sibling",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("a", "o", "cli", "chat")
            .with_memory_space("space-1")
            .with_subject("subj-b"),
        11,
    );
    let ev_new = MemoryStoreEvent::new(
        "ev-swap-new",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("a", "o", "cli", "chat")
            .with_memory_space("space-1")
            .with_subject("subj-a"),
        12,
    );
    storage_arc
        .commit(
            WriteBatch::new("tx-cjk-seed")
                .with_precondition(Precondition::JsonAbsent {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "a\u{4E3F}:r-soul".to_string(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "a\u{4E3F}:old".to_string(),
                    value: json!({"old": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "a\u{4E40}:sibling".to_string(),
                    value: json!({"sibling": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                    key: "a\u{4E3F}:kr".to_string(),
                    value: json!({"keep": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "a\u{4E3F}:r-soul".to_string(),
                    value: serde_json::to_value(&soul_receipt).unwrap(),
                })
                .with_mutation(Mutation::PutBlob {
                    namespace: "state_fs".to_string(),
                    key: "a\u{4E3F}:b-old".to_string(),
                    bytes: b"old-blob".to_vec(),
                })
                .with_mutation(Mutation::PutBlob {
                    namespace: "state_fs".to_string(),
                    key: "a\u{4E40}:b-sib".to_string(),
                    bytes: b"sib-blob".to_vec(),
                })
                .with_mutation(Mutation::AppendEvent(ev_old))
                .with_mutation(Mutation::AppendEvent(ev_sibling)),
        )
        .unwrap();

    let scanned = storage_arc
        .list_json_prefix("world_sense", "a\u{4E3F}")
        .unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].0, "a\u{4E3F}:old");
    assert_eq!(
        storage_arc
            .with_snapshot(|s| s.list_blob_keys_prefix("state_fs", "a\u{4E3F}"))
            .unwrap(),
        vec!["a\u{4E3F}:b-old".to_string()]
    );

    let staged_path = dir.join("staged.sqlite3");
    let staged = MemoryStorage::open(
        StoreBackendConfig::sqlite(&staged_path, profile)
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict),
    )
    .unwrap();
    staged
        .commit(
            WriteBatch::new("tx-staged")
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "a\u{4E3F}:new".to_string(),
                    value: json!({"from": "staged"}),
                })
                .with_mutation(Mutation::PutBlob {
                    namespace: "state_fs".to_string(),
                    key: "a\u{4E3F}:b-new".to_string(),
                    bytes: b"new-blob".to_vec(),
                })
                .with_mutation(Mutation::AppendEvent(ev_new)),
        )
        .unwrap();
    drop(staged);

    let del_json = vec![("world_sense".to_string(), "a\u{4E3F}:old".to_string())];
    let del_blobs = vec![("state_fs".to_string(), "a\u{4E3F}:b-old".to_string())];
    let del_events = vec!["ev-swap-old".to_string()];
    let extra_ok = vec![(
        "procedural_source_dependents".to_string(),
        "dep:k1".to_string(),
        json!({"ok": true}),
    )];
    let gen = storage_arc.with_snapshot(|s| s.generation()).unwrap();
    let gen_err = storage_arc
        .replace_exact_scope_from_staged_sqlite(
            &staged_path,
            &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec {
                include_private: true,
                expected_generation: gen.saturating_sub(1),
                expected_subject_authority: None,
                delete_json: &del_json,
                delete_blobs: &del_blobs,
                delete_event_ids: &del_events,
                extra_derived_json: &extra_ok,
            },
        )
        .unwrap_err();
    assert_eq!(gen_err.class(), Some(ErrorClass::Conflict));

    // Disallowed namespace in extra_derived_json must fail closed.
    let extra_bad = vec![("world_sense".to_string(), "bad".to_string(), json!({}))];
    assert!(storage_arc
        .replace_exact_scope_from_staged_sqlite(
            &staged_path,
            &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec {
                include_private: true,
                expected_generation: gen,
                expected_subject_authority: None,
                delete_json: &del_json,
                delete_blobs: &del_blobs,
                delete_event_ids: &del_events,
                extra_derived_json: &extra_bad,
            },
        )
        .is_err());

    let swap_report = storage_arc
        .replace_exact_scope_from_staged_sqlite(
            &staged_path,
            &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec {
                include_private: true,
                expected_generation: gen,
                expected_subject_authority: None,
                delete_json: &del_json,
                delete_blobs: &del_blobs,
                delete_event_ids: &del_events,
                extra_derived_json: &extra_ok,
            },
        )
        .unwrap();
    assert_eq!(swap_report.deleted_json, 1);
    assert_eq!(swap_report.inserted_json, 1);
    assert_eq!(swap_report.deleted_blobs, 1);
    assert_eq!(swap_report.inserted_blobs, 1);
    assert_eq!(swap_report.deleted_events, 1);
    assert_eq!(swap_report.inserted_events, 1);
    assert_eq!(
        storage_arc
            .get_json("world_sense", "a\u{4E3F}:old")
            .unwrap(),
        None
    );
    assert_eq!(
        storage_arc
            .get_json("world_sense", "a\u{4E3F}:new")
            .unwrap(),
        Some(json!({"from": "staged"}))
    );
    assert_eq!(
        storage_arc
            .get_json("world_sense", "a\u{4E40}:sibling")
            .unwrap(),
        Some(json!({"sibling": true}))
    );
    assert_eq!(
        storage_arc
            .get_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, "a\u{4E3F}:kr")
            .unwrap(),
        Some(json!({"keep": true}))
    );
    assert_eq!(
        storage_arc
            .get_json("procedural_source_dependents", "dep:k1")
            .unwrap(),
        Some(json!({"ok": true}))
    );
    assert_eq!(
        storage_arc.get_blob("state_fs", "a\u{4E40}:b-sib").unwrap(),
        Some(b"sib-blob".to_vec())
    );
    assert_eq!(
        storage_arc.get_blob("state_fs", "a\u{4E3F}:b-new").unwrap(),
        Some(b"new-blob".to_vec())
    );

    // Deleting or overwriting a preserved local Soul receipt MUST fail closed.
    let gen2 = storage_arc.with_snapshot(|s| s.generation()).unwrap();
    let del_soul = vec![(
        MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
        "a\u{4E3F}:r-soul".to_string(),
    )];
    let empty_staged = dir.join("staged_empty.sqlite3");
    let _ = MemoryStorage::open(
        StoreBackendConfig::sqlite(&empty_staged, profile)
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict),
    )
    .unwrap();
    assert!(storage_arc
        .replace_exact_scope_from_staged_sqlite(
            &empty_staged,
            &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec {
                include_private: true,
                expected_generation: gen2,
                expected_subject_authority: None,
                delete_json: &del_soul,
                delete_blobs: &[],
                delete_event_ids: &[],
                extra_derived_json: &[],
            },
        )
        .unwrap_err()
        .to_string()
        .contains("cannot delete preserved local mutation receipt"));

    let evil_staged_path = dir.join("staged_evil_overwrite.sqlite3");
    {
        let evil = MemoryStorage::open(
            StoreBackendConfig::sqlite(&evil_staged_path, profile)
                .unwrap()
                .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict),
        )
        .unwrap();
        evil.commit(
            WriteBatch::new("tx-evil-stage")
                .with_precondition(Precondition::JsonAbsent {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "a\u{4E3F}:r-soul".to_string(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "a\u{4E3F}:r-soul".to_string(),
                    value: serde_json::to_value(&pub_receipt).unwrap(),
                }),
        )
        .unwrap();
    }
    let overwrite_err = storage_arc
        .replace_exact_scope_from_staged_sqlite(
            &evil_staged_path,
            &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec {
                include_private: true,
                expected_generation: gen2,
                expected_subject_authority: None,
                delete_json: &[],
                delete_blobs: &[],
                delete_event_ids: &[],
                extra_derived_json: &[],
            },
        )
        .unwrap_err();
    assert!(overwrite_err
        .to_string()
        .contains("cannot overwrite preserved local document"));
    assert_eq!(
        storage_arc
            .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "a\u{4E3F}:r-soul")
            .unwrap(),
        Some(serde_json::to_value(&soul_receipt).unwrap())
    );

    // Event history pagination retains events beyond single-tx event_log_max_items.
    let mut seq = 0u64;
    let mut all_ids = Vec::new();
    loop {
        let (page, has_more) = storage_arc
            .read_sqlite_events_page(seq, 1024 * 1024, 1)
            .unwrap();
        for (s, ev) in page {
            seq = s;
            all_ids.push(ev.event_id);
        }
        if !has_more {
            break;
        }
    }
    assert!(all_ids.contains(&"ev-swap-sibling".to_string()));
    assert!(all_ids.contains(&"ev-swap-new".to_string()));
    assert!(!all_ids.contains(&"ev-swap-old".to_string()));
    assert!(storage_arc.read_sqlite_events_page(0, 4096, 0).is_err());
    assert_eq!(
        storage_arc
            .read_sqlite_events_page(u64::MAX, 4096, 10)
            .unwrap(),
        (Vec::new(), false)
    );

    // Regression for G6: drained ReadPool MUST fail fast rather than deadlocking `with_snapshot`.
    storage_arc.test_drain_sqlite_read_pool().unwrap();
    let pool_err = storage_arc
        .with_snapshot(|s| s.get_json("world_sense", "k1"))
        .unwrap_err();
    assert!(pool_err
        .to_string()
        .contains("sqlite_read_pool_unavailable"));

    drop(storage_arc);
    let _ = fs::remove_dir_all(&dir);
}

struct TestDomainHook {
    saw_verify: AtomicBool,
    saw_plan: AtomicBool,
}

impl DomainMaintenanceHook for TestDomainHook {
    fn verify_domain(
        &self,
        snapshot: &dyn StorageSnapshot,
    ) -> Result<Vec<SqliteVerificationFinding>> {
        self.saw_verify.store(true, Ordering::SeqCst);
        let repaired_marker =
            snapshot.get_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, "domain-repaired")?;
        if repaired_marker.is_none() {
            Ok(vec![SqliteVerificationFinding {
                stage: "test_domain_derived_missing",
                namespace: Some(TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string()),
                row_id: None,
                derived_index: true,
            }])
        } else {
            Ok(Vec::new())
        }
    }

    fn plan_domain_repairs(&self, _snapshot: &dyn StorageSnapshot) -> Result<Option<WriteBatch>> {
        self.saw_plan.store(true, Ordering::SeqCst);
        Ok(Some(WriteBatch::new("tx-domain-repair").with_mutation(
            Mutation::PutJson {
                namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                key: "domain-repaired".to_string(),
                value: json!({"ok": true}),
            },
        )))
    }
}

#[test]
fn sqlite_triggers_three_way_verify_repair_and_delete_strict_pragmas() {
    let dir = temp_dir("sqlite-verify-repair-strict");
    let profile = native_persistent_profile();

    // Negative 6: v36 SQLite DB rejected fail-closed without mutation.
    let legacy_path = dir.join("legacy_v36.sqlite3");
    {
        let conn = rusqlite::Connection::open(&legacy_path).unwrap();
        conn.execute_batch("PRAGMA application_id = 0x424D454D; PRAGMA user_version = 36;")
            .unwrap();
    }
    let err = MemoryStorage::open(StoreBackendConfig::sqlite(&legacy_path, profile).unwrap())
        .err()
        .expect("v36 must fail");
    assert!(err.to_string().contains("unsupported_store_schema_version"));

    // Negative 7: DeleteStrict mode enforces secure_delete=ON and zero WAL/SHM/journal sidecars.
    let strict_path = dir.join("strict.sqlite3");
    let strict = MemoryStorage::open(
        StoreBackendConfig::sqlite(&strict_path, profile)
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict),
    )
    .unwrap();
    assert_eq!(
        strict
            .test_query_sqlite_pragma_i64("secure_delete")
            .unwrap(),
        1
    );
    assert_eq!(
        strict.test_query_sqlite_pragma_i64("synchronous").unwrap(),
        2
    );
    let term_a = "00112233445566778899aabbccddeeff";
    let term_b = "ffeeddccbbaa99887766554433221100";
    let msg_doc = |terms: &[&str]| {
        json!({
            "locator": {
                "key": {
                    "memory_space_id": "space-1",
                    "channel_id": "ch-1",
                    "conversation_id": "conv-1"
                },
                "mounted_subject_id": "sub-1",
                "observed_at": 12345
            },
            "lifecycle": "active",
            "redaction": "none",
            "terms": terms
        })
    };

    // Exercise INSERT, UPDATE, and DELETE triggers on `conversation_message_index`.
    strict
        .commit(
            WriteBatch::new("tx-msg-ins").with_mutation(Mutation::PutJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: "msg-1".to_string(),
                value: msg_doc(&[term_a]),
            }),
        )
        .unwrap();
    strict
        .commit(
            WriteBatch::new("tx-msg-upd").with_mutation(Mutation::PutJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: "msg-1".to_string(),
                value: msg_doc(&[term_b]),
            }),
        )
        .unwrap();
    assert!(strict.verify_sqlite(None).unwrap().is_valid());

    // Sabotage `bm_transcript_terms` & `bm_term_counts` by wiping both tables:
    // three-way verification MUST detect the missing inverted index entries!
    drop(strict);
    {
        let raw_conn = rusqlite::Connection::open(&strict_path).unwrap();
        raw_conn
            .execute_batch("DELETE FROM bm_transcript_terms; DELETE FROM bm_term_counts;")
            .unwrap();
    }

    let strict = MemoryStorage::open(
        StoreBackendConfig::sqlite(&strict_path, profile)
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict),
    )
    .unwrap();
    assert_eq!(
        strict
            .test_query_sqlite_pragma_i64("secure_delete")
            .unwrap(),
        1
    );
    assert_eq!(
        strict.test_query_sqlite_pragma_i64("synchronous").unwrap(),
        2
    );
    let bad_report = strict.verify_sqlite(None).unwrap();
    assert!(!bad_report.is_valid());
    assert!(bad_report
        .findings
        .iter()
        .any(|f| f.stage == "transcript_term_index_mismatch" && f.derived_index));

    // Repair rebuilds derived term indexes AND executes injected DomainMaintenanceHook.
    let hook = TestDomainHook {
        saw_verify: AtomicBool::new(false),
        saw_plan: AtomicBool::new(false),
    };
    let repaired = strict.repair_sqlite(Some(&hook)).unwrap();
    assert!(repaired.repaired);
    assert!(repaired.verification.is_valid());
    assert!(hook.saw_verify.load(Ordering::SeqCst));
    assert!(hook.saw_plan.load(Ordering::SeqCst));
    assert_eq!(
        strict
            .get_json(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, "domain-repaired")
            .unwrap(),
        Some(json!({"ok": true}))
    );

    // Exercise DELETE trigger and verify index remains clean.
    strict
        .commit(
            WriteBatch::new("tx-msg-del").with_mutation(Mutation::DeleteJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: "msg-1".to_string(),
            }),
        )
        .unwrap();
    assert!(strict.verify_sqlite(Some(&hook)).unwrap().is_valid());

    // Confirm DeleteStrict leaves zero sidecars.
    assert!(!dir.join("strict.sqlite3-wal").exists());
    assert!(!dir.join("strict.sqlite3-shm").exists());
    assert!(!dir.join("strict.sqlite3-journal").exists());

    // Regression for F-3: corrupt JSON in `conversation_message_index` (derived) vs `world_sense`
    // (authoritative) must yield structured `corrupt_json_value` findings with exact `derived_index`
    // classification instead of crashing with SQLite error.
    drop(strict);
    {
        let raw_conn = rusqlite::Connection::open(&strict_path).unwrap();
        raw_conn
            .execute_batch(
                "DROP TRIGGER bm_message_terms_insert;
                 DROP INDEX bm_messages_time;
                 DROP INDEX bm_messages_scope_time;
                 INSERT INTO bm_kv(namespace, key, value_json, updated_seq)
                 VALUES ('conversation_message_index', 'corrupt-msg', '{not-valid-json', 99),
                        ('world_sense', 'corrupt-auth', '{not-valid-json', 100);",
            )
            .unwrap();
    }
    let strict_corrupt = MemoryStorage::open(
        StoreBackendConfig::sqlite(&strict_path, profile)
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict),
    )
    .unwrap();
    let corrupt_report = strict_corrupt.verify_sqlite(None).unwrap();
    assert!(!corrupt_report.is_valid());
    assert!(corrupt_report.findings.iter().any(|f| {
        f.stage == "corrupt_json_value"
            && f.namespace.as_deref() == Some("conversation_message_index")
            && f.derived_index
    }));
    assert!(corrupt_report.findings.iter().any(|f| {
        f.stage == "corrupt_json_value"
            && f.namespace.as_deref() == Some("world_sense")
            && !f.derived_index
    }));
    drop(strict_corrupt);

    let _ = fs::remove_dir_all(&dir);
    let _ = StoreCapacityBudget::full();
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn sqlite_unavailable_headroom_mounts_read_only_capacity_and_blocks_all_writes() {
    use bm_core::resource::{RuntimeResourceUnavailableReason, UnavailableRuntimeResourceProbe};

    use crate::storage::error::{StoreMountMode, STORE_MEDIUM_CAPACITY_STAGE};
    use crate::storage::schema::{STORE_SCHEMA_ID, STORE_SCHEMA_VERSION};
    use crate::storage::types::StoreSnapshot;

    let dir = temp_dir("sqlite-ro-capacity");
    let db_path = dir.join("ro.sqlite3");
    let profile = native_persistent_profile();

    // Create and seed a normal SQLite DB first.
    {
        let rw =
            MemoryStorage::open(StoreBackendConfig::sqlite(&db_path, profile).unwrap()).unwrap();
        assert_eq!(rw.open_report().mount_mode, StoreMountMode::ReadWrite);
        rw.commit(WriteBatch::new("tx-seed").with_mutation(Mutation::PutJson {
            namespace: "world_sense".to_string(),
            key: "k1".to_string(),
            value: json!({"v": 1}),
        }))
        .unwrap();
    }

    // Reopen existing DB with unavailable storage probe (`filesystem_headroom == None`):
    // MUST fail closed to `StoreMountMode::ReadOnlyCapacity` (F-2).
    let ro_cfg = StoreBackendConfig::sqlite(&db_path, profile).unwrap();
    let ro = MemoryStorage::open_with_firmware_resource_probe(
        ro_cfg,
        Some(Arc::new(UnavailableRuntimeResourceProbe::new(
            RuntimeResourceUnavailableReason::StorageUnavailable,
        ))),
    )
    .unwrap();
    assert_eq!(
        ro.open_report().mount_mode,
        StoreMountMode::ReadOnlyCapacity
    );
    assert_eq!(
        ro.get_json("world_sense", "k1").unwrap(),
        Some(json!({"v": 1}))
    );

    let err_commit = ro
        .commit(
            WriteBatch::new("tx-ro-fail").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "k2".to_string(),
                value: json!({"v": 2}),
            }),
        )
        .unwrap_err();
    assert_eq!(err_commit.stage(), STORE_MEDIUM_CAPACITY_STAGE);

    let err_snap = ro
        .replace_snapshot(StoreSnapshot {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err_snap.stage(), STORE_MEDIUM_CAPACITY_STAGE);

    assert_eq!(
        ro.repair_sqlite(None).unwrap_err().stage(),
        STORE_MEDIUM_CAPACITY_STAGE
    );
    assert_eq!(
        ro.compact_sqlite(None).unwrap_err().stage(),
        STORE_MEDIUM_CAPACITY_STAGE
    );
    assert_eq!(
        ro.replace_exact_scope_from_staged_sqlite(
            &db_path,
            &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec {
                include_private: false,
                expected_generation: 0,
                expected_subject_authority: None,
                delete_json: &[],
                delete_blobs: &[],
                delete_event_ids: &[],
                extra_derived_json: &[],
            },
        )
        .unwrap_err()
        .stage(),
        STORE_MEDIUM_CAPACITY_STAGE
    );

    drop(ro);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn observational_replay_event_persists_without_advancing_generation() {
    let dir = temp_dir("obs_replay_gen");
    let db_path = dir.join("store.sqlite3");
    let storage = MemoryStorage::open(
        StoreBackendConfig::sqlite(&db_path, native_persistent_profile()).unwrap(),
    )
    .unwrap();
    let gen0 = storage.with_snapshot(|s| s.generation()).unwrap();

    // Pure system-scoped observational replay lifecycle event must persist without advancing generation.
    let replay_ev = MemoryStoreEvent::new(
        "ev-replay-obs-1",
        MemoryStoreEventKind::RuntimeLifecycle,
        StoreEventScope::system("replay"),
        1_800_000_001,
    )
    .with_plane("runtime_lifecycle")
    .with_record_key("replay")
    .with_payload("operation", "replay")
    .with_payload("runtime_operation", "replay");
    let rep = storage
        .commit(WriteBatch::new("tx-obs-replay").with_mutation(Mutation::AppendEvent(replay_ev)))
        .unwrap();
    assert_eq!(rep.generation, gen0);
    assert_eq!(storage.with_snapshot(|s| s.generation()).unwrap(), gen0);
    let events = storage.with_snapshot(|s| s.read_events()).unwrap();
    assert!(events.iter().any(|e| e.event_id == "ev-replay-obs-1"));

    // Non-replay RuntimeLifecycle event MUST advance generation.
    let write_ev = MemoryStoreEvent::new(
        "ev-write-lc-1",
        MemoryStoreEventKind::RuntimeLifecycle,
        StoreEventScope::system("write"),
        1_800_000_002,
    )
    .with_plane("runtime_lifecycle")
    .with_record_key("write")
    .with_payload("operation", "write")
    .with_payload("runtime_operation", "write");
    let rep2 = storage
        .commit(WriteBatch::new("tx-write-lc").with_mutation(Mutation::AppendEvent(write_ev)))
        .unwrap();
    assert_eq!(rep2.generation, gen0 + 1);
    assert_eq!(storage.with_snapshot(|s| s.generation()).unwrap(), gen0 + 1);

    drop(storage);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn archive_swap_rejects_deleting_always_preserve_local_namespace() {
    let dir = temp_dir("swap_always_preserve");
    let main_path = dir.join("main.sqlite3");
    let staged_path = dir.join("staged.sqlite3");
    let profile = native_persistent_profile();
    let main =
        MemoryStorage::open(StoreBackendConfig::sqlite(&main_path, profile).unwrap()).unwrap();
    let _staged = MemoryStorage::open(
        StoreBackendConfig::sqlite(&staged_path, profile)
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict),
    )
    .unwrap();
    drop(_staged);

    let gen0 = main.with_snapshot(|s| s.generation()).unwrap();
    let err = main
        .replace_exact_scope_from_staged_sqlite(
            &staged_path,
            &crate::storage::sqlite::archive_swap::ExactScopeSwapSpec {
                include_private: true,
                expected_generation: gen0,
                expected_subject_authority: None,
                delete_json: &[("perception_turn_taints".to_string(), "taint-1".to_string())],
                delete_blobs: &[],
                delete_event_ids: &[],
                extra_derived_json: &[],
            },
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("cannot delete always-preserved local namespace"),
        "unexpected error: {err}"
    );
    drop(main);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn authority_headroom_guards_repair_compact_and_readonly_upgrade() {
    use crate::storage::error::StoreMountMode;
    use bm_core::resource::{
        HostRuntimeResourceProbe, RuntimeResourceObservation, RuntimeResourceProbe,
    };
    use std::sync::atomic::AtomicU64;

    struct AdjustableProbe {
        host: HostRuntimeResourceProbe,
        total_bytes: u64,
        available_bytes: AtomicU64,
    }
    impl RuntimeResourceProbe for AdjustableProbe {
        fn probe(&self, now_unix_secs: u64) -> Result<RuntimeResourceObservation> {
            let mut sample = self.host.probe(now_unix_secs)?;
            sample.storage_total_bytes = Some(self.total_bytes);
            sample.storage_available_bytes = Some(self.available_bytes.load(Ordering::SeqCst));
            sample.ttl_ms = 300_000;
            Ok(sample)
        }
    }

    let dir = temp_dir("authority_headroom_maint_and_upgrade");
    let db_path = dir.join("memory.sqlite3");
    let profile = native_persistent_profile();
    let total = 32 * 1024 * 1024u64;
    let reserve = bm_core::budget::FilesystemHeadroom::from_volume_bytes(total, total)
        .unwrap()
        .reserve_bytes;
    let probe = Arc::new(AdjustableProbe {
        host: HostRuntimeResourceProbe::for_persistent_filesystem(&dir).unwrap(),
        total_bytes: total,
        available_bytes: AtomicU64::new(total),
    });

    let cfg = StoreBackendConfig::sqlite(&db_path, profile).unwrap();
    let storage =
        MemoryStorage::open_with_firmware_resource_probe(cfg.clone(), Some(probe.clone())).unwrap();
    assert_eq!(storage.open_report().mount_mode, StoreMountMode::ReadWrite);
    assert!(!storage.is_read_only_capacity());

    storage
        .commit(WriteBatch::new("tx-seed").with_mutation(Mutation::PutJson {
            namespace: "skill_meta".to_string(),
            key: "order".to_string(),
            value: json!({"order": ["alpha"]}),
        }))
        .unwrap();

    // Shrink authority headroom to 1 byte while OS volume still has plenty of space.
    probe.available_bytes.store(reserve + 1, Ordering::SeqCst);
    let now = crate::storage::sqlite::capacity::now_unix_secs().max(1);
    storage.runtime_budget_authority().refresh(now).unwrap();

    let del_batch = WriteBatch::new("tx-del").with_mutation(Mutation::DeleteJson {
        namespace: "skill_meta".to_string(),
        key: "order".to_string(),
    });
    assert_eq!(
        storage.commit(del_batch.clone()).unwrap_err().stage(),
        "store_medium_capacity"
    );
    assert_eq!(
        storage.compact_sqlite(None).unwrap_err().stage(),
        "store_medium_capacity"
    );

    // Exhaust authority headroom to 0 bytes -> repair_sqlite fails closed on ReadWrite store.
    probe.available_bytes.store(reserve, Ordering::SeqCst);
    storage.runtime_budget_authority().refresh(now + 1).unwrap();
    assert_eq!(
        storage.repair_sqlite(None).unwrap_err().stage(),
        "store_medium_capacity"
    );

    // Restore headroom -> delete-only batch, repair, and compact all succeed.
    probe.available_bytes.store(total, Ordering::SeqCst);
    storage.runtime_budget_authority().refresh(now + 2).unwrap();
    storage.commit(del_batch).unwrap();
    storage.repair_sqlite(None).unwrap();
    storage.compact_sqlite(None).unwrap();
    drop(storage);

    // Reopen existing store at 0 headroom -> mounts ReadOnlyCapacity and upgrades cleanly in place.
    probe.available_bytes.store(reserve, Ordering::SeqCst);
    let ro = MemoryStorage::open_with_firmware_resource_probe(cfg, Some(probe.clone())).unwrap();
    assert_eq!(
        ro.open_report().mount_mode,
        StoreMountMode::ReadOnlyCapacity
    );
    assert!(ro.is_read_only_capacity());
    assert_eq!(
        ro.commit(
            WriteBatch::new("tx-ro-blocked").with_mutation(Mutation::PutJson {
                namespace: "skill_meta".to_string(),
                key: "after".to_string(),
                value: json!({"ok": true}),
            })
        )
        .unwrap_err()
        .stage(),
        "store_medium_capacity"
    );
    probe.available_bytes.store(total, Ordering::SeqCst);
    ro.runtime_budget_authority().refresh(now + 3).unwrap();
    ro.commit(
        WriteBatch::new("tx-ro-upgraded").with_mutation(Mutation::PutJson {
            namespace: "skill_meta".to_string(),
            key: "after".to_string(),
            value: json!({"ok": true}),
        }),
    )
    .unwrap();
    assert!(!ro.is_read_only_capacity());

    drop(ro);
    let _ = fs::remove_dir_all(&dir);
}
