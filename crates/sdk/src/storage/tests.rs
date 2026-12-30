//! Cross-backend negative-case, WAL concurrency, compaction, and crash-recovery tests for `storage`.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Barrier};
use std::thread;

use bm_core::budget::{
    MutationOperationReceiptCapacityExhaustion, MutationOperationReceiptQuota,
    MutationOperationReceiptRetentionPolicy,
};
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{CapabilityUnavailableReason, Error, ErrorClass};
use serde_json::json;

use crate::storage::archive::{
    mutation_receipt_included_in_archive, validate_archive_blob_namespace,
    validate_archive_json_namespace,
};
use crate::storage::backend::sha256_bytes;
use crate::storage::config::StoreBackendConfig;
use crate::storage::embedded::storage_io::{DefaultVfsStorageIo, EmbeddedStorageIo};
use crate::storage::embedded::wal::{decode_compact_snapshot, decode_wal_stream, WAL_LOG_FILE};
use crate::storage::schema::{
    BLOB_NAMESPACES, JSON_NAMESPACES, PERCEPTION_MEDIA_NAMESPACE, SUBJECT_AUTHORITY_NAMESPACE,
};
use crate::storage::types::{
    IdempotencySpec, MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition,
    StoreEventScope, WriteBatch, WritePrivilege,
};
use crate::storage::MemoryStorage;

pub(super) fn native_persistent_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::ServerLinuxMemoryGateway
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

pub(super) fn temp_dir(label: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "bm-storage-s1-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&base).unwrap();
    base
}

pub(super) fn sample_receipt_with_kind(
    op_id: &str,
    intent_hex: &str,
    kind: MemoryMutationOperationKind,
) -> MemoryMutationReceipt {
    let identity =
        MemoryMutationOperationIdentity::new(op_id, "space-1", "subject-1", "actor-1", kind)
            .expect("valid identity");
    MemoryMutationReceipt::new(
        identity,
        intent_hex,
        "sha256:1111111111111111111111111111111111111111111111111111111111111111",
        "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        MemoryMutationEffect::Changed,
        1,
        100,
    )
    .expect("valid receipt")
}

fn sample_receipt(op_id: &str, intent_hex: &str) -> MemoryMutationReceipt {
    sample_receipt_with_kind(
        op_id,
        intent_hex,
        MemoryMutationOperationKind::ConversationCompaction,
    )
}

fn sample_event(id: &str) -> MemoryStoreEvent {
    MemoryStoreEvent::new(
        id,
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("agent", "owner", "cli", "chat")
            .with_memory_space("space-1")
            .with_subject("subject-1"),
        100,
    )
    .with_plane("world_sense")
    .with_record_key("k1")
}

#[test]
fn namespace_registry_is_exact_110_json_6_blob_and_no_audit_mirror() {
    assert_eq!(JSON_NAMESPACES.len(), 110);
    assert_eq!(BLOB_NAMESPACES.len(), 6);
    let mut seen = std::collections::BTreeSet::new();
    for spec in JSON_NAMESPACES {
        assert!(
            seen.insert(spec.namespace),
            "duplicate json namespace {}",
            spec.namespace
        );
        assert_ne!(spec.namespace, "memory_mutation_audits");
    }
    let mut seen_blobs = std::collections::BTreeSet::new();
    for spec in BLOB_NAMESPACES {
        assert!(
            seen_blobs.insert(spec.namespace),
            "duplicate blob namespace {}",
            spec.namespace
        );
    }
}

#[test]
fn embedded_storage_io_allows_non_send_implementations() {
    struct LocalNonSendIo {
        _marker: Rc<Cell<usize>>,
    }
    impl EmbeddedStorageIo for LocalNonSendIo {
        fn ensure_dir(&self, _: &str) -> bm_core::Result<()> {
            Ok(())
        }
        fn file_exists(&self, _: &str) -> bm_core::Result<bool> {
            Ok(false)
        }
        fn read_file_optional(&self, _: &str, _: usize) -> bm_core::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn write_file_durable(&self, _: &str, _: &[u8], _: bool) -> bm_core::Result<()> {
            Ok(())
        }
        fn write_file_atomic(&self, _: &str, _: &str, _: &[u8], _: bool) -> bm_core::Result<()> {
            Ok(())
        }
        fn append_file_durable(&self, _: &str, _: &[u8], _: bool) -> bm_core::Result<()> {
            Ok(())
        }
        fn remove_file_if_present(&self, _: &str) -> bm_core::Result<()> {
            Ok(())
        }
        fn list_files_optional(&self, _: &str) -> bm_core::Result<Vec<String>> {
            Ok(Vec::new())
        }
    }
    let local = LocalNonSendIo {
        _marker: Rc::new(Cell::new(0)),
    };
    let port: &dyn EmbeddedStorageIo = &local;
    assert!(!port.file_exists("mf.j").unwrap());
}

pub(super) fn run_core_invariants_on_storage(storage: &MemoryStorage) {
    // Negative 1: Protected Soul / Relationship / SubjectAuthority rejected under Standard.
    for protected_ns in [
        "self_authored_core",
        "subject_soul_lifecycle_heads",
        "relationship_source_constitutions",
        SUBJECT_AUTHORITY_NAMESPACE,
    ] {
        let err = storage
            .commit(
                WriteBatch::new("tx-unauth").with_mutation(Mutation::PutJson {
                    namespace: protected_ns.to_string(),
                    key: "k1".to_string(),
                    value: json!({"v": 1}),
                }),
            )
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::CapabilityUnavailable {
                    reason: CapabilityUnavailableReason::PermissionDenied,
                    ..
                }
            ),
            "expected PermissionDenied for {protected_ns}, got: {err:?}"
        );
    }

    // SoulGovernance cannot mutate RelationshipSourceGovernance (strict least privilege).
    let rel_err = storage
        .commit(
            WriteBatch::new("tx-soul-cannot-write-rel")
                .with_privilege(WritePrivilege::SoulGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: "relationship_source_constitutions".to_string(),
                    key: "rel-1".to_string(),
                    value: json!({"v": 1}),
                }),
        )
        .unwrap_err();
    assert!(matches!(
        rel_err,
        Error::CapabilityUnavailable {
            reason: CapabilityUnavailableReason::PermissionDenied,
            ..
        }
    ));

    // RelationshipGovernance CAN atomically refresh Soul projection namespaces,
    // but MUST be denied core Soul / private_garden writes AND root deletes!
    storage
        .commit(
            WriteBatch::new("tx-rel-projection-refresh-ok")
                .with_privilege(WritePrivilege::RelationshipGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: "relationship_source_constitutions".to_string(),
                    key: "rel-1".to_string(),
                    value: json!({"rev": 1}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "subject_soul_relationship_projections".to_string(),
                    key: "proj-1".to_string(),
                    value: json!({"rev": 1}),
                }),
        )
        .unwrap();
    for forbidden_delete in [
        "subject_soul_lifecycle_heads",
        "subject_soul_scope_manifests",
        "relationship_source_constitutions",
    ] {
        let del_err = storage
            .commit(
                WriteBatch::new("tx-rel-delete-root-denied")
                    .with_privilege(WritePrivilege::RelationshipGovernance)
                    .with_mutation(Mutation::DeleteJson {
                        namespace: forbidden_delete.to_string(),
                        key: "k1".to_string(),
                    }),
            )
            .unwrap_err();
        assert!(matches!(
            del_err,
            Error::CapabilityUnavailable {
                reason: CapabilityUnavailableReason::PermissionDenied,
                ..
            }
        ));
    }
    let rel_core_err = storage
        .commit(
            WriteBatch::new("tx-rel-cannot-write-core")
                .with_privilege(WritePrivilege::RelationshipGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: "self_authored_core".to_string(),
                    key: "soul-hijack".to_string(),
                    value: json!({"v": 1}),
                }),
        )
        .unwrap_err();
    assert!(matches!(
        rel_core_err,
        Error::CapabilityUnavailable {
            reason: CapabilityUnavailableReason::PermissionDenied,
            ..
        }
    ));

    // Allowed under SoulGovernance.
    storage
        .commit(
            WriteBatch::new("tx-soul-ok")
                .with_privilege(WritePrivilege::SoulGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: "self_authored_core".to_string(),
                    key: "soul-1".to_string(),
                    value: json!({"rev": 1}),
                }),
        )
        .unwrap();
    assert_eq!(
        storage.get_json("self_authored_core", "soul-1").unwrap(),
        Some(json!({"rev": 1}))
    );

    // Standard delete of Protected Soul is also blocked.
    assert!(storage
        .commit(
            WriteBatch::new("tx-del-soul-fail").with_mutation(Mutation::DeleteJson {
                namespace: "self_authored_core".to_string(),
                key: "soul-1".to_string(),
            }),
        )
        .is_err());

    // Negative 2: OCC Precondition conflict + BlobExactSha256.
    storage
        .commit(
            WriteBatch::new("tx-occ-seed")
                .with_precondition(Precondition::JsonAbsent {
                    namespace: "world_sense".to_string(),
                    key: "k1".to_string(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "k1".to_string(),
                    value: json!({"v": 1}),
                })
                .with_mutation(Mutation::PutBlob {
                    namespace: "memory".to_string(),
                    key: "b1".to_string(),
                    bytes: b"hello-blob".to_vec(),
                })
                .with_mutation(Mutation::AppendEvent(sample_event("ev-1"))),
        )
        .unwrap();

    // Conflicting Exact precondition fails atomically with ErrorClass::Conflict.
    let occ_err = storage
        .commit(
            WriteBatch::new("tx-occ-conflict")
                .with_precondition(Precondition::JsonExact {
                    namespace: "world_sense".to_string(),
                    key: "k1".to_string(),
                    expected: json!({"v": 999}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "k1".to_string(),
                    value: json!({"v": 2}),
                }),
        )
        .unwrap_err();
    assert_eq!(occ_err.class(), Some(ErrorClass::Conflict));
    assert_eq!(
        storage.get_json("world_sense", "k1").unwrap(),
        Some(json!({"v": 1}))
    );

    // Concurrent two-thread OCC contention: exactly one winner, one Conflict loser.
    let race_arc = Arc::new(storage.clone());
    let b = Arc::new(Barrier::new(2));
    let mut race_handles = Vec::new();
    for winner_tag in ["thread-a", "thread-b"] {
        let s = Arc::clone(&race_arc);
        let barrier = Arc::clone(&b);
        race_handles.push(thread::spawn(move || {
            barrier.wait();
            s.commit(
                WriteBatch::new(format!("tx-occ-race-{winner_tag}"))
                    .with_precondition(Precondition::JsonExact {
                        namespace: "world_sense".to_string(),
                        key: "k1".to_string(),
                        expected: json!({"v": 1}),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: "world_sense".to_string(),
                        key: "k1".to_string(),
                        value: json!({"v": 1, "winner": winner_tag}),
                    }),
            )
        }));
    }
    let race_results: Vec<_> = race_handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect();
    assert_eq!(race_results.iter().filter(|r| r.is_ok()).count(), 1);
    let loser = race_results.into_iter().find_map(Result::err).unwrap();
    assert_eq!(loser.class(), Some(ErrorClass::Conflict));

    // Valid BlobExactSha256 succeeds.
    storage
        .commit(
            WriteBatch::new("tx-blob-cas")
                .with_precondition(Precondition::BlobExactSha256 {
                    namespace: "memory".to_string(),
                    key: "b1".to_string(),
                    expected_sha256: sha256_bytes(b"hello-blob"),
                })
                .with_mutation(Mutation::PutBlob {
                    namespace: "memory".to_string(),
                    key: "b1".to_string(),
                    bytes: b"hello-blob-2".to_vec(),
                }),
        )
        .unwrap();
    assert_eq!(
        storage.get_blob("memory", "b1").unwrap(),
        Some(b"hello-blob-2".to_vec())
    );

    // Negative 3: Idempotency exact replay vs intent_digest conflict + quota fail-closed.
    let digest_a = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let digest_b = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let digest_diff = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    let receipt = sample_receipt("op-1", digest_a);
    let quota = MutationOperationReceiptQuota {
        retention: MutationOperationReceiptRetentionPolicy::PinnedUntilCapacity,
        automatic_eviction: false,
        capacity_exhaustion: MutationOperationReceiptCapacityExhaustion::FailClosed,
        durable_json_entries_per_operation: 1,
        durable_events_per_operation: 1,
    };
    let first = storage
        .commit(
            WriteBatch::new("tx-idem-1")
                .with_idempotency(IdempotencySpec {
                    receipt_storage_key: "op-1".to_string(),
                    intent_digest: digest_a.to_string(),
                    receipt: receipt.clone(),
                    quota: Some(quota.clone()),
                    max_receipts: Some(1),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "idem-k".to_string(),
                    value: json!({"n": 1}),
                }),
        )
        .unwrap();
    assert!(first.replayed_receipt.is_none());

    // Exact replay returns cached receipt and does not re-apply mutations.
    let replay = storage
        .commit(
            WriteBatch::new("tx-idem-1-retry")
                .with_idempotency(IdempotencySpec {
                    receipt_storage_key: "op-1".to_string(),
                    intent_digest: digest_a.to_string(),
                    receipt: receipt.clone(),
                    quota: Some(quota.clone()),
                    max_receipts: Some(1),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "idem-k".to_string(),
                    value: json!({"n": 999}),
                }),
        )
        .unwrap();
    assert_eq!(replay.replayed_receipt, Some(receipt));
    assert_eq!(replay.applied_mutations, 0);
    assert_eq!(
        storage.get_json("world_sense", "idem-k").unwrap(),
        Some(json!({"n": 1}))
    );

    // Different intent_digest for same operation_key fails closed.
    let conflict = storage
        .commit(
            WriteBatch::new("tx-idem-conflict").with_idempotency(IdempotencySpec {
                receipt_storage_key: "op-1".to_string(),
                intent_digest: digest_diff.to_string(),
                receipt: sample_receipt("op-1", digest_diff),
                quota: Some(quota.clone()),
                max_receipts: Some(1),
            }),
        )
        .unwrap_err();
    assert!(conflict
        .to_string()
        .contains("idempotency_intent_digest_conflict"));

    // Exceeding receipt quota (max_receipts = 1) fails closed.
    let quota_err = storage
        .commit(
            WriteBatch::new("tx-idem-quota").with_idempotency(IdempotencySpec {
                receipt_storage_key: "op-2".to_string(),
                intent_digest: digest_b.to_string(),
                receipt: sample_receipt("op-2", digest_b),
                quota: Some(quota),
                max_receipts: Some(1),
            }),
        )
        .unwrap_err();
    assert_eq!(quota_err.stage(), "store_budget_exceeded");
    assert!(storage
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "op-2")
        .unwrap()
        .is_none());
}

#[test]
fn storage_archive_policies_and_delete_event_if_present_work_across_backends() {
    let hex_a = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let soul_receipt =
        sample_receipt_with_kind("op-soul", hex_a, MemoryMutationOperationKind::SoulRevision);
    let priv_receipt =
        sample_receipt_with_kind("op-priv", hex_a, MemoryMutationOperationKind::BeginTurn);
    let pub_receipt = sample_receipt_with_kind("op-pub", hex_a, MemoryMutationOperationKind::Write);

    assert!(!mutation_receipt_included_in_archive(
        &serde_json::to_value(&soul_receipt).unwrap(),
        true
    )
    .unwrap());
    assert!(!mutation_receipt_included_in_archive(
        &serde_json::to_value(&priv_receipt).unwrap(),
        false
    )
    .unwrap());
    assert!(mutation_receipt_included_in_archive(
        &serde_json::to_value(&priv_receipt).unwrap(),
        true
    )
    .unwrap());
    assert!(mutation_receipt_included_in_archive(
        &serde_json::to_value(&pub_receipt).unwrap(),
        false
    )
    .unwrap());
    assert!(mutation_receipt_included_in_archive(&json!({"bad": true}), true).is_err());

    assert!(validate_archive_json_namespace("world_sense", false).is_ok());
    assert!(validate_archive_json_namespace("self_authored_core", true).is_err());
    assert!(validate_archive_json_namespace("procedural_feedback_jobs", true).is_err());
    assert!(validate_archive_json_namespace("conversation_transcript_turn", false).is_err());
    assert!(validate_archive_json_namespace("governed_evidence_documents", false).is_ok());
    assert!(validate_archive_json_namespace("governed_evidence_documents", true).is_ok());
    assert!(validate_archive_json_namespace("unknown_ns", true).is_err());
    assert!(validate_archive_blob_namespace(PERCEPTION_MEDIA_NAMESPACE, false).is_err());
    assert!(validate_archive_blob_namespace(PERCEPTION_MEDIA_NAMESPACE, true).is_ok());
    assert!(validate_archive_blob_namespace("state_fs", false).is_ok());
    assert!(validate_archive_blob_namespace("unknown_blob", true).is_err());

    // Verify InMemory core invariants + DeleteEventIfPresent (including delete+re-append same event_id).
    let in_mem =
        MemoryStorage::open(StoreBackendConfig::in_memory(native_persistent_profile()).unwrap())
            .unwrap();
    run_core_invariants_on_storage(&in_mem);
    let make_ev = |id: &str, hash: &str| {
        MemoryStoreEvent::new(
            id,
            MemoryStoreEventKind::MemoryWrite,
            StoreEventScope::new("a", "o", "cli", "chat")
                .with_memory_space("space-1")
                .with_subject("subj-1"),
            100,
        )
        .with_content_hash(hash)
    };
    in_mem
        .commit(
            WriteBatch::new("tx-ev-seed")
                .with_mutation(Mutation::AppendEvent(make_ev("del-ev-1", "h1")))
                .with_mutation(Mutation::AppendEvent(make_ev("del-ev-2", "h2"))),
        )
        .unwrap();
    in_mem
        .commit(
            WriteBatch::new("tx-ev-replace")
                .with_mutation(Mutation::DeleteEventIfPresent {
                    event_id: "del-ev-1".to_string(),
                })
                .with_mutation(Mutation::DeleteEventIfPresent {
                    event_id: "del-ev-missing".to_string(),
                })
                .with_mutation(Mutation::AppendEvent(make_ev("del-ev-1", "h1-new"))),
        )
        .unwrap();
    let events = in_mem.with_snapshot(|s| s.read_events()).unwrap();
    assert!(events
        .iter()
        .any(|e| e.event_id == "del-ev-1" && e.content_hash == "h1-new"));
    assert!(events
        .iter()
        .any(|e| e.event_id == "del-ev-2" && e.content_hash == "h2"));

    // Verify Embedded flash WAL replay persists DeleteEventIfPresent across reopen.
    let dir = temp_dir("embedded_del_ev");
    {
        let emb = MemoryStorage::open(
            StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspStandaloneMemory).unwrap(),
        )
        .unwrap();
        emb.commit(
            WriteBatch::new("tx-emb-ev-seed")
                .with_mutation(Mutation::AppendEvent(make_ev("emb-1", "h1")))
                .with_mutation(Mutation::AppendEvent(make_ev("emb-2", "h2"))),
        )
        .unwrap();
        emb.commit(
            WriteBatch::new("tx-emb-ev-del")
                .with_mutation(Mutation::DeleteEventIfPresent {
                    event_id: "emb-1".to_string(),
                })
                .with_mutation(Mutation::AppendEvent(make_ev("emb-1", "h1-v2"))),
        )
        .unwrap();
    }
    let reopened = MemoryStorage::open(
        StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspStandaloneMemory).unwrap(),
    )
    .unwrap();
    let emb_events = reopened.with_snapshot(|s| s.read_events()).unwrap();
    assert_eq!(emb_events.len(), 2);
    assert!(emb_events
        .iter()
        .any(|e| e.event_id == "emb-1" && e.content_hash == "h1-v2"));
    assert!(emb_events
        .iter()
        .any(|e| e.event_id == "emb-2" && e.content_hash == "h2"));
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn embedded_wire_format_matches_independent_hardcoded_golden_vectors() {
    // Independently generated literal `BMSNP\x02` bytes: epoch=7, ("world_sense","k1")->{"ok":1}.
    const GOLDEN_SNAP_V2: &[u8] = &[
        66, 77, 83, 78, 80, 2, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 1, 0, 11, 0, 2, 0, 0, 0, 8, 119,
        111, 114, 108, 100, 95, 115, 101, 110, 115, 101, 107, 49, 123, 34, 111, 107, 34, 58, 49,
        125, 0, 0, 0, 0, 0, 0, 0, 0, 39, 45, 34, 139, 7, 99, 193, 29, 104, 157, 215, 150, 92, 20,
        175, 119, 66, 88, 105, 195, 57, 15, 240, 178, 198, 195, 114, 7, 5, 168, 43, 52,
    ];
    let (epoch, json, blobs, events) = decode_compact_snapshot(GOLDEN_SNAP_V2, "golden").unwrap();
    assert_eq!(epoch, 7);
    assert_eq!(
        json.get(&("world_sense".to_string(), "k1".to_string()))
            .map(|b| b.as_ref()),
        Some(br#"{"ok":1}"#.as_slice())
    );
    assert!(blobs.is_empty());
    assert!(events.is_empty());

    // Independently generated literal `BMWF` + `BMWAL\x02` stream:
    // frame 1 (93B, valid): base_epoch=7, tx="tx1", PutJson("world_sense","k2",{"ok":2})
    // frame 2 (truncated by 7 bytes): must be safely discarded with `truncated_tail == true`.
    const GOLDEN_WAL_WITH_TORN_TAIL: &[u8] = &[
        66, 77, 87, 70, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 77, 66, 77, 87, 65, 76, 2, 0, 3, 116, 120,
        49, 0, 0, 0, 1, 1, 0, 11, 0, 2, 0, 0, 0, 8, 119, 111, 114, 108, 100, 95, 115, 101, 110,
        115, 101, 107, 50, 123, 34, 111, 107, 34, 58, 50, 125, 224, 24, 125, 158, 248, 193, 237,
        198, 7, 133, 247, 253, 103, 188, 70, 139, 153, 229, 58, 164, 197, 141, 142, 88, 192, 33,
        195, 93, 1, 158, 154, 231, 66, 77, 87, 70, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 77, 66, 77, 87,
        65, 76, 2, 0, 3, 116, 120, 50, 0, 0, 0, 1, 1, 0, 11, 0, 2, 0, 0, 0, 8, 119, 111, 114, 108,
        100, 95, 115, 101, 110, 115, 101, 107, 51, 123, 34, 111, 107, 34, 58, 51, 125, 184, 40,
        140, 34, 45, 144, 161, 19, 246, 53, 118, 21, 238, 109, 81, 73, 222, 204, 151, 241, 227,
        234, 135, 70, 45,
    ];
    let replay = decode_wal_stream(GOLDEN_WAL_WITH_TORN_TAIL).unwrap();
    assert!(replay.truncated_tail);
    assert_eq!(replay.valid_bytes, 93);
    assert_eq!(replay.frames.len(), 1);
    assert_eq!(replay.frames[0].base_snapshot_epoch, 7);
    assert_eq!(replay.frames[0].wal.transaction_id, "tx1");
}

#[test]
fn embedded_backend_satisfies_invariants_and_truncated_wal_tail_recovery() {
    let dir = temp_dir("embedded-wal-recover");
    let cfg = StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspStandaloneMemory)
        .unwrap()
        .with_embedded_storage_io(Arc::new(DefaultVfsStorageIo::new(&dir)));

    let storage = MemoryStorage::open(cfg.clone()).unwrap();
    run_core_invariants_on_storage(&storage);

    // Commit two more WAL frames, then truncate last 7 bytes of `wal.log` to simulate power loss.
    storage
        .commit(
            WriteBatch::new("tx-frame-a").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "persisted-before-crash".to_string(),
                value: json!({"ok": true}),
            }),
        )
        .unwrap();
    storage
        .commit(
            WriteBatch::new("tx-frame-b").with_mutation(Mutation::PutJson {
                namespace: "world_sense".to_string(),
                key: "torn-tail-frame".to_string(),
                value: json!({"torn": true}),
            }),
        )
        .unwrap();
    drop(storage);

    let wal_path = dir.join(WAL_LOG_FILE);
    let mut wal_bytes = fs::read(&wal_path).unwrap();
    assert!(wal_bytes.len() > 20);
    wal_bytes.truncate(wal_bytes.len() - 7);
    fs::write(&wal_path, &wal_bytes).unwrap();

    let reopened = MemoryStorage::open(cfg).unwrap();
    assert!(reopened.open_report().repair.repaired);
    assert_eq!(
        reopened
            .get_json("world_sense", "persisted-before-crash")
            .unwrap(),
        Some(json!({"ok": true}))
    );
    assert_eq!(
        reopened.get_json("world_sense", "torn-tail-frame").unwrap(),
        None
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embedded_flash_auto_checkpoints_and_reopens_past_wal_replay_cap() {
    let dir = temp_dir("embedded_auto_ckpt");
    let cfg =
        StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspStandaloneMemory).unwrap();
    let storage = MemoryStorage::open(cfg.clone()).unwrap();

    // Commit repeated updates whose cumulative WAL payload exceeds 2 * 256 KiB (512 KiB)
    // and replace a blob multiple times to prove auto-checkpoint bounds WAL growth and GCs blobs.
    let payload = "x".repeat(12 * 1024);
    for round in 0..56usize {
        storage
            .commit(
                WriteBatch::new(format!("tx-ckpt-{round}"))
                    .with_mutation(Mutation::PutJson {
                        namespace: "world_sense".to_string(),
                        key: "rolling".to_string(),
                        value: json!({ "round": round, "pad": payload }),
                    })
                    .with_mutation(Mutation::PutBlob {
                        namespace: "state_fs".to_string(),
                        key: "rolling.bin".to_string(),
                        bytes: format!("blob-round-{round}").into_bytes(),
                    }),
            )
            .unwrap();
    }
    drop(storage);

    // Must have checkpointed into snap.b and kept wal.log bounded (or removed).
    assert!(dir.join("snap.b").is_file());
    let live_blob_files: Vec<_> = fs::read_dir(dir.join("b"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(
        live_blob_files.len() <= 24,
        "orphan blobs should be GC'd across checkpoints, found {}",
        live_blob_files.len()
    );

    let reopened = MemoryStorage::open(cfg).unwrap();
    assert_eq!(
        reopened
            .get_json("world_sense", "rolling")
            .unwrap()
            .and_then(|v| v.get("round").and_then(|r| r.as_u64())),
        Some(55)
    );
    assert_eq!(
        reopened.get_blob("state_fs", "rolling.bin").unwrap(),
        Some(b"blob-round-55".to_vec())
    );
    drop(reopened);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embedded_flash_pre_checkpoint_preserves_inflight_put_blob_before_and_after_reopen() {
    use crate::storage::config::StoreCapacityBudget;
    use crate::storage::embedded::flash::{EmbeddedFlashStore, FlashDurabilityState};
    use crate::storage::embedded::storage_io::DefaultVfsStorageIo;
    use crate::storage::embedded::wal::EmbeddedRedoRecord;
    use std::sync::Arc;

    let dir = temp_dir("embedded_pre_ckpt_blob");
    let cfg =
        StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspStandaloneMemory).unwrap();
    let cap = StoreCapacityBudget::from_runtime_budget(
        MemoryStorage::open(cfg.clone())
            .unwrap()
            .runtime_budget(1_800_000_000)
            .store_budget,
    );
    let io: Arc<dyn crate::storage::embedded::storage_io::EmbeddedStorageIo + Send + Sync> =
        Arc::new(DefaultVfsStorageIo::new(dir.clone()));
    let (flash, mut loaded) = EmbeddedFlashStore::open(Arc::clone(&io), false, cap).unwrap();

    // EspStandaloneMemory has snap_limit = 512 KiB, wal_read_limit = 1024 KiB.
    // Commit 1: ~800 KiB single WAL frame (<= 1024 KiB, wal_frames == 1 -> no auto-checkpoint),
    // while live snapshot remains ~400 KiB (<= 512 KiB snap_limit).
    let pad1 = "a".repeat(400 * 1024);
    let raw1 = serde_json::to_vec(&json!({ "pad": pad1 })).unwrap();
    let mut rec1 = vec![
        EmbeddedRedoRecord::PutJson {
            namespace: "world_sense".to_string(),
            key: "k1".to_string(),
            raw_json: raw1.clone(),
        },
        EmbeddedRedoRecord::PutJson {
            namespace: "world_sense".to_string(),
            key: "k2".to_string(),
            raw_json: raw1,
        },
        EmbeddedRedoRecord::DeleteJson {
            namespace: "world_sense".to_string(),
            key: "k2".to_string(),
        },
    ];
    let staged1 = vec![(
        "state_fs".to_string(),
        "dead.bin".to_string(),
        b"obsolete-blob".to_vec(),
    )];
    {
        let mut fstate = FlashDurabilityState {
            snapshot_epoch: &mut loaded.snapshot_epoch,
            wal_frames: &mut loaded.wal_frames,
            wal_bytes: &mut loaded.wal_bytes,
            json: &mut loaded.json,
            live_blobs: &mut loaded.live_blobs,
            events: &mut loaded.events,
        };
        flash
            .persist_and_apply_commit("tx-pre-1", &staged1, &mut rec1, &mut fstate)
            .unwrap();
    }
    let dead_rel = loaded
        .live_blobs
        .get(&("state_fs".to_string(), "dead.bin".to_string()))
        .expect("dead blob must be live after tx-pre-1")
        .0
        .clone();
    assert_eq!(loaded.snapshot_epoch, 0);
    assert_eq!(loaded.wal_frames, 1);
    assert!(loaded.wal_bytes > 750 * 1024);
    assert!(dir.join(WAL_LOG_FILE).is_file());

    // Commit 2: ~350 KiB JSON + DeleteBlob(dead.bin) + PutBlob(inflight.bin) ->
    // 800 KiB + 350 KiB > 1024 KiB wal_read_limit, deterministically triggering
    // FlashCommitMode::SnapshotCommit while keeping live snapshot <= 512 KiB.
    // Orphan GC MUST delete dead.bin and preserve inflight.bin before and after reopen.
    let pad2 = "b".repeat(350 * 1024);
    let raw2 = serde_json::to_vec(&json!({ "pad": pad2 })).unwrap();
    let mut rec2 = vec![
        EmbeddedRedoRecord::PutJson {
            namespace: "world_sense".to_string(),
            key: "k1".to_string(),
            raw_json: raw2,
        },
        EmbeddedRedoRecord::DeleteBlob {
            namespace: "state_fs".to_string(),
            key: "dead.bin".to_string(),
        },
    ];
    let staged = vec![(
        "state_fs".to_string(),
        "inflight.bin".to_string(),
        b"must-survive-pre-ckpt".to_vec(),
    )];
    {
        let mut fstate = FlashDurabilityState {
            snapshot_epoch: &mut loaded.snapshot_epoch,
            wal_frames: &mut loaded.wal_frames,
            wal_bytes: &mut loaded.wal_bytes,
            json: &mut loaded.json,
            live_blobs: &mut loaded.live_blobs,
            events: &mut loaded.events,
        };
        flash
            .persist_and_apply_commit("tx-pre-2", &staged, &mut rec2, &mut fstate)
            .unwrap();
    }
    assert_eq!(loaded.snapshot_epoch, 1);
    assert_eq!(loaded.wal_frames, 0);
    assert!(!dir.join(WAL_LOG_FILE).exists());
    assert!(!dir.join(&dead_rel).exists());
    let (rel, _) = loaded
        .live_blobs
        .get(&("state_fs".to_string(), "inflight.bin".to_string()))
        .expect("inflight blob must be live");
    assert_eq!(
        flash.read_blob("state_fs", "inflight.bin", rel).unwrap(),
        Some(b"must-survive-pre-ckpt".to_vec())
    );
    drop(flash);

    let reopened = MemoryStorage::open(cfg).unwrap();
    assert_eq!(reopened.get_blob("state_fs", "dead.bin").unwrap(), None);
    assert_eq!(
        reopened.get_blob("state_fs", "inflight.bin").unwrap(),
        Some(b"must-survive-pre-ckpt".to_vec())
    );
    assert_eq!(
        reopened.get_json("world_sense", "k1").unwrap(),
        Some(json!({ "pad": pad2 }))
    );
    drop(reopened);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embedded_flash_oversized_single_frame_uses_direct_snapshot_or_fails_closed_cleanly() {
    use crate::storage::config::StoreCapacityBudget;
    use crate::storage::embedded::flash::{EmbeddedFlashStore, FlashDurabilityState};
    use crate::storage::embedded::storage_io::DefaultVfsStorageIo;
    use crate::storage::embedded::wal::EmbeddedRedoRecord;
    use std::sync::Arc;

    // (a) Single batch whose WAL frame exceeds wal_read_limit (1024 KiB) AND whose resulting
    // snapshot exceeds snap_limit (512 KiB) must fail closed without corrupting wal.log.
    let dir_a = temp_dir("embedded_oversized_fail");
    let cfg_a =
        StoreBackendConfig::embedded_persistent(&dir_a, ProfileId::EspStandaloneMemory).unwrap();
    let storage = MemoryStorage::open(cfg_a.clone()).unwrap();
    storage
        .commit(WriteBatch::new("tx-seed").with_mutation(Mutation::PutJson {
            namespace: "world_sense".to_string(),
            key: "seed".to_string(),
            value: json!({ "ok": 1 }),
        }))
        .unwrap();
    let big = "z".repeat(400 * 1024);
    let err = storage
        .commit(
            WriteBatch::new("tx-too-big")
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "b1".to_string(),
                    value: json!({ "p": big }),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "b2".to_string(),
                    value: json!({ "p": big }),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "b3".to_string(),
                    value: json!({ "p": big }),
                }),
        )
        .unwrap_err();
    assert_eq!(err.stage(), "store_budget_exceeded");
    drop(storage);
    let reopened_a = MemoryStorage::open(cfg_a).unwrap();
    assert_eq!(
        reopened_a.get_json("world_sense", "seed").unwrap(),
        Some(json!({ "ok": 1 }))
    );
    assert_eq!(reopened_a.get_json("world_sense", "b1").unwrap(), None);
    drop(reopened_a);
    let _ = fs::remove_dir_all(&dir_a);

    // (b) Single commit whose WAL frame exceeds wal_read_limit (1024 KiB) while the post-image
    // snapshot fits in snap_limit (512 KiB) takes FlashCommitMode::DirectSnapshot, preserves
    // staged blobs, clears wal.log, and reopens cleanly.
    let dir_b = temp_dir("embedded_direct_snap");
    let cap = StoreCapacityBudget::from_runtime_budget(
        MemoryStorage::open(
            StoreBackendConfig::embedded_persistent(&dir_b, ProfileId::EspStandaloneMemory)
                .unwrap(),
        )
        .unwrap()
        .runtime_budget(1_800_000_000)
        .store_budget,
    );
    let io: Arc<dyn crate::storage::embedded::storage_io::EmbeddedStorageIo + Send + Sync> =
        Arc::new(DefaultVfsStorageIo::new(dir_b.clone()));
    let (flash, mut loaded) = EmbeddedFlashStore::open(Arc::clone(&io), false, cap).unwrap();
    let mut records = vec![
        EmbeddedRedoRecord::PutJson {
            namespace: "world_sense".to_string(),
            key: "ephemeral".to_string(),
            raw_json: vec![b'q'; 1100 * 1024],
        },
        EmbeddedRedoRecord::DeleteJson {
            namespace: "world_sense".to_string(),
            key: "ephemeral".to_string(),
        },
        EmbeddedRedoRecord::PutJson {
            namespace: "world_sense".to_string(),
            key: "survivor".to_string(),
            raw_json: br#"{"direct":true}"#.to_vec(),
        },
    ];
    let staged = vec![(
        "state_fs".to_string(),
        "direct.bin".to_string(),
        b"direct-snap-blob".to_vec(),
    )];
    let mut fstate = FlashDurabilityState {
        snapshot_epoch: &mut loaded.snapshot_epoch,
        wal_frames: &mut loaded.wal_frames,
        wal_bytes: &mut loaded.wal_bytes,
        json: &mut loaded.json,
        live_blobs: &mut loaded.live_blobs,
        events: &mut loaded.events,
    };
    flash
        .persist_and_apply_commit("tx-direct-snap", &staged, &mut records, &mut fstate)
        .unwrap();
    assert_eq!(loaded.wal_frames, 0);
    assert!(!dir_b.join(WAL_LOG_FILE).exists());
    assert!(dir_b.join("snap.b").is_file());

    let reopened_b = MemoryStorage::open(
        StoreBackendConfig::embedded_persistent(&dir_b, ProfileId::EspStandaloneMemory).unwrap(),
    )
    .unwrap();
    assert_eq!(
        reopened_b.get_json("world_sense", "survivor").unwrap(),
        Some(json!({ "direct": true }))
    );
    assert_eq!(
        reopened_b.get_blob("state_fs", "direct.bin").unwrap(),
        Some(b"direct-snap-blob".to_vec())
    );
    drop(reopened_b);
    let _ = fs::remove_dir_all(&dir_b);
}

#[test]
fn embedded_flash_multi_commit_enforces_snap_limit_and_keeps_recovery_and_deletes_live() {
    use std::io::Write as _;

    let dir = temp_dir("embedded_multi_snap_limit");
    let cfg =
        StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspStandaloneMemory).unwrap();
    let storage = MemoryStorage::open(cfg.clone()).unwrap();

    // Commit 1: 300 KiB fits in both wal_read_limit (1024 KiB) and snap_limit (512 KiB).
    let pad1 = "m".repeat(300 * 1024);
    storage
        .commit(WriteBatch::new("tx-m1").with_mutation(Mutation::PutJson {
            namespace: "world_sense".to_string(),
            key: "k1".to_string(),
            value: json!({ "pad": pad1 }),
        }))
        .unwrap();
    assert!(dir.join(WAL_LOG_FILE).is_file());

    // Commit 2: second 300 KiB key keeps WAL <= 1024 KiB but pushes projected live snapshot to
    // ~600 KiB > 512 KiB snap_limit. Must fail closed BEFORE touching WAL or RAM.
    let pad2 = "n".repeat(300 * 1024);
    let err = storage
        .commit(WriteBatch::new("tx-m2").with_mutation(Mutation::PutJson {
            namespace: "world_sense".to_string(),
            key: "k2".to_string(),
            value: json!({ "pad": pad2 }),
        }))
        .unwrap_err();
    assert_eq!(err.stage(), "store_budget_exceeded");
    assert_eq!(storage.get_json("world_sense", "k2").unwrap(), None);
    assert_eq!(
        storage.get_json("world_sense", "k1").unwrap(),
        Some(json!({ "pad": pad1 }))
    );

    // Simulate power loss leaving a truncated WAL frame tail after Commit 1, then reopen.
    let mut wal = fs::OpenOptions::new()
        .append(true)
        .open(dir.join(WAL_LOG_FILE))
        .unwrap();
    wal.write_all(b"BMWF\x00\x00").unwrap();
    drop(wal);
    drop(storage);

    let reopened = MemoryStorage::open(cfg).unwrap();
    assert!(reopened.open_report().repair.repaired);
    assert_eq!(
        reopened.get_json("world_sense", "k1").unwrap(),
        Some(json!({ "pad": pad1 }))
    );
    assert_eq!(reopened.get_json("world_sense", "k2").unwrap(), None);

    // Deletes must remain live and reclaim space cleanly after recovery.
    reopened
        .commit(
            WriteBatch::new("tx-m3-del").with_mutation(Mutation::DeleteJson {
                namespace: "world_sense".to_string(),
                key: "k1".to_string(),
            }),
        )
        .unwrap();
    assert_eq!(reopened.get_json("world_sense", "k1").unwrap(), None);
    drop(reopened);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embedded_flash_wal_append_clears_stale_wal_file_when_wal_frames_zero() {
    use crate::storage::config::StoreCapacityBudget;
    use crate::storage::embedded::flash::{EmbeddedFlashStore, FlashDurabilityState};
    use crate::storage::embedded::storage_io::DefaultVfsStorageIo;
    use crate::storage::embedded::wal::EmbeddedRedoRecord;
    use std::sync::Arc;

    let dir = temp_dir("embedded_stale_wal_clear");
    let cfg =
        StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspStandaloneMemory).unwrap();
    let cap = StoreCapacityBudget::from_runtime_budget(
        MemoryStorage::open(cfg.clone())
            .unwrap()
            .runtime_budget(1_800_000_000)
            .store_budget,
    );
    let io: Arc<dyn crate::storage::embedded::storage_io::EmbeddedStorageIo + Send + Sync> =
        Arc::new(DefaultVfsStorageIo::new(dir.clone()));
    let (flash, mut loaded) = EmbeddedFlashStore::open(Arc::clone(&io), false, cap).unwrap();
    assert_eq!(loaded.wal_frames, 0);

    // Simulate a prior best-effort cleanup leaving 100 KiB of stale bytes in wal.log.
    fs::write(dir.join(WAL_LOG_FILE), vec![0xAA; 100 * 1024]).unwrap();

    let mut rec = vec![EmbeddedRedoRecord::PutJson {
        namespace: "world_sense".to_string(),
        key: "fresh".to_string(),
        raw_json: br#"{"ok":true}"#.to_vec(),
    }];
    {
        let mut fstate = FlashDurabilityState {
            snapshot_epoch: &mut loaded.snapshot_epoch,
            wal_frames: &mut loaded.wal_frames,
            wal_bytes: &mut loaded.wal_bytes,
            json: &mut loaded.json,
            live_blobs: &mut loaded.live_blobs,
            events: &mut loaded.events,
        };
        flash
            .persist_and_apply_commit("tx-fresh", &[], &mut rec, &mut fstate)
            .unwrap();
    }
    assert_eq!(loaded.wal_frames, 1);
    assert_eq!(
        fs::metadata(dir.join(WAL_LOG_FILE)).unwrap().len() as usize,
        loaded.wal_bytes
    );
    drop(flash);

    let reopened = MemoryStorage::open(cfg).unwrap();
    assert_eq!(
        reopened.get_json("world_sense", "fresh").unwrap(),
        Some(json!({ "ok": true }))
    );
    drop(reopened);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embedded_flash_preserves_legacy_staging_rejects_future_epoch_and_enforces_event_budget() {
    use std::io::Write as _;

    // 1. Pre-v37 manifest preserves mf.t & snap.t bit-for-bit and fails closed.
    let dir = temp_dir("embedded_legacy_epoch_budget");
    let cfg = StoreBackendConfig::embedded_persistent(&dir, ProfileId::EspEmbeddedSdk).unwrap();
    let store = MemoryStorage::open(cfg.clone()).unwrap();
    store
        .commit(WriteBatch::new("tx-1").with_mutation(Mutation::PutBlob {
            namespace: "state_fs".to_string(),
            key: "anchor".to_string(),
            bytes: b"keep".to_vec(),
        }))
        .unwrap();
    drop(store);
    let mf_path = dir.join("mf.j");
    let orig_mf = fs::read(&mf_path).unwrap();
    let mut mf_val: serde_json::Value = serde_json::from_slice(&orig_mf).unwrap();
    assert_eq!(mf_val["schema_version"], 37);
    mf_val["schema_version"] = 36.into();
    fs::write(&mf_path, serde_json::to_vec(&mf_val).unwrap()).unwrap();
    fs::write(dir.join("mf.t"), b"old-mf-staging").unwrap();
    fs::write(dir.join("snap.t"), b"old-snap-staging").unwrap();
    let err = MemoryStorage::open(cfg.clone())
        .err()
        .expect("old schema must fail closed");
    assert_eq!(err.stage(), "embedded_flash_store");
    assert!(err.to_string().contains("unsupported_store_schema_version"));
    assert_eq!(fs::read(dir.join("mf.t")).unwrap(), b"old-mf-staging");
    assert_eq!(fs::read(dir.join("snap.t")).unwrap(), b"old-snap-staging");

    // 2. Valid v37 store discards torn snap.t and reports it in repair findings.
    fs::write(&mf_path, &orig_mf).unwrap();
    let repaired = MemoryStorage::open(cfg.clone()).unwrap();
    assert!(repaired.open_report().repair.repaired);
    assert!(repaired
        .open_report()
        .repair
        .findings
        .contains(&"discarded_incomplete_staging_snapshot".to_string()));
    assert!(!dir.join("snap.t").exists());
    assert!(!dir.join("mf.t").exists());
    drop(repaired);

    // 3. Stale epoch-0 WAL after epoch-1 snapshot switch is discarded; future epoch fails closed.
    let stale_wal = fs::read(dir.join(WAL_LOG_FILE)).unwrap();
    {
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(dir.join(WAL_LOG_FILE))
            .unwrap();
        f.write_all(b"BMWF\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00cut")
            .unwrap();
    }
    let compacted = MemoryStorage::open(cfg.clone()).unwrap();
    assert!(!dir.join(WAL_LOG_FILE).exists());
    drop(compacted);

    fs::write(dir.join(WAL_LOG_FILE), &stale_wal).unwrap();
    let recovered = MemoryStorage::open(cfg.clone()).unwrap();
    assert!(recovered
        .open_report()
        .repair
        .findings
        .contains(&"discarded_stale_wal_after_snapshot_switch".to_string()));
    assert!(!dir.join(WAL_LOG_FILE).exists());
    drop(recovered);

    let mut future_wal = stale_wal;
    future_wal[4..12].copy_from_slice(&999u64.to_be_bytes());
    fs::write(dir.join(WAL_LOG_FILE), &future_wal).unwrap();
    let future_err = MemoryStorage::open(cfg)
        .err()
        .expect("future epoch WAL must fail closed");
    assert_eq!(future_err.stage(), "embedded_flash_store");
    assert!(future_err
        .to_string()
        .contains("wal_snapshot_epoch_mismatch"));
    let _ = fs::remove_dir_all(&dir);

    // 4. Fail-closed event_log_max_items on Embedded commit & Embedded/InMemory replace_snapshot.
    #[cfg(feature = "nonproduction-replay-harness")]
    {
        let mut budget = MemoryStorage::open(
            StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory).unwrap(),
        )
        .unwrap()
        .capacity()
        .into_runtime_budget();
        budget.event_log_max_items = 1;
        let emb_cfg = StoreBackendConfig::embedded(ProfileId::EspStandaloneMemory)
            .unwrap()
            .try_with_nonproduction_store_budget_limit(budget)
            .unwrap();
        let emb = MemoryStorage::open(emb_cfg).unwrap();
        emb.commit(
            WriteBatch::new("tx-ev-1")
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "k1".to_string(),
                    value: json!({"v": 1}),
                })
                .with_mutation(Mutation::AppendEvent(sample_event("ev-b1"))),
        )
        .unwrap();
        let overflow = emb
            .commit(
                WriteBatch::new("tx-ev-2")
                    .with_mutation(Mutation::PutJson {
                        namespace: "world_sense".to_string(),
                        key: "k2".to_string(),
                        value: json!({"v": 2}),
                    })
                    .with_mutation(Mutation::AppendEvent(sample_event("ev-b2"))),
            )
            .unwrap_err();
        assert_eq!(overflow.stage(), "store_budget_exceeded");
        assert_eq!(emb.get_json("world_sense", "k2").unwrap(), None);
        assert_eq!(emb.export_snapshot().unwrap().events.len(), 1);

        let mut big_snap = emb.export_snapshot().unwrap();
        big_snap.events.push(sample_event("ev-b2"));
        let emb_snap_err = emb.replace_snapshot(big_snap.clone()).unwrap_err();
        assert_eq!(emb_snap_err.stage(), "store_budget_exceeded");
        assert!(emb_snap_err.to_string().contains("event lineage"));

        let mut mem_budget = MemoryStorage::open(
            StoreBackendConfig::in_memory(ProfileId::native_dev_full().unwrap()).unwrap(),
        )
        .unwrap()
        .capacity()
        .into_runtime_budget();
        mem_budget.event_log_max_items = 1;
        let mem_cfg = StoreBackendConfig::in_memory(ProfileId::native_dev_full().unwrap())
            .unwrap()
            .try_with_nonproduction_store_budget_limit(mem_budget)
            .unwrap();
        let mem = MemoryStorage::open(mem_cfg).unwrap();
        let mem_snap_err = mem.replace_snapshot(big_snap).unwrap_err();
        assert_eq!(mem_snap_err.stage(), "store_budget_exceeded");
        assert!(mem_snap_err.to_string().contains("event lineage"));
    }

    // 5. Direct replace_snapshot rejects duplicate event_ids and writes zero orphan blobs on snap_limit overflow.
    let dup_dir = temp_dir("embedded_snap_dup_and_limit");
    let dup_cfg =
        StoreBackendConfig::embedded_persistent(&dup_dir, ProfileId::EspEmbeddedSdk).unwrap();
    let dup_store = MemoryStorage::open(dup_cfg).unwrap();
    let mut dup_snap = dup_store.export_snapshot().unwrap();
    dup_snap.events = vec![sample_event("ev-dup"), sample_event("ev-dup")];
    let dup_err = dup_store.replace_snapshot(dup_snap).unwrap_err();
    assert_eq!(dup_err.stage(), "storage_transaction");
    assert!(dup_err.to_string().contains("duplicate_event_id"));

    let mut huge_snap = dup_store.export_snapshot().unwrap();
    huge_snap
        .json
        .entry("world_sense".to_string())
        .or_default()
        .insert("big".to_string(), json!({ "pad": "x".repeat(300 * 1024) }));
    huge_snap
        .blobs
        .entry("state_fs".to_string())
        .or_default()
        .insert("orphan.bin".to_string(), b"must-not-hit-flash".to_vec());
    let huge_err = dup_store.replace_snapshot(huge_snap).unwrap_err();
    assert_eq!(huge_err.stage(), "store_budget_exceeded");
    assert_eq!(fs::read_dir(dup_dir.join("b")).unwrap().count(), 0);
    drop(dup_store);
    let _ = fs::remove_dir_all(&dup_dir);
}

#[test]
fn production_in_memory_enforces_kv_blob_and_esp_event_budgets_unconditionally() {
    // 1. Non-ESP production InMemory (no contracted nonproduction limit) MUST still
    //    enforce cumulative blob_max_bytes across commits (matching SqliteBackend).
    let desktop_cfg = StoreBackendConfig::in_memory(native_persistent_profile()).unwrap();
    let desktop = MemoryStorage::open(desktop_cfg).unwrap();
    let half_plus_one = desktop.capacity().blob_max_bytes / 2 + 1;
    desktop
        .commit(
            WriteBatch::new("tx-blob-1").with_mutation(Mutation::PutBlob {
                namespace: "state_fs".to_string(),
                key: "first.bin".to_string(),
                bytes: vec![0xAA; half_plus_one],
            }),
        )
        .expect("single blob within budget succeeds");
    let blob_err = desktop
        .commit(
            WriteBatch::new("tx-blob-2").with_mutation(Mutation::PutBlob {
                namespace: "state_fs".to_string(),
                key: "second.bin".to_string(),
                bytes: vec![0xBB; half_plus_one],
            }),
        )
        .expect_err("cumulative blob bytes exceeding budget must fail closed");
    assert_eq!(blob_err.stage(), "store_budget_exceeded");
    assert!(
        blob_err.to_string().contains("total blob bytes"),
        "unexpected error: {blob_err}"
    );
    assert_eq!(
        desktop
            .get_blob("state_fs", "first.bin")
            .unwrap()
            .map(|b| b.len()),
        Some(half_plus_one)
    );
    assert_eq!(desktop.get_blob("state_fs", "second.bin").unwrap(), None);

    // 2. ESP production InMemory (no contracted nonproduction limit) MUST enforce
    //    cumulative event_log_max_items in addition to kv_max_entries & blob_max_bytes.
    let esp_cfg = StoreBackendConfig::in_memory(ProfileId::EspEmbeddedSdk).unwrap();
    let esp = MemoryStorage::open(esp_cfg).unwrap();
    let max_events = esp.capacity().event_log_max_items;
    let mut fill_batch = WriteBatch::new("tx-esp-fill");
    for i in 0..max_events {
        fill_batch =
            fill_batch.with_mutation(Mutation::AppendEvent(sample_event(&format!("esp-ev-{i}"))));
    }
    esp.commit(fill_batch)
        .expect("filling up to ESP cap succeeds");
    let ev_err = esp
        .commit(
            WriteBatch::new("tx-esp-over")
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "after-cap".to_string(),
                    value: json!({"ok": false}),
                })
                .with_mutation(Mutation::AppendEvent(sample_event("esp-ev-overflow"))),
        )
        .expect_err("ESP InMemory must reject cumulative event overflow");
    assert_eq!(ev_err.stage(), "store_budget_exceeded");
    assert!(
        ev_err.to_string().contains("event log items"),
        "unexpected error: {ev_err}"
    );
    assert_eq!(esp.get_json("world_sense", "after-cap").unwrap(), None);
}
