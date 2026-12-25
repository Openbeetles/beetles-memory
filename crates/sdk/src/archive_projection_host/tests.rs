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
    let (header, items, _) = bm_core::memory::canonical_turn_to_v33_records(
        &record,
        record.sequence,
        1,
        &bm_core::budget::TranscriptGovernanceBudget::for_profile(
            bm_core::feature_gate::ProfileId::DesktopMacosEmbeddedSdk,
        ),
    )
    .unwrap();
    let mut snapshot = snapshot_with_docs();
    snapshot.json_docs = vec![StoreSnapshotJsonDoc {
        namespace:
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
        key: header.storage_key(),
        value: bm_core::compact_runtime::json::to_value(&header).unwrap(),
    }];
    for item in items {
        snapshot.json_docs.push(StoreSnapshotJsonDoc {
            namespace:
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                    .into(),
            key: item.storage_key(),
            value: bm_core::compact_runtime::json::to_value(&item).unwrap(),
        });
    }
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
    use crate::store_internal::recall_index::{
        ContinuityCapsuleScopeIndex, RecallIndexAddress, TypedRecallIndex,
    };
    use crate::store_internal::StoredContinuityCapsule;
    use bm_core::memory::{
        plan_continuity_capsules, ContinuityCapsuleDraft, ContinuityCapsuleScopeKind,
        ContinuityCapsuleStatus,
    };
    let make_triple = |space: &str, subject: &str, topic: &str| {
        let draft = ContinuityCapsuleDraft {
            scope_kind: ContinuityCapsuleScopeKind::Chat,
            scope_id: "chat-a".to_string(),
            source_chat_id: "chat-a".to_string(),
            source_channel: "cli".to_string(),
            topic: topic.to_string(),
            summary: format!("summary for {space}"),
            outcome: "ok".to_string(),
            status: ContinuityCapsuleStatus::Active,
            observed_at: 100,
            ..ContinuityCapsuleDraft::default()
        };
        let capsule = plan_continuity_capsules(&[], &[draft], 100)
            .unwrap()
            .0
            .upserts
            .remove(0);
        let stored = StoredContinuityCapsule {
            memory_space_id: space.to_string(),
            mounted_subject_id: subject.to_string(),
            capsule,
        };
        let key = stored.owner_key();
        let value = serde_json::to_value(&stored).unwrap();
        let addr = RecallIndexAddress::json("continuity_capsule", &key, 1, 100, &value).unwrap();
        let binding = crate::store_internal::schema::RecallOwnerScopeBinding::build(
            space,
            subject,
            "json",
            "continuity_capsule",
            &key,
            &addr.content_sha256,
        )
        .unwrap();
        let idx = ContinuityCapsuleScopeIndex::build(1, space, subject, "chat", "chat-a", [addr])
            .unwrap();
        [
            StoreSnapshotJsonDoc {
                namespace: "continuity_capsule".to_string(),
                key,
                value,
            },
            StoreSnapshotJsonDoc {
                namespace: ContinuityCapsuleScopeIndex::NAMESPACE.to_string(),
                key: idx.physical_key.clone(),
                value: serde_json::to_value(&idx).unwrap(),
            },
            StoreSnapshotJsonDoc {
                namespace: crate::store_internal::schema::RECALL_OWNER_SCOPE_BINDING_NAMESPACE
                    .to_string(),
                key: binding.physical_key.clone(),
                value: serde_json::to_value(&binding).unwrap(),
            },
        ]
    };
    let [cap_a, idx_a, bind_a] = make_triple("space:a", "subject:a", "cap-a");
    let [cap_b, idx_b, bind_b] = make_triple("space:b", "subject:b", "cap-b");
    StoreSnapshot::new(
        StoreSchemaManifest::new(
            StoreBackendKind::InMemory,
            ProfileId::DesktopMacosEmbeddedSdk,
            1,
        ),
        vec![
            cap_a,
            idx_a,
            bind_a,
            cap_b,
            idx_b,
            bind_b,
            StoreSnapshotJsonDoc {
                namespace:
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                        .to_string(),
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
    let expected_keys = [
        snapshot.json_docs[0].key.clone(),
        snapshot.json_docs[1].key.clone(),
        snapshot.json_docs[2].key.clone(),
    ];
    snapshot
        .json_docs
        .retain(|doc| expected_keys.contains(&doc.key));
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
    assert_eq!(snapshot.json_docs.len(), 3);
    assert!(snapshot
        .json_docs
        .iter()
        .any(|doc| doc.key == expected_keys[0]));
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
    let expected_keys = [
        projection.json_docs[0].key.clone(),
        projection.json_docs[1].key.clone(),
        projection.json_docs[2].key.clone(),
    ];
    projection
        .json_docs
        .retain(|doc| expected_keys.contains(&doc.key));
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
    let expected_keys = [
        projection.json_docs[0].key.clone(),
        projection.json_docs[1].key.clone(),
        projection.json_docs[2].key.clone(),
    ];
    projection
        .json_docs
        .retain(|doc| expected_keys.contains(&doc.key));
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

#[test]
fn exclude_private_archive_rejects_forged_private_doc_blob_and_event() {
    use crate::store_internal::unified_transcript::{
        CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    };

    let profile = ProfileId::DesktopMacosEmbeddedSdk;
    let source = StorePlatform::open_in_memory(
        StoreBackendConfig::in_memory(profile).expect("in-memory source config"),
    )
    .expect("open in-memory source");
    let target = StorePlatform::open_in_memory(
        StoreBackendConfig::in_memory(profile).expect("in-memory target config"),
    )
    .expect("open in-memory target");
    let source_scope = scope("space:a", "subject:a");
    let archive_scope = MemoryArchiveScope::subject("space:a", "subject:a").unwrap();
    let exported = export_memory_space_from_platform_with_budget(
        &source,
        MemorySpaceExportRequest {
            scope: archive_scope.clone(),
            private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
        },
        None,
    )
    .unwrap();
    let base_snap = exported.archive.snapshot().clone();

    // 1. Forged PrivateArchiveOnly document with matching recomputed ExcludePrivate root.
    let mut doc_snap = base_snap.clone();
    doc_snap.json_docs.push(StoreSnapshotJsonDoc {
        namespace: CONVERSATION_META_NAMESPACE.into(),
        key: "forged-conv-meta".into(),
        value: serde_json::json!({ "forged": true }),
    });
    let doc_root = governed_scope_archive_root_from_snapshot(
        &doc_snap,
        archive_scope.clone(),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    )
    .unwrap();
    let doc_archive = MemorySpaceArchive::from_snapshot(doc_root, doc_snap);
    let doc_encode_err = encode_verified_memory_space_archive(&doc_archive)
        .expect_err("forged private doc must be rejected during archive verification");
    assert!(
        doc_encode_err
            .to_string()
            .contains("public_archive_contains_private_document"),
        "unexpected error: {doc_encode_err}"
    );
    let doc_import_err = import_memory_space_from_platform_with_budget(
        &target,
        MemorySpaceImportRequest {
            scope: archive_scope.clone(),
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            archive: doc_archive,
        },
        None,
    )
    .expect_err("forged private doc must be rejected on ExcludePrivate import");
    assert!(
        doc_import_err
            .to_string()
            .contains("public_archive_contains_private_document"),
        "unexpected error: {doc_import_err}"
    );

    // 2. Forged PrivateArchiveOnly event with matching recomputed ExcludePrivate root.
    let mut event_snap = base_snap.clone();
    event_snap.events.push(
        MemoryStoreEvent::new(
            "evt-forged-private-turn",
            MemoryStoreEventKind::MemoryWrite,
            StoreEventScope::system("test")
                .with_memory_space(&source_scope.memory_space_id)
                .with_subject(&source_scope.mounted_subject_id),
            100,
        )
        .with_plane(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
        .with_record_key("forged-turn-1"),
    );
    let event_root = governed_scope_archive_root_from_snapshot(
        &event_snap,
        archive_scope.clone(),
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    )
    .unwrap();
    let event_archive = MemorySpaceArchive::from_snapshot(event_root, event_snap);
    let event_encode_err = encode_verified_memory_space_archive(&event_archive)
        .expect_err("forged private event must be rejected during archive verification");
    assert!(
        event_encode_err
            .to_string()
            .contains("event_outside_disclosure"),
        "unexpected error: {event_encode_err}"
    );
    let event_import_err = import_memory_space_from_platform_with_budget(
        &target,
        MemorySpaceImportRequest {
            scope: archive_scope.clone(),
            expected_private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            archive: event_archive,
        },
        None,
    )
    .expect_err("forged private event must be rejected on ExcludePrivate import");
    assert!(
        event_import_err
            .to_string()
            .contains("event_outside_disclosure"),
        "unexpected error: {event_import_err}"
    );

    // 3. Forged PrivateArchiveOnly blob fails closed in policy check.
    let mut blob_snap = base_snap;
    blob_snap.blobs.push(store_internal::StoreSnapshotBlob {
        namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
        key: "txb_0123456789abcdef0123456789abcdef".into(),
        value: b"secret-transcript-bytes".to_vec(),
    });
    let blob_err = ensure_archive_memory_space_identity_and_policy(
        &blob_snap,
        &archive_scope,
        MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    )
    .expect_err("forged private blob must be rejected on ExcludePrivate");
    assert!(
        blob_err
            .to_string()
            .contains("public_archive_contains_private_blob"),
        "unexpected error: {blob_err}"
    );
}
