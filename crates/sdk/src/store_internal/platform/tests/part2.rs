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

#[test]
fn file_store_reopen_replays_persisted_mutation_operation_receipt() {
    let store_dir = SyntheticStoreDir::create("file-reopen");
    let config = StoreBackendConfig::file(&store_dir.0, native_production_profile())
        .unwrap()
        .with_fsync(false);
    let identity = MemoryMutationOperationIdentity::new(
        "operation-file-reopen",
        "memory-space-main",
        "subject-main",
        "actor-main",
        MemoryMutationOperationKind::Write,
    )
    .unwrap();
    let intent_digest = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let now = current_unix_secs();

    let committed_receipt = {
        let platform = StorePlatform::open(config.clone()).expect("first file store open");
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
                key: "order".to_string(),
                value: serde_json::json!(["persisted-operation-effect"]),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "skill_meta".to_string(),
                record_key: "order".to_string(),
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
            .expect("commit file operation");
        let StoreMutationOperationOutcome::Committed { receipt, .. } = outcome else {
            panic!("first file operation must commit")
        };
        receipt
    };

    let reopened = StorePlatform::open(config).expect("reopen file store");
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
        .expect("replay reopened file operation");
    let StoreMutationOperationOutcome::Replayed { receipt } = replay else {
        panic!("reopened file operation must replay")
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
            .contains("operation-file-reopen"),
        "durable operation records must not persist the raw caller operation id"
    );
    assert_eq!(
        reopened
            .json_get::<serde_json::Value>("skill_meta", "order")
            .unwrap(),
        Some(serde_json::json!(["persisted-operation-effect"]))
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
fn canonical_session_backfill_never_adopts_another_subject_owner() {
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
            mounted_relationship_id: None,
            now_secs: 101,
        };
        let positive =
            commit_canonical_turn_delta_with_transcript(&a, &a, "space-a", &delta, options())
                .expect("subject a positive");
        assert!(positive.session_commit.committed);
        assert!(
            positive
                .transcript_commit
                .expect("positive transcript")
                .committed
        );
        let before = a
            .export_store_snapshot()
            .expect("before cross-subject attempt");
        let b = scoped("subject-b");
        delta.subject = "subject-b".into();
        delta.turn_id = "turn-b".into();
        commit_canonical_turn_delta_with_transcript(&b, &b, "space-a", &delta, options())
            .expect_err(
            "same-chat dedupe cannot promote another subject's Session evidence into Transcript",
        );
        let after = b
            .export_store_snapshot()
            .expect("after cross-subject rejection");
        assert_eq!(
            after.state_fingerprint(),
            before.state_fingerprint(),
            "{backend}: cross-subject backfill state"
        );
        assert_eq!(
            after.event_fingerprint(),
            before.event_fingerprint(),
            "{backend}: cross-subject backfill events"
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
        SessionStore::append(&platform, "chat-a", "user", "positive existing session")
            .unwrap_or_else(|error| panic!("{backend}: session positive: {error}"));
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
            session_chat_id: "chat-a".into(),
            session_before: SessionStore::load_recent(&platform, "chat-a", usize::MAX)
                .expect("capture exact session"),
            session_append: racing_record
                .input_messages
                .iter()
                .chain(
                    racing_record
                        .assistant_messages
                        .iter()
                        .map(|item| &item.message),
                )
                .map(|message| {
                    SessionMessage::new(
                        &message.message_id,
                        &message.role,
                        &message.content,
                        message.observed_at,
                        message.created_at,
                        &message.actor.speaker_id,
                        &message.actor.speaker_kind,
                    )
                })
                .collect(),
            transcript: TranscriptAppendIntent {
                record: racing_record,
                conversation_alias: None,
            },
        };
        racing_intent
            .validate()
            .expect("valid pending intent before competing write");
        SessionStore::append(&platform, "chat-a", "user", "competing session append wins")
            .expect("real competing session write");
        let competed = platform.export_store_snapshot().expect("competed snapshot");
        let error = platform
            .append_canonical_turn_intent(&racing_intent)
            .expect_err("stale exact session cannot commit any part of the new turn");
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
        if backend == "file" || backend == "sqlite" {
            let config = platform.config.clone();
            drop(platform);
            let reopened = StorePlatform::open_with_nonproduction_probe(
                config,
                probe as Arc<dyn RuntimeResourceProbe>,
            )
            .expect("atomic intake reopen");
            assert_eq!(
                SessionStore::message_count(&reopened, "chat-a").expect("session count"),
                4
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
        if backend == "file" || backend == "sqlite" {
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
        platform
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
        assert!(error
            .to_string()
            .contains("current exact runtime authority"));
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
        let fresh = platform
            .current_store_transaction_admission()
            .expect("readmit contracted budget");
        platform
            .engine
            .commit_transaction_admitted(&admission_write_request(name), &fresh)
            .expect("replanned write under the contracted budget must commit");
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
    validate_recall_index_mutation_closure(&batch, read_before, |_, _| Ok(None)).unwrap();

    let mut missing_old = batch.clone();
    missing_old.mutations.retain(|mutation| {
        !matches!(mutation,
        StoreMutation::PutJson { namespace, key, .. }
            if namespace == TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE && key == &old_root.physical_key)
    });
    assert!(
        validate_recall_index_mutation_closure(&missing_old, read_before, |_, _| Ok(None)).is_err()
    );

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
    assert!(validate_recall_index_mutation_closure(&wrong, read_before, |_, _| Ok(None)).is_err());
}
