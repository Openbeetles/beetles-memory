use super::*;

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn mutation_operation_pair_read_rejects_a_tampered_authoritative_audit() {
    let profile = native_production_profile();
    let platform = StorePlatform::open(
        StoreBackendConfig::in_memory(profile)
            .expect("in-memory config")
            .with_fsync(false),
    )
    .expect("store platform");
    let identity = MemoryMutationOperationIdentity::new(
        "operation-tampered-audit",
        "memory-space-main",
        "subject-main",
        "actor-main",
        MemoryMutationOperationKind::Write,
    )
    .expect("identity");
    let operation = StoreMutationOperationPlan::new(
        identity.clone(),
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        MemoryMutationEffect::Changed,
        1,
        "actor-main",
        1_800_000_000,
    )
    .expect("operation");
    let batch = StoreMutationBatch {
        transaction_id: operation.transaction_id().to_string(),
        operation: "write.procedural".to_string(),
        scope: StoreEventScope::new("agent", "owner", "local", "chat")
            .with_memory_space(identity.memory_space_id())
            .with_subject(identity.mounted_subject_id()),
        mutations: vec![StoreMutation::PutJson {
            namespace: "skill_meta".to_string(),
            key: "tampered-audit-effect".to_string(),
            value: serde_json::json!(["committed"]),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "skill_meta".to_string(),
            record_key: "tampered-audit-effect".to_string(),
        }],
    };
    let authority = platform.runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("lease");
    lease
        .execute(&authority, || {
            platform.commit_memory_mutation_operation_with_runtime_budget(
                batch,
                &[],
                operation.clone(),
                lease.report(),
            )
        })
        .expect("commit operation");

    let key = identity.storage_key();
    let mut audit = platform
        .json_get::<serde_json::Value>(MEMORY_MUTATION_AUDIT_NAMESPACE, &key)
        .expect("read audit")
        .expect("audit document");
    audit["actor_subject_id"] = serde_json::json!("actor-tampered");
    platform
        .tamper_json_document_for_nonproduction_harness(
            MEMORY_MUTATION_AUDIT_NAMESPACE,
            &key,
            audit,
        )
        .expect("tamper authoritative audit");

    let error = platform
        .load_committed_mutation_operation(&operation)
        .expect_err("tampered authoritative audit must fail closed");
    assert_eq!(error.stage(), "memory_write_transaction_repair_required");
    assert!(error
        .to_string()
        .contains("invalid authoritative mutation audit"));
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn mutation_receipts_are_pinned_and_capacity_exhaustion_fails_closed_without_eviction() {
    let profile = native_production_profile();
    let mut budget =
        StorePlatform::open(StoreBackendConfig::in_memory(profile).expect("base in-memory config"))
            .expect("base in-memory store")
            .capacity()
            .into_runtime_budget();
    budget.event_log_max_items = 4;
    let config = StoreBackendConfig::in_memory(profile)
        .expect("in-memory config")
        .with_fsync(false)
        .try_with_nonproduction_store_budget_limit(budget)
        .expect("exact operation receipt capacity contraction");
    let platform = StorePlatform::open(config).expect("capacity-limited store platform");

    let commit = |operation_id: &str, effect_key: &str, intent_byte: char| {
        let identity = MemoryMutationOperationIdentity::new(
            operation_id,
            "memory-space-main",
            "subject-main",
            "actor-main",
            MemoryMutationOperationKind::Write,
        )?;
        let intent_digest = format!("sha256:{}", intent_byte.to_string().repeat(64));
        let operation = StoreMutationOperationPlan::new(
            identity,
            intent_digest,
            MemoryMutationEffect::Changed,
            1,
            "actor-main",
            1_800_000_000,
        )?;
        let batch = StoreMutationBatch {
            transaction_id: operation.transaction_id().to_string(),
            operation: "write.procedural".to_string(),
            scope: StoreEventScope::new("agent", "owner", "local", "chat")
                .with_memory_space("memory-space-main")
                .with_subject("subject-main"),
            mutations: vec![StoreMutation::PutJson {
                namespace: "skill_meta".to_string(),
                key: effect_key.to_string(),
                value: serde_json::json!([effect_key]),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "skill_meta".to_string(),
                record_key: effect_key.to_string(),
            }],
        };
        let authority = platform.runtime_budget_authority();
        let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority))?;
        lease.execute(&authority, || {
            platform.commit_memory_mutation_operation_with_runtime_budget(
                batch,
                &[],
                operation,
                lease.report(),
            )
        })
    };

    let first = commit("operation-capacity-first", "order", 'a')
        .expect("first operation exactly fills durable receipt capacity");
    let StoreMutationOperationOutcome::Committed { receipt, .. } = first else {
        panic!("first capacity operation must commit")
    };
    let before = platform
        .export_store_snapshot()
        .expect("snapshot before overflow");

    let error = commit("operation-capacity-second", "disabled", 'b')
        .expect_err("second operation must fail before evicting the first receipt");
    assert_eq!(error.stage(), "memory_write_transaction_preflight_failed");
    assert_eq!(
        std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<Error>())
            .expect("capacity cause must remain typed")
            .stage(),
        "store_budget_exceeded"
    );
    let after = platform
        .export_store_snapshot()
        .expect("snapshot after overflow");
    assert_eq!(after.state_fingerprint(), before.state_fingerprint());
    assert_eq!(after.event_fingerprint(), before.event_fingerprint());
    assert_eq!(
        platform
            .json_get::<MemoryMutationReceipt>(
                MEMORY_MUTATION_RECEIPT_NAMESPACE,
                &receipt.identity.storage_key(),
            )
            .expect("read pinned receipt"),
        Some(receipt)
    );
    assert_eq!(
        platform
            .json_get::<serde_json::Value>("skill_meta", "disabled")
            .expect("read rejected effect"),
        None
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_store_reopen_replays_persisted_mutation_operation_receipt() {
    let store_dir = SyntheticStoreDir::create("sqlite-reopen");
    let config = StoreBackendConfig::sqlite(
        store_dir.0.join("memory.sqlite"),
        native_production_profile(),
    )
    .unwrap()
    .with_fsync(false);
    let identity = MemoryMutationOperationIdentity::new(
        "operation-sqlite-reopen",
        "memory-space-main",
        "subject-main",
        "actor-main",
        MemoryMutationOperationKind::Write,
    )
    .unwrap();
    let intent_digest = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let now = current_unix_secs();

    let committed_receipt = {
        let platform = StorePlatform::open(config.clone()).expect("first sqlite store open");
        let operation = StoreMutationOperationPlan::new(
            identity.clone(),
            intent_digest,
            MemoryMutationEffect::Changed,
            1,
            "actor-main",
            now,
        )
        .unwrap();
        let batch = StoreMutationBatch {
            transaction_id: operation.transaction_id().to_string(),
            operation: "write.procedural".to_string(),
            scope: StoreEventScope::new("agent", "owner", "local", "chat")
                .with_memory_space(identity.memory_space_id())
                .with_subject(identity.mounted_subject_id()),
            mutations: vec![StoreMutation::PutJson {
                namespace: "skill_meta".to_string(),
                key: "disabled".to_string(),
                value: serde_json::json!(["persisted-sqlite-operation-effect"]),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "skill_meta".to_string(),
                record_key: "disabled".to_string(),
            }],
        };
        let authority = platform.runtime_budget_authority();
        let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).unwrap();
        let outcome = lease
            .execute(&authority, || {
                platform.commit_memory_mutation_operation_with_runtime_budget(
                    batch,
                    &[],
                    operation,
                    lease.report(),
                )
            })
            .expect("commit sqlite operation");
        let StoreMutationOperationOutcome::Committed { receipt, .. } = outcome else {
            panic!("first sqlite operation must commit")
        };
        receipt
    };

    let reopened = StorePlatform::open(config).expect("reopen sqlite store");
    let replay_operation = StoreMutationOperationPlan::new(
        identity.clone(),
        intent_digest,
        MemoryMutationEffect::Changed,
        1,
        "actor-main",
        now.saturating_add(1),
    )
    .unwrap();
    let replay_batch = StoreMutationBatch {
        transaction_id: replay_operation.transaction_id().to_string(),
        operation: "write.procedural".to_string(),
        scope: StoreEventScope::new("agent", "owner", "local", "chat")
            .with_memory_space(identity.memory_space_id())
            .with_subject(identity.mounted_subject_id()),
        mutations: Vec::new(),
    };
    let authority = reopened.runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).unwrap();
    let replay = lease
        .execute(&authority, || {
            reopened.commit_memory_mutation_operation_with_runtime_budget(
                replay_batch,
                &[],
                replay_operation,
                lease.report(),
            )
        })
        .expect("replay reopened sqlite operation");
    let StoreMutationOperationOutcome::Replayed { receipt } = replay else {
        panic!("reopened sqlite operation must replay")
    };
    assert_eq!(receipt, committed_receipt);
    let persisted_operation_documents = [
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        MEMORY_MUTATION_AUDIT_NAMESPACE,
    ]
    .into_iter()
    .flat_map(|namespace| {
        reopened
            .read_json_namespace(namespace)
            .expect("read persisted operation namespace")
    })
    .collect::<Vec<_>>();
    assert!(
        !serde_json::to_string(&persisted_operation_documents)
            .expect("encode persisted operation documents")
            .contains("operation-sqlite-reopen"),
        "durable operation records must not persist the raw caller operation id"
    );
    assert_eq!(
        reopened
            .json_get::<serde_json::Value>("skill_meta", "disabled")
            .unwrap(),
        Some(serde_json::json!(["persisted-sqlite-operation-effect"]))
    );
}

#[test]
fn long_term_post_image_rejects_missing_request_pinned_retention_limit() {
    let batch = StoreMutationBatch {
        transaction_id: "long-term-pinned-retention".to_string(),
        operation: "long_term.correct".to_string(),
        scope: StoreEventScope::new("agent", "owner", "runtime", "test")
            .with_memory_space("space")
            .with_subject("subject"),
        mutations: vec![StoreMutation::PutJson {
            namespace: crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                .to_string(),
            key: "root".to_string(),
            value: serde_json::json!({}),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                .to_string(),
            record_key: "root".to_string(),
        }],
    };

    let error = validate_long_term_version_root_post_image(
        &batch,
        &BackendTransactionState::default(),
        &BackendTransactionState::default(),
        None,
    )
    .expect_err("locked post-image validation must not derive its own retention cap");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_long_term_root_post_image_invalid"
    );
    assert!(error.to_string().contains("request-pinned retention limit"));
}

#[test]
fn long_term_delta_root_post_image_rejects_forged_revision_advance_without_control_revision() {
    use bm_core::memory::{
        bind_long_term_version_creation, LongTermMemoryConfidence, LongTermMemoryEntry,
        LongTermMemoryFreshness, LongTermMemoryKind, LongTermMemoryProvenance,
        LongTermMemoryRetainedRevisionDigest, LongTermMemorySourceScope, LongTermMemorySourceType,
        LongTermMemoryVersionCreateIntent, LongTermMemoryVersionHeadBinding,
        LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest,
        LongTermVersionRetentionLease, MemoryEvidenceAuthority, MemoryPrivacyClass,
        MemorySubjectVisibilityPolicy,
    };

    let space = "space:delta-forge";
    let lease = LongTermVersionRetentionLease::try_new(4).expect("lease");
    let entry_v1 = LongTermMemoryEntry {
        id: "ltm:forged".into(),
        kind: LongTermMemoryKind::Fact,
        topic: "delta/forge".into(),
        content: "Initial durable fact.".into(),
        keywords: vec!["forge".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat:1".into()),
        source_type: LongTermMemorySourceType::Conversation,
        source_scope: LongTermMemorySourceScope::User,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        canonical_entities: Vec::new(),
        confidence: LongTermMemoryConfidence::High,
        freshness: LongTermMemoryFreshness::Stable,
        stale_hint: Default::default(),
        supporting_citations: Vec::new(),
        evidence_count: 1,
        created_at: 10,
        observed_at: 10,
        last_confirmed_at: None,
        last_used_at: 0,
        source_revision: Some(1),
        updated_at: 10,
        owner_revision: 1,
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,
    };
    let created = bind_long_term_version_creation(
        LongTermMemoryVersionCreateIntent {
            memory_space_id: space.into(),
            factual_owner_id: space.into(),
            projection: entry_v1.clone(),
            governed_evidence_refs: Vec::new(),
            requested_at: 10,
        },
        lease,
    )
    .expect("create v1");
    let root_key = long_term_version_scope_manifest_key(space, space).unwrap();
    let head_key = long_term_version_head_key(space, space, &created.head.owner_ref).unwrap();
    let mat1_key =
        long_term_version_material_key(space, space, &created.head.owner_ref, 1).unwrap();
    let before_scope = LongTermMemoryVersionScopeManifest::build_from_bindings(
        space,
        space,
        1,
        vec![LongTermMemoryVersionHeadBinding::from_head(&created.head).unwrap()],
        Vec::new(),
    )
    .expect("before scope");

    let mut entry_v2 = entry_v1.clone();
    entry_v2.owner_revision = 2;
    entry_v2.content = "Forged revision without control record.".into();
    let mat2 = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry_v2,
        20,
        Some(created.material.owner_revision_ref()),
        Vec::new(),
    )
    .expect("mat2");
    let mat2_key =
        long_term_version_material_key(space, space, &created.head.owner_ref, 2).unwrap();
    let mut head_v2 = created.head.clone();
    head_v2.manifest_revision = 2;
    head_v2.current_revision = 2;
    head_v2
        .retained_revision_digests
        .push(LongTermMemoryRetainedRevisionDigest {
            owner_revision: 2,
            content_digest: mat2.content_digest.clone(),
        });
    let after_scope = LongTermMemoryVersionScopeManifest::build_from_bindings(
        space,
        space,
        2,
        vec![LongTermMemoryVersionHeadBinding::from_head(&head_v2).unwrap()],
        Vec::new(),
    )
    .expect("after scope");

    let head_ns = crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE;
    let mat_ns = crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
    let root_ns = crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE;
    let mut before = BackendTransactionState::default();
    before.json.insert(
        (root_ns.into(), root_key.clone()),
        serde_json::to_value(&before_scope).unwrap(),
    );
    before.json.insert(
        (head_ns.into(), head_key.clone()),
        serde_json::to_value(&created.head).unwrap(),
    );
    before.json.insert(
        (mat_ns.into(), mat1_key.clone()),
        serde_json::to_value(&created.material).unwrap(),
    );
    let mut after = before.clone();
    after.json.insert(
        (root_ns.into(), root_key.clone()),
        serde_json::to_value(&after_scope).unwrap(),
    );
    after.json.insert(
        (head_ns.into(), head_key.clone()),
        serde_json::to_value(&head_v2).unwrap(),
    );
    after.json.insert(
        (mat_ns.into(), mat2_key.clone()),
        serde_json::to_value(&mat2).unwrap(),
    );

    let batch = StoreMutationBatch {
        transaction_id: "tx:forged".into(),
        operation: "long_term.forge".into(),
        scope: StoreEventScope::new("agent", "owner", "runtime", "test")
            .with_memory_space(space)
            .with_subject("subject"),
        mutations: vec![
            StoreMutation::PutJson {
                namespace: head_ns.into(),
                key: head_key,
                value: serde_json::to_value(&head_v2).unwrap(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: head_ns.into(),
                record_key: "ltm:forged".into(),
            },
            StoreMutation::PutJson {
                namespace: mat_ns.into(),
                key: mat2_key,
                value: serde_json::to_value(&mat2).unwrap(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: mat_ns.into(),
                record_key: "ltm:forged".into(),
            },
            StoreMutation::PutJson {
                namespace: root_ns.into(),
                key: root_key,
                value: serde_json::to_value(&after_scope).unwrap(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: root_ns.into(),
                record_key: space.into(),
            },
        ],
    };

    let err = validate_long_term_version_root_post_image(&batch, &before, &after, Some(4))
        .expect_err("forged rev 1 -> rev 2 without control revision must be rejected");
    assert_eq!(
        err.stage(),
        "memory_write_transaction_long_term_root_post_image_invalid"
    );
}

#[test]
fn generic_skill_transaction_uses_the_normal_transaction_clock_contract() {
    let scope = StoreEventScope::new("agent", "owner", "console", "chat")
        .with_memory_space("space")
        .with_subject("subject");
    let skill_batch = StoreMutationBatch {
        transaction_id: "skill-edit".to_string(),
        operation: "runtime_skill.edit".to_string(),
        scope: scope.clone(),
        mutations: vec![StoreMutation::PutBlob {
            namespace: "skills".to_string(),
            key: "runtime_skill__release".to_string(),
            value: b"typed skill".to_vec(),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "skills".to_string(),
            record_key: "runtime_skill__release".to_string(),
        }],
    };
    assert!(
        canonical_transaction_timestamp(&skill_batch, None)
            .expect("generic skills use the normal transaction clock")
            > 0
    );
    assert_eq!(
        canonical_transaction_timestamp(&skill_batch, Some(1_800_000_001))
            .expect("explicit runtime clock"),
        1_800_000_001
    );

    let mut mismatched = skill_batch;
    mismatched.mutations.push(StoreMutation::AppendEvent {
        event: Box::new(MemoryStoreEvent::new(
            "event-skill-edit",
            MemoryStoreEventKind::MemoryWrite,
            scope,
            1_800_000_000,
        )),
    });
    let mismatch = canonical_transaction_timestamp(&mismatched, Some(1_800_000_001))
        .expect_err("two timestamp authorities must not diverge");
    assert_eq!(mismatch.stage(), "memory_write_transaction_timestamp");
}

#[test]
fn prepared_store_consumes_the_exact_fresh_report_identity() {
    let profile = native_production_profile();
    let config = StoreBackendConfig::in_memory(profile).expect("in-memory config");
    let now_secs = current_unix_secs();
    let preparation = StorePlatformPreparation::prepare_at(config, None, now_secs)
        .expect("prepare store admission");
    let expected_report_id = preparation.report_id.clone();
    let capacity =
        resolve_store_capacity(&preparation.runtime_budget_authority).expect("resolve capacity");

    let (platform, _) = StorePlatform::open_prepared_at(preparation, capacity, now_secs)
        .expect("consume exact prepared admission");

    assert_eq!(
        platform.current_runtime_budget(now_secs).report_id,
        expected_report_id
    );
}

#[test]
fn prepared_store_admission_cannot_be_consumed_twice() {
    let profile = native_production_profile();
    let config = StoreBackendConfig::in_memory(profile).expect("in-memory config");
    let now_secs = current_unix_secs();
    let preparation = StorePlatformPreparation::prepare_at(config, None, now_secs)
        .expect("prepare store admission");
    let replay = preparation.duplicate_for_consumption_contract_test();
    let capacity =
        resolve_store_capacity(&preparation.runtime_budget_authority).expect("resolve capacity");

    StorePlatform::open_prepared_at(preparation, capacity, now_secs)
        .expect("consume issued admission");
    let error = match StorePlatform::open_prepared_at(replay, capacity, now_secs) {
        Ok(_) => panic!("consumed admission must not open a second engine"),
        Err(error) => error,
    };

    assert_eq!(error.stage(), "store_prepared_admission_consumed");
}

#[test]
fn prepared_store_rejects_a_report_that_expired_before_open() {
    let profile = native_production_profile();
    let config = StoreBackendConfig::in_memory(profile).expect("in-memory config");
    let preparation =
        StorePlatformPreparation::prepare_at(config, None, 10).expect("prepare store admission");
    let capacity =
        resolve_store_capacity(&preparation.runtime_budget_authority).expect("resolve capacity");

    let error = match StorePlatform::open_prepared_at(preparation, capacity, 40) {
        Ok(_) => panic!("expired prepared identity must not be refreshed in place"),
        Err(error) => error,
    };

    assert_eq!(error.stage(), "store_prepared_admission_invalid");
}

#[test]
#[cfg(feature = "nonproduction-replay-harness")]
fn canonical_same_chat_and_turn_id_are_isolated_by_mounted_subject() {
    let root = SyntheticStoreDir::create("cross-subject-session-backfill");
    for (backend, platform, _) in admission_test_platforms(&root.0, 60_000) {
        let scoped = |subject: &str| {
            platform.clone().with_runtime_event_scope(
                StoreEventScope::new("agent-a", "owner-a", "desktop", "shared-chat")
                    .with_memory_space("space-a")
                    .with_subject(subject)
                    .with_conversation("conversation-a"),
            )
        };
        let a = scoped("subject-a");
        let mut delta: CanonicalTurnDelta = serde_json::from_value(serde_json::json!({
            "turn_id": "turn-a", "conversation": {"channel":"desktop", "chat_id":"shared-chat", "conversation_id":"conversation-a"},
            "subject":"subject-a", "delivery_status":"delivered",
            "source":{"ingress":"user", "channel":"desktop", "provider":null, "protocol":"native", "endpoint":null,
                "model_alias":null, "model_resolved":null, "request_id":null, "client_conversation_hint":null},
            "input_messages":[{"role":"user", "content":"same input text", "authority":"user_asserted", "observed_at":100,
                "speaker_id":"private-human-a", "speaker_kind":"human"}],
            "assistant_messages":[{"message":{"role":"assistant", "content":"same reply text", "authority":"assistant_utterance", "observed_at":100,
                "speaker_id":"private-agent-a", "speaker_kind":"llm_agent"}, "settlement":"complete"}]
        })).expect("canonical synthetic turn");
        let options = || CanonicalTurnTranscriptCommitOptions {
            host_refs: Vec::new(),
            learning_evidence: None,
            conversation_alias: None,
            perception_retention: None,
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            source_scope: None,
            mounted_relationship_id: None,
            now_secs: 101,
        };
        let positive =
            commit_canonical_turn_delta_with_transcript(&a, "space-a", &delta, options())
                .expect("subject a positive");
        assert!(positive.session_commit.committed);
        assert!(
            positive
                .transcript_commit
                .expect("positive transcript")
                .committed
        );
        let b = scoped("subject-b");
        delta.subject = "subject-b".into();
        let other = commit_canonical_turn_delta_with_transcript(&b, "space-a", &delta, options())
            .unwrap_or_else(|error| panic!("{backend}: isolated subject: {error}"));
        assert_eq!(
            (
                other.session_commit.before_count,
                other.session_commit.after_count
            ),
            (0, 2)
        );
        let key = ConversationKey::from_delta("space-a", &delta).unwrap();
        let one = a
            .get_turn(&key, "subject-a", &delta.turn_id)
            .unwrap()
            .unwrap();
        let two = b
            .get_turn(&key, "subject-b", &delta.turn_id)
            .unwrap()
            .unwrap();
        assert_eq!(one.sequence, 1);
        assert_eq!(two.sequence, 1);
        assert_ne!(
            one.input_messages[0].message_id,
            two.input_messages[0].message_id
        );
    }
}

#[test]
#[cfg(feature = "nonproduction-replay-harness")]
fn canonical_intake_transcript_rejection_never_leaves_session_or_events() {
    use super::super::super::procedural_selection::{tests::receipt, ProceduralSelectionAuthority};
    use bm_core::memory::*;
    let root = SyntheticStoreDir::create("atomic-canonical-intake");
    for (backend, platform, probe) in admission_test_platforms(&root.0, 60_000) {
        let platform = platform.with_runtime_event_scope(
            StoreEventScope::new("agent-a", "owner-a", "desktop", "chat-a")
                .with_memory_space("space-a")
                .with_subject("subject-a")
                .with_conversation("conversation-a"),
        );
        MemoryStore::set_memory(&platform, "positive existing memory")
            .unwrap_or_else(|error| panic!("{backend}: memory positive: {error}"));
        let delta = CanonicalTurnDelta {
            turn_id: "turn-a".into(),
            conversation: ConversationScope {
                channel: "desktop".into(),
                chat_id: "chat-a".into(),
                conversation_id: Some("conversation-a".into()),
            },
            subject: "subject-a".into(),
            delivery_status: MemoryTurnDeliveryStatus::Delivered,
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "desktop".into(),
                provider: None,
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            actor: None,
            input_messages: vec![TranscriptInputMessage::new(
                "user",
                "rejected intake private body",
                MemoryEvidenceAuthority::UserAsserted,
            )],
            assistant_messages: vec![bm_core::memory::TranscriptAssistantMessage::complete(
                TranscriptInputMessage::new(
                    "assistant",
                    "rejected intake assistant body",
                    MemoryEvidenceAuthority::AssistantUtterance,
                ),
            )],
            tool_observations: Vec::new(),
            external_content_used: false,
            candidate_ids: Vec::new(),
        };
        // This canonical receipt is from another Store incarnation. Core can
        // validate its shape, but only the authoritative Store can reject it.
        let mut selection = receipt();
        ProceduralSelectionAuthority::fresh("space-a", 10)
            .expect("foreign authority")
            .sign(&mut selection)
            .expect("canonical signed receipt");
        let mut evidence = PostTurnLearningEvidenceV3 {
            method_learning_inputs: Vec::new(),
            method_adoptions: Vec::new(),
            method_task_evaluations: Vec::new(),
            submitted_input_commitment: None,
            schema_version: POST_TURN_LEARNING_EVIDENCE_SCHEMA_VERSION,
            memory_space_id: "space-a".into(),
            mounted_subject_id: "subject-a".into(),
            conversation_id: "conversation-a".into(),
            turn_id: "turn-a".into(),
            canonical_turn_digest: canonical_turn_learning_digest(&delta).expect("turn digest"),
            tool_call_count: 0,
            selection_receipt: Some(selection),
            runtime_skill_feedback: Vec::new(),
            agent_skill_feedback: Vec::new(),
            task_learning_feedback: Vec::new(),
            agent_tool_feedback: Vec::new(),
            authority: ProceduralFeedbackAuthorityV2::Empty,
            learning_evidence_digest: String::new(),
        };
        evidence.learning_evidence_digest = evidence.canonical_digest().expect("evidence digest");
        assert!(evidence.validate_contract());
        let before = platform.export_store_snapshot().expect("before");
        let alias = TranscriptConversationAlias::new(
            "space-a",
            "subject-a",
            "desktop",
            "chat-a",
            "conversation-a",
            101,
        )
        .expect("alias");
        let error = commit_canonical_turn_delta_with_transcript(
            &platform,
            "space-a",
            &delta,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: Vec::new(),
                learning_evidence: Some(evidence),
                conversation_alias: Some(alias.clone()),
                perception_retention: None,
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                source_scope: None,
                mounted_relationship_id: None,
                now_secs: 101,
            },
        )
        .expect_err("Store authority closure must reject foreign receipt");
        assert_eq!(
            std::error::Error::source(&error)
                .and_then(|source| source.downcast_ref::<Error>())
                .expect("receipt rejection must retain its typed cause")
                .stage(),
            "procedural_selection_authority",
            "{backend}"
        );
        let after = platform.export_store_snapshot().expect("after");
        assert_eq!(
            after.state_fingerprint(),
            before.state_fingerprint(),
            "{backend}: rejected Transcript must not leave Session/body/index"
        );
        assert_eq!(
            after.event_fingerprint(),
            before.event_fingerprint(),
            "{backend}: rejected intake must not leave events"
        );
        let positive = commit_canonical_turn_delta_with_transcript(
            &platform,
            "space-a",
            &delta,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: Vec::new(),
                learning_evidence: None,
                conversation_alias: Some(alias.clone()),
                perception_retention: None,
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                source_scope: None,
                mounted_relationship_id: None,
                now_secs: 101,
            },
        )
        .unwrap_or_else(|error| panic!("{backend}: atomic positive: {error}"));
        assert!(positive.session_commit.committed);
        assert!(
            positive
                .transcript_commit
                .expect("transcript report")
                .committed
        );
        let key = ConversationKey::from_delta("space-a", &delta).expect("key");
        let committed = platform.export_store_snapshot().expect("committed");
        let retry = commit_canonical_turn_delta_with_transcript(
            &platform,
            "space-a",
            &delta,
            CanonicalTurnTranscriptCommitOptions {
                host_refs: Vec::new(),
                learning_evidence: None,
                conversation_alias: Some(alias),
                perception_retention: None,
                perception_source_uses: Vec::new(),
                external_content_manifest: None,
                source_scope: None,
                mounted_relationship_id: None,
                now_secs: 101,
            },
        )
        .expect("idempotent retry");
        assert!(!retry.session_commit.committed);
        assert!(!retry.transcript_commit.expect("retry transcript").committed);
        let retried = platform.export_store_snapshot().expect("retried");
        assert_eq!(retried.state_fingerprint(), committed.state_fingerprint());
        assert_eq!(retried.event_fingerprint(), committed.event_fingerprint());
        let mut racing_delta = delta.clone();
        racing_delta.turn_id = "turn-after-concurrent-session-write".into();
        let racing_record =
            TranscriptTurnRecord::from_delta(&key, 0, &racing_delta, Vec::new(), 102)
                .expect("canonical racing record");
        let racing_intent = CanonicalTurnAppendIntent {
            observed_turn_count: platform.turn_count(&key, "subject-a").unwrap(),
            transcript: TranscriptAppendIntent {
                record: racing_record,
                conversation_alias: None,
            },
        };
        racing_intent
            .validate()
            .expect("valid pending intent before competing write");
        let mut competing = delta.clone();
        competing.turn_id = "competing-canonical".into();
        let competing_record =
            TranscriptTurnRecord::from_delta(&key, 0, &competing, Vec::new(), 102).unwrap();
        platform
            .append_turn(&competing_record)
            .expect("real competing transcript commit");
        let competed = platform.export_store_snapshot().expect("competed snapshot");
        let error = platform
            .append_canonical_turn_intent(&racing_intent)
            .expect_err("stale conversation head cannot commit any part of the new turn");
        assert_eq!(error.stage(), "canonical_turn_intake");
        let rejected_race = platform
            .export_store_snapshot()
            .expect("rejected race snapshot");
        assert_eq!(
            rejected_race.state_fingerprint(),
            competed.state_fingerprint()
        );
        assert_eq!(
            rejected_race.event_fingerprint(),
            competed.event_fingerprint()
        );
        if backend == "sqlite" {
            let config = platform.config.clone();
            drop(platform);
            let reopened = StorePlatform::open_with_nonproduction_probe(
                config,
                probe as Arc<dyn RuntimeResourceProbe>,
            )
            .expect("atomic intake reopen");
            assert_eq!(
                MemoryStore::get_memory(&reopened).expect("untouched sentinel"),
                "positive existing memory"
            );
            assert!(reopened
                .get_turn(&key, "subject-a", "turn-a")
                .expect("reopen transcript")
                .is_some());
            assert_eq!(
                reopened
                    .resolve_conversation_alias("space-a", "subject-a", "desktop", "chat-a")
                    .expect("reopen alias"),
                Some("conversation-a".into())
            );
        }
    }
}

#[test]
#[cfg(feature = "nonproduction-replay-harness")]
fn procedural_selection_authority_prepare_cas_protection_and_backend_reopen() {
    use super::super::super::procedural_selection::{authority_key, tests::receipt, NAMESPACE};
    let root = SyntheticStoreDir::create("procedural-selection-authority");
    for (backend, platform, probe) in admission_test_platforms(&root.0, 60_000) {
        let now = current_unix_secs();
        let budget = platform.current_runtime_budget(now);
        std::thread::scope(|threads| {
            let first = threads
                .spawn(|| platform.prepare_procedural_selection_authority("space-a", now, &budget));
            let second = threads
                .spawn(|| platform.prepare_procedural_selection_authority("space-a", now, &budget));
            first
                .join()
                .expect("first prepare thread")
                .unwrap_or_else(|error| panic!("{backend}: {error}"));
            second
                .join()
                .expect("second prepare thread")
                .unwrap_or_else(|error| panic!("{backend}: {error}"));
        });
        let mut signed = receipt();
        platform
            .prepared_procedural_selection_signer("space-a")
            .expect("prepared signer")
            .sign(&mut signed)
            .expect("sign");
        platform
            .verify_procedural_selection_receipt(&signed)
            .expect("verify");
        let key = authority_key("space-a");
        let before = platform
            .engine
            .get_json_value(NAMESPACE, &key)
            .expect("read")
            .expect("durable authority");
        platform
            .prepare_procedural_selection_authority("space-a", now + 100_000, &budget)
            .expect("no natural rotation");
        assert_eq!(
            platform
                .engine
                .get_json_value(NAMESPACE, &key)
                .expect("read"),
            Some(before.clone())
        );
        let admission = platform
            .store_transaction_admission_for_report(&budget)
            .expect("admission");
        let request = StoreTransactionRequest::new(
            "forbidden-authority-delete",
            vec![StoreJsonPrecondition::Exact {
                namespace: NAMESPACE.into(),
                key: key.clone(),
                value: before.clone(),
            }],
            vec![StoreEngineMutation::DeleteJson {
                namespace: NAMESPACE.into(),
                key: key.clone(),
            }],
            None,
        );
        platform
            .engine
            .commit_transaction_admitted(&request, &admission)
            .expect_err("ordinary transaction cannot delete authority");
        assert_eq!(
            platform
                .engine
                .get_json_value(NAMESPACE, &key)
                .expect("read"),
            Some(before.clone())
        );
        let fresh_space = authority_key("space-b");
        let unauthorized = StoreTransactionRequest::new(
            "forbidden-authority-create",
            vec![StoreJsonPrecondition::Absent {
                namespace: NAMESPACE.into(),
                key: fresh_space.clone(),
            }],
            vec![StoreEngineMutation::PutJson {
                namespace: NAMESPACE.into(),
                key: fresh_space,
                value: before,
            }],
            None,
        );
        platform
            .engine
            .commit_transaction_admitted(&unauthorized, &admission)
            .expect_err("public primitive cannot create signing authority");
        let snapshot = platform
            .export_store_snapshot()
            .expect("synthetic exact snapshot");
        let mut corrupt = snapshot.clone();
        let authority_doc = corrupt
            .json_docs
            .iter_mut()
            .find(|doc| doc.namespace == NAMESPACE)
            .expect("snapshot authority");
        authority_doc.value["incarnation"] = serde_json::Value::from("corrupt-incarnation");
        platform
            .import_store_snapshot(&corrupt)
            .expect_err("static open/import closure must not repair damaged signing authority");
        assert_eq!(
            platform
                .export_store_snapshot()
                .expect("unchanged snapshot")
                .state_fingerprint(),
            snapshot.state_fingerprint()
        );
        if backend == "sqlite" {
            let config = platform.config.clone();
            drop(platform);
            let reopened = StorePlatform::open_with_nonproduction_probe(
                config,
                probe as Arc<dyn RuntimeResourceProbe>,
            )
            .expect("persistent reopen");
            reopened
                .verify_procedural_selection_receipt(&signed)
                .unwrap_or_else(|error| panic!("{backend} reopened: {error}"));
        } else {
            platform
                .clone()
                .verify_procedural_selection_receipt(&signed)
                .expect("second handle same Store");
        }
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn exact_evidence_read_requires_the_active_pinned_runtime_budget_report() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("in-memory config");
    let platform = StorePlatform::open(config).expect("open exact evidence store");
    let other_platform = StorePlatform::open(
        StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).expect("other authority config"),
    )
    .expect("open other exact evidence authority");
    let other_report = other_platform.current_runtime_budget(current_unix_secs());
    let request = StoreGovernedEvidenceExactReadRequest {
        memory_space_id: "space:exact-admission".to_string(),
        mounted_subject_id: "subject:exact-admission".to_string(),
        owner_keys: vec!["owner:absent".to_string()],
        include_all_manifest_bindings: false,
        allow_missing_manifest_for_empty_scope: true,
    };
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&platform.runtime_budget_authority))
        .expect("issue exact evidence lease");
    let pinned = lease.report().clone();

    let error = platform
        .read_governed_evidence_exact(&pinned, request.clone())
        .expect_err("exact evidence read without an active lease must fail");
    assert_eq!(error.stage(), "governed_evidence_exact_read_admission");

    lease
        .execute(&platform.runtime_budget_authority, || {
            let result = platform.read_governed_evidence_exact(&pinned, request.clone())?;
            assert_eq!(result.entry_count, 1);
            assert!(result.reads[0].owner.is_none());

            let error = platform
                .read_governed_evidence_exact(&other_report, request)
                .expect_err("another authority report id must fail under the active lease");
            assert_eq!(error.stage(), "governed_evidence_exact_read_admission");
            Ok(())
        })
        .expect("execute exact evidence lease contract");
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn all_backend_write_and_typed_replace_fences_reject_admission_after_ttl() {
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-admission-ttl-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let cases = admission_test_platforms(&root, 1_000);
    let admissions = cases
        .iter()
        .map(|(name, platform, _)| {
            (
                name.clone(),
                platform
                    .current_store_transaction_admission()
                    .expect("fresh admission"),
            )
        })
        .collect::<BTreeMap<_, _>>();
    std::thread::sleep(std::time::Duration::from_millis(1_100));

    for (name, platform, _) in &cases {
        let admission = admissions.get(name).expect("admission");
        let write_error = platform
            .engine
            .commit_transaction_admitted(&admission_write_request(name), admission)
            .expect_err("expired admission must fail inside the backend write fence");
        assert_eq!(
            write_error.stage(),
            "memory_write_transaction_resource_admission",
            "backend={name}: {write_error}"
        );
        let replace_error = platform
            .engine
            .replace_scoped_projection(&empty_scoped_replace(), admission)
            .expect_err("expired admission must fail inside the typed replace fence");
        for error in [&write_error, &replace_error] {
            let safe = crate::ProceduralLearningSdkError::from_owner_error(
                crate::ProceduralLearningSdkOperation::ProducerControl,
                error,
            );
            assert_eq!(
                safe.key,
                crate::ProceduralLearningErrorKeyV1::StoreUnavailable
            );
            assert_eq!(
                safe.disposition,
                crate::ProceduralLearningSdkErrorDisposition::StoreCommitRejected
            );
        }
        assert_eq!(
            replace_error.stage(),
            "memory_write_transaction_resource_admission",
            "backend={name}: {replace_error}"
        );
        assert!(platform
            .engine
            .get_json_value("admission_contract", name)
            .expect("read admission fixture")
            .is_none());
        let fresh = platform
            .current_store_transaction_admission()
            .expect("readmit");
        // Rebuild this independent write under the new budget; never reuse the old admission.
        platform
            .engine
            .commit_transaction_admitted(&admission_write_request(name), &fresh)
            .expect("freshly admitted write must commit");
        assert!(platform
            .engine
            .get_json_value("admission_contract", name)
            .unwrap()
            .is_some());
    }
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn all_backend_fences_reject_a_fresh_but_superseded_authority_report() {
    let root = std::env::temp_dir().join(format!(
        "beetle-memory-admission-authority-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let cases = admission_test_platforms(&root, 30_000);

    for (name, platform, probe) in &cases {
        let admission = platform
            .current_store_transaction_admission()
            .expect("fresh admission");
        probe.contract_memory_budget();
        let contracted = platform
            .refresh_runtime_resource_snapshot(current_unix_secs())
            .expect("refresh contracted authority report");
        let error = platform
            .engine
            .commit_transaction_admitted(&admission_write_request(name), &admission)
            .expect_err("superseded report must fail inside the backend write fence");
        assert_eq!(
            error.stage(),
            "memory_write_transaction_resource_admission",
            "backend={name}: {error}"
        );
        assert_eq!(
            std::error::Error::source(&error).and_then(|source| source.downcast_ref()),
            Some(&bm_core::budget::RuntimeBudgetReadmissionRequired::Superseded),
        );
        let safe = crate::ProceduralLearningSdkError::from_owner_error(
            crate::ProceduralLearningSdkOperation::ProducerControl,
            &error,
        );
        assert_eq!(
            safe.key,
            crate::ProceduralLearningErrorKeyV1::StoreUnavailable
        );
        assert_eq!(
            safe.disposition,
            crate::ProceduralLearningSdkErrorDisposition::StoreCommitRejected
        );
        assert!(platform
            .engine
            .get_json_value("admission_contract", name)
            .unwrap()
            .is_none());
        if platform.config().backend() == StoreBackendKind::InMemory {
            let headroom = contracted
                .volatile_memory_headroom
                .expect("sampled host RAM");
            assert_eq!(headroom.available_bytes, headroom.reserve_bytes);
            assert_eq!(headroom.additional_bytes, 0);
            let current = platform.current_store_transaction_admission().unwrap();
            let limit = platform
                .engine
                .commit_transaction_admitted(&admission_write_request(name), &current)
                .expect_err("a current report with zero staging headroom must reject the write");
            assert_eq!(limit.stage(), "store_medium_capacity");
            assert!(platform
                .engine
                .get_json_value("admission_contract", name)
                .unwrap()
                .is_none());
            probe
                .memory_available_bytes
                .store(headroom.reserve_bytes + 16 * 1024 * 1024, Ordering::Release);
            let restored = platform
                .refresh_runtime_resource_snapshot(current_unix_secs())
                .unwrap();
            assert!(restored.volatile_memory_headroom.unwrap().additional_bytes > 0);
        }
        let fresh = platform
            .current_store_transaction_admission()
            .expect("obtain an admission with writable capacity");
        platform
            .engine
            .commit_transaction_admitted(&admission_write_request(name), &fresh)
            .unwrap_or_else(|error| panic!("{name}: newly admitted write must commit: {error}"));
        assert!(platform
            .engine
            .get_json_value("admission_contract", name)
            .unwrap()
            .is_some());
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn trust_boundary_requires_old_root_removal_and_unique_new_root() {
    use bm_core::task_execution::{
        TaskLearningCandidateState, TaskLearningKind, TaskLearningRoute, TaskRunStatus,
    };

    let before = TaskLearningRecord {
        learning_id: "learning".into(),
        source_channel: "old-channel".into(),
        source_chat_id: "old-chat".into(),
        run_id: "run".into(),
        step_id: String::new(),
        kind: TaskLearningKind::DurableFact,
        route: TaskLearningRoute::Pending,
        run_status: TaskRunStatus::Completed,
        topic: "topic".into(),
        summary: "summary".into(),
        content: "content".into(),
        memory_kind: None,
        review_summary: String::new(),
        source_artifact_ids: Vec::new(),
        provenance: String::new(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: Some(TaskLearningCandidateState::Observed),
        candidate_state_updated_at: 1,
        last_failure_reason: String::new(),
        observed_at: 1,
    };
    let mut next = before.clone();
    next.source_channel = "new-channel".into();
    next.source_chat_id = "new-chat".into();
    next.observed_at = 2;
    let next_value = serde_json::to_value(&next).unwrap();
    let owner_digest = RecallIndexAddress::json("task_learning", "learning", 1, 0, &next_value)
        .unwrap()
        .content_sha256;
    let binding = RecallOwnerScopeBinding::build(
        "space",
        "subject",
        "json",
        "task_learning",
        "learning",
        &owner_digest,
    )
    .unwrap();
    let binding_mutation = StoreMutation::PutJson {
        namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.into(),
        key: binding.physical_key.clone(),
        value: serde_json::to_value(binding).unwrap(),
        event_kind: MemoryStoreEventKind::MemoryMaintenance,
        plane: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.into(),
        record_key: "binding".into(),
    };
    let old_root =
        TaskLearningByChatIndex::build(2, "space", "old-channel", "old-chat", []).unwrap();
    let new_root = TaskLearningByChatIndex::build(
        1,
        "space",
        "new-channel",
        "new-chat",
        [RecallIndexAddress::json("task_learning", "learning", 2, 2, &next_value).unwrap()],
    )
    .unwrap();
    let root_mutation = |root: TaskLearningByChatIndex| StoreMutation::PutJson {
        namespace: TaskLearningByChatIndex::NAMESPACE.into(),
        key: root.physical_key.clone(),
        value: serde_json::to_value(root).unwrap(),
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: TaskLearningByChatIndex::NAMESPACE.into(),
        record_key: "root".into(),
    };
    let owner_mutation = StoreMutation::PutJson {
        namespace: "task_learning".into(),
        key: "learning".into(),
        value: next_value,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: "task_learning".into(),
        record_key: "learning".into(),
    };
    let batch = StoreMutationBatch {
        transaction_id: "scope-transfer".into(),
        operation: "test".into(),
        scope: StoreEventScope::new("agent", "subject", "new-channel", "new-chat")
            .with_memory_space("space"),
        mutations: vec![
            owner_mutation.clone(),
            binding_mutation,
            root_mutation(old_root.clone()),
            root_mutation(new_root.clone()),
        ],
    };
    let read_before = |namespace: &str, key: &str| {
        Ok((namespace == "task_learning" && key == "learning")
            .then(|| serde_json::to_value(&before).unwrap()))
    };
    validate_recall_index_mutation_closure(&batch, &BTreeSet::new(), read_before, |_, _| Ok(None))
        .unwrap();

    let mut missing_old = batch.clone();
    missing_old.mutations.retain(|mutation| {
        !matches!(mutation,
        StoreMutation::PutJson { namespace, key, .. }
            if namespace == TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE && key == &old_root.physical_key)
    });
    assert!(validate_recall_index_mutation_closure(
        &missing_old,
        &BTreeSet::new(),
        read_before,
        |_, _| Ok(None)
    )
    .is_err());

    let wrong_root = TaskLearningByChatIndex::build(
        1,
        "space",
        "wrong-channel",
        "wrong-chat",
        [RecallIndexAddress::json(
            "task_learning",
            "learning",
            2,
            2,
            match &owner_mutation {
                StoreMutation::PutJson { value, .. } => value,
                _ => unreachable!(),
            },
        )
        .unwrap()],
    )
    .unwrap();
    let mut wrong = batch;
    wrong.mutations.push(root_mutation(wrong_root));
    assert!(validate_recall_index_mutation_closure(
        &wrong,
        &BTreeSet::new(),
        read_before,
        |_, _| Ok(None)
    )
    .is_err());
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn store_mutation_rejects_mismatched_plane_or_record_key() {
    let config =
        StoreBackendConfig::in_memory(ProfileId::native_dev_full().expect("profile")).unwrap();
    let platform = StorePlatform::open_in_memory(config).unwrap();
    let scope = StoreEventScope::system("test_address_invariant");
    let bad_plane = StoreMutationBatch {
        transaction_id: "tx-bad-plane".into(),
        operation: "test.bad_plane".into(),
        scope: scope.clone(),
        mutations: vec![StoreMutation::PutJson {
            namespace: "world_sense".into(),
            key: "k1".into(),
            value: serde_json::json!({}),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "wrong_plane".into(),
            record_key: "k1".into(),
        }],
    };
    let err1 = platform
        .commit_governed_memory_transaction_with_runtime_budget_at(
            bad_plane,
            &[],
            &platform.current_runtime_budget(10),
            10,
        )
        .unwrap_err();
    assert!(err1.to_string().contains("mutation_event_address_mismatch"));

    let bad_key = StoreMutationBatch {
        transaction_id: "tx-bad-key".into(),
        operation: "test.bad_key".into(),
        scope,
        mutations: vec![StoreMutation::PutJson {
            namespace: "world_sense".into(),
            key: "k1".into(),
            value: serde_json::json!({}),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "world_sense".into(),
            record_key: "wrong_key".into(),
        }],
    };
    let err2 = platform
        .commit_governed_memory_transaction_with_runtime_budget_at(
            bad_key,
            &[],
            &platform.current_runtime_budget(10),
            10,
        )
        .unwrap_err();
    assert!(err2.to_string().contains("mutation_event_address_mismatch"));
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn store_platform_seals_15_soul_stores_and_preserves_world_sense() {
    use bm_core::platform::Platform as _;

    let config =
        StoreBackendConfig::in_memory(ProfileId::native_dev_full().expect("profile")).unwrap();
    let platform = StorePlatform::open_in_memory(config).unwrap();

    // Active WorldSenseStore remains usable.
    let ws = bm_core::memory::WorldSense::default();
    platform.world_sense_store().set("s1", &ws).unwrap();
    assert!(platform.world_sense_store().get("s1").unwrap().is_some());
    platform.world_sense_store().clear("s1").unwrap();
    assert!(platform.world_sense_store().get("s1").unwrap().is_none());

    // Retired relationship_constitution store fails closed on writes and returns Ok(None) on get.
    assert!(platform
        .relationship_constitution_store()
        .get("s1")
        .unwrap()
        .is_none());
    let rc_err = platform
        .relationship_constitution_store()
        .clear("s1")
        .unwrap_err();
    assert!(rc_err.to_string().contains("retired"));

    // All 14 sealed Soul stores return Ok(None) on get and verified_soul_view_required on set/clear.
    assert!(platform.self_model_store().get("s1").unwrap().is_none());
    assert!(platform
        .self_model_store()
        .set("s1", &bm_core::memory::SelfModel::default())
        .unwrap_err()
        .to_string()
        .contains("verified_soul_view_required"));
    assert!(platform
        .self_model_store()
        .clear("s1")
        .unwrap_err()
        .to_string()
        .contains("verified_soul_view_required"));
    assert!(platform.private_doc_store().get("s1").unwrap().is_none());
    assert!(platform
        .private_doc_store()
        .clear("s1")
        .unwrap_err()
        .to_string()
        .contains("verified_soul_view_required"));
    for clear_res in [
        platform.self_authored_core_store().clear("s1"),
        platform.core_revision_ledger_store().clear("s1"),
        platform.self_continuity_store().clear("s1"),
        platform.relationship_portfolio_store().clear("s1"),
        platform.relationship_topology_store().clear("s1"),
        platform.outer_voice_store().clear("s1"),
        platform.autonomy_strategy_store().clear("s1"),
        platform.inner_life_store().clear("s1"),
        platform.felt_significance_store().clear("s1"),
        platform.temperament_continuity_store().clear("s1"),
        platform.inner_conflict_store().clear("s1"),
        platform.mental_privacy_store().clear("s1"),
    ] {
        assert!(clear_res
            .unwrap_err()
            .to_string()
            .contains("verified_soul_view_required"));
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn engine_protected_soul_guard_rejects_raw_delete_and_forged_governed_batch() {
    let config =
        StoreBackendConfig::in_memory(ProfileId::native_dev_full().expect("profile")).unwrap();
    let platform = StorePlatform::open_in_memory(config).unwrap();
    let admission = platform.current_store_transaction_admission().unwrap();
    let scope = StoreEventScope::system("soul_guard_test");

    // 1. Raw DeleteJsonIfPresent on an absent Soul key must still fail closed.
    let template = StoreEngineMutation::conditional_delete_event_template(
        "evt-cond-del-soul",
        MemoryStoreEventKind::MemoryDelete,
        scope.clone(),
        1,
    )
    .with_plane("self_model")
    .with_record_key("absent-soul-key");
    let del_if_present = StoreTransactionRequest::new(
        "tx-raw-del-if-present",
        Vec::new(),
        vec![StoreEngineMutation::delete_json_if_present(
            "self_model",
            "absent-soul-key",
            template,
        )],
        None,
    );
    let err = platform
        .engine
        .commit_transaction_admitted(&del_if_present, &admission)
        .unwrap_err();
    assert_eq!(
        err.stage(),
        "memory_write_transaction_subject_soul_authority_missing"
    );

    // 2. Forged governed_batch without SubjectSoulStoreMutationAuthority must fail closed.
    let forged_batch = StoreMutationBatch {
        transaction_id: "tx-forged-soul-batch".into(),
        operation: "subject_soul.forged".into(),
        scope,
        mutations: vec![StoreMutation::delete_json(
            "self_model",
            "absent-soul-key",
            MemoryStoreEventKind::MemoryDelete,
        )],
    };
    let forged_req = StoreTransactionRequest::new(
        "tx-forged-soul-batch",
        Vec::new(),
        vec![StoreEngineMutation::DeleteJson {
            namespace: "self_model".into(),
            key: "absent-soul-key".into(),
        }],
        Some(Box::new(forged_batch)),
    );
    let err = platform
        .engine
        .commit_transaction_admitted(&forged_req, &admission)
        .unwrap_err();
    assert_eq!(
        err.stage(),
        "memory_write_transaction_subject_soul_authority_missing"
    );
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn engine_mor_pair_invariant_and_tampered_v32_audit_fail_closed() {
    use bm_core::memory::{
        MemoryMutationAuditRecord, MemoryMutationEffect, MemoryMutationOperationIdentity,
        MemoryMutationOperationKind, MemoryMutationReceipt, MEMORY_MUTATION_AUDIT_NAMESPACE,
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
    };

    let config =
        StoreBackendConfig::in_memory(ProfileId::native_dev_full().expect("profile")).unwrap();
    let platform = StorePlatform::open_in_memory(config).unwrap();
    let admission = platform.current_store_transaction_admission().unwrap();

    let id = MemoryMutationOperationIdentity::new(
        "op-w0-2c-mor-1",
        "space-mor",
        "subject-mor",
        "actor-mor",
        MemoryMutationOperationKind::FinishTurn,
    )
    .unwrap();
    let key = id.storage_key();
    let intent = format!("sha256:{}", "a".repeat(64));
    let effect_digest = format!("sha256:{}", "b".repeat(64));
    let tx_digest = format!("sha256:{}", "d".repeat(64));
    let receipt = MemoryMutationReceipt::new(
        id.clone(),
        &intent,
        &effect_digest,
        &tx_digest,
        MemoryMutationEffect::Changed,
        1,
        10,
    )
    .unwrap();
    let audit = MemoryMutationAuditRecord::new(
        id.clone(),
        &intent,
        &effect_digest,
        &tx_digest,
        MemoryMutationEffect::Changed,
        1,
        "actor-mor",
        10,
    )
    .unwrap();
    let bad_audit = MemoryMutationAuditRecord::new(
        id.clone(),
        &intent,
        format!("sha256:{}", "c".repeat(64)),
        &tx_digest,
        MemoryMutationEffect::Changed,
        1,
        "actor-mor",
        10,
    )
    .unwrap();

    let receipt_val = serde_json::to_value(&receipt).unwrap();
    let audit_val = serde_json::to_value(&audit).unwrap();
    let bad_audit_val = serde_json::to_value(&bad_audit).unwrap();

    // 1. Half-pair (receipt without audit) rejected.
    let half_req = StoreTransactionRequest::new(
        "tx-mor-half",
        Vec::new(),
        vec![StoreEngineMutation::PutJson {
            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
            key: key.clone(),
            value: receipt_val.clone(),
        }],
        None,
    );
    assert_eq!(
        platform
            .engine
            .commit_transaction_admitted(&half_req, &admission)
            .unwrap_err()
            .stage(),
        "memory_mutation_operation_pair_invalid"
    );

    // 2. Mismatched receipt/audit rejected.
    let mismatch_req = StoreTransactionRequest::new(
        "tx-mor-mismatch",
        Vec::new(),
        vec![
            StoreEngineMutation::PutJson {
                namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                key: key.clone(),
                value: receipt_val.clone(),
            },
            StoreEngineMutation::PutJson {
                namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.into(),
                key: key.clone(),
                value: bad_audit_val.clone(),
            },
        ],
        None,
    );
    assert_eq!(
        platform
            .engine
            .commit_transaction_admitted(&mismatch_req, &admission)
            .unwrap_err()
            .stage(),
        "memory_mutation_operation_pair_invalid"
    );

    // 3. Valid pair commits (even with governed_batch: None, as in v32 transcript ops).
    let valid_req = StoreTransactionRequest::new(
        "tx-mor-valid",
        Vec::new(),
        vec![
            StoreEngineMutation::PutJson {
                namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                key: key.clone(),
                value: receipt_val.clone(),
            },
            StoreEngineMutation::PutJson {
                namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.into(),
                key: key.clone(),
                value: audit_val,
            },
        ],
        None,
    );
    platform
        .engine
        .commit_transaction_admitted(&valid_req, &admission)
        .unwrap();

    // 4. Overwrite of committed MOR pair rejected.
    assert_eq!(
        platform
            .engine
            .commit_transaction_admitted(&valid_req, &admission)
            .unwrap_err()
            .stage(),
        "memory_mutation_operation_pair_invalid"
    );

    // 5. Deletion of committed MOR record rejected.
    let del_req = StoreTransactionRequest::new(
        "tx-mor-del",
        Vec::new(),
        vec![StoreEngineMutation::DeleteJson {
            namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.into(),
            key: key.clone(),
        }],
        None,
    );
    assert_eq!(
        platform
            .engine
            .commit_transaction_admitted(&del_req, &admission)
            .unwrap_err()
            .stage(),
        "memory_mutation_operation_pair_invalid"
    );

    // 6. Tampering v32 audit causes unified MOR pair reader to fail closed.
    platform
        .tamper_json_document_for_nonproduction_harness(
            MEMORY_MUTATION_AUDIT_NAMESPACE,
            &key,
            bad_audit_val,
        )
        .unwrap();
    let replay_err = platform
        .load_committed_mutation_operation_parts(&id, Some(&intent))
        .unwrap_err();
    assert_eq!(
        replay_err.stage(),
        "memory_write_transaction_repair_required"
    );
}

#[cfg(all(feature = "nonproduction-replay-harness", feature = "sqlite-store"))]
#[test]
fn three_backend_scoped_projection_tight_budget_and_read_parity_contract() {
    use crate::store_internal::perception::{
        perception_media_storage_key, project_perception_historical_authorization,
        rebuild_perception_archive_roots, PerceptionDeliveryEvidenceV1,
        PerceptionEpisodeEvidenceV1, PerceptionMediaOwnerRefV1, PerceptionSourceAuthorizationV1,
        PerceptionSourceEpisodeCountV1, PERCEPTION_EPISODE_NAMESPACE,
        PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
        PERCEPTION_MEDIA_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
    };
    use crate::store_internal::unified_transcript::{
        CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
        CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    };
    use bm_core::memory::{
        ConversationKey, PerceptionModality, PerceptionRetentionCeiling,
        PerceptionSourceDependentsRootV1, PerceptionSourceKey, PerceptionSourceKind,
        PerceptionSourceRef, PerceptionTime, TranscriptItemPayload, TranscriptItemRecord,
        TurnTerminalStatus,
    };
    use sha2::{Digest, Sha256};

    let root = std::env::temp_dir().join(format!(
        "bm-w02d-3backend-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();

    let host = ProfileId::native_dev_full().expect("profile");
    let embedded_dir = root.join("embedded_flash");
    let sqlite_path = root.join("store.db");
    let backends = vec![
        ("in_memory", StoreBackendConfig::in_memory(host).unwrap()),
        (
            "embedded_flash",
            StoreBackendConfig::embedded_persistent(&embedded_dir, ProfileId::EspStandaloneMemory)
                .unwrap(),
        ),
        (
            "sqlite",
            StoreBackendConfig::sqlite(&sqlite_path, host).unwrap(),
        ),
    ];

    let space = "space-w02d";
    let subj_a = "subject-a";
    let subj_b = "subject-b";
    let conv_key = ConversationKey::new(space, "chan", "conv-1").unwrap();
    let namespaces: Vec<String> =
        crate::store_internal::schema::store_memory_space_archive_json_namespaces()
            .map(str::to_string)
            .collect();

    let spill_base = bm_core::budget::TranscriptGovernanceBudget::for_profile(host)
        .transcript_inline_text_max_bytes;
    let old_a_len = spill_base + 512;
    let new_a_len = spill_base + 512;
    let b_len = spill_base + 256;

    let seed_v32_turn =
        |target: &StorePlatform, subject: &str, turn_id: &str, fill_char: char, byte_len: usize| {
            let budget = bm_core::budget::TranscriptGovernanceBudget::for_profile(host);
            target
                .v32_create_conversation(
                    subject,
                    &crate::CreateConversationIntent {
                        key: conv_key.clone(),
                        title: Some("w02d".into()),
                        external_thread_id: None,
                        now_secs: 100,
                    },
                    None,
                )
                .unwrap();
            let text: String = std::iter::repeat_n(fill_char, byte_len).collect();
            target
                .v32_begin_turn(
                    subject,
                    &crate::BeginTurnIntent {
                        key: conv_key.clone(),
                        turn_id: turn_id.into(),
                        initial_items: vec![crate::TranscriptItemInput::UserMessage {
                            text,
                            attachments: Vec::new(),
                            steering: false,
                            observed_at: 100,
                            reply_to_item_id: None,
                            actor: None,
                            external_content: false,
                        }],
                        stale_open_turn_policy: crate::StaleOpenTurnPolicy::Reject,
                        parent_turn_id: None,
                        supersedes_turn_id: None,
                        actor: None,
                        source: bm_core::memory::MemoryTurnSource {
                            ingress: bm_core::memory::IngressKind::User,
                            channel: "chan".into(),
                            provider: Some("native".into()),
                            protocol: bm_core::memory::MemoryTurnProtocol::Native,
                            endpoint: None,
                            model_alias: None,
                            model_resolved: None,
                            request_id: Some("req-w02d".into()),
                            client_conversation_hint: None,
                        },
                        mounted_relationship_id: None,
                        host_refs: Vec::new(),
                        now_secs: 100,
                    },
                    &budget,
                )
                .unwrap();
            target
                .v32_finish_turn(
                    subject,
                    &crate::FinishTurnIntent {
                        key: conv_key.clone(),
                        turn_id: turn_id.into(),
                        terminal_status: TurnTerminalStatus::Completed,
                        execution_observation: None,
                        learning_input: None,
                        selection_receipt_id: None,
                        now_secs: 101,
                    },
                    &budget,
                )
                .unwrap();
        };

    let tmp_extra =
        StorePlatform::open_in_memory(StoreBackendConfig::in_memory(host).unwrap()).unwrap();
    seed_v32_turn(&tmp_extra, subj_a, "turn-new", 'N', new_a_len);
    let new_a_docs = tmp_extra
        .engine
        .read_scoped_projection_with_transcript_blobs(
            &StoreScopedProjectionRequest {
                scope: StoreScopedProjectionScope::subject(space, subj_a).unwrap(),
                json_namespaces: namespaces.clone(),
                include_events: false,
            },
            tmp_extra.capacity(),
            false,
        )
        .unwrap()
        .projection
        .json_docs;

    for (name, cfg) in backends {
        let platform = StorePlatform::open(cfg.clone()).unwrap();
        let scope_a = StoreScopedProjectionScope::subject(space, subj_a).unwrap();
        let scope_b = StoreScopedProjectionScope::subject(space, subj_b).unwrap();

        seed_v32_turn(&platform, subj_a, "turn-old", 'A', old_a_len);
        seed_v32_turn(&platform, subj_b, "turn-b", 'B', b_len);

        let proj_a = platform
            .engine
            .read_scoped_projection_with_transcript_blobs(
                &StoreScopedProjectionRequest {
                    scope: scope_a.clone(),
                    json_namespaces: namespaces.clone(),
                    include_events: false,
                },
                platform.capacity(),
                false,
            )
            .unwrap();
        assert_eq!(
            proj_a.blobs.len(),
            1,
            "{name} expected 1 blob for subject A"
        );
        let old_a_docs = proj_a.projection.json_docs;
        let old_a_blob = proj_a.blobs.into_iter().next().unwrap();

        let proj_b = platform
            .engine
            .read_scoped_projection_with_transcript_blobs(
                &StoreScopedProjectionRequest {
                    scope: scope_b.clone(),
                    json_namespaces: namespaces.clone(),
                    include_events: false,
                },
                platform.capacity(),
                false,
            )
            .unwrap();
        assert_eq!(
            proj_b.blobs.len(),
            1,
            "{name} expected 1 blob for subject B"
        );
        let b_blob = proj_b.blobs.into_iter().next().unwrap();

        // 1. Tight-budget replacement: blob_max_bytes == exact post-replacement sum (b + old_a).
        //    Double-billing old_a + incoming old_a would exceed blob_max_bytes and fail!
        let mut tight_cap = platform.capacity();
        tight_cap.blob_max_bytes = b_len + old_a_len;
        let tight_adm = StoreTransactionAdmission::for_nonproduction_harness(
            tight_cap,
            platform.engine.admission_authority(),
        );
        let mut replace_a = StoreScopedProjectionReplaceRequest {
            scope: scope_a.clone(),
            json_namespaces: namespaces.clone(),
            json_docs: old_a_docs.clone(),
            events: Vec::new(),
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        platform
            .bind_scoped_source_closure(&mut replace_a, tight_cap, 101)
            .unwrap();
        platform
            .engine
            .replace_scoped_projection_with_visual_media(
                &replace_a,
                std::slice::from_ref(&old_a_blob),
                &tight_adm,
            )
            .unwrap_or_else(|e| panic!("{name} tight-budget transcript blob replace failed: {e}"));

        // One byte below ceiling MUST reject cleanly!
        let mut too_tight_cap = platform.capacity();
        too_tight_cap.blob_max_bytes = b_len + old_a_len - 1;
        let too_tight_adm = StoreTransactionAdmission::for_nonproduction_harness(
            too_tight_cap,
            platform.engine.admission_authority(),
        );
        assert!(
            platform
                .engine
                .replace_scoped_projection_with_visual_media(
                    &replace_a,
                    std::slice::from_ref(&old_a_blob),
                    &too_tight_adm,
                )
                .is_err(),
            "{name} must reject 1 byte below combined blob ceiling"
        );

        assert_eq!(
            platform
                .engine
                .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &old_a_blob.key)
                .unwrap()
                .as_deref(),
            Some(old_a_blob.value.as_slice()),
            "{name} missing transcript blob after tight-budget replace"
        );

        // 2. Out-of-scope blob collision (adding a second settled turn pointing to subject B's blob) rolls back cleanly.
        let mut collide_docs = old_a_docs.clone();
        for doc in &new_a_docs {
            if doc.namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
                collide_docs.push(doc.clone());
            } else if doc.namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
                let mut extra_doc = doc.clone();
                let mut item: TranscriptItemRecord =
                    serde_json::from_value(extra_doc.value.clone()).unwrap();
                if let TranscriptItemPayload::UserMessage(ref mut body) = item.payload {
                    if let bm_core::memory::TextBodyRef::BlobBacked {
                        ref mut blob_key,
                        ref mut byte_len,
                        ref mut sha256,
                        ..
                    } = body.text
                    {
                        *blob_key = b_blob.key.clone();
                        *byte_len = b_len as u64;
                        *sha256 = format!("{:x}", Sha256::digest(&b_blob.value));
                    }
                }
                extra_doc.value = serde_json::to_value(&item).unwrap();
                collide_docs.push(extra_doc);
            }
        }
        let mut collide_req = StoreScopedProjectionReplaceRequest {
            scope: scope_a.clone(),
            json_namespaces: namespaces.clone(),
            json_docs: collide_docs,
            events: Vec::new(),
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        platform
            .bind_scoped_source_closure(&mut collide_req, platform.capacity(), 102)
            .unwrap();
        let adm = platform.current_store_transaction_admission().unwrap();
        let collide_err = platform
            .engine
            .replace_scoped_projection_with_visual_media(
                &collide_req,
                &[old_a_blob.clone(), b_blob.clone()],
                &adm,
            )
            .expect_err(&format!("{name} must reject out-of-scope blob collision"));
        assert_eq!(collide_err.stage(), "store_scoped_transcript_blob");
        assert_eq!(
            platform
                .engine
                .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &old_a_blob.key)
                .unwrap()
                .as_deref(),
            Some(old_a_blob.value.as_slice()),
            "{name} collision must leave subject A untouched"
        );

        // 2b. Corrupted transcript blob bytes (same length, bad SHA-256) and plain scoped
        // replace dropping existing transcript blobs must both fail closed.
        let mut corrupt_blob = old_a_blob.clone();
        corrupt_blob.value[0] ^= 0xff;
        let mut corrupt_req = StoreScopedProjectionReplaceRequest {
            scope: scope_a.clone(),
            json_namespaces: namespaces.clone(),
            json_docs: old_a_docs.clone(),
            events: Vec::new(),
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        platform
            .bind_scoped_source_closure(&mut corrupt_req, platform.capacity(), 102)
            .unwrap();
        let adm = platform.current_store_transaction_admission().unwrap();
        let corrupt_err = platform
            .engine
            .replace_scoped_projection_with_visual_media(&corrupt_req, &[corrupt_blob], &adm)
            .expect_err(&format!(
                "{name} must reject corrupted transcript blob bytes"
            ));
        assert_eq!(corrupt_err.stage(), "store_scoped_transcript_blob");

        let mut inline_replacement_docs = old_a_docs.clone();
        for doc in &mut inline_replacement_docs {
            if doc.namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
                let mut item: TranscriptItemRecord =
                    serde_json::from_value(doc.value.clone()).unwrap();
                if let TranscriptItemPayload::UserMessage(ref mut body) = item.payload {
                    body.text = TextBodyRef::Inline {
                        text: "inline replacement".into(),
                    };
                }
                doc.value = serde_json::to_value(&item).unwrap();
            }
        }
        let plain_tx_namespaces = vec![
            CONVERSATION_META_NAMESPACE.to_string(),
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
        ];
        let mut plain_drop_req = StoreScopedProjectionReplaceRequest {
            scope: scope_a.clone(),
            json_namespaces: plain_tx_namespaces,
            json_docs: inline_replacement_docs,
            events: Vec::new(),
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        platform
            .bind_scoped_source_closure(&mut plain_drop_req, platform.capacity(), 102)
            .unwrap();
        let adm = platform.current_store_transaction_admission().unwrap();
        let plain_err = platform
            .engine
            .replace_scoped_projection(&plain_drop_req, &adm)
            .expect_err(&format!(
                "{name} plain scoped replace must reject dropping transcript blobs"
            ));
        assert_eq!(plain_err.stage(), "store_scoped_transcript_blob");

        // 3. Read-phase parity across all 3 backends.
        let read_req = StoreScopedProjectionRequest {
            scope: scope_a.clone(),
            json_namespaces: namespaces.clone(),
            include_events: false,
        };
        let visual_only = platform
            .engine
            .read_scoped_projection_with_visual_media(&read_req, platform.capacity())
            .unwrap();
        assert!(
            visual_only.blobs.is_empty(),
            "{name} visual-only read must not return transcript blobs"
        );
        let with_tx = platform
            .engine
            .read_scoped_projection_with_transcript_blobs(&read_req, platform.capacity(), false)
            .unwrap();
        assert_eq!(with_tx.blobs.len(), 1, "{name} missing transcript blob");
        assert_eq!(with_tx.blobs[0], old_a_blob);

        // 4. Combined read-phase blob_max_bytes ceiling (no 2 * blob_max_bytes loophole).
        let vis_bytes = vec![0x55u8; 1024];
        let vis_sha = format!("sha256:{:x}", Sha256::digest(&vis_bytes));
        let mut episode = PerceptionEpisodeEvidenceV1 {
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: space.into(),
            subject_id: subj_a.into(),
            relationship_id: None,
            source: PerceptionSourceKey {
                subject_incarnation: 1,
                host_id: "host".into(),
                device_id: Some("device".into()),
                source_id: "camera".into(),
                source_generation: 1,
            },
            revoke_epoch: 1,
            authorization_generation: 1,
            episode_id: "ep-w02d-1".into(),
            input_id: "input-1".into(),
            modality: PerceptionModality::Visual,
            source_kind: PerceptionSourceKind::HostVisualObservation,
            origin_ref: PerceptionSourceRef::Sensor {
                sensor_id: "camera".into(),
            },
            time: PerceptionTime {
                observed_at_unix_ms: Some(1),
                presented_at_unix_ms: 2,
            },
            retention_ceiling: PerceptionRetentionCeiling::DurableMedia,
            audio_free_video_sha256: None,
            observation: None,
            delivery: Some(PerceptionDeliveryEvidenceV1 {
                input_id: "input-1".into(),
                packet_id: "packet-1".into(),
                turn_id: "turn-old".into(),
                final_request_sha256: format!("sha256:{}", "a".repeat(64)),
                sent_media_sha256: format!("sha256:{}", "b".repeat(64)),
                receipt_sha256: format!("sha256:{}", "c".repeat(64)),
            }),
            media: None,
        };
        episode.observation = Some(bm_core::memory::VisualObservation {
            input_id: episode.input_id.clone(),
            source_key: episode.source.clone(),
            scope: bm_core::memory::PerceptionScope {
                memory_space_id: space.into(),
                subject_id: subj_a.into(),
                relationship_id: None,
                session_id: "sess-1".into(),
                turn_id: Some("turn-old".into()),
                step_id: None,
            },
            revoke_epoch: episode.revoke_epoch,
            observed_at_unix_ms: episode.time.observed_at_unix_ms,
            text: "w02d visual test".into(),
            search_terms: Vec::new(),
            uncertainty: bm_core::memory::VisualObservationUncertainty::Low,
            classification: bm_core::memory::VisualClassification {
                subject_attribution: bm_core::memory::SubjectAttribution::ContextualCurrentUser,
                attribution_confidence: bm_core::memory::AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: bm_core::memory::VisualSensitivity::Ordinary,
                minor_present: false,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["interaction".into()],
                conflicting_evidence: false,
            },
            evidence_origin: bm_core::memory::VisualEvidenceOrigin::HostAttestedReply {
                delivery_receipt_digest: format!("sha256:{}", "c".repeat(64)),
                reply_digest: format!("sha256:{}", "d".repeat(64)),
            },
        });
        let ep_key = episode.key().unwrap();
        let vis_key = perception_media_storage_key(&ep_key);
        episode.media = Some(PerceptionMediaOwnerRefV1 {
            key: vis_key.clone(),
            sha256: vis_sha,
            mime: "image/jpeg".into(),
            byte_len: vis_bytes.len(),
        });
        let mut combined_docs = old_a_docs.clone();
        let dep_root =
            PerceptionSourceDependentsRootV1::new(episode.source_ref().unwrap(), Vec::new())
                .unwrap();
        let auth = PerceptionSourceAuthorizationV1 {
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: episode.memory_space_id.clone(),
            subject_id: episode.subject_id.clone(),
            relationship_id: episode.relationship_id.clone(),
            source: episode.source.clone(),
            source_kind: episode.source_kind,
            revoke_epoch: episode.revoke_epoch,
            authorization_generation: episode.authorization_generation,
            retention_ceiling: episode.retention_ceiling,
            user_consent_attested: true,
            policy_manifest_revision: 0,
            policy_manifest_digest: None,
            updated_at_unix_secs: 1,
        };
        let historical = project_perception_historical_authorization(&episode, &auth).unwrap();
        combined_docs.push(StoreSnapshotJsonDoc {
            namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
            key: ep_key.clone(),
            value: serde_json::to_value(&episode).unwrap(),
        });
        combined_docs.push(StoreSnapshotJsonDoc {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: ep_key.clone(),
            value: serde_json::to_value(&dep_root).unwrap(),
        });
        let ep_count = PerceptionSourceEpisodeCountV1 {
            subject_incarnation: episode.source.subject_incarnation,
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: episode.memory_space_id.clone(),
            subject_id: episode.subject_id.clone(),
            relationship_id: episode.relationship_id.clone(),
            host_id: episode.source.host_id.clone(),
            device_id: episode.source.device_id.clone(),
            source_id: episode.source.source_id.clone(),
            revision: 1,
            active_count: 1,
        };
        combined_docs.push(StoreSnapshotJsonDoc {
            namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key: ep_key,
            value: serde_json::to_value(&historical).unwrap(),
        });
        combined_docs.push(StoreSnapshotJsonDoc {
            namespace: PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
            key: ep_count.key().unwrap(),
            value: serde_json::to_value(&ep_count).unwrap(),
        });
        let mut combined_snap = StoreSnapshot::new(
            platform.schema_manifest.clone(),
            combined_docs,
            Vec::new(),
            Vec::new(),
        );
        rebuild_perception_archive_roots(&mut combined_snap).unwrap();
        let combined_docs = combined_snap.json_docs;
        let vis_blob = StoreSnapshotBlob {
            namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
            key: vis_key,
            value: vis_bytes,
        };
        let mut add_vis = StoreScopedProjectionReplaceRequest {
            scope: scope_a.clone(),
            json_namespaces: namespaces.clone(),
            json_docs: combined_docs,
            events: Vec::new(),
            preserve_protected_owner_state: true,
            source_closure: None,
        };
        platform
            .bind_scoped_source_closure(&mut add_vis, platform.capacity(), 103)
            .unwrap();
        let adm = platform.current_store_transaction_admission().unwrap();
        platform
            .engine
            .replace_scoped_projection_with_visual_media(
                &add_vis,
                &[old_a_blob.clone(), vis_blob],
                &adm,
            )
            .unwrap_or_else(|e| panic!("{name} combined visual+tx seed failed: {e}"));

        // Each blob individually <= old_a_len, combined (old_a_len + 1024) > old_a_len: MUST reject!
        let mut cap_single = platform.capacity();
        cap_single.blob_max_bytes = old_a_len;
        let combined_err = platform
            .engine
            .read_scoped_projection_with_transcript_blobs(&read_req, cap_single, true)
            .expect_err(&format!(
                "{name} must enforce combined blob_max_bytes ceiling"
            ));
        assert_eq!(combined_err.stage(), "store_scoped_visual_media");

        // At exact combined sum: MUST succeed and return both blobs!
        let mut cap_both = platform.capacity();
        cap_both.blob_max_bytes = old_a_len + 1024;
        let combined_ok = platform
            .engine
            .read_scoped_projection_with_transcript_blobs(&read_req, cap_both, true)
            .unwrap_or_else(|e| panic!("{name} exact combined budget read failed: {e}"));
        assert_eq!(combined_ok.blobs.len(), 2, "{name} expected both blobs");

        // Embedded Flash reopen durability check!
        if name == "embedded_flash" {
            drop(platform);
            let reopened = StorePlatform::open(cfg).unwrap();
            let after_reopen = reopened
                .engine
                .read_scoped_projection_with_transcript_blobs(&read_req, cap_both, true)
                .unwrap();
            assert_eq!(after_reopen.blobs.len(), 2);
            assert_eq!(
                reopened
                    .engine
                    .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &old_a_blob.key)
                    .unwrap()
                    .as_deref(),
                Some(old_a_blob.value.as_slice())
            );
        }
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stale_transaction_read_set_rejects_post_new_mor_overwrite_mutation() {
    use bm_core::memory::{
        MemoryMutationAuditRecord, MemoryMutationEffect, MemoryMutationOperationIdentity,
        MemoryMutationOperationKind, MemoryMutationReceipt, MEMORY_MUTATION_AUDIT_NAMESPACE,
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
    };

    let config =
        StoreBackendConfig::in_memory(ProfileId::native_dev_full().expect("profile")).unwrap();
    let platform = StorePlatform::open_in_memory(config).unwrap();
    let admission = platform.current_store_transaction_admission().unwrap();

    let id = MemoryMutationOperationIdentity::new(
        "op-w0-2-stale-read-set-1",
        "space-mor",
        "subject-mor",
        "actor-mor",
        MemoryMutationOperationKind::FinishTurn,
    )
    .unwrap();
    let key = id.storage_key();
    let intent = format!("sha256:{}", "a".repeat(64));
    let effect_digest = format!("sha256:{}", "b".repeat(64));
    let tx_digest = format!("sha256:{}", "d".repeat(64));
    let receipt = MemoryMutationReceipt::new(
        id.clone(),
        &intent,
        &effect_digest,
        &tx_digest,
        MemoryMutationEffect::Changed,
        1,
        10,
    )
    .unwrap();
    let audit = MemoryMutationAuditRecord::new(
        id.clone(),
        &intent,
        &effect_digest,
        &tx_digest,
        MemoryMutationEffect::Changed,
        1,
        "actor-mor",
        10,
    )
    .unwrap();
    let receipt_val = serde_json::to_value(&receipt).unwrap();
    let audit_val = serde_json::to_value(&audit).unwrap();

    let commit_req = StoreTransactionRequest::new(
        "tx-mor-seed",
        Vec::new(),
        vec![
            StoreEngineMutation::PutJson {
                namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                key: key.clone(),
                value: receipt_val.clone(),
            },
            StoreEngineMutation::PutJson {
                namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.into(),
                key: key.clone(),
                value: audit_val.clone(),
            },
        ],
        None,
    );
    platform
        .engine
        .commit_transaction_admitted(&commit_req, &admission)
        .unwrap();

    // Mutate `pub mutations` AFTER `StoreTransactionRequest::new(...)` so `read_set`
    // is stale and omits the existing MOR keys. Engine MUST fail closed.
    let forged_effect = format!("sha256:{}", "e".repeat(64));
    let forged_receipt = MemoryMutationReceipt::new(
        id.clone(),
        &intent,
        &forged_effect,
        &tx_digest,
        MemoryMutationEffect::Changed,
        1,
        20,
    )
    .unwrap();
    let forged_audit = MemoryMutationAuditRecord::new(
        id,
        &intent,
        &forged_effect,
        &tx_digest,
        MemoryMutationEffect::Changed,
        1,
        "actor-mor",
        20,
    )
    .unwrap();
    let mut attack_req = StoreTransactionRequest::new("tx-mor-stale-attack", vec![], vec![], None);
    attack_req.mutations.push(StoreEngineMutation::PutJson {
        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
        key: key.clone(),
        value: serde_json::to_value(&forged_receipt).unwrap(),
    });
    attack_req.mutations.push(StoreEngineMutation::PutJson {
        namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.into(),
        key: key.clone(),
        value: serde_json::to_value(&forged_audit).unwrap(),
    });
    let err = platform
        .engine
        .commit_transaction_admitted(&attack_req, &admission)
        .expect_err("stale read_set post-new MOR overwrite must fail closed");
    assert_eq!(err.stage(), "memory_write_transaction_preflight_failed");
    assert!(
        err.to_string().contains("transaction_read_set_stale"),
        "unexpected error: {err}"
    );
    assert_eq!(
        platform
            .engine
            .get_json_value(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)
            .unwrap(),
        Some(receipt_val)
    );
    assert_eq!(
        platform
            .engine
            .get_json_value(MEMORY_MUTATION_AUDIT_NAMESPACE, &key)
            .unwrap(),
        Some(audit_val)
    );
}
