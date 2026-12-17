use super::*;

#[test]
fn snapshot_post_image_rejects_raw_deleted_owner_with_retained_text() {
    let record = snapshot_deleted_record();
    let (mut header, _, _) = bm_core::memory::canonical_turn_to_v33_records(
        &record,
        record.sequence,
        1,
        &bm_core::budget::TranscriptGovernanceBudget::for_profile(
            bm_core::feature_gate::ProfileId::DesktopMacosEmbeddedSdk,
        ),
    )
    .unwrap();
    if let Some(summary) = header.settled_summary.as_mut() {
        summary.tool_observations.push(ToolObservationDigest {
            observation_id: "obs-leaked".into(),
            call_id: "call-leaked".into(),
            tool_name: "tool".into(),
            summary: "retained private text".into(),
            external_content: false,
        });
    }
    let mut image = BTreeMap::new();
    image.insert(
        (
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            header.storage_key(),
        ),
        serde_json::to_value(&header).unwrap(),
    );
    assert_eq!(
        validate_transcript_query_snapshot_closure(&image)
            .unwrap_err()
            .stage(),
        "conversation_transcript_header"
    );
}

#[test]
fn snapshot_post_image_rejects_raw_deleted_aux_attr() {
    use bm_core::memory::*;
    let record = snapshot_deleted_record();
    let key = record.key.clone();
    let (header, _, _) = bm_core::memory::canonical_turn_to_v33_records(
        &record,
        record.sequence,
        1,
        &bm_core::budget::TranscriptGovernanceBudget::for_profile(
            bm_core::feature_gate::ProfileId::DesktopMacosEmbeddedSdk,
        ),
    )
    .unwrap();
    let mut image = BTreeMap::new();
    image.insert(
        (
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            header.storage_key(),
        ),
        serde_json::to_value(&header).unwrap(),
    );
    let attr_key = format!(
        "{}orphan",
        transcript_attr_storage_key_prefix(&key, &record.subject)
    );
    let attr_value = serde_json::json!({"private": "retained private text"});
    let attr_address = RecallIndexAddress::json(
        "conversation_transcript_attr",
        &attr_key,
        1,
        11,
        &attr_value,
    )
    .unwrap();
    let aux = ConversationTranscriptAuxManifest::build(
        1,
        &key.memory_space_id,
        &record.subject,
        &key.channel_id,
        &key.conversation_id,
        &record.turn_id,
        vec![attr_address],
    )
    .unwrap();
    image.insert(
        (
            ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
            aux.physical_key.clone(),
        ),
        serde_json::to_value(aux).unwrap(),
    );
    assert_eq!(
        validate_transcript_query_snapshot_closure(&image)
            .unwrap_err()
            .stage(),
        "conversation_transcript_raw_deleted_closure"
    );
    image.retain(|(namespace, _), _| namespace != ConversationTranscriptAuxManifest::NAMESPACE);
    let attr = snapshot_attr(&record);
    let attr_key = transcript_attr_storage_key(&key, &record.subject, &attr);
    let value = serde_json::to_value(&attr).unwrap();
    let member = RecallIndexAddress::json(
        "conversation_transcript_attr",
        &attr_key,
        1,
        attr.updated_at,
        &value,
    )
    .unwrap();
    let indexed = ConversationTranscriptAuxManifest::build(
        1,
        &key.memory_space_id,
        &record.subject,
        &key.channel_id,
        &key.conversation_id,
        &record.turn_id,
        vec![member],
    )
    .unwrap();
    image.insert(
        ("conversation_transcript_attr".to_string(), attr_key),
        value,
    );
    assert!(validate_transcript_query_snapshot_closure(&image)
        .unwrap_err()
        .to_string()
        .contains("missing_transcript_aux_membership"));
    image.insert(
        (
            ConversationTranscriptAuxManifest::NAMESPACE.into(),
            indexed.physical_key.clone(),
        ),
        serde_json::to_value(indexed).unwrap(),
    );
    assert_eq!(
        validate_transcript_query_snapshot_closure(&image)
            .unwrap_err()
            .stage(),
        "conversation_transcript_raw_deleted_closure"
    );
}

#[test]
fn snapshot_rejects_noncanonical_or_orphan_transcript_attr_owner() {
    let delta = snapshot_source_delta();
    let key = ConversationKey::from_delta("space-a", &delta).unwrap();
    let record = TranscriptTurnRecord::from_delta(&key, 1, &delta, Vec::new(), 10).unwrap();
    let attr = snapshot_attr(&record);
    let (header, _, _) = bm_core::memory::canonical_turn_to_v33_records(
        &record,
        record.sequence,
        1,
        &bm_core::budget::TranscriptGovernanceBudget::for_profile(
            bm_core::feature_gate::ProfileId::DesktopMacosEmbeddedSdk,
        ),
    )
    .unwrap();
    let mut image = BTreeMap::new();
    image.insert(
        (
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            header.storage_key(),
        ),
        serde_json::to_value(&header).unwrap(),
    );
    image.insert(
        (
            "conversation_transcript_attr".to_string(),
            "opaqueattr__orphan".to_string(),
        ),
        serde_json::to_value(&attr).unwrap(),
    );
    let error = validate_transcript_query_snapshot_closure(&image).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("transcript attr storage key or aux membership"),
        "{error}"
    );
    image.remove(&(
        "conversation_transcript_attr".to_string(),
        "opaqueattr__orphan".to_string(),
    ));
    image.insert(
        (
            "conversation_transcript_attr".to_string(),
            transcript_attr_storage_key(&record.key, &record.subject, &attr),
        ),
        serde_json::to_value(attr).unwrap(),
    );
    let error = validate_transcript_query_snapshot_closure(&image).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("missing_transcript_aux_membership"),
        "{error}"
    );
}

#[test]
#[cfg(feature = "sqlite-store")]
fn pfi2_producer_control_backend_consistency_and_persistent_reopen() {
    use crate::store_internal::procedural_feedback::control_procedural_producer;
    use crate::store_internal::schema::{
        PROCEDURAL_PRODUCER_BINDING_NAMESPACE as MATERIAL,
        PROCEDURAL_PRODUCER_HEAD_NAMESPACE as HEAD,
    };
    use bm_core::memory::*;
    let root = SyntheticStoreDir::create("pfi2-producer-control");
    let profile = native_production_profile();
    let configs = [
        StoreBackendConfig::in_memory(profile).unwrap(),
        StoreBackendConfig::sqlite(root.0.join("sqlite.db"), profile).unwrap(),
    ];
    for config in configs {
        let platform = StorePlatform::open(config.clone()).unwrap();
        let image = |platform: &StorePlatform| {
            let documents = crate::store_internal::schema::store_json_namespaces()
                .flat_map(|namespace| {
                    platform
                        .engine
                        .list_json_keys(namespace)
                        .unwrap()
                        .into_iter()
                        .map(|key| {
                            let value = platform
                                .engine
                                .get_json_value(namespace, &key)
                                .unwrap()
                                .unwrap();
                            (namespace.to_owned(), key, value)
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            (documents, platform.engine.read_events().unwrap())
        };
        let now = current_unix_secs();
        let budget = platform.current_runtime_budget(now);
        let scope = StoreEventScope::new("agent-a", "owner-a", "sdk.direct", "chat-a")
            .with_memory_space("space-a")
            .with_subject("agent-a");
        let spec = ProceduralProducerSpecV1 {
            method_evaluators: Vec::new(),
            binding_id: "usage-reporter".into(),
            scope: ProceduralProducerScopeV1 {
                memory_space_id: "space-a".into(),
                mounted_subject_id: "agent-a".into(),
                channel_id: "sdk.direct".into(),
                chat_id: "chat-a".into(),
            },
            principal: ProceduralProducerPrincipalV1::LocalCapability {
                capability_id: "executor-a".into(),
            },
            source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
            claims: ProceduralProducerClaimsV1 {
                method_learning_materials: false,
                method_adoptions: false,
                method_task_evaluations: false,
                execution_facts: false,
                method_declarations: false,
                usage_feedback: true,
                source_classifications: Vec::new(),
            },
            tools: Vec::new(),
            source_config_ref: "synthetic-config".into(),
        };
        let operation = |id| {
            MemoryMutationOperationIdentity::new(
                id,
                "space-a",
                "agent-a",
                "governor-a",
                MemoryMutationOperationKind::ProceduralProducerControl,
            )
            .unwrap()
        };
        let (binding, receipt, queued_reconciliation) = control_procedural_producer(
            &platform,
            scope.clone(),
            &budget,
            operation("grant"),
            spec.clone(),
            ProceduralProducerStateV1::Active,
            None,
            now,
            &[],
        )
        .expect("first-turn producer registration");
        assert!(!queued_reconciliation);
        assert!(platform
            .read_json_namespace(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
            .unwrap()
            .is_empty());
        let index = crate::store_internal::procedural_feedback::read_scope_index(
            &platform,
            &spec.scope.scope_index_key().unwrap(),
        )
        .unwrap()
        .expect("producer root exists without a conversation alias");
        assert_eq!(index.producer_heads, vec![binding.revision_ref().unwrap()]);
        assert_eq!(receipt.identity, binding.operation_identity);
        assert!(platform
            .read_json_docs_by_keys(
                MEMORY_MUTATION_AUDIT_NAMESPACE,
                &[receipt.identity.storage_key()]
            )
            .unwrap()
            .pop()
            .is_some());
        let before = image(&platform);
        let replay = control_procedural_producer(
            &platform,
            scope.clone(),
            &budget,
            operation("grant"),
            spec.clone(),
            ProceduralProducerStateV1::Active,
            None,
            now + 1,
            &[],
        )
        .unwrap();
        assert_eq!(replay, (binding.clone(), receipt, false));
        assert_eq!(image(&platform), before);
        let key = binding.revision_ref().unwrap().material_key();
        let existing = serde_json::to_value(&binding).unwrap();
        let unauthorized = StoreTransactionRequest::new(
            "forged-producer-write",
            vec![StoreJsonPrecondition::Exact {
                namespace: MATERIAL.into(),
                key: key.clone(),
                value: existing.clone(),
            }],
            vec![StoreEngineMutation::PutJson {
                namespace: MATERIAL.into(),
                key,
                value: existing,
            }],
            None,
        );
        let admission = platform
            .store_transaction_admission_for_report(&budget)
            .unwrap();
        assert!(platform
            .engine
            .commit_transaction_admitted(&unauthorized, &admission)
            .is_err());
        assert_eq!(image(&platform), before);
        let (revoked, _, queued_reconciliation) = control_procedural_producer(
            &platform,
            scope,
            &budget,
            operation("revoke"),
            spec.clone(),
            ProceduralProducerStateV1::Revoked,
            Some(binding.revision_ref().unwrap()),
            now + 1,
            &[],
        )
        .unwrap();
        assert!(queued_reconciliation);
        let reopened = if config.backend == StoreBackendKind::InMemory {
            platform.clone()
        } else {
            drop(platform);
            StorePlatform::open(config).expect("valid revoked producer history reopens")
        };
        let head: ProceduralProducerHeadV1 = serde_json::from_value(
            reopened
                .read_json_docs_by_keys(HEAD, &[spec.binding_key().unwrap()])
                .unwrap()
                .pop()
                .unwrap()
                .value,
        )
        .unwrap();
        assert_eq!(head.current, revoked.revision_ref().unwrap());
        assert_eq!(
            head.retained_revisions,
            vec![
                binding.revision_ref().unwrap(),
                revoked.revision_ref().unwrap()
            ]
        );
    }
}

#[test]
fn governance_transaction_rejects_new_ghost_index_reference() {
    let (_, index) = governance_job_and_index(1_800_000_000);
    let before = BTreeMap::new();
    let after = BTreeMap::from([(
        (
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
            index.scope_index_key.clone(),
        ),
        serde_json::to_value(index).expect("index json"),
    )]);
    let error = validate_post_turn_governance_transaction_closure(&before, &after)
        .expect_err("new index reference without exact job post-image must fail closed");
    assert_eq!(error.stage(), "post_turn_governance_closure");
    assert!(error.to_string().contains("missing job"));
}

#[test]
fn governance_transaction_accepts_exact_job_and_index_post_image() {
    let (job, index) = governance_job_and_index(1_800_000_000);
    let before = BTreeMap::new();
    let after = BTreeMap::from([
        (
            (
                POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                job.job_id.clone(),
            ),
            serde_json::to_value(job).expect("job json"),
        ),
        (
            (
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
                index.scope_index_key.clone(),
            ),
            serde_json::to_value(index).expect("index json"),
        ),
    ]);
    validate_post_turn_governance_transaction_closure(&before, &after)
        .expect("exact job/index post-image");
}

#[test]
fn governance_transaction_rejects_index_only_job_deletion() {
    let (job, index) = governance_job_and_index(1_800_000_000);
    let mut empty_index = PostTurnGovernanceScopeIndexV4::empty(&job.identity, 1_800_000_001);
    empty_index.index_revision = index.index_revision + 1;
    empty_index.validate().expect("empty governance index");
    let address = (
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
        index.scope_index_key.clone(),
    );
    let before = BTreeMap::from([(
        address.clone(),
        serde_json::to_value(index).expect("before index"),
    )]);
    let after = BTreeMap::from([(
        address,
        serde_json::to_value(empty_index).expect("after index"),
    )]);
    let error = validate_post_turn_governance_transaction_closure(&before, &after)
        .expect_err("index-only deletion must not hide a durable job");
    assert!(error.to_string().contains("exact job deletion"));
}

#[test]
fn governance_transaction_rejects_half_deleted_binding_authority() {
    let (snapshot, index) = governance_binding_and_index(1_800_000_000);
    let snapshot_address = (
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
        snapshot.storage_key(),
    );
    let index_address = (
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE.to_string(),
        index.binding_id.clone(),
    );
    let before = BTreeMap::from([
        (
            snapshot_address.clone(),
            serde_json::to_value(&snapshot).expect("snapshot json"),
        ),
        (
            index_address.clone(),
            serde_json::to_value(&index).expect("index json"),
        ),
    ]);

    let snapshot_only_after = BTreeMap::from([(
        index_address.clone(),
        serde_json::to_value(&index).expect("retained index json"),
    )]);
    assert!(
        validate_post_turn_governance_transaction_closure(&before, &snapshot_only_after).is_err()
    );

    let index_only_after = BTreeMap::from([(
        snapshot_address,
        serde_json::to_value(snapshot).expect("retained snapshot json"),
    )]);
    assert!(validate_post_turn_governance_transaction_closure(&before, &index_only_after).is_err());

    validate_post_turn_governance_transaction_closure(&before, &BTreeMap::new())
        .expect("unreferenced binding snapshot and index delete together");
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn runtime_skill_owner_plan_uses_blob_cas_and_stale_commit_changes_nothing() {
    let platform = StorePlatform::open(
        StoreBackendConfig::in_memory(native_production_profile()).expect("store config"),
    )
    .expect("store platform");
    let stale = platform
        .plan_runtime_skill_write("owner.md", b"stale")
        .expect("stale owner plan");
    let concurrent = platform
        .plan_runtime_skill_write("owner.md", b"concurrent")
        .expect("concurrent owner plan");
    let authority = platform.runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("budget lease");
    let (mutations, preconditions, blob_preconditions) = concurrent.into_parts();
    lease
        .execute(&authority, || {
            platform.commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget(
                StoreMutationBatch {
                    transaction_id: "skill-cas-concurrent".to_string(),
                    operation: "skill.write".to_string(),
                    scope: platform.recall_scope(),
                    mutations,
                },
                &preconditions,
                &blob_preconditions,
                lease.report(),
            )
        })
        .expect("concurrent owner commit");
    let before_events = platform.read_events().expect("events before stale");
    let (mutations, preconditions, blob_preconditions) = stale.into_parts();
    let stale_lease =
        crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("stale budget lease");
    let error = stale_lease
        .execute(&authority, || {
            platform.commit_governed_memory_transaction_with_blob_preconditions_and_runtime_budget(
                StoreMutationBatch {
                    transaction_id: "skill-cas-stale".to_string(),
                    operation: "skill.write".to_string(),
                    scope: platform.recall_scope(),
                    mutations,
                },
                &preconditions,
                &blob_preconditions,
                stale_lease.report(),
            )
        })
        .expect_err("stale owner plan must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_precondition_failed"
    );
    assert_eq!(
        platform
            .engine
            .get_blob("skills", "owner.md")
            .expect("skill"),
        Some(b"concurrent".to_vec())
    );
    assert_eq!(
        platform.read_events().expect("events after stale"),
        before_events
    );
}

#[test]
fn subject_soul_full_intent_digest_binds_non_soul_owner_effects() {
    let core = "a".repeat(64);
    let first = canonical_subject_soul_full_intent_digest(
        &core,
        &[StoreMutation::PutBlob {
            namespace: "skills".to_string(),
            key: "owner.md".to_string(),
            value: b"first".to_vec(),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "skills".to_string(),
            record_key: "owner.md".to_string(),
        }],
        &[],
        &[StoreBlobPrecondition::Absent {
            namespace: "skills".to_string(),
            key: "owner.md".to_string(),
        }],
    )
    .expect("first full intent");
    let second = canonical_subject_soul_full_intent_digest(
        &core,
        &[StoreMutation::PutBlob {
            namespace: "skills".to_string(),
            key: "owner.md".to_string(),
            value: b"second".to_vec(),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "skills".to_string(),
            record_key: "owner.md".to_string(),
        }],
        &[],
        &[StoreBlobPrecondition::Absent {
            namespace: "skills".to_string(),
            key: "owner.md".to_string(),
        }],
    )
    .expect("second full intent");

    assert_ne!(first, second);
    assert_eq!(
        canonical_subject_soul_full_intent_digest(&core, &[], &[], &[]).expect("Soul-only intent"),
        core
    );
}

#[cfg(feature = "nonproduction-replay-harness")]
#[test]
fn direct_and_transaction_lifecycle_materialization_share_typed_completion_fields() {
    let profile = ProfileId::native_dev_full().expect("native dev-full profile");
    let admission = bm_core::runtime::RuntimeLifecycleEngine.admit(
        bm_core::runtime::RuntimeLifecycleOperation::Maintain,
        bm_core::runtime::RuntimeLifecycleTrigger::SdkCall,
        bm_core::runtime::RuntimeLifecycleModeInput {
            profile,
            pressure: bm_core::orchestrator::PressureLevel::Normal,
            ..bm_core::runtime::RuntimeLifecycleModeInput::default()
        },
    );
    let report = bm_core::runtime::RuntimeLifecycleReport::from_admission(admission, 10)
        .finish_success(11, true, "maintenance_completed");
    let event = bm_core::runtime::RuntimeLifecycleEvent::from_report(
        bm_core::runtime::RuntimeLifecycleEventKind::RuntimeLifecycle,
        bm_core::runtime::RuntimeLifecycleEffect::RunMaintenance,
        &report,
        11,
    )
    .with_payload("changed", "true");

    let direct =
        materialize_runtime_lifecycle_store_event(&event, RuntimeLifecycleStoreBinding::Direct)
            .expect("direct lifecycle event");
    let transaction = materialize_runtime_lifecycle_store_event(
        &event,
        RuntimeLifecycleStoreBinding::Transaction {
            operation: "write.candidates",
            transaction_id: "transaction-1",
        },
    )
    .expect("transaction lifecycle event");

    assert_eq!(
        direct.payload.get("operation").map(String::as_str),
        Some("maintain")
    );
    assert_eq!(
        transaction.payload.get("operation").map(String::as_str),
        Some("write.candidates")
    );
    assert_eq!(
        direct.payload.get("runtime_operation").map(String::as_str),
        Some("maintain")
    );
    assert_eq!(
        transaction
            .payload
            .get("runtime_operation")
            .map(String::as_str),
        Some("maintain")
    );
    for key in [
        "runtime_operation",
        "trigger",
        "disposition",
        "effect",
        "profile",
        "mode",
        "pressure",
        "reason",
        "success",
        "result",
        "result_summary",
        "error_stage",
        "changed",
    ] {
        assert_eq!(
            direct.payload.get(key),
            transaction.payload.get(key),
            "{key}"
        );
    }
    assert!(!direct.payload.contains_key("transaction_id"));
    assert_eq!(
        transaction
            .payload
            .get("transaction_id")
            .map(String::as_str),
        Some("transaction-1")
    );
}

#[test]
fn backend_conflict_busy_and_repair_stages_survive_the_production_coordinator() {
    for stage in [
        "memory_write_transaction_precondition_failed",
        "store_transaction_busy",
        "memory_write_transaction_repair_required",
    ] {
        let mapped = memory_write_transaction_commit_error(Error::config(stage, "proof"), false);
        assert_eq!(mapped.stage(), stage);
    }
}

#[test]
fn pfi2_transaction_wrappers_preserve_typed_capacity_and_busy_recovery() {
    use crate::{
        ProceduralLearningSdkError, ProceduralLearningSdkErrorDisposition as D,
        ProceduralLearningSdkOperation,
    };
    for (error, expected) in [
        (
            Error::config("store_budget_exceeded", "synthetic-private-capacity"),
            D::CapacityRejected,
        ),
        (
            Error::storage_stage(crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE),
            D::CapacityRejected,
        ),
        (
            Error::config(
                "store_consistent_read_budget_exceeded",
                "synthetic-private-read",
            ),
            D::CapacityRejected,
        ),
        (
            Error::config("store_transaction_busy", "synthetic-private-lock"),
            D::StoreCommitRejected,
        ),
        (
            Error::Io {
                stage: "file_io",
                source: std::io::Error::other("synthetic-private-io"),
            },
            D::StoreCommitRejected,
        ),
    ] {
        let wrapped = memory_write_transaction_commit_error(error, false);
        let safe = ProceduralLearningSdkError::from_owner_error(
            ProceduralLearningSdkOperation::Reconcile,
            &wrapped,
        );
        assert_eq!(safe.disposition, expected);
        assert!(!safe.to_string().contains("synthetic-private"));
    }
}

#[test]
fn subject_soul_capacity_stage_survives_the_production_coordinator() {
    for stage in ["store_budget_exceeded", "store_event_log"] {
        let mapped = memory_write_transaction_commit_error(Error::config(stage, "proof"), true);
        assert_eq!(mapped.stage(), "subject_soul_store_capacity");
        let generic = memory_write_transaction_commit_error(Error::config(stage, "proof"), false);
        assert_eq!(generic.stage(), "memory_write_transaction_preflight_failed");
    }
}

#[test]
fn pristine_subject_soul_read_reuses_the_recall_immutable_session_and_receipt() {
    let platform = StorePlatform::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).expect("store config"),
    )
    .expect("store");
    let authority = platform.runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("lease");
    let budget = lease.report().clone();
    let outcome = lease
        .execute(&authority, || {
            platform.with_recall_immutable_read_session(&budget, |context| {
                context
                    .read_verified_subject_soul(
                        "space:recall-soul",
                        "soul:recall-soul",
                        &bm_core::memory::SubjectSoulReadRequestV1 {
                            target_subject_id: "subject:recall-soul".to_string(),
                            selector: bm_core::memory::SubjectSoulReadSelectorV1::Current,
                            view: bm_core::memory::SubjectSoulReadViewV1::RuntimePrivate,
                        },
                        &budget,
                    )
                    .map_err(
                        crate::store_internal::subject_soul::SubjectSoulStoreFailure::into_store_error,
                    )
            })
        })
        .expect("one immutable recall session");
    assert_eq!(outcome.session_open_count, 1);
    assert_eq!(outcome.receipt_count, 1);
    assert_eq!(outcome.receipt, outcome.output.receipt);
    assert_eq!(outcome.receipt.entry_count, 2);
    assert_eq!(outcome.receipt.json_doc_count, 0);
    assert!(matches!(
        outcome.output.outcome,
        bm_core::memory::SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
    ));
}

#[test]
fn mutation_operation_commits_effect_receipt_and_audit_in_one_store_transaction() {
    let profile = native_production_profile();
    let config = StoreBackendConfig::in_memory(profile)
        .expect("in-memory config")
        .with_fsync(false);
    let platform = StorePlatform::open(config).expect("store platform");
    let identity = MemoryMutationOperationIdentity::new(
        "operation-store-atomic",
        "memory-space-main",
        "subject-main",
        "actor-main",
        MemoryMutationOperationKind::Write,
    )
    .unwrap();
    let operation = StoreMutationOperationPlan::new(
        identity.clone(),
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        MemoryMutationEffect::Changed,
        1,
        "actor-main",
        1_800_000_000,
    )
    .unwrap();
    let effect_key = "order";
    let batch = StoreMutationBatch {
        transaction_id: operation.transaction_id().to_string(),
        operation: "write.procedural".to_string(),
        scope: StoreEventScope::new("agent", "owner", "local", "chat")
            .with_memory_space(identity.memory_space_id())
            .with_subject(identity.mounted_subject_id()),
        mutations: vec![StoreMutation::PutJson {
            namespace: "skill_meta".to_string(),
            key: effect_key.to_string(),
            value: serde_json::json!(["operation-effect"]),
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "skill_meta".to_string(),
            record_key: effect_key.to_string(),
        }],
    };
    let authority = platform.runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).unwrap();
    let replay_batch = batch.clone();
    let replay_operation = operation.clone();
    let first = lease
        .execute(&authority, || {
            platform.commit_memory_mutation_operation_with_runtime_budget(
                batch,
                &[],
                operation,
                lease.report(),
            )
        })
        .expect("atomic mutation operation");
    let StoreMutationOperationOutcome::Committed { receipt, report } = first else {
        panic!("first operation must commit")
    };

    assert!(report.committed);
    assert_eq!(receipt.transaction_id, report.transaction_id);
    assert_eq!(
        platform
            .json_get::<serde_json::Value>("skill_meta", effect_key)
            .unwrap(),
        Some(serde_json::json!(["operation-effect"]))
    );
    assert_eq!(
        platform
            .json_get::<MemoryMutationReceipt>(
                MEMORY_MUTATION_RECEIPT_NAMESPACE,
                &identity.storage_key(),
            )
            .unwrap(),
        Some(receipt.clone())
    );
    let audit = platform
        .json_get::<MemoryMutationAuditRecord>(
            MEMORY_MUTATION_AUDIT_NAMESPACE,
            &receipt.audit_record_id,
        )
        .unwrap()
        .expect("authoritative audit");
    assert_eq!(audit.effect_plan_digest, receipt.effect_plan_digest);
    assert_eq!(audit.transaction_id, receipt.transaction_id);
    let committed_events = platform.read_events().expect("operation events");
    assert_eq!(
        committed_events
            .iter()
            .filter(|event| event.kind == MemoryStoreEventKind::MemoryWrite)
            .count(),
        1,
        "only the business effect is a metric-bearing memory write"
    );
    assert_eq!(
        committed_events
            .iter()
            .filter(|event| event.kind == MemoryStoreEventKind::MemoryControl)
            .count(),
        2,
        "receipt and authoritative audit are governance closure events"
    );

    let replay_authority = platform.runtime_budget_authority();
    let replay_lease = crate::RuntimeBudgetLease::issue(Arc::clone(&replay_authority)).unwrap();
    let replay = replay_lease
        .execute(&replay_authority, || {
            platform.commit_memory_mutation_operation_with_runtime_budget(
                replay_batch,
                &[],
                replay_operation,
                replay_lease.report(),
            )
        })
        .expect("same operation replay");
    let StoreMutationOperationOutcome::Replayed {
        receipt: replay_receipt,
    } = replay
    else {
        panic!("same operation must replay")
    };
    assert_eq!(replay_receipt, receipt);

    let conflicting_operation = StoreMutationOperationPlan::new(
        identity.clone(),
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        MemoryMutationEffect::Changed,
        1,
        "actor-main",
        1_800_000_001,
    )
    .unwrap();
    let conflicting_batch = StoreMutationBatch {
        transaction_id: conflicting_operation.transaction_id().to_string(),
        operation: "write.procedural".to_string(),
        scope: StoreEventScope::new("agent", "owner", "local", "chat")
            .with_memory_space(identity.memory_space_id())
            .with_subject(identity.mounted_subject_id()),
        mutations: Vec::new(),
    };
    let conflict_authority = platform.runtime_budget_authority();
    let conflict_lease = crate::RuntimeBudgetLease::issue(Arc::clone(&conflict_authority)).unwrap();
    let conflict = conflict_lease
        .execute(&conflict_authority, || {
            platform.commit_memory_mutation_operation_with_runtime_budget(
                conflicting_batch,
                &[],
                conflicting_operation,
                conflict_lease.report(),
            )
        })
        .expect_err("same scoped identity with a different intent must conflict");
    assert_eq!(conflict.class(), Some(bm_core::ErrorClass::Conflict));
}
