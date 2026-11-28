use super::*;
use crate::store_internal::recall_index::ArchiveRecallManifest;
use serde_json::json;

fn file_test_profile() -> crate::ProfileId {
    #[cfg(target_os = "macos")]
    return crate::ProfileId::DesktopMacosEmbeddedSdk;
    #[cfg(target_os = "windows")]
    return crate::ProfileId::DesktopWindowsEmbeddedSdk;
    #[cfg(target_os = "linux")]
    return crate::ProfileId::DesktopLinuxEmbeddedSdk;
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    compile_error!("file store tests require a supported production host target");
}

fn event_budget(snapshot_max_bytes: usize, event_log_max_items: usize) -> StoreCapacityBudget {
    StoreCapacityBudget {
        metric_source_max_items: 1,
        event_log_max_items,
        kv_max_entries: 8,
        blob_max_bytes: 1024,
        snapshot_max_bytes,
        logical_namespace_max_bytes: 128,
        logical_key_max_bytes: 128,
        event_record_key_max_bytes: 128,
        export_max_bytes: 1024,
        import_max_bytes: 1024,
    }
}

#[test]
fn event_jsonl_streaming_budget_accepts_exact_and_rejects_plus_one() {
    let path = std::env::temp_dir().join(format!(
        "bm-event-jsonl-budget-{}-{}",
        std::process::id(),
        current_unix_secs()
    ));
    let event = MemoryStoreEvent::new(
        "event-1",
        crate::MemoryStoreEventKind::MemoryWrite,
        crate::StoreEventScope::new("agent", "owner", "channel", "chat")
            .with_memory_space("space")
            .with_subject("subject"),
        7,
    );
    let mut bytes = serde_json::to_vec(&event).expect("serialize event");
    bytes.push(b'\n');
    fs::write(&path, &bytes).expect("write event fixture");

    let exact = read_events_jsonl_bounded(
        &path,
        event_budget(bytes.len(), 1),
        bytes.len(),
        "event_budget_test",
    )
    .expect("exact byte and item budget");
    assert_eq!(exact, vec![event]);
    assert!(read_events_jsonl_bounded(
        &path,
        event_budget(bytes.len().saturating_sub(1), 1),
        bytes.len().saturating_sub(1),
        "event_budget_test",
    )
    .is_err());
    assert!(read_events_jsonl_bounded(
        &path,
        event_budget(bytes.len(), 0),
        bytes.len(),
        "event_budget_test",
    )
    .is_err());
    fs::remove_file(path).expect("remove event fixture");
}

#[test]
fn legacy_manifest_requires_explicit_rebuild_before_file_store_mutation() {
    let root = std::env::temp_dir().join(format!(
        "bm-file-v5-zero-mutation-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    fs::create_dir_all(&root).expect("create fixture root");
    let profile = file_test_profile();
    let config = StoreBackendConfig::file(&root, profile).expect("file store config");
    let mut legacy = StoreSchemaManifest::new(config.backend, config.profile, 7);
    legacy.schema_id = "beetle_memory_store_schema_v5".to_string();
    legacy.schema_version = 5;
    let manifest_path = root.join("manifest.json");
    let before = serde_json::to_vec_pretty(&legacy).expect("legacy manifest");
    fs::write(&manifest_path, &before).expect("write legacy manifest");

    let error = match FileStoreEngine::open_with_capacity(&config, event_budget(4096, 8)) {
        Ok(_) => panic!("v5 must fail closed"),
        Err(error) => error,
    };
    assert_eq!(error.stage(), "store_rebuild_required");
    assert_eq!(fs::read(&manifest_path).expect("manifest remains"), before);
    assert!(!root.join(TRANSACTION_LOCK_FILE).exists());
    assert!(!root.join("events").exists());
    assert!(!root.join("kv").exists());
    assert!(!root.join("blob").exists());
    assert!(!root.join("snapshots").exists());

    fs::remove_dir_all(root).expect("remove file fixture");
}

#[test]
fn scoped_projection_excludes_soul_and_uses_exact_typed_subject_root_under_budgets() {
    let root = std::env::temp_dir().join(format!(
        "bm-file-scoped-exact-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    let profile = file_test_profile();
    let config = StoreBackendConfig::file(&root, profile).expect("file store config");
    let store_capacity = StoreCapacityBudget {
        metric_source_max_items: 1,
        event_log_max_items: 128,
        kv_max_entries: 128,
        blob_max_bytes: 1024,
        snapshot_max_bytes: 256 * 1024,
        logical_namespace_max_bytes: 128,
        logical_key_max_bytes: 128,
        event_record_key_max_bytes: 128,
        export_max_bytes: 256 * 1024,
        import_max_bytes: 256 * 1024,
    };
    let (engine, _, _) =
        FileStoreEngine::open_with_capacity(&config, store_capacity).expect("open file store");
    let soul = json!({"identity_anchor": "target Soul"});
    engine
        .put_json_value_unlocked("self_authored_core", "subject-target", &soul)
        .expect("write target owner");
    let soul_request = crate::StoreScopedProjectionRequest {
        scope: crate::StoreScopedProjectionScope::subject("space-target", "subject-target")
            .expect("projection scope"),
        json_namespaces: vec!["self_authored_core".to_string()],
        include_events: false,
    };
    let excluded = engine
        .read_scoped_json_unlocked_exact(&soul_request, store_capacity)
        .expect("subject-global Soul namespace is excluded from memory-space projection");
    assert!(excluded.documents.is_empty());
    assert_eq!(excluded.logical_bytes, 0);

    let target_manifest =
        ArchiveRecallManifest::build(1, "space-target", "subject-target", std::iter::empty())
            .expect("target archive recall manifest");
    let target_key = target_manifest.physical_key.clone();
    let target = serde_json::to_value(target_manifest).expect("target manifest json");
    engine
        .put_json_value_unlocked("archive_recall_manifests", &target_key, &target)
        .expect("write target typed root");
    for index in 0..64 {
        let subject_id = format!("unrelated-subject-{index}");
        let manifest =
            ArchiveRecallManifest::build(1, "space-target", &subject_id, std::iter::empty())
                .expect("unrelated archive recall manifest");
        let manifest_key = manifest.physical_key.clone();
        engine
            .put_json_value_unlocked(
                "archive_recall_manifests",
                &manifest_key,
                &serde_json::to_value(manifest).expect("unrelated manifest json"),
            )
            .expect("write unrelated typed root");
    }
    let request = crate::StoreScopedProjectionRequest {
        scope: crate::StoreScopedProjectionScope::subject("space-target", "subject-target")
            .expect("projection scope"),
        json_namespaces: vec!["archive_recall_manifests".to_string()],
        include_events: false,
    };
    let exact_bytes = serde_json::to_vec(&target).expect("target bytes").len();
    let exact_capacity = StoreCapacityBudget {
        kv_max_entries: 1,
        snapshot_max_bytes: exact_bytes,
        ..store_capacity
    };
    let exact = engine
        .read_scoped_json_unlocked_exact(&request, exact_capacity)
        .expect("exact entry and byte budget");
    assert_eq!(exact.documents.len(), 1);
    assert_eq!(exact.logical_bytes, exact_bytes);
    assert_eq!(
        exact
            .documents
            .get(&("archive_recall_manifests".to_string(), target_key,)),
        Some(&target)
    );

    let entry_plus_one = StoreCapacityBudget {
        kv_max_entries: 0,
        ..exact_capacity
    };
    assert!(engine
        .read_scoped_json_unlocked_exact(&request, entry_plus_one)
        .is_err());
    let byte_plus_one = StoreCapacityBudget {
        snapshot_max_bytes: exact_bytes.saturating_sub(1),
        ..exact_capacity
    };
    assert!(engine
        .read_scoped_json_unlocked_exact(&request, byte_plus_one)
        .is_err());

    drop(engine);
    fs::remove_dir_all(root).expect("remove file store fixture");
}
