use crate::store_internal::{
    platform::StorePlatform, schema::RecallOwnerScopeBinding, ArchiveDataRow,
    StoreScopedProjectionScope, StoreSnapshotJsonDoc,
};
use crate::{ProfileId, StoreBackendConfig};
use std::path::{Path, PathBuf};

struct PrivateDir(PathBuf);

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture(test: impl FnOnce(StorePlatform, &StoreScopedProjectionScope, &Path)) {
    #[cfg(target_os = "macos")]
    let profile = ProfileId::DesktopMacosStandaloneMemory;
    #[cfg(target_os = "linux")]
    let profile = ProfileId::DesktopLinuxEmbeddedSdk;
    #[cfg(target_os = "windows")]
    let profile = ProfileId::DesktopWindowsEmbeddedSdk;
    let directory = std::env::temp_dir().join(format!(
        "bm-private-restore-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
    }
    #[cfg(not(unix))]
    std::fs::create_dir(&directory).unwrap();
    let directory = PrivateDir(directory);
    let target = StorePlatform::open(
        StoreBackendConfig::sqlite(directory.0.join("target.sqlite"), profile).unwrap(),
    )
    .unwrap();
    test(
        target,
        &StoreScopedProjectionScope::subject("archive-space", "alice").unwrap(),
        &directory.0,
    );
}

fn policy(
    target: &StorePlatform,
    policy: crate::MemorySpacePrivateMaterialPolicy,
) -> crate::store_internal::ArchiveDocumentPolicy {
    let cap = target
        .current_runtime_budget(bm_core::util::current_unix_secs())
        .governed_state_budget
        .max_retained_long_term_revisions_per_owner;
    crate::store_internal::ArchiveDocumentPolicy::new(policy, false, cap).unwrap()
}

#[test]
fn public_restore_rejects_private_documents_with_exact_declared_count() {
    fixture(|target, scope, workspace| {
        target
            .append_archive_documents(scope, vec![conv_meta_row("alice", "private")])
            .unwrap();
        let error = target
            .finish_archive_documents(
                scope,
                policy(
                    &target,
                    crate::MemorySpacePrivateMaterialPolicy::ExcludePrivate,
                ),
                workspace,
                1,
                0,
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("archive_contains_unreachable_documents"),
            "{error:?}"
        );
    })
}

fn conv_meta_row(subject: &str, conv: &str) -> ArchiveDataRow {
    let key = bm_core::memory::ConversationKey::new("archive-space", "native", conv).unwrap();
    let meta = bm_core::memory::ConversationMeta {
        source_scope: None,
        key: key.clone(),
        mounted_subject_id: subject.into(),
        title: None,
        external_thread_id: Some(conv.into()),
        lifecycle: bm_core::memory::ConversationLifecycleState::Active,
        active_turn_id: None,
        last_execution_observation_turn_id: None,
        last_turn_seq: 0,
        last_settled_turn_seq: 0,
        last_item_seq: 0,
        revision: 1,
        created_at: 1,
        updated_at: 1,
    };
    ArchiveDataRow::Json(StoreSnapshotJsonDoc {
        namespace: crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE.into(),
        key: bm_core::memory::ConversationMeta::storage_key_for(&key, subject),
        value: serde_json::to_value(meta).unwrap(),
    })
}

#[test]
fn restore_documents_refuses_foreign_reserved_and_duplicate_rows_atomically() {
    fixture(|target, scope, _| {
        let engine = target.sqlite_archive_source().unwrap();
        let initial = engine.archive_stamp().unwrap();
        for row in [
            conv_meta_row("bob", "foreign"),
            ArchiveDataRow::Json(StoreSnapshotJsonDoc {
                namespace:
                    crate::store_internal::transcript_query::TRANSCRIPT_QUERY_KEYRING_NAMESPACE
                        .into(),
                key: "forbidden-keyring".into(),
                value: serde_json::json!({}),
            }),
            ArchiveDataRow::Json(StoreSnapshotJsonDoc {
                namespace: "session".into(),
                key: "shadow".into(),
                value: serde_json::json!({}),
            }),
            conv_meta_row("alice", "first"),
        ] {
            assert!(target
                .append_archive_documents(scope, vec![conv_meta_row("alice", "first"), row])
                .is_err());
            assert_eq!(engine.archive_stamp().unwrap(), initial);
        }
        target
            .append_archive_documents(scope, vec![conv_meta_row("alice", "first")])
            .unwrap();
        let committed = engine.archive_stamp().unwrap();
        assert!(committed.1 > initial.1);
        assert!(target
            .append_archive_documents(
                scope,
                vec![
                    conv_meta_row("alice", "second"),
                    conv_meta_row("alice", "first")
                ]
            )
            .is_err());
        assert_eq!(engine.archive_stamp().unwrap(), committed);
        target
            .append_archive_documents(scope, vec![conv_meta_row("alice", "second")])
            .unwrap();
    });
}

#[test]
fn restore_documents_rejects_unreachable_scope_binding_even_with_exact_footer_counts() {
    fixture(|target, scope, workspace| {
        let binding = RecallOwnerScopeBinding::build(
            "archive-space",
            "alice",
            "blob",
            "memory",
            "MEMORY.md",
            &format!("sha256:{}", "0".repeat(64)),
        )
        .unwrap();
        let row = ArchiveDataRow::Json(StoreSnapshotJsonDoc {
            namespace: crate::store_internal::schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE.into(),
            key: binding.physical_key.clone(),
            value: serde_json::to_value(binding).unwrap(),
        });
        target.append_archive_documents(scope, vec![row]).unwrap();
        let count_error = target
            .finish_archive_documents(
                scope,
                policy(
                    &target,
                    crate::MemorySpacePrivateMaterialPolicy::IncludePrivate,
                ),
                workspace,
                0,
                0,
            )
            .unwrap_err();
        assert!(count_error
            .to_string()
            .contains("archive_document_counts_differ"));
        let reachability_error = target
            .finish_archive_documents(
                scope,
                policy(
                    &target,
                    crate::MemorySpacePrivateMaterialPolicy::IncludePrivate,
                ),
                workspace,
                1,
                0,
            )
            .unwrap_err();
        assert!(
            reachability_error
                .to_string()
                .contains("archive_contains_unreachable_documents"),
            "{reachability_error}"
        );
    });
}

#[test]
fn restore_documents_refuses_an_oversized_batch_without_partial_writes() {
    fixture(|target, scope, _| {
        let engine = target.sqlite_archive_source().unwrap();
        let before = engine.archive_stamp().unwrap();
        let limit = target
            .current_runtime_budget(super::current_unix_secs())
            .store_budget
            .snapshot_max_bytes;
        let blob = crate::store_internal::snapshot::StoreSnapshotBlob {
            namespace: crate::store_internal::perception::PERCEPTION_MEDIA_NAMESPACE.into(),
            key: format!("media:episode:sha256:{}", "0".repeat(64)),
            value: vec![0x42; limit],
        };
        let error = target
            .append_archive_documents(
                scope,
                vec![conv_meta_row("alice", "first"), ArchiveDataRow::Blob(blob)],
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("document_batch_exceeds_import_budget"),
            "{error}"
        );
        assert_eq!(engine.archive_stamp().unwrap(), before);
        let row = conv_meta_row("alice", "first");
        target
            .append_archive_documents(scope, vec![conv_meta_row("alice", "first")])
            .unwrap();
        engine.require_stored_projection(&row).unwrap();
        let ArchiveDataRow::Json(mut different) = row else {
            unreachable!()
        };
        different.value["updated_at"] = 2.into();
        let error = engine
            .require_stored_projection(&ArchiveDataRow::Json(different))
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("archive_row_differs_from_authorized_projection"));
    });
}

#[test]
fn restore_documents_accepts_empty_private_subject_without_creating_a_cursor_key() {
    fixture(|target, scope, workspace| {
        let engine = target.sqlite_archive_source().unwrap();
        let before = engine.archive_stamp().unwrap();
        target
            .finish_archive_documents(
                scope,
                policy(
                    &target,
                    crate::MemorySpacePrivateMaterialPolicy::IncludePrivate,
                ),
                workspace,
                0,
                0,
            )
            .unwrap();
        assert_eq!(engine.archive_stamp().unwrap(), before);
    });
}
