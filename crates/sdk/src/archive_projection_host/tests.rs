use super::*;

#[test]
fn public_archive_boundary_rejects_raw_observation_and_preserves_chat_when_disclosed() {
    use bm_core::memory::{
        CanonicalTurnDelta, ConversationKey, ConversationScope, MemoryTurnDeliveryStatus,
        MemoryTurnProtocol, MemoryTurnSource, ToolObservationDigest, TranscriptInputMessage,
        TranscriptTurnRecord,
    };
    let key = ConversationKey::new("space-a", "sdk", "conversation-a").unwrap();
    let record = TranscriptTurnRecord::from_delta(
        &key,
        1,
        &CanonicalTurnDelta {
            turn_id: "turn-a".into(),
            conversation: ConversationScope {
                channel: "sdk".into(),
                chat_id: "chat-a".into(),
                conversation_id: Some("conversation-a".into()),
            },
            subject: "agent-a".into(),
            delivery_status: MemoryTurnDeliveryStatus::UserOnly,
            source: MemoryTurnSource {
                ingress: bm_core::memory::IngressKind::User,
                channel: "sdk".into(),
                provider: None,
                protocol: MemoryTurnProtocol::OllamaChat,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::user("CHAT_POSITIVE")],
            assistant_messages: Vec::new(),
            tool_observations: vec![ToolObservationDigest {
                observation_id: "RAW_OBSERVATION_ID".into(),
                call_id: "RAW_CALL_ID".into(),
                tool_name: "tool-a".into(),
                summary: "RAW_TOOL_OUTPUT".into(),
                external_content: false,
            }],
            external_content_used: false,
            candidate_ids: Vec::new(),
        },
        Vec::new(),
        100,
    )
    .unwrap();
    let mut snapshot = snapshot_with_docs();
    snapshot.json_docs = vec![StoreSnapshotJsonDoc {
        namespace: "conversation_transcript".into(),
        key: "synthetic-transcript".into(),
        value: bm_core::compact_runtime::json::to_value(record).unwrap(),
    }];
    assert!(validate_public_procedural_archive_boundary(&snapshot).is_err());
    assert_eq!(
        redact_procedural_archive_evidence(&mut snapshot).unwrap(),
        1
    );
    validate_public_procedural_archive_boundary(&snapshot).unwrap();
    let encoded = bm_core::compact_runtime::json::to_string(&snapshot.json_docs).unwrap();
    assert!(encoded.contains("CHAT_POSITIVE"));
    assert!(!encoded.contains("RAW_TOOL_OUTPUT"));
    assert!(!encoded.contains("RAW_OBSERVATION_ID"));
}

#[test]
fn public_archive_boundary_rejects_worker_state_even_without_raw_transcript() {
    let mut snapshot = snapshot_with_docs();
    snapshot.json_docs = vec![StoreSnapshotJsonDoc {
        namespace: store_internal::schema::PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.into(),
        key: "protected-worker-state".into(),
        value: serde_json::json!({}),
    }];
    assert!(validate_public_procedural_archive_boundary(&snapshot).is_err());
}

fn scope(space: &str, subject: &str) -> MemorySpaceScope {
    MemorySpaceScope {
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
    }
}

fn projection_capacity() -> StoreCapacityBudget {
    let mut capacity = StoreCapacityBudget::full();
    capacity.kv_max_entries = 64;
    capacity
}

fn snapshot_with_docs() -> StoreSnapshot {
    StoreSnapshot::new(
        StoreSchemaManifest::new(
            StoreBackendKind::InMemory,
            ProfileId::DesktopMacosEmbeddedSdk,
            1,
        ),
        vec![
            StoreSnapshotJsonDoc {
                namespace: "turn_ledger".to_string(),
                key: "space-a-turn".to_string(),
                value: serde_json::json!({
                    "memory_space_id": "space:a",
                    "subject_id": "subject:a",
                    "body": "space a"
                }),
            },
            StoreSnapshotJsonDoc {
                namespace: "turn_ledger".to_string(),
                key: "space-b-turn".to_string(),
                value: serde_json::json!({
                    "memory_space_id": "space:b",
                    "subject_id": "subject:b",
                    "body": "space b"
                }),
            },
            StoreSnapshotJsonDoc {
                namespace: "conversation_transcript".to_string(),
                key: "space-a-private-transcript".to_string(),
                value: serde_json::json!({
                    "memory_space_id": "space:a",
                    "subject_id": "subject:a",
                    "source_locator": "raw://must-not-leak",
                    "body": "raw evidence"
                }),
            },
            StoreSnapshotJsonDoc {
                namespace: "session".to_string(),
                key: "unowned".to_string(),
                value: serde_json::json!({"content": "legacy unowned"}),
            },
        ],
        vec![StoreSnapshotBlob {
            namespace: "memory".to_string(),
            key: "unowned-blob".to_string(),
            value: b"raw".to_vec(),
        }],
        Vec::new(),
    )
}

#[test]
fn memory_space_projection_rejects_unowned_records_and_keeps_typed_owned_records() {
    let mut snapshot = snapshot_with_docs();
    let source_scope = scope("space:a", "subject:a");
    assert!(
        project_memory_space_snapshot(
            &mut snapshot,
            &source_scope,
            false,
            false,
            projection_capacity(),
            8,
        )
        .is_err(),
        "backend projection must fail closed instead of passing a mixed-scope snapshot"
    );
    let mut snapshot = snapshot_with_docs();
    snapshot.json_docs.retain(|doc| doc.key == "space-a-turn");
    let redactions = project_memory_space_snapshot(
        &mut snapshot,
        &source_scope,
        false,
        false,
        projection_capacity(),
        8,
    )
    .unwrap();

    assert_eq!(redactions, 0);
    assert_eq!(snapshot.json_docs.len(), 1);
    assert_eq!(snapshot.json_docs[0].key, "space-a-turn");
    assert!(snapshot.blobs.is_empty());
    assert_eq!(
        archive_memory_space_scope(&snapshot),
        Some(MemorySpaceProjectionScope {
            scope: MemoryArchiveScope::subject(
                source_scope.memory_space_id,
                source_scope.mounted_subject_id,
            )
            .unwrap(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        })
    );
}

#[test]
fn memory_space_import_identity_is_exact_and_full_store_snapshots_are_rejected() {
    let mut projection = snapshot_with_docs();
    let source_scope = scope("space:a", "subject:a");
    projection.json_docs.retain(|doc| doc.key == "space-a-turn");
    project_memory_space_snapshot(
        &mut projection,
        &source_scope,
        false,
        false,
        projection_capacity(),
        8,
    )
    .unwrap();
    let source_archive_scope = MemoryArchiveScope::subject(
        source_scope.memory_space_id.clone(),
        source_scope.mounted_subject_id.clone(),
    )
    .unwrap();
    ensure_archive_memory_space_identity(&projection, &source_archive_scope).unwrap();
    assert!(ensure_archive_memory_space_identity(
        &projection,
        &MemoryArchiveScope::subject("space:a", "subject:b").unwrap(),
    )
    .is_err());

    let full_store = snapshot_with_docs();
    assert!(ensure_archive_memory_space_identity(&full_store, &source_archive_scope).is_err());
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn memory_space_import_rejects_old_and_unknown_archive_schema_before_write() {
    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let target = StorePlatform::open_in_memory(
        StoreBackendConfig::in_memory(profile).expect("in-memory target config"),
    )
    .expect("open in-memory target");
    let source_scope = scope("space:a", "subject:a");
    let mut projection = snapshot_with_docs();
    projection.json_docs.retain(|doc| doc.key == "space-a-turn");
    project_memory_space_snapshot(
        &mut projection,
        &source_scope,
        false,
        false,
        projection_capacity(),
        8,
    )
    .unwrap();
    let source_archive_scope = MemoryArchiveScope::subject(
        source_scope.memory_space_id.clone(),
        source_scope.mounted_subject_id.clone(),
    )
    .unwrap();
    let valid_root = governed_scope_archive_root_from_snapshot(
        &projection,
        source_archive_scope.clone(),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    )
    .unwrap();

    for rejected_schema in [
        "beetle_memory_store_schema_v3",
        "unknown_memory_store_schema_v999",
    ] {
        let mut rejected_projection = projection.clone();
        rejected_projection.schema_id = rejected_schema.to_string();
        rejected_projection.schema_manifest.schema_id = rejected_schema.to_string();
        let before = target
            .export_store_snapshot()
            .expect("snapshot before reject");
        let error = import_memory_space_from_platform_with_budget(
            &target,
            MemorySpaceImportRequest {
                scope: source_archive_scope.clone(),
                expected_private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
                archive: MemorySpaceArchive::from_snapshot(valid_root.clone(), rejected_projection),
            },
            None,
        )
        .expect_err("old or unknown migration archive schema must fail closed");
        assert_eq!(error.stage(), "store_snapshot_import");
        let after = target
            .export_store_snapshot()
            .expect("snapshot after reject");
        assert_eq!(after.state_fingerprint(), before.state_fingerprint());
        assert_eq!(after.event_fingerprint(), before.event_fingerprint());
    }
}
