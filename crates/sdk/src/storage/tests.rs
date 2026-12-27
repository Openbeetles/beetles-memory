//! Cross-backend negative-case, WAL concurrency, compaction, and crash-recovery tests for `storage`.

use std::cell::Cell;
use std::collections::BTreeMap;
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

use crate::storage::archive::{ArchiveStreamProgress, ScopedArchiveFilter, ScopedArchivePayload};
use crate::storage::backend::sha256_bytes;
use crate::storage::config::StoreBackendConfig;
use crate::storage::embedded::storage_io::{DefaultVfsStorageIo, EmbeddedStorageIo};
use crate::storage::embedded::wal::{decode_compact_snapshot, decode_wal_stream, WAL_LOG_FILE};
use crate::storage::schema::{
    BLOB_NAMESPACES, JSON_NAMESPACES, PERCEPTION_MEDIA_NAMESPACE, STORE_SCHEMA_ID,
    STORE_SCHEMA_VERSION, SUBJECT_AUTHORITY_NAMESPACE,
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

struct CancelOnFirstChunk;
impl ArchiveStreamProgress for CancelOnFirstChunk {
    fn on_chunk(&mut self, _processed_records: u64, _processed_bytes: u64) -> bm_core::Result<()> {
        Err(Error::config_code(
            "storage_archive",
            "archive_stream_cancelled",
        ))
    }
}

#[test]
fn in_memory_backend_satisfies_core_invariants_and_scoped_archive() {
    let cfg = StoreBackendConfig::in_memory(native_persistent_profile()).unwrap();
    let storage = MemoryStorage::open(cfg).unwrap();
    run_core_invariants_on_storage(&storage);

    // Seed LocalProtectedScopedRead, PrivateArchiveOnly blob, ByMutationOperationKind receipts
    // (protected Soul, private BeginTurn, public Write), plus unknown-plane & private-event events.
    let hex_a = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let soul_receipt =
        sample_receipt_with_kind("op-soul", hex_a, MemoryMutationOperationKind::SoulRevision);
    let priv_receipt =
        sample_receipt_with_kind("op-priv", hex_a, MemoryMutationOperationKind::BeginTurn);
    let pub_receipt = sample_receipt_with_kind("op-pub", hex_a, MemoryMutationOperationKind::Write);
    let unknown_plane_ev = MemoryStoreEvent::new(
        "ev-unknown-plane",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("agent", "owner", "cli", "chat")
            .with_memory_space("space-1")
            .with_subject("subject-1"),
        100,
    )
    .with_plane("unregistered_secret_plane")
    .with_record_key("scopeA:x");
    let priv_ev = MemoryStoreEvent::new(
        "ev-priv-src-ref",
        MemoryStoreEventKind::MemoryWrite,
        StoreEventScope::new("agent", "owner", "cli", "chat")
            .with_memory_space("space-1")
            .with_subject("subject-1"),
        100,
    )
    .with_plane("governed_evidence_source_refs")
    .with_record_key("scopeA:x");

    storage
        .commit(
            WriteBatch::new("tx-seed-archive-guards")
                .with_mutation(Mutation::PutJson {
                    namespace: "procedural_feedback_jobs".to_string(),
                    key: "scopeA:job1".to_string(),
                    value: json!({"secret_job": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "scopeA:pub".to_string(),
                    value: json!({"v": 1}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "governed_evidence_documents".to_string(),
                    key: "scopeA:ev-doc-1".to_string(),
                    value: json!({"privacy": "private_garden", "text": "local-only"}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "scopeA:r-soul".to_string(),
                    value: serde_json::to_value(&soul_receipt).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "scopeA:r-priv".to_string(),
                    value: serde_json::to_value(&priv_receipt).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: "scopeA:r-pub".to_string(),
                    value: serde_json::to_value(&pub_receipt).unwrap(),
                })
                .with_mutation(Mutation::PutBlob {
                    namespace: PERCEPTION_MEDIA_NAMESPACE.to_string(),
                    key: "scopeA:priv-img".to_string(),
                    bytes: b"private-image".to_vec(),
                })
                .with_mutation(Mutation::AppendEvent(unknown_plane_ev))
                .with_mutation(Mutation::AppendEvent(priv_ev)),
        )
        .unwrap();

    let filter = ScopedArchiveFilter {
        memory_space_id: "space-1".to_string(),
        include_private: false,
        key_prefix: Some("scopeA:".to_string()),
    };
    let exported = storage.export_scoped_archive(&filter).unwrap();
    // Protected Soul, LocalProtectedScopedRead, PrivateArchiveOnly blob, protected/private MOR
    // receipts, unknown-plane events, and private-event-policy planes must NEVER leak.
    assert!(!exported.json.contains_key("self_authored_core"));
    assert!(!exported.json.contains_key("procedural_feedback_jobs"));
    assert!(!exported.json.contains_key("governed_evidence_documents"));
    assert!(!exported.blobs.contains_key(PERCEPTION_MEDIA_NAMESPACE));
    assert!(exported.json.contains_key("world_sense"));
    let exported_receipts = exported
        .json
        .get(MEMORY_MUTATION_RECEIPT_NAMESPACE)
        .unwrap();
    assert!(exported_receipts.contains_key("scopeA:r-pub"));
    assert!(!exported_receipts.contains_key("scopeA:r-soul"));
    assert!(!exported_receipts.contains_key("scopeA:r-priv"));
    assert!(exported
        .events
        .iter()
        .all(|e| e.event_id != "ev-unknown-plane" && e.event_id != "ev-priv-src-ref"));

    // Public scoped replacement MUST preserve private blobs, LocalProtectedScopedRead docs,
    // and protected/private MOR receipts while replacing public receipts!
    let mut pub_payload = ScopedArchivePayload {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        memory_space_id: "space-1".to_string(),
        json: BTreeMap::new(),
        blobs: BTreeMap::new(),
        events: Vec::new(),
    };
    pub_payload
        .json
        .entry("world_sense".to_string())
        .or_default()
        .insert("scopeA:pub".to_string(), json!({"v": 2}));
    storage
        .replace_scoped_archive(&filter, pub_payload.clone(), "tx-pub-replace")
        .unwrap();
    assert_eq!(
        storage
            .get_blob(PERCEPTION_MEDIA_NAMESPACE, "scopeA:priv-img")
            .unwrap(),
        Some(b"private-image".to_vec())
    );
    assert_eq!(
        storage
            .get_json("procedural_feedback_jobs", "scopeA:job1")
            .unwrap(),
        Some(json!({"secret_job": true}))
    );
    // Regression for R4-1: PerDocumentPrivacyClass local docs MUST survive `!include_private` replace!
    assert_eq!(
        storage
            .get_json("governed_evidence_documents", "scopeA:ev-doc-1")
            .unwrap(),
        Some(json!({"privacy": "private_garden", "text": "local-only"}))
    );
    assert!(storage
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "scopeA:r-soul")
        .unwrap()
        .is_some());
    assert!(storage
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "scopeA:r-priv")
        .unwrap()
        .is_some());
    assert!(storage
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "scopeA:r-pub")
        .unwrap()
        .is_none());

    // Importing a protected-owner receipt via scoped archive MUST be rejected.
    let mut bad_mor = ScopedArchivePayload {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        memory_space_id: "space-1".to_string(),
        json: BTreeMap::new(),
        blobs: BTreeMap::new(),
        events: Vec::new(),
    };
    bad_mor
        .json
        .entry(MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string())
        .or_default()
        .insert(
            "scopeA:smuggled-soul".to_string(),
            serde_json::to_value(&soul_receipt).unwrap(),
        );
    assert!(storage
        .replace_scoped_archive(&filter, bad_mor, "tx-bad-mor")
        .is_err());

    // Regression for R3-1: smuggling a valid public `Write` receipt under the key of a preserved
    // local Soul or private receipt MUST be rejected without overwriting the original receipt!
    for preserved_key in ["scopeA:r-soul", "scopeA:r-priv"] {
        let mut overwrite_mor = ScopedArchivePayload {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            memory_space_id: "space-1".to_string(),
            json: BTreeMap::new(),
            blobs: BTreeMap::new(),
            events: Vec::new(),
        };
        overwrite_mor
            .json
            .entry(MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string())
            .or_default()
            .insert(
                preserved_key.to_string(),
                serde_json::to_value(&pub_receipt).unwrap(),
            );
        assert!(
            storage
                .replace_scoped_archive(&filter, overwrite_mor, "tx-overwrite-preserved")
                .is_err(),
            "public receipt overwrite of preserved key {preserved_key} must fail"
        );
    }
    assert_eq!(
        storage
            .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "scopeA:r-soul")
            .unwrap(),
        Some(serde_json::to_value(&soul_receipt).unwrap())
    );
    assert_eq!(
        storage
            .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, "scopeA:r-priv")
            .unwrap(),
        Some(serde_json::to_value(&priv_receipt).unwrap())
    );

    // Cooperative cancellation via ArchiveStreamProgress aborts with zero mutation.
    let mut cancel_cb = CancelOnFirstChunk;
    let cancel_err = storage
        .replace_scoped_archive_streaming(&filter, pub_payload, "tx-cancel", &mut cancel_cb)
        .unwrap_err();
    assert!(cancel_err.to_string().contains("archive_stream_cancelled"));

    // Importing LocalProtectedScopedRead, PerDocumentPrivacyClass (`!include_private`),
    // or an out-of-prefix key MUST be rejected.
    for (ns, key) in [
        ("self_authored_core", "scopeA:evil"),
        ("procedural_feedback_jobs", "scopeA:evil-job"),
        ("governed_evidence_documents", "scopeA:priv-doc"),
        ("world_sense", "scopeB:victim"),
    ] {
        let mut bad = ScopedArchivePayload {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            memory_space_id: "space-1".to_string(),
            json: BTreeMap::new(),
            blobs: BTreeMap::new(),
            events: Vec::new(),
        };
        bad.json
            .entry(ns.to_string())
            .or_default()
            .insert(key.to_string(), json!({"hijack": true}));
        assert!(
            storage
                .replace_scoped_archive(&filter, bad, format!("tx-bad-{ns}"))
                .is_err(),
            "expected rejection for ({ns}, {key})"
        );
    }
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
