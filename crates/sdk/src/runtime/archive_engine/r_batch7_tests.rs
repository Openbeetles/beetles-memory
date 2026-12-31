//! R-Batch 7 `NV-15` tests for `F-17` (bounded `DeleteStrict` streaming export/import/restore
//! across > 2x page size with zero deadlock) and `F-22` (typed `attr` & `derived_ref` scope match).

use bm_core::memory::{
    ConversationKey, DerivedMemoryPlane, DerivedMemoryRef, HostRefVisibility,
    TranscriptAttrEnvelope, TranscriptAttrGovernance, TranscriptAttrRedactionPolicy,
    TranscriptAttrScope, TranscriptAttrSource, TranscriptAttrSourceKind, TranscriptAttrTarget,
    TranscriptAttrValueKind, TranscriptEvidenceRef,
};
use serde_json::json;

use crate::ops::MemoryArchiveScope;
use crate::runtime::transcript_store::keys::{
    transcript_attr_storage_key, transcript_derived_ref_storage_key,
};
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE, CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE,
};

use super::doc_scope_match::json_document_belongs_to_scope;

#[test]
fn nv15_f22_doc_scope_match_handles_transcript_attr_and_derived_ref() {
    let space = "space-f22";
    let subj_a = "subject-a";
    let subj_b = "subject-b";
    let scope_a = MemoryArchiveScope::Subject {
        memory_space_id: space.into(),
        mounted_subject_id: subj_a.into(),
    };
    let scope_b = MemoryArchiveScope::Subject {
        memory_space_id: space.into(),
        mounted_subject_id: subj_b.into(),
    };
    let other_space = MemoryArchiveScope::Subject {
        memory_space_id: "space-other".into(),
        mounted_subject_id: subj_a.into(),
    };

    let conv = ConversationKey::new(space, "cli", "conv-1").unwrap();
    let attr = TranscriptAttrEnvelope {
        attr_id: "attr-1".into(),
        target: TranscriptAttrTarget {
            key: conv.clone(),
            scope: TranscriptAttrScope::Turn,
            turn_id: "turn-1".into(),
            message_id: None,
        },
        key: "topic".into(),
        value_kind: TranscriptAttrValueKind::String,
        schema_ref: None,
        value: json!("memory"),
        visibility: HostRefVisibility::Internal,
        source: TranscriptAttrSource {
            writer: "sdk".into(),
            source_kind: TranscriptAttrSourceKind::MemoryComputed,
            written_at: 1_700_000_000,
            audit_reason: "test".into(),
        },
        governance: TranscriptAttrGovernance {
            max_value_bytes: 256,
            redaction_policy: TranscriptAttrRedactionPolicy::MetadataSurvivesMask,
            export_allowed: true,
        },
        links: Vec::new(),
        created_at: 1_700_000_000,
        updated_at: 1_700_000_000,
    };
    let attr_key_a = transcript_attr_storage_key(&conv, subj_a, &attr);
    let attr_val = bm_core::compact_runtime::json::to_value(&attr).unwrap();

    assert!(json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE,
        &attr_key_a,
        &attr_val,
        &scope_a,
    ));
    assert!(!json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE,
        &attr_key_a,
        &attr_val,
        &scope_b,
    ));
    assert!(!json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE,
        &attr_key_a,
        &attr_val,
        &other_space,
    ));
    assert!(!json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_ATTR_NAMESPACE,
        "forged-attr-key",
        &attr_val,
        &scope_a,
    ));

    // DerivedMemoryRef carrying owner ONLY in `/source/subject_id` (top-level `subject_id: None`).
    let derived = DerivedMemoryRef {
        plane: DerivedMemoryPlane::LongTerm,
        store_key: "lt-1".into(),
        subject_id: None,
        source: TranscriptEvidenceRef {
            canonical_turn_digest: None,
            memory_space_id: space.into(),
            channel_id: "cli".into(),
            conversation_id: "conv-1".into(),
            turn_id: "turn-1".into(),
            message_id: None,
            subject_id: Some(subj_a.to_string()),
            authority: None,
        },
        created_at: 1_700_000_001,
    };
    let derived_key_a = transcript_derived_ref_storage_key(&conv, subj_a, &derived).unwrap();
    let derived_val = bm_core::compact_runtime::json::to_value(&derived).unwrap();

    assert!(json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE,
        &derived_key_a,
        &derived_val,
        &scope_a,
    ));
    assert!(!json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE,
        &derived_key_a,
        &derived_val,
        &scope_b,
    ));
    assert!(!json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE,
        &derived_key_a,
        &derived_val,
        &other_space,
    ));
    assert!(!json_document_belongs_to_scope(
        CONVERSATION_TRANSCRIPT_DERIVED_REF_NAMESPACE,
        "forged-derived-key",
        &derived_val,
        &scope_a,
    ));
}

#[cfg(feature = "sqlite-store")]
mod sqlite_f17 {
    use std::ops::ControlFlow;
    use std::path::Path;

    use bm_core::memory::{MemoryMutationOperationKind, MEMORY_MUTATION_RECEIPT_NAMESPACE};

    use crate::ops::{MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};
    use crate::runtime::perception_store::{
        PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_MEDIA_NAMESPACE,
    };
    use crate::runtime::scoped_adapters::ScopedStoragePlatform;
    use crate::storage::config::StoreBackendConfig;
    use crate::storage::error::SqliteJournalMode;
    use crate::storage::types::{Mutation, WriteBatch, WritePrivilege};
    use crate::storage::MemoryStorage;

    use super::super::paged_staging::{visit_json_namespace_paged, ARCHIVE_SCAN_PAGE_SIZE};
    use super::super::stream_export::export_memory_space_stream_impl;
    use super::super::stream_import::{
        import_memory_space_stream, restore_memory_space_stream_to_new_sqlite,
    };
    use super::super::tests::{
        make_event, make_receipt, native_profile, seed_visual_episode, subj_scope, temp_dir,
    };

    fn open_delete_strict(path: &Path) -> ScopedStoragePlatform {
        let cfg = StoreBackendConfig::sqlite(path, native_profile())
            .unwrap()
            .with_sqlite_journal_mode(SqliteJournalMode::DeleteStrict);
        ScopedStoragePlatform::from_storage(MemoryStorage::open(cfg).unwrap()).unwrap()
    }

    #[test]
    fn nv15_f17_delete_strict_large_subject_stream_export_import_and_restore_no_deadlock() {
        let dir = temp_dir("nv15-f17-delete-strict");
        let space = "space-f17";
        let subj_a = "subject-a";
        let subj_b = "subject-b";
        let src = open_delete_strict(&dir.join("src.sqlite3"));

        // Seed > 2x ARCHIVE_SCAN_PAGE_SIZE (140 > 128) JSON rows in subject-a plus sibling subject-b.
        let total_a = ARCHIVE_SCAN_PAGE_SIZE * 2 + 12;
        assert!(total_a > 130);
        let mut expected_a_keys = Vec::with_capacity(total_a);
        for chunk_start in (0..total_a).step_by(32) {
            let mut batch = WriteBatch::new(format!("seed-a-{chunk_start}"))
                .with_privilege(WritePrivilege::NonproductionTamper);
            for i in chunk_start..(chunk_start + 32).min(total_a) {
                let rcpt = make_receipt(
                    &format!("op-a-{i:04}"),
                    space,
                    subj_a,
                    MemoryMutationOperationKind::Write,
                    'a',
                );
                let key = rcpt.identity.storage_key();
                expected_a_keys.push(key.clone());
                batch.mutations.push(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                    key,
                    value: serde_json::to_value(&rcpt).unwrap(),
                });
            }
            src.storage().commit(batch).unwrap();
        }
        let mut sibling_b_keys = Vec::new();
        let mut seed_b =
            WriteBatch::new("seed-b").with_privilege(WritePrivilege::NonproductionTamper);
        for i in 0..5 {
            let rcpt = make_receipt(
                &format!("op-b-{i:04}"),
                space,
                subj_b,
                MemoryMutationOperationKind::Write,
                'b',
            );
            let key = rcpt.identity.storage_key();
            sibling_b_keys.push(key.clone());
            seed_b.mutations.push(Mutation::PutJson {
                namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                key,
                value: serde_json::to_value(&rcpt).unwrap(),
            });
        }
        seed_b.mutations.push(Mutation::AppendEvent(make_event(
            "ev-a-1",
            space,
            subj_a,
            "world_sense",
            "k-a",
        )));
        src.storage().commit(seed_b).unwrap();

        let (ep_a, media_a, _) = seed_visual_episode(
            &src,
            space,
            subj_a,
            "src-a",
            "ep-a",
            b"\xff\xd8\xff\xe0f17-a",
        );
        let (ep_b, media_b, _) = seed_visual_episode(
            &src,
            space,
            subj_b,
            "src-b",
            "ep-b",
            b"\xff\xd8\xff\xe0f17-b",
        );

        let scope_a = subj_scope(space, subj_a);
        let priv_archive = dir.join("subject-a-private.bmscope");
        let pub_archive = dir.join("subject-a-public.bmscope");

        // 1. Export IncludePrivate (visual=true) & ExcludePrivate on DeleteStrict without deadlock.
        export_memory_space_stream_impl(
            &src,
            MemorySpaceExportRequest {
                scope: scope_a.clone(),
                private_material_policy: MemorySpacePrivateMaterialPolicy::IncludePrivate,
            },
            &priv_archive,
            true,
            None,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
        export_memory_space_stream_impl(
            &src,
            MemorySpaceExportRequest {
                scope: scope_a.clone(),
                private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            },
            &pub_archive,
            false,
            None,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();

        // 2. Restore IncludePrivate to brand-new DeleteStrict SQLite and verify exact rows & zero sibling leak.
        let restored_path = dir.join("restored.sqlite3");
        restore_memory_space_stream_to_new_sqlite(
            &src,
            scope_a.clone(),
            MemorySpacePrivateMaterialPolicy::IncludePrivate,
            &priv_archive,
            &restored_path,
            None,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
        let restored = open_delete_strict(&restored_path);
        let mut restored_rcpts = 0usize;
        restored
            .storage()
            .with_snapshot(|s| {
                visit_json_namespace_paged(s, MEMORY_MUTATION_RECEIPT_NAMESPACE, |k, _| {
                    assert!(
                        !sibling_b_keys.iter().any(|bk| bk == k),
                        "sibling subject-b key leaked into restored DB: {k}"
                    );
                    restored_rcpts += 1;
                    Ok(())
                })
            })
            .unwrap();
        assert_eq!(restored_rcpts, total_a);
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

        // 3. Mounted stream import (IncludePrivate + ExcludePrivate) into live DeleteStrict DB with sibling subject-b.
        let dst = open_delete_strict(&dir.join("dst.sqlite3"));
        let mut dst_seed =
            WriteBatch::new("seed-dst-b").with_privilege(WritePrivilege::NonproductionTamper);
        for i in 0..5 {
            let rcpt = make_receipt(
                &format!("op-b-{i:04}"),
                space,
                subj_b,
                MemoryMutationOperationKind::Write,
                'b',
            );
            dst_seed.mutations.push(Mutation::PutJson {
                namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                key: rcpt.identity.storage_key(),
                value: serde_json::to_value(&rcpt).unwrap(),
            });
        }
        dst.storage().commit(dst_seed).unwrap();
        let (dst_ep_b, dst_media_b, _) = seed_visual_episode(
            &dst,
            space,
            subj_b,
            "src-b",
            "ep-b",
            b"\xff\xd8\xff\xe0f17-b-live",
        );
        assert_eq!(dst_ep_b, ep_b);

        import_memory_space_stream(
            &dst,
            scope_a.clone(),
            MemorySpacePrivateMaterialPolicy::IncludePrivate,
            &priv_archive,
            None,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
        for k in &expected_a_keys {
            assert!(
                dst.storage()
                    .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, k)
                    .unwrap()
                    .is_some(),
                "missing imported subject-a receipt {k}"
            );
        }
        for bk in &sibling_b_keys {
            assert!(
                dst.storage()
                    .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, bk)
                    .unwrap()
                    .is_some(),
                "sibling subject-b receipt disappeared: {bk}"
            );
        }
        assert_eq!(
            dst.storage()
                .get_blob(PERCEPTION_MEDIA_NAMESPACE, &dst_media_b)
                .unwrap()
                .as_deref(),
            Some(b"\xff\xd8\xff\xe0f17-b-live".as_slice())
        );

        // Also exercise ExcludePrivate mounted stream import on a fresh DeleteStrict target with sibling.
        let dst_pub = open_delete_strict(&dir.join("dst-pub.sqlite3"));
        let (_, _, _) = seed_visual_episode(
            &dst_pub,
            space,
            subj_b,
            "src-b",
            "ep-b",
            b"\xff\xd8\xff\xe0f17-b-pub",
        );
        import_memory_space_stream(
            &dst_pub,
            scope_a,
            MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            &pub_archive,
            None,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();
        for k in &expected_a_keys {
            assert!(
                dst_pub
                    .storage()
                    .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, k)
                    .unwrap()
                    .is_some(),
                "missing ExcludePrivate subject-a public receipt {k}"
            );
        }
        assert!(dst_pub
            .storage()
            .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_a)
            .unwrap()
            .is_none());
        assert!(dst_pub
            .storage()
            .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_a)
            .unwrap()
            .is_none());
        assert!(dst_pub
            .storage()
            .get_json(PERCEPTION_EPISODE_NAMESPACE, &ep_b)
            .unwrap()
            .is_some());
        assert_eq!(
            dst_pub
                .storage()
                .get_blob(PERCEPTION_MEDIA_NAMESPACE, &media_b)
                .unwrap()
                .as_deref(),
            Some(b"\xff\xd8\xff\xe0f17-b-pub".as_slice())
        );

        // 4. Verify staging workspaces were completely cleaned up (zero leaked .bm-archive-* dirs)
        // and consecutive streaming imports on the same live DB succeed cleanly.
        let leaked_workspaces: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with(".bm-archive-"))
            })
            .collect();
        assert!(
            leaked_workspaces.is_empty(),
            "leaked archive staging workspaces: {leaked_workspaces:?}"
        );
        import_memory_space_stream(
            &dst,
            subj_scope(space, subj_a),
            MemorySpacePrivateMaterialPolicy::IncludePrivate,
            &priv_archive,
            None,
            |_| ControlFlow::Continue(()),
        )
        .unwrap();

        // 5. Abandoned workspace with work sqlite DBs reclaims cleanly, while foreign files fail closed.
        let reclaim_target = dir.join("reclaim-target.bmscope");
        let abandoned = super::super::staging::Staging::new(&reclaim_target)
            .unwrap()
            .abandon_without_cleanup();
        std::fs::write(
            abandoned.join(super::super::paged_staging::EXPORT_WORK_DB_FILE),
            b"tmp",
        )
        .unwrap();
        std::fs::write(
            abandoned.join(super::super::paged_staging::LIVE_RECONCILE_DB_FILE),
            b"tmp",
        )
        .unwrap();
        super::super::staging::reclaim_workspace_for(&reclaim_target).unwrap();
        assert!(
            !abandoned.exists(),
            "work DB workspace must reclaim cleanly"
        );

        let foreign_target = dir.join("foreign-target.bmscope");
        let foreign_ws = super::super::staging::Staging::new(&foreign_target)
            .unwrap()
            .abandon_without_cleanup();
        std::fs::write(foreign_ws.join("unexpected-foreign.txt"), b"keep").unwrap();
        super::super::staging::reclaim_workspace_for(&foreign_target).unwrap();
        assert!(
            foreign_ws.join("unexpected-foreign.txt").exists(),
            "foreign file in workspace must fail closed and never be deleted"
        );
    }
}
