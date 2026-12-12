use super::*;
use bm_sdk::{SubjectAuthorityRoot, SubjectLifecycleState};

pub(super) fn suspend(snapshot: &SubjectAuthorityRoot, id: &str) -> SubjectRegistry {
    let mut registry = snapshot.registry.clone();
    let mut subject = registry.subject(id).unwrap().clone();
    subject.lifecycle_state = SubjectLifecycleState::Suspended;
    registry.upsert_subject(subject).unwrap();
    registry
}

fn revoke(writer: &MemoryStoreHandle, reader: &MemoryStoreHandle) {
    let old = mount(reader, AGENTS[0], WRITE_CHAT);
    let actor = old.scoped_runtime().actor_subject_id.clone();
    let before = root(reader);
    let queued = bm_sdk::MemoryLearningEngine::attach(std::sync::Arc::new(mount(
        reader, AGENTS[0], WRITE_CHAT,
    )))
    .unwrap();
    let identity = queued.attachment_identity().unwrap();
    project(&old);
    let disabled = writer
        .compare_exchange_subject_registry(&before, suspend(&before, &actor))
        .unwrap();
    assert_eq!(disabled.revision, before.revision + 1);
    assert_eq!(root(reader), disabled);
    assert!(writer
        .compare_exchange_subject_registry(&before, suspend(&before, old.subject_id()))
        .is_err());
    assert_eq!(root(reader), disabled);
    let events = reader.export_replay_snapshot().unwrap().events;
    let changes: Vec<_> = events
        .iter()
        .filter(|event| event.scope.chat_id == "subject_authority_changed")
        .collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].content_hash, disabled.digest);
    assert_eq!(
        changes[0].payload["revision"],
        disabled.revision.to_string()
    );
    assert!(old.project(projection_request()).is_err());
    assert!(old.finalize_turn(turn(&old, &marker())).is_err());
    assert!(queued.attachment_identity().is_err());
    assert!(old.read_autonomy_cadence().is_err());
    assert!(old.agent_tool_registry_report().is_err());
    assert!(old.delete_agent_tool_registry("test").is_err());
    assert!(old
        .relationship_source_pristine_expected_state("private")
        .is_err());
    assert!(queued.runtime().project(projection_request()).is_err());
    let build = || {
        MemoryRuntime::builder()
            .identity(old.identity().clone())
            .scope(old.scope().clone())
            .store(reader.clone())
            .scoped_runtime(old.scoped_runtime().clone())
    };
    assert!(build()
        .subject_registry(before.registry.clone())
        .build()
        .is_err());
    assert!(build().build().is_err());
    let restored = writer
        .compare_exchange_subject_registry(&disabled, before.registry)
        .unwrap();
    assert!(old.project(projection_request()).is_err());
    assert_eq!(root(reader), restored);
    let fresh = bm_sdk::MemoryLearningEngine::attach(std::sync::Arc::new(build().build().unwrap()))
        .unwrap();
    assert!(!identity.shares_store_and_registry_with(&fresh.attachment_identity().unwrap()));
    project(fresh.runtime());
}

#[test]
fn revocation_and_regrant_fence_existing_handles() {
    let store = support::empty_store_platform(support::host_test_profile());
    revoke(&store, &store);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_revocation_is_visible_to_independent_handles_and_reopen() {
    const CHILD: &str = "BM_TEST_SUBJECT_REVOCATION_DIR";
    let connect = |path: &std::path::Path| {
        support::open_memory_store(
            bm_sdk::StoreBackendConfig::sqlite(
                path.join("store.sqlite"),
                support::host_test_profile(),
            )
            .unwrap(),
        )
        .unwrap()
    };
    if let Some(dir) = std::env::var_os(CHILD) {
        let path = std::path::PathBuf::from(dir);
        assert_eq!(path.parent(), Some(std::env::temp_dir().as_path()));
        assert!(path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("bm-authority-Qingchuan"));
        let writer = connect(&path);
        let before = root(&writer);
        writer
            .compare_exchange_subject_registry(
                &before,
                suspend(&before, &default_agent_subject_id(AGENTS[0])),
            )
            .unwrap();
        return;
    }
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let path = std::env::temp_dir().join(format!("bm-authority-{}", marker()));
    std::fs::create_dir(&path).unwrap();
    let dir = Dir(path);
    let open = || connect(&dir.0);
    let first = open();
    mount(&first, AGENTS[0], WRITE_CHAT);
    revoke(&first, &open());
    assert_eq!(root(&open()), root(&first));
    let stale = mount(&first, AGENTS[0], WRITE_CHAT);
    let before = root(&first);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "authority::sqlite_revocation_is_visible_to_independent_handles_and_reopen",
        ])
        .env(CHILD, &dir.0)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{} {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(root(&first).revision, before.revision + 1);
    assert!(stale.project(projection_request()).is_err());
    assert!(first
        .compare_exchange_subject_registry(
            &before,
            suspend(&before, &primary_human_subject_id("owner-default"))
        )
        .is_err());
    assert_eq!(root(&open()), root(&first));
}

#[test]
fn revocation_between_snapshot_and_delivery_stops_output() {
    struct RevokeAtAudit {
        handle: MemoryStoreHandle,
        operation: &'static str,
    }
    impl bm_sdk::MemoryAuditSink for RevokeAtAudit {
        fn record(&self, event: bm_sdk::MemoryAuditEvent) {
            if event.operation == self.operation && event.allowed {
                let active = root(&self.handle);
                self.handle
                    .compare_exchange_subject_registry(&active, suspend(&active, &event.subject_id))
                    .unwrap();
            }
        }
    }
    for operation in ["recall", "project"] {
        let store = support::empty_store_platform(support::host_test_profile());
        let name = marker();
        learn(&store, &name);
        let good = mount(&store, AGENTS[0], "audit-fence");
        assert_eq!(observe(&good, [&name]).0, [true]);
        let guarded = MemoryRuntime::builder()
            .identity(good.identity().clone())
            .scope(good.scope().clone())
            .scoped_runtime(good.scoped_runtime().clone())
            .store(store.clone())
            .audit_sink(std::sync::Arc::new(RevokeAtAudit {
                handle: store.clone(),
                operation,
            }))
            .build()
            .unwrap();
        let before = root(&store);
        if operation == "project" {
            assert!(guarded.project(projection_request()).is_err());
        } else {
            assert!(guarded
                .recall(bm_sdk::MemoryRecallRequest {
                    temporal_operation: MemoryRecallTemporalOperation::Current,
                    query: "我叫什么？".into(),
                    limit: 8,
                    structured_query_facets: vec![],
                    tool_registry_refs: vec![],
                })
                .is_err());
        }
        assert_eq!(root(&store).revision, before.revision + 1);
    }
}
