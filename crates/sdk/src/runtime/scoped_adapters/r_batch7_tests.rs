//! R-Batch 7 `NV-16` tests for `F-20` + `H-05` (prefixed `ContinuityCapsuleScopeIndex` zero
//! cross-subject scans) and `F-21` (automatic pre-image CAS fencing for conditional deletes).

use std::sync::{Arc, Mutex};

use bm_core::memory::{
    ContinuityCapsuleDraft, ContinuityCapsuleKind, ContinuityCapsuleScopeKind,
    ContinuityCapsuleSource, ContinuityCapsuleStatus, ContinuityCapsuleStore,
};
use bm_core::ErrorClass;
use serde_json::json;

use crate::runtime::recall_store::index::{
    continuity_capsule_owner_prefix, ContinuityCapsuleScopeIndex,
};
use crate::runtime::scoped_adapters::capsule_store::{
    continuity_capsule_owner_key, validate_continuity_capsule_collection_in_batch,
};
use crate::runtime::scoped_adapters::commit_validators::append_governed_write_events_for_mutations;
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::storage::types::{MemoryStoreEventKind, Mutation, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::r_batch4_tests::{open_mem_storage, CountingSnapshot, SnapshotReads};

fn open_mem_platform(space: &str, subject: &str, storage: MemoryStorage) -> ScopedStoragePlatform {
    let scope = StoreEventScope::new("agent-1", subject, "cli", "chat-1")
        .with_memory_space(space)
        .with_subject(subject);
    ScopedStoragePlatform::from_storage(storage)
        .unwrap()
        .with_scope(scope)
}

fn capsule_draft(chat_id: &str, topic: &str, summary: &str) -> ContinuityCapsuleDraft {
    ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::HandoffState,
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: chat_id.into(),
        source_chat_id: chat_id.into(),
        source_channel: "cli".into(),
        run_id: String::new(),
        topic: topic.into(),
        summary: summary.into(),
        outcome: "active".into(),
        decisions: vec!["keep".into()],
        next_step: "continue".into(),
        unresolved: Vec::new(),
        artifact_refs: Vec::new(),
        provenance_refs: Vec::new(),
        source: ContinuityCapsuleSource::default(),
        status: ContinuityCapsuleStatus::default(),
        observed_at: 1_700_000_001,
    }
}

#[test]
fn nv16_f20_capsule_validation_reads_zero_sibling_subject_capsules_or_indexes() {
    // Hardcoded golden prefixed ContinuityCapsuleScopeIndex key vector (`H-05`).
    assert_eq!(
        ContinuityCapsuleScopeIndex::key("space-a", "subject-1", "subject", "s1").unwrap(),
        "109c48e01a9663816b745e9ee4bbd541bec8eb335ada8f0f:ridx1:6212b2595a9ae7a27a4241dabe0c2df0b1f991a25c02e9d27c9e5662"
    );

    let storage = open_mem_storage();
    let space = "space-f20";
    let subj_a = "subject-a";
    let subj_b = "subject-b";
    let plat_a = open_mem_platform(space, subj_a, storage.clone());
    let plat_b = open_mem_platform(space, subj_b, storage.clone());

    plat_a
        .upsert_many(
            &[capsule_draft("chat-a", "alpha", "subject a v1")],
            1_700_000_001,
        )
        .unwrap();
    plat_b
        .upsert_many(
            &[capsule_draft("chat-b", "beta", "subject b v1")],
            1_700_000_002,
        )
        .unwrap();

    let prefix_b = continuity_capsule_owner_prefix(space, subj_b);
    let prefix_a = continuity_capsule_owner_prefix(space, subj_a);

    // Mutate subject-a's capsule and validate in-batch via CountingSnapshot spy.
    let plan = {
        let existing = plat_a.list(8).unwrap();
        let (changes, _) = bm_core::memory::plan_continuity_capsules(
            &existing,
            &[capsule_draft("chat-a", "alpha", "subject a v2")],
            1_700_000_010,
        )
        .unwrap();
        plat_a.plan_continuity_capsule_changes(&[&changes]).unwrap()
    };
    let mut batch = WriteBatch::new("tx-update-cap-a");
    batch.mutations = plan.mutations;
    batch.preconditions = plan.preconditions;

    let reads = Arc::new(Mutex::new(SnapshotReads::default()));
    storage
        .with_snapshot(|snap| {
            let spy = CountingSnapshot {
                inner: snap,
                reads: Arc::clone(&reads),
            };
            validate_continuity_capsule_collection_in_batch(&spy, &batch)
        })
        .unwrap();

    let recorded = reads.lock().unwrap();
    assert!(
        !recorded.prefix_scans.is_empty(),
        "expected owner-prefix scans for affected subject-a"
    );
    for (ns, prefix) in &recorded.prefix_scans {
        assert!(!prefix.is_empty(), "forbidden empty-prefix scan on {ns}");
        assert_eq!(
            prefix, &prefix_a,
            "unexpected prefix scan {prefix} on {ns} (must only scan subject-a)"
        );
        assert!(
            !prefix.starts_with(&prefix_b),
            "cross-subject scan touched subject-b prefix on {ns}"
        );
    }
    for (ns, key) in &recorded.json_reads {
        assert!(
            !key.starts_with(&prefix_b),
            "cross-subject point read touched subject-b on {ns}/{key}"
        );
    }

    // Negative: orphan capsule without scope index update must fail closed.
    let (orphan_changes, _) = bm_core::memory::plan_continuity_capsules(
        &[],
        &[capsule_draft("chat-orphan", "orphan", "unindexed")],
        1_700_000_020,
    )
    .unwrap();
    let orphan_cap = orphan_changes.upserts.into_iter().next().unwrap();
    let orphan_key = continuity_capsule_owner_key(space, subj_a, &orphan_cap.capsule_id);
    let orphan_val = bm_core::compact_runtime::json::to_value(
        crate::runtime::scoped_adapters::capsule_store::StoredContinuityCapsule {
            memory_space_id: space.into(),
            mounted_subject_id: subj_a.into(),
            capsule: orphan_cap,
        },
    )
    .unwrap();
    let orphan_batch = WriteBatch::new("tx-orphan-cap").with_mutation(Mutation::PutJson {
        namespace: "continuity_capsule".into(),
        key: orphan_key,
        value: orphan_val,
    });
    let orphan_err = storage
        .with_snapshot(|snap| validate_continuity_capsule_collection_in_batch(snap, &orphan_batch))
        .expect_err("orphan capsule without scope index entry must be rejected");
    assert!(
        orphan_err.to_string().contains("no scope index"),
        "unexpected error: {orphan_err}"
    );
}

#[test]
fn nv16_f21_concurrent_conditional_delete_auto_cas_emits_at_most_one_delete_event() {
    let storage = open_mem_storage();
    let scope = StoreEventScope::new("agent-1", "subject-f21", "cli", "chat-1")
        .with_memory_space("space-f21")
        .with_subject("subject-f21");

    // Seed one JSON doc and one blob.
    storage
        .commit(
            WriteBatch::new("seed-f21")
                .with_mutation(Mutation::PutJson {
                    namespace: "world_sense".into(),
                    key: "k-json".into(),
                    value: json!({"v": 1}),
                })
                .with_mutation(Mutation::PutBlob {
                    namespace: "state_fs".into(),
                    key: "k-blob".into(),
                    bytes: b"hello-blob".to_vec(),
                }),
        )
        .unwrap();

    // 1. Present-key concurrent DeleteJsonIfPresent race (expected_generation == None, no manual CAS).
    let mut b1 = WriteBatch::new("del-json-1").with_mutation(Mutation::DeleteJsonIfPresent {
        namespace: "world_sense".into(),
        key: "k-json".into(),
    });
    let mut b2 = WriteBatch::new("del-json-2").with_mutation(Mutation::DeleteJsonIfPresent {
        namespace: "world_sense".into(),
        key: "k-json".into(),
    });
    storage
        .with_snapshot(|snap| {
            append_governed_write_events_for_mutations(
                snap,
                &scope,
                "del_json",
                "tx-j1",
                1_700_000_100,
                &mut b1,
            )?;
            append_governed_write_events_for_mutations(
                snap,
                &scope,
                "del_json",
                "tx-j2",
                1_700_000_101,
                &mut b2,
            )
        })
        .unwrap();
    assert!(b1.expected_generation.is_none());
    assert!(!b1.preconditions.is_empty());
    storage.commit(b1).unwrap();
    let conflict = storage
        .commit(b2)
        .expect_err("second concurrent DeleteJsonIfPresent must hit auto-CAS conflict");
    assert_eq!(conflict.class(), Some(ErrorClass::Conflict));

    // 2. Absent-key reverse race: snapshot observes absent -> pins JsonAbsent (0 MemoryDelete).
    // Concurrent writer creates the key -> commit must conflict instead of silently deleting without event.
    let mut b_absent =
        WriteBatch::new("del-json-absent").with_mutation(Mutation::DeleteJsonIfPresent {
            namespace: "world_sense".into(),
            key: "k-json".into(),
        });
    storage
        .with_snapshot(|snap| {
            append_governed_write_events_for_mutations(
                snap,
                &scope,
                "del_json",
                "tx-j-abs",
                1_700_000_102,
                &mut b_absent,
            )
        })
        .unwrap();
    assert!(
        !b_absent
            .mutations
            .iter()
            .any(|m| matches!(m, Mutation::AppendEvent(_))),
        "absent conditional delete must not emit MemoryDelete"
    );
    storage
        .commit(
            WriteBatch::new("recreate-json").with_mutation(Mutation::PutJson {
                namespace: "world_sense".into(),
                key: "k-json".into(),
                value: json!({"v": 2}),
            }),
        )
        .unwrap();
    let rev_err = storage
        .commit(b_absent)
        .expect_err("absent-observed DeleteJsonIfPresent must conflict after concurrent insert");
    assert_eq!(rev_err.class(), Some(ErrorClass::Conflict));
    assert!(storage.get_json("world_sense", "k-json").unwrap().is_some());

    // 3. Present-key & absent-key DeleteBlobIfPresent races (BlobExactSha256 & BlobAbsent).
    let mut bb1 = WriteBatch::new("del-blob-1").with_mutation(Mutation::DeleteBlobIfPresent {
        namespace: "state_fs".into(),
        key: "k-blob".into(),
    });
    let mut bb2 = WriteBatch::new("del-blob-2").with_mutation(Mutation::DeleteBlobIfPresent {
        namespace: "state_fs".into(),
        key: "k-blob".into(),
    });
    storage
        .with_snapshot(|snap| {
            append_governed_write_events_for_mutations(
                snap,
                &scope,
                "del_blob",
                "tx-b1",
                1_700_000_110,
                &mut bb1,
            )?;
            append_governed_write_events_for_mutations(
                snap,
                &scope,
                "del_blob",
                "tx-b2",
                1_700_000_111,
                &mut bb2,
            )
        })
        .unwrap();
    storage.commit(bb1).unwrap();
    let blob_conflict = storage
        .commit(bb2)
        .expect_err("second concurrent DeleteBlobIfPresent must hit auto-CAS conflict");
    assert_eq!(blob_conflict.class(), Some(ErrorClass::Conflict));

    let mut bb_absent =
        WriteBatch::new("del-blob-absent").with_mutation(Mutation::DeleteBlobIfPresent {
            namespace: "state_fs".into(),
            key: "k-blob".into(),
        });
    storage
        .with_snapshot(|snap| {
            append_governed_write_events_for_mutations(
                snap,
                &scope,
                "del_blob",
                "tx-b-abs",
                1_700_000_112,
                &mut bb_absent,
            )
        })
        .unwrap();
    storage
        .commit(
            WriteBatch::new("recreate-blob").with_mutation(Mutation::PutBlob {
                namespace: "state_fs".into(),
                key: "k-blob".into(),
                bytes: b"recreated".to_vec(),
            }),
        )
        .unwrap();
    let blob_rev_err = storage
        .commit(bb_absent)
        .expect_err("absent-observed DeleteBlobIfPresent must conflict after concurrent insert");
    assert_eq!(blob_rev_err.class(), Some(ErrorClass::Conflict));

    // 4. Duplicate DeleteJsonIfPresent in one batch emits at most 1 MemoryDelete event.
    let mut b_dup = WriteBatch::new("del-json-dup")
        .with_mutation(Mutation::DeleteJson {
            namespace: "world_sense".into(),
            key: "k-json".into(),
        })
        .with_mutation(Mutation::DeleteJsonIfPresent {
            namespace: "world_sense".into(),
            key: "k-json".into(),
        });
    storage
        .with_snapshot(|snap| {
            append_governed_write_events_for_mutations(
                snap,
                &scope,
                "del_json_dup",
                "tx-j-dup",
                1_700_000_120,
                &mut b_dup,
            )
        })
        .unwrap();
    let dup_del_count = b_dup
        .mutations
        .iter()
        .filter(|m| {
            matches!(
                m,
                Mutation::AppendEvent(ev) if ev.kind == MemoryStoreEventKind::MemoryDelete
            )
        })
        .count();
    assert_eq!(
        dup_del_count, 1,
        "duplicate delete in one batch must emit at most 1 MemoryDelete"
    );

    // 5. Verify total MemoryDelete events emitted across all committed races: exactly 1 JSON + 1 Blob.
    let del_events: Vec<_> = storage
        .with_snapshot(|s| s.read_events())
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == MemoryStoreEventKind::MemoryDelete)
        .collect();
    assert_eq!(del_events.len(), 2, "expected 1 JSON + 1 Blob delete event");
    assert_eq!(
        del_events
            .iter()
            .filter(|e| e.plane == "world_sense")
            .count(),
        1
    );
    assert_eq!(
        del_events.iter().filter(|e| e.plane == "state_fs").count(),
        1
    );
}
