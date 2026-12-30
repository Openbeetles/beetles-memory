//! SQLite `Wal` & `DeleteStrict` streaming `BMSCOPE\x02` export/restore/import tests.

use std::fs;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::Path;

use bm_core::memory::MemoryMutationOperationKind;
use serde_json::json;

use crate::ops::{MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};
use crate::runtime::perception_store::{
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
};
use crate::runtime::scoped_adapters::maintenance_hook::SdkDomainMaintenanceHook;
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::runtime::transcript_store::cursor::fresh_keyring;
use crate::runtime::transcript_store::keys::keyring_key;
use crate::storage::config::StoreBackendConfig;
use crate::storage::error::SqliteJournalMode;
use crate::storage::schema::TRANSCRIPT_QUERY_KEYRING_NAMESPACE;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, StoreEventScope, WriteBatch,
};
use crate::storage::MemoryStorage;

use super::staging::{reclaim_workspace_for, Staging};
use super::stream_export::export_memory_space_stream_impl;
use super::stream_import::{import_memory_space_stream, restore_memory_space_stream_to_new_sqlite};
use super::tests::{
    make_event, make_receipt, native_profile, seed_visual_episode, subj_scope, temp_dir,
};
use super::types::{
    empty_v37_snapshot, governed_scope_archive_root_from_snapshot, ArchiveBlobRow, ArchiveDataRow,
    ArchiveJsonRow, CleanScopedArchive,
};
use super::wire;

fn open_sqlite_platform(path: &Path, mode: SqliteJournalMode) -> ScopedStoragePlatform {
    let cfg = StoreBackendConfig::sqlite(path, native_profile())
        .unwrap()
        .with_sqlite_journal_mode(mode);
    ScopedStoragePlatform::from_storage(MemoryStorage::open(cfg).unwrap()).unwrap()
}

fn seed_stream_source(
    platform: &ScopedStoragePlatform,
    space: &str,
    subj_a: &str,
    subj_b: &str,
) -> (String, String, String, String) {
    let (ep_a, media_a, _) = seed_visual_episode(
        platform,
        space,
        subj_a,
        "src-a",
        "ep-a",
        b"\xff\xd8\xff\xe0stream-a",
    );
    let (ep_b, media_b, _) = seed_visual_episode(
        platform,
        space,
        subj_b,
        "src-b",
        "ep-b",
        b"\xff\xd8\xff\xe0stream-b",
    );
    let pub_rcpt = make_receipt(
        "op-stream-pub",
        space,
        subj_a,
        MemoryMutationOperationKind::Write,
        'c',
    );
    platform
        .storage()
        .commit(
            WriteBatch::new("seed-stream-extra")
                .with_privilege(crate::storage::types::WritePrivilege::NonproductionTamper)
                .with_mutation(Mutation::PutJson {
                    namespace: bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    key: pub_rcpt.identity.storage_key(),
                    value: serde_json::to_value(&pub_rcpt).unwrap(),
                })
                .with_mutation(Mutation::AppendEvent(make_event(
                    "ev-sa-1",
                    space,
                    subj_a,
                    "world_sense",
                    "k1",
                )))
                .with_mutation(Mutation::AppendEvent(make_event(
                    "ev-sb-1",
                    space,
                    subj_b,
                    "world_sense",
                    "k2",
                )))
                .with_mutation(Mutation::AppendEvent(
                    MemoryStoreEvent::new(
                        "ev-sh-1",
                        MemoryStoreEventKind::RuntimeLifecycle,
                        StoreEventScope::system("boot")
                            .with_memory_space(space)
                            .with_shared_program(),
                        1_000,
                    )
                    .with_plane("runtime_lifecycle")
                    .with_record_key("boot"),
                )),
        )
        .unwrap();
    (ep_a, media_a, ep_b, media_b)
}

fn run_stream_roundtrip(mode: SqliteJournalMode, label: &str) {
    let dir = temp_dir(label);
    let src_path = dir.join("src.db");
    let archive_path = dir.join("subject-a.bmscope");
    let shared_path = dir.join("shared.bmscope");
    let restored_path = dir.join("restored.db");
    let live_dst_path = dir.join("live-dst.db");
    let space = "space-st";
    let subj_a = "subj-a";
    let subj_b = "subj-b";

    let src = open_sqlite_platform(&src_path, mode);
    let (ep_a, media_a, ep_b, media_b) = seed_stream_source(&src, space, subj_a, subj_b);

    let rep = export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj_a),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &archive_path,
        true,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(rep.frames > 0 && rep.events >= 1);
    assert!(archive_path.exists());

    // SharedProgram stream export keeps only shared disclosed events.
    let shared_rep = export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: MemoryArchiveScope::shared_program(space).unwrap(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        &shared_path,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert_eq!(shared_rep.events, 1);

    // Restore to brand-new DeleteStrict SQLite DB and verify all 6 domains report 0 findings.
    let restored_rep = restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj_a),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &archive_path,
        &restored_path,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert_eq!(restored_rep.sha256, rep.sha256);
    let restored = open_sqlite_platform(&restored_path, SqliteJournalMode::DeleteStrict);
    let budget = restored.storage().runtime_budget(1_000);
    let hook = SdkDomainMaintenanceHook::from_runtime_budget(&budget);
    let verify = restored.storage().verify_sqlite(Some(&hook)).unwrap();
    assert!(
        verify.is_valid(),
        "restored verify findings: {:?}",
        verify.findings
    );
    assert!(restored
        .storage()
        .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_a)
        .unwrap()
        .is_some());
    assert!(restored
        .storage()
        .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_a)
        .unwrap()
        .is_some());
    assert!(restored
        .storage()
        .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_b)
        .unwrap()
        .is_none());

    // Mounted ATTACH import into live DB holding Subject B preserves B's doc, blob, and event.
    let live_dst = open_sqlite_platform(&live_dst_path, mode);
    seed_visual_episode(
        &live_dst,
        space,
        subj_b,
        "src-b",
        "ep-b",
        b"\xff\xd8\xff\xe0stream-b",
    );
    live_dst
        .storage()
        .commit(
            WriteBatch::new("seed-dst-ev-b").with_mutation(Mutation::AppendEvent(make_event(
                "ev-sb-1",
                space,
                subj_b,
                "world_sense",
                "k2",
            ))),
        )
        .unwrap();
    import_memory_space_stream(
        &live_dst,
        subj_scope(space, subj_a),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &archive_path,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(live_dst
        .storage()
        .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_a)
        .unwrap()
        .is_some());
    assert!(live_dst
        .storage()
        .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_a)
        .unwrap()
        .is_some());
    assert!(live_dst
        .storage()
        .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_b)
        .unwrap()
        .is_some());
    assert!(live_dst
        .storage()
        .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_b)
        .unwrap()
        .is_some());
    let evs = live_dst
        .storage()
        .with_snapshot(|s| s.read_events())
        .unwrap();
    assert!(evs.iter().any(|e| e.event_id == "ev-sa-1"));
    assert!(evs.iter().any(|e| e.event_id == "ev-sb-1"));

    // ExcludePrivate stream export strips visual media cleanly.
    let pub_stream_path = dir.join("subject-a-pub.bmscope");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj_a),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        &pub_stream_path,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let pub_dst = open_sqlite_platform(&dir.join("pub-dst.db"), mode);
    import_memory_space_stream(
        &pub_dst,
        subj_scope(space, subj_a),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        &pub_stream_path,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(pub_dst
        .storage()
        .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_a)
        .unwrap()
        .is_none());

    // Mounted import concurrent generation conflict triggers Conflict error.
    let mut bumped = false;
    let dst_clone = live_dst.clone();
    let conc_err = import_memory_space_stream(
        &live_dst,
        subj_scope(space, subj_a),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &archive_path,
        None,
        |_| {
            if !bumped {
                bumped = true;
                dst_clone
                    .storage()
                    .commit(
                        WriteBatch::new("bump-gen").with_mutation(Mutation::PutJson {
                            namespace: "world_sense".into(),
                            key: "conc-k".into(),
                            value: json!({"ok": true}),
                        }),
                    )
                    .unwrap();
            }
            ControlFlow::Continue(())
        },
    )
    .unwrap_err();
    assert!(
        matches!(conc_err, bm_core::Error::Conflict { .. }),
        "got {conc_err:?}"
    );

    // Corrupt procedural feedback job on live store must fail closed during streaming import.
    let bad_job_dst = open_sqlite_platform(&dir.join("bad-job-dst.db"), mode);
    bad_job_dst
        .storage()
        .commit(
            WriteBatch::new("bad-job-stream").with_mutation(Mutation::PutJson {
                namespace: crate::runtime::recall_store::PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(),
                key: "corrupt-job".into(),
                value: json!({"not_a_valid_job": true}),
            }),
        )
        .unwrap();
    assert!(import_memory_space_stream(
        &bad_job_dst,
        subj_scope(space, subj_a),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &archive_path,
        None,
        |_| ControlFlow::Continue(()),
    )
    .is_err());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn stream_roundtrip_works_in_wal_and_delete_strict_modes() {
    run_stream_roundtrip(SqliteJournalMode::Wal, "stream-wal");
    run_stream_roundtrip(SqliteJournalMode::DeleteStrict, "stream-delstrict");
}

#[test]
fn stream_negative_tamper_truncation_trailing_and_forged_docs_fail_closed() {
    let dir = temp_dir("stream-neg");
    let src_path = dir.join("src.db");
    let archive_path = dir.join("ok.bmscope");
    let space = "space-neg";
    let subj = "subj-neg";
    let src = open_sqlite_platform(&src_path, SqliteJournalMode::Wal);
    seed_visual_episode(&src, space, subj, "src-n", "ep-n", b"\xff\xd8\xff\xe0neg");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &archive_path,
        true,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let ok_bytes = fs::read(&archive_path).unwrap();

    // 1. 1-bit tamper.
    let mut flipped = ok_bytes.clone();
    let mid = flipped.len() / 2;
    flipped[mid] ^= 0x01;
    let p_flip = dir.join("flip.bmscope");
    fs::write(&p_flip, flipped).unwrap();
    assert!(restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &p_flip,
        &dir.join("out-flip.db"),
        None,
        |_| ControlFlow::Continue(()),
    )
    .is_err());

    // 2. Truncation.
    let p_trunc = dir.join("trunc.bmscope");
    fs::write(&p_trunc, &ok_bytes[..ok_bytes.len() - 10]).unwrap();
    assert!(restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &p_trunc,
        &dir.join("out-trunc.db"),
        None,
        |_| ControlFlow::Continue(()),
    )
    .is_err());

    // 3. Trailing byte after footer.
    let mut trailing = ok_bytes;
    trailing.push(0x42);
    let p_trail = dir.join("trail.bmscope");
    fs::write(&p_trail, trailing).unwrap();
    assert!(restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &p_trail,
        &dir.join("out-trail.db"),
        None,
        |_| ControlFlow::Continue(()),
    )
    .is_err());

    // 4. Forged stream carrying forbidden keyring or source authorization.
    for (label, ns, key, val) in [
        (
            "keyring",
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
            keyring_key(space),
            serde_json::to_value(fresh_keyring(space, 100).unwrap()).unwrap(),
        ),
        (
            "src-auth",
            PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
            "auth-1".into(),
            json!({"forged": true}),
        ),
    ] {
        let forged = dir.join(format!("forged-{label}.bmscope"));
        let mut f = fs::File::create(&forged).unwrap();
        let mut enc = wire::Encoder::new(&mut f).unwrap();
        let empty = empty_v37_snapshot();
        let root = governed_scope_archive_root_from_snapshot(
            &empty,
            subj_scope(space, subj),
            MemorySpacePrivateMaterialPolicy::IncludePrivate,
        )
        .unwrap();
        enc.control(
            &CleanScopedArchive {
                root,
                snapshot: empty,
            },
            1024 * 1024,
        )
        .unwrap();
        enc.start_documents(false).unwrap();
        enc.document(
            &ArchiveDataRow::Json(ArchiveJsonRow {
                namespace: ns.into(),
                key,
                value: val,
            }),
            1024 * 1024,
        )
        .unwrap();
        enc.finish().unwrap();
        f.flush().unwrap();
        assert!(
            restore_memory_space_stream_to_new_sqlite(
                &src,
                subj_scope(space, subj),
                MemorySpacePrivateMaterialPolicy::IncludePrivate,
                &forged,
                &dir.join(format!("out-{label}.db")),
                None,
                |_| ControlFlow::Continue(()),
            )
            .is_err(),
            "forged {label} stream must fail closed"
        );
    }

    // 5. Forged stream carrying an orphaned perception media blob fails closed.
    let orphan_blob_path = dir.join("forged-orphan-blob.bmscope");
    let mut f = fs::File::create(&orphan_blob_path).unwrap();
    let mut enc = wire::Encoder::new(&mut f).unwrap();
    let empty = empty_v37_snapshot();
    let root = governed_scope_archive_root_from_snapshot(
        &empty,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
    )
    .unwrap();
    enc.control(
        &CleanScopedArchive {
            root,
            snapshot: empty,
        },
        1024 * 1024,
    )
    .unwrap();
    enc.start_documents(true).unwrap();
    enc.document(
        &ArchiveDataRow::Blob(ArchiveBlobRow {
            namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
            key: "media:orphan".into(),
            value: b"orphan".to_vec(),
        }),
        1024 * 1024,
    )
    .unwrap();
    enc.finish().unwrap();
    f.flush().unwrap();
    assert!(restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &orphan_blob_path,
        &dir.join("out-orphan-blob.db"),
        None,
        |_| ControlFlow::Continue(()),
    )
    .is_err());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn stream_cancellation_conflict_overwrite_and_reclaim() {
    let dir = temp_dir("stream-ops");
    let src_path = dir.join("src.db");
    let archive_path = dir.join("ok.bmscope");
    let cancel_exp = dir.join("cancel.bmscope");
    let space = "space-op";
    let subj = "subj-op";
    let src = open_sqlite_platform(&src_path, SqliteJournalMode::Wal);
    seed_visual_episode(&src, space, subj, "src-o", "ep-o", b"\xff\xd8\xff\xe0op");

    // 1. Export cancellation leaves zero destination.
    assert!(export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &cancel_exp,
        true,
        None,
        |_| ControlFlow::Break(()),
    )
    .is_err());
    assert!(!cancel_exp.exists());

    // 2. Concurrent write during export triggers generation conflict.
    let mut wrote = false;
    let src_clone = src.clone();
    let conflict_out = dir.join("conflict.bmscope");
    let res = export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &conflict_out,
        true,
        None,
        |_| {
            if !wrote {
                wrote = true;
                src_clone
                    .storage()
                    .commit(
                        WriteBatch::new("concurrent-write").with_mutation(Mutation::PutJson {
                            namespace: "world_sense".into(),
                            key: "k-conc".into(),
                            value: json!({"v": 1}),
                        }),
                    )
                    .unwrap();
            }
            ControlFlow::Continue(())
        },
    );
    assert!(res.is_err());
    assert!(!conflict_out.exists());

    // 3. Valid export + destination overwrite & lingering sidecar rejection.
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subj),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &archive_path,
        true,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    let existing = dir.join("existing.db");
    fs::write(&existing, b"keep-me").unwrap();
    assert!(restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &archive_path,
        &existing,
        None,
        |_| ControlFlow::Continue(()),
    )
    .is_err());
    let sidecar_target = dir.join("sidecar.db");
    fs::write(dir.join("sidecar.db-wal"), b"stale").unwrap();
    assert!(restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &archive_path,
        &sidecar_target,
        None,
        |_| ControlFlow::Continue(()),
    )
    .is_err());

    // 4. Restore cancellation leaves zero destination.
    let cancel_dst = dir.join("cancel-restore.db");
    assert!(restore_memory_space_stream_to_new_sqlite(
        &src,
        subj_scope(space, subj),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &archive_path,
        &cancel_dst,
        None,
        |_| ControlFlow::Break(()),
    )
    .is_err());
    assert!(!cancel_dst.exists());

    // 5. Live held workspace is NOT reclaimed; abandoned workspace IS reclaimed cleanly.
    let orphan_target = dir.join("orphan.db");
    let ws = Staging::beside(&orphan_target).unwrap();
    let ws_dir_live = ws.workspace().to_path_buf();
    reclaim_workspace_for(&orphan_target).unwrap();
    assert!(ws_dir_live.exists());
    let ws_dir = ws.abandon_without_cleanup();
    assert!(ws_dir.exists());
    reclaim_workspace_for(&orphan_target).unwrap();
    assert!(!ws_dir.exists());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn stream_multi_page_events_exceeding_128_items_preserve_all_events() {
    let dir = temp_dir("stream-pages");
    let src_path = dir.join("src.db");
    let archive_path = dir.join("events.bmscope");
    let dst_path = dir.join("dst.db");
    let space = "space-ev";
    let src = open_sqlite_platform(&src_path, SqliteJournalMode::Wal);
    // Append 140 shared events in two batches so export & import both paginate across >128 events.
    for chunk in 0..2u64 {
        let mut batch = WriteBatch::new(format!("ev-chunk-{chunk}"));
        for i in 0..70u64 {
            let idx = chunk * 70 + i;
            batch.mutations.push(Mutation::AppendEvent(
                MemoryStoreEvent::new(
                    format!("ev-page-{idx:04}"),
                    MemoryStoreEventKind::RuntimeLifecycle,
                    StoreEventScope::system("tick")
                        .with_memory_space(space)
                        .with_shared_program(),
                    1_000 + idx,
                )
                .with_plane("runtime_lifecycle")
                .with_record_key(format!("tick-{idx:04}")),
            ));
        }
        src.storage().commit(batch).unwrap();
    }
    let exp = export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: MemoryArchiveScope::shared_program(space).unwrap(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        &archive_path,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert_eq!(exp.events, 140);
    let dst = open_sqlite_platform(&dst_path, SqliteJournalMode::Wal);
    let imp = import_memory_space_stream(
        &dst,
        MemoryArchiveScope::shared_program(space).unwrap(),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        &archive_path,
        None,
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    assert_eq!(imp.events, 140);
    assert_eq!(
        dst.storage()
            .with_snapshot(|s| s.read_events())
            .unwrap()
            .len(),
        140
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn mounted_stream_import_advances_superset_conversation_recall_manifest_and_pages() {
    let dir = temp_dir("stream-superset-turns");
    let space = "space-superset";
    let subject = "subj-superset";
    let src = open_sqlite_platform(&dir.join("src.db"), SqliteJournalMode::Wal);
    let dst = open_sqlite_platform(&dir.join("dst.db"), SqliteJournalMode::Wal);

    let hk1 = super::tests::seed_settled_turn(&dst, space, subject, "conv-s", "t-1", 1, "turn-1");
    let _ = super::tests::seed_settled_turn(&src, space, subject, "conv-s", "t-1", 1, "turn-1");
    let hk2 = super::tests::seed_settled_turn(&src, space, subject, "conv-s", "t-2", 2, "turn-2");

    let arc = dir.join("superset.bmscope");
    export_memory_space_stream_impl(
        &src,
        MemorySpaceExportRequest {
            scope: subj_scope(space, subject),
            private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
        },
        &arc,
        false,
        None,
        |_| ControlFlow::Continue(()),
    )
    .expect("export superset conversation archive");

    import_memory_space_stream(
        &dst,
        subj_scope(space, subject),
        MemorySpacePrivateMaterialPolicy::IncludePrivate,
        &arc,
        None,
        |_| ControlFlow::Continue(()),
    )
    .expect(
        "mounted streaming import of superset conversation must update recall manifest and pages",
    );

    assert!(dst
        .storage()
        .get_json(
            crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &hk1
        )
        .unwrap()
        .is_some());
    assert!(dst
        .storage()
        .get_json(
            crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &hk2
        )
        .unwrap()
        .is_some());
    let _ = fs::remove_dir_all(dir);
}
