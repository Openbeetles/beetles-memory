use super::*;
use bm_core::memory::{
    ContinuityCapsuleDraft, ContinuityCapsuleKind, ContinuityCapsuleScopeKind,
    ContinuityCapsuleStore,
};
use bm_sdk::nonproduction_replay_harness::{StoreEventScope, StorePlatform, STORE_SCHEMA_VERSION};

fn open_subject(path: &Path, subject: &str) -> StorePlatform {
    let scope = StoreEventScope::new("agent", "archive-owner", "local", "same-chat")
        .with_memory_space(MEMORY_SPACE_ID)
        .with_subject(subject);
    support::open_store(
        StoreBackendConfig::sqlite(path, support::native_persistent_profile())
            .unwrap()
            .with_event_scope(scope),
    )
    .unwrap()
}

fn write(platform: &StorePlatform, run: &str, summary: &str, time: u64) {
    ContinuityCapsuleStore::upsert_many(
        platform,
        &[ContinuityCapsuleDraft {
            kind: ContinuityCapsuleKind::WorkSession,
            scope_kind: ContinuityCapsuleScopeKind::Chat,
            scope_id: "same-chat".into(),
            source_channel: "local".into(),
            source_chat_id: "same-chat".into(),
            topic: "same topic".into(),
            summary: summary.into(),
            run_id: run.into(),
            ..Default::default()
        }],
        time,
    )
    .unwrap();
}

#[test]
fn capsule_archive_round_trip_preserves_identity_and_isolates_subjects() {
    let dir = std::env::temp_dir().join(format!("bm-capsule-archive-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = dir.join("source.sqlite3");
    let target = dir.join("target.sqlite3");
    let a = open_subject(&source, SUBJECT_A);
    write(&a, "run-1", "first committed work", 1);
    write(&a, "run-2", "second committed work", 2);
    let expected = ContinuityCapsuleStore::list(&a, 10).unwrap();
    assert_eq!(expected.len(), 2);
    write(
        &open_subject(&source, SUBJECT_B),
        "run-1",
        "sibling source",
        3,
    );
    let a = MemoryStoreHandle::from_nonproduction_store_platform(a);
    let policy = MemorySpacePrivateMaterialPolicy::IncludePrivate;
    let archive = export_memory_space(
        &a,
        MemorySpaceExportRequest {
            scope: archive_scope_subject(SUBJECT_A),
            private_material_policy: policy,
        },
    )
    .unwrap()
    .archive;
    let bytes = archive.to_verified_bytes().unwrap();
    let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let docs = wire["snapshot"]["json_docs"].as_array().unwrap();
    for (namespace, count) in [
        ("continuity_capsule", 2),
        ("continuity_capsule_scope_indexes", 1),
    ] {
        let values = docs
            .iter()
            .filter(|doc| doc["namespace"] == namespace)
            .collect::<Vec<_>>();
        assert_eq!(values.len(), count, "{namespace}");
        assert!(values
            .iter()
            .all(|doc| doc["value"]["mounted_subject_id"] == SUBJECT_A));
    }

    let previous = STORE_SCHEMA_VERSION - 1;
    let mut previous_wire = wire;
    previous_wire["root"]["store_schema_version"] = previous.into();
    previous_wire["snapshot"]["schema_manifest"]["schema_version"] = previous.into();
    let archive_file = dir.join("previous.archive");
    let original = serde_json::to_vec(&previous_wire).unwrap();
    std::fs::write(&archive_file, &original).unwrap();
    let error =
        bm_sdk::MemorySpaceArchive::from_verified_bytes(&std::fs::read(&archive_file).unwrap())
            .unwrap_err();
    assert_eq!(error.stage(), "memory_space_archive_codec");
    assert_eq!(std::fs::read(&archive_file).unwrap(), original);

    let sibling = open_subject(&target, SUBJECT_B);
    write(&sibling, "run-1", "keep this sibling", 4);
    let expected_sibling = ContinuityCapsuleStore::list(&sibling, 10).unwrap();
    drop(sibling);
    let dest = open_subject(&target, SUBJECT_A);
    write(&dest, "obsolete", "remove on replacement", 5);
    let dest = MemoryStoreHandle::from_nonproduction_store_platform(dest);
    import_memory_space(
        &dest,
        MemorySpaceImportRequest {
            scope: archive_scope_subject(SUBJECT_A),
            expected_private_material_policy: policy,
            archive: bm_sdk::MemorySpaceArchive::from_verified_bytes(&bytes).unwrap(),
        },
    )
    .unwrap();
    drop(dest);
    assert_eq!(
        ContinuityCapsuleStore::list(&open_subject(&target, SUBJECT_A), 10).unwrap(),
        expected
    );
    assert_eq!(
        ContinuityCapsuleStore::list(&open_subject(&target, SUBJECT_B), 10).unwrap(),
        expected_sibling
    );
    drop(a);
    std::fs::remove_dir_all(dir).unwrap();
}
