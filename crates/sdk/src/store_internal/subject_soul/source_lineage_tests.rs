#![allow(unused_imports)]
use super::*;

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod source_lineage_owner_tests {
    use super::super::super::transaction::{
        apply_transaction, expand_owner_transaction_dependencies, StoreAdmissionAuthority,
        StoreBackendUsage, StoreEngineMutation, StoreTransactionAdmission, StoreTransactionContext,
        StoreTransactionRequest,
    };
    use super::super::*;

    fn state(review_required: bool) -> BackendTransactionState {
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(
                crate::ProfileId::native_dev_full().unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        let plan = super::super::tests::unseeded_plan_for_scope(
            &platform,
            "lineage:fixture",
            "space:lineage",
            "agent:lineage",
            "soul:lineage",
            current_unix_secs(),
            super::super::super::StoreEventScope::new("agent", "owner", "local", "chat")
                .with_memory_space("space:lineage")
                .with_subject("agent:lineage"),
        );
        let root =
            subject_soul_scope_key("space:lineage", "agent:lineage", "soul:lineage").unwrap();
        let mut manifest = plan.post_image.manifest;

        manifest.refresh_digest().unwrap();
        let mut head = plan.post_image.head;
        head.scope_manifest_digest = manifest.closure_digest.clone();
        head.refresh_digest().unwrap();
        if review_required {
            let owner = SubjectSoulOwnerV1 {
                memory_space_id: head.memory_space_id.clone(),
                subject_id: head.subject_id.clone(),
                soul_id: head.soul_id.clone(),
            };
            let source = bm_core::memory::SubjectSoulSourceRefV1::Transcript(
                bm_core::memory::SubjectSoulTranscriptSourceRefV1 {
                    memory_space_id: owner.memory_space_id.clone(),
                    subject_id: owner.subject_id.clone(),
                    channel_id: "sdk".into(),
                    conversation_id: "conversation".into(),
                    turn_id: "withdrawn".into(),
                    sequence: 1,
                    canonical_turn_digest: format!("sha256:{}", "1".repeat(64)),
                    transcript_content_digest: format!("sha256:{}", "2".repeat(64)),
                },
            );
            manifest
                .entries
                .push(bm_core::memory::SubjectSoulScopeManifestEntryV1 {
                    namespace: "private_garden".into(),
                    physical_key: "private:withdrawn".into(),
                    owner_role: bm_core::memory::SubjectSoulManifestOwnerRoleV1::Private,
                    generation: head.generation,
                    revision: None,
                    content_digest: "3".repeat(64),
                    source_lineage: vec![source.clone()],
                });
            manifest.entries.compact_sort();
            manifest.refresh_digest().unwrap();
            head.scope_manifest_digest = manifest.closure_digest.clone();
            head.refresh_digest().unwrap();
            let snapshot = SubjectSoulVerifiedSnapshotV1 {
                head,
                manifest,
                current_material: None,
                current_core: None,
                current_core_document: None,
                current_revision_ledger: None,
                current_revision_ledger_document: None,
            };
            let plan = bm_core::memory::plan_subject_soul_source_withdrawal_v1(
                &owner,
                &snapshot,
                &[],
                &bm_core::memory::SubjectSoulSourceWithdrawalIntentV1 {
                    operation_id: "withdraw:fixture".into(),
                    actor_subject_id: "human:fixture".into(),
                    withdrawn_sources: vec![source],
                },
                snapshot.head.updated_at + 1,
            )
            .unwrap();
            let bm_core::memory::SubjectSoulGenerationLayerDeltaPlanV1::Commit {
                post_head,
                post_manifest,
                ..
            } = plan
            else {
                panic!("withdrawal required");
            };
            head = *post_head;
            manifest = *post_manifest;
        }
        BackendTransactionState {
            json: BTreeMap::from([
                (
                    (SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(), root.clone()),
                    bm_core::compact_runtime::json::to_value(head).unwrap(),
                ),
                (
                    (SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), root),
                    bm_core::compact_runtime::json::to_value(manifest).unwrap(),
                ),
            ]),
            ..Default::default()
        }
    }

    #[test]
    fn primitive_transaction_discovers_owner_roots_and_rejects_hold_removal() {
        let before = state(true);
        let manifest_address = before
            .json
            .keys()
            .find(|(namespace, _)| namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE)
            .unwrap()
            .clone();
        let manifest_value = before.json[&manifest_address].clone();
        let capacity = super::super::super::StoreCapacityBudget::full();
        let authority = StoreAdmissionAuthority::new();
        let admission = StoreTransactionAdmission::for_nonproduction_harness(capacity, &authority);
        let context = |request: &StoreTransactionRequest| {
            // Match the backend's direct read set first, then follow exact
            // owner dependencies while holding the same immutable fixture.
            let mut touched = BackendTransactionState::default();
            for address in &request.read_set().json {
                if let Some(value) = before.json.get(address) {
                    touched.json.insert(address.clone(), value.clone());
                }
            }
            expand_owner_transaction_dependencies(
                request,
                capacity,
                &mut touched,
                |_, _, _, _| panic!("unexpected graph read"),
                |namespace, key, _| Ok(before.json.get(&(namespace.into(), key.into())).cloned()),
            )
            .unwrap();
            assert_eq!(touched.json, before.json);
            StoreTransactionContext {
                touched,
                usage: StoreBackendUsage {
                    kv_entries: before.json.len(),
                    ..Default::default()
                },
                existing_event_ids: BTreeSet::new(),
            }
        };
        let unchanged = StoreTransactionRequest::new(
            "source-hold:unchanged",
            Vec::new(),
            vec![StoreEngineMutation::PutJson {
                namespace: manifest_address.0.clone(),
                key: manifest_address.1.clone(),
                value: manifest_value.clone(),
            }],
            Some(Box::new(StoreMutationBatch {
                transaction_id: "source-hold:unchanged".into(),
                operation: "subject_soul.test_unchanged".into(),
                scope: crate::store_internal::StoreEventScope::system("subject_soul.test"),
                mutations: vec![StoreMutation::put_json(
                    manifest_address.0.clone(),
                    manifest_address.1.clone(),
                    manifest_value.clone(),
                    crate::store_internal::MemoryStoreEventKind::MemoryControl,
                )],
            })),
        )
        .authorize_subject_soul(SubjectSoulStoreMutationAuthority::issue());
        assert!(apply_transaction(&admission, &unchanged, &context(&unchanged)).is_ok());

        let mut manifest: SubjectSoulScopeManifestV1 =
            bm_core::compact_runtime::json::from_value(manifest_value).unwrap();
        manifest.source_review.pending = None;
        manifest.refresh_digest().unwrap();
        let head_address = (
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
            manifest_address.1.clone(),
        );
        let mut head: SubjectSoulLifecycleHeadV1 =
            bm_core::compact_runtime::json::from_value(before.json[&head_address].clone()).unwrap();
        head.scope_manifest_digest = manifest.closure_digest.clone();
        head.refresh_digest().unwrap();
        let forged = StoreTransactionRequest::new(
            "source-hold:forged",
            Vec::new(),
            vec![
                StoreEngineMutation::PutJson {
                    namespace: manifest_address.0,
                    key: manifest_address.1,
                    value: bm_core::compact_runtime::json::to_value(manifest).unwrap(),
                },
                StoreEngineMutation::PutJson {
                    namespace: head_address.0,
                    key: head_address.1,
                    value: bm_core::compact_runtime::json::to_value(head).unwrap(),
                },
            ],
            None,
        );
        let error = apply_transaction(&admission, &forged, &context(&forged)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("same-generation review requires an exact correction revision"),
            "{error}"
        );
    }

    #[test]
    fn source_dependency_budget_rejects_before_fetching_an_extra_root() {
        let before = state(true);
        let (address, value) = before
            .json
            .iter()
            .find(|((namespace, _), _)| namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE)
            .unwrap();
        let request = StoreTransactionRequest::new(
            "source-budget",
            Vec::new(),
            vec![StoreEngineMutation::PutJson {
                namespace: address.0.clone(),
                key: address.1.clone(),
                value: value.clone(),
            }],
            None,
        );
        let initial = BackendTransactionState {
            json: BTreeMap::from([(address.clone(), value.clone())]),
            ..Default::default()
        };
        let mut capacity = StoreCapacityBudget::full();
        capacity.kv_max_entries = 1;
        assert!(expand_owner_transaction_dependencies(
            &request,
            capacity,
            &mut initial.clone(),
            |_, _, _, _| panic!("unexpected graph read"),
            |_, _, _| panic!("address budget must reject before fetch")
        )
        .is_err());
        let mut capacity = StoreCapacityBudget::full();
        capacity.snapshot_max_bytes = 1;
        assert!(expand_owner_transaction_dependencies(
            &request,
            capacity,
            &mut initial.clone(),
            |_, _, _, _| panic!("unexpected graph read"),
            |_, _, _| panic!("initial byte budget must reject before fetch")
        )
        .is_err());
    }

    #[test]
    fn primitive_post_image_cannot_clear_same_generation_privacy_hold() {
        let before = state(true);
        assert!(validate_subject_soul_source_transition(&before, &before).is_ok());
        let mut after = before.clone();
        for ((namespace, _), value) in &mut after.json {
            if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
                let mut manifest: SubjectSoulScopeManifestV1 =
                    bm_core::compact_runtime::json::from_value(value.clone()).unwrap();
                manifest.source_review.pending = None;
                manifest.refresh_digest().unwrap();
                *value = bm_core::compact_runtime::json::to_value(manifest).unwrap();
            }
        }
        assert!(validate_subject_soul_source_transition(&before, &after).is_err());
    }

    #[test]
    fn primitive_source_withdrawal_cannot_leave_an_orphan_manifest_dependency() {
        let mut image = state(false);
        let source = bm_core::memory::SubjectSoulSourceRefV1::Transcript(
            bm_core::memory::SubjectSoulTranscriptSourceRefV1 {
                memory_space_id: "space:lineage".into(),
                subject_id: "agent:lineage".into(),
                channel_id: "chat".into(),
                conversation_id: "conversation:a".into(),
                turn_id: "turn:a".into(),
                sequence: 1,
                canonical_turn_digest: format!("sha256:{}", "a".repeat(64)),
                transcript_content_digest: format!("sha256:{}", "b".repeat(64)),
            },
        );
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: "space:lineage".into(),
            subject_id: "agent:lineage".into(),
            soul_id: "soul:lineage".into(),
        };
        let document = SubjectSoulOwnedDocumentV1::new(
            &owner,
            1,
            None,
            &bm_core::memory::SubjectSoulManifestAddressV1 {
                namespace: "inner_life".into(),
                physical_key: crate::store_internal::schema::soul_layer::key(
                    &owner,
                    "inner_life",
                    "inner:a",
                )
                .unwrap(),
            },
            &serde_json::json!({"raw":"private synthetic quote"}),
        )
        .unwrap()
        .with_source_lineage(vec![source.clone()])
        .unwrap();
        image.json.insert(
            (document.namespace.clone(), document.physical_key.clone()),
            bm_core::compact_runtime::json::to_value(&document).unwrap(),
        );
        for ((namespace, _), value) in &mut image.json {
            if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
                let mut manifest: SubjectSoulScopeManifestV1 =
                    bm_core::compact_runtime::json::from_value(value.clone()).unwrap();
                manifest
                    .entries
                    .push(bm_core::memory::SubjectSoulScopeManifestEntryV1 {
                        namespace: document.namespace.clone(),
                        physical_key: document.physical_key.clone(),
                        owner_role: bm_core::memory::SubjectSoulManifestOwnerRoleV1::Private,
                        generation: 1,
                        revision: None,
                        content_digest: document.content_digest.clone(),
                        source_lineage: vec![source.clone()],
                    });
                manifest.refresh_digest().unwrap();
                *value = bm_core::compact_runtime::json::to_value(manifest).unwrap();
            }
        }
        assert!(validate_subject_soul_sources(&image.json).is_err());
        assert!(validate_subject_soul_source_transition(
            &BackendTransactionState::default(),
            &image
        )
        .is_err());
    }

    fn settled_turn_header_fixture(
        turn_id: &str,
        first_item_seq: u64,
        last_item_seq: u64,
        item_count: u64,
    ) -> bm_core::memory::TranscriptTurnHeader {
        bm_core::memory::TranscriptTurnHeader {
            key: bm_core::memory::ConversationKey::new("space:lineage", "chat", "conversation:a")
                .unwrap(),
            mounted_subject_id: "agent:lineage".to_string(),
            turn_id: turn_id.to_string(),
            turn_seq: 1,
            first_item_seq,
            last_item_seq,
            item_count,
            turn_phase: bm_core::memory::TurnPhase::Settled(
                bm_core::memory::TurnTerminalStatus::Completed,
            ),
            lifecycle_state: bm_core::memory::TranscriptLifecycleState::Active,
            redaction_state: bm_core::memory::TranscriptRedactionState::RawAvailable,
            parent_turn_id: None,
            supersedes_turn_id: None,
            open_tool_call_ids: Vec::new(),
            open_seen_tool_call_ids: Vec::new(),
            open_tool_result_digests: Vec::new(),
            actor: bm_core::memory::ActorAttribution::for_subject("agent:lineage"),
            source: bm_core::memory::MemoryTurnSource {
                ingress: bm_core::memory::IngressKind::User,
                channel: "chat".to_string(),
                provider: Some("native".to_string()),
                protocol: bm_core::memory::MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            source_scope: None,
            mounted_relationship_id: None,
            learning_ceiling: bm_core::memory::authorization::LearningControls::STANDARD,
            factual_admission_revision: 1,
            canonical_turn_digest: Some(format!("sha256:{}", "a".repeat(64))),
            external_content_used: false,
            external_content_manifest: None,
            perception_source_uses: Vec::new(),
            execution_observation: None,
            host_refs: Vec::new(),
            learning_evidence: None,
            selection_receipt_id: None,
            created_at: 100,
            updated_at: 100,
            settled_at: Some(100),
            settled_summary: None,
        }
    }

    fn persona_doc_for_turn(
        header: &bm_core::memory::TranscriptTurnHeader,
    ) -> SubjectSoulOwnedDocumentV1 {
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: "space:lineage".into(),
            subject_id: "agent:lineage".into(),
            soul_id: "soul:lineage".into(),
        };
        let source = bm_core::memory::SubjectSoulSourceRefV1::Transcript(
            bm_core::memory::SubjectSoulTranscriptSourceRefV1 {
                memory_space_id: header.key.memory_space_id.clone(),
                subject_id: header.mounted_subject_id.clone(),
                channel_id: header.key.channel_id.clone(),
                conversation_id: header.key.conversation_id.clone(),
                turn_id: header.turn_id.clone(),
                sequence: header.turn_seq,
                canonical_turn_digest: header.canonical_turn_digest.clone().unwrap(),
                transcript_content_digest: format!("sha256:{}", "b".repeat(64)),
            },
        );
        let persona_ns = bm_core::memory::SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence
            .canonical_namespace();
        SubjectSoulOwnedDocumentV1::new(
            &owner,
            1,
            None,
            &bm_core::memory::SubjectSoulManifestAddressV1 {
                namespace: persona_ns.into(),
                physical_key: crate::store_internal::schema::soul_layer::key(
                    &owner,
                    persona_ns,
                    &header.turn_id,
                )
                .unwrap(),
            },
            &serde_json::json!({"turn_id": header.turn_id}),
        )
        .unwrap()
        .with_source_lineage(vec![source])
        .unwrap()
    }

    #[test]
    fn non_persona_settled_turn_expands_zero_items_and_malicious_range_hits_budget_without_oom() {
        use crate::store_internal::unified_transcript::{
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        };
        let header_80 = settled_turn_header_fixture("turn:80", 1, 80, 80);
        let turn_key_80 = header_80.storage_key();
        let request = StoreTransactionRequest::new(
            "tx:v01:non_persona",
            Vec::new(),
            vec![StoreEngineMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                key: turn_key_80.clone(),
                value: bm_core::compact_runtime::json::to_value(&header_80).unwrap(),
            }],
            None,
        );
        let mut touched = BackendTransactionState::default();
        let mut item_reads = 0usize;
        expand_owner_transaction_dependencies(
            &request,
            super::super::super::StoreCapacityBudget::full(),
            &mut touched,
            |_, _, _, _| Ok(Vec::new()),
            |namespace, _, _| {
                if namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
                    item_reads += 1;
                }
                Ok(None)
            },
        )
        .unwrap();
        assert_eq!(item_reads, 0, "non-persona tx must read 0 transcript items");

        let malicious_header = settled_turn_header_fixture("turn:oom", 1, u64::MAX, 1);
        let persona_doc = persona_doc_for_turn(&malicious_header);
        let malicious_request = StoreTransactionRequest::new(
            "tx:v01:oom_guard",
            Vec::new(),
            vec![
                StoreEngineMutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: malicious_header.storage_key(),
                    value: bm_core::compact_runtime::json::to_value(&malicious_header).unwrap(),
                },
                StoreEngineMutation::PutJson {
                    namespace: persona_doc.namespace.clone(),
                    key: persona_doc.physical_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&persona_doc).unwrap(),
                },
            ],
            None,
        );
        let mut tight_capacity = super::super::super::StoreCapacityBudget::full();
        tight_capacity.kv_max_entries = 16;
        let mut touched = BackendTransactionState::default();
        let err = expand_owner_transaction_dependencies(
            &malicious_request,
            tight_capacity,
            &mut touched,
            |_, _, _, _| Ok(Vec::new()),
            |_, _, _| Ok(None),
        )
        .expect_err("unbounded last_item_seq must fail closed at kv_max_entries");
        assert!(
            err.to_string().contains("budget"),
            "expected budget rejection, got: {err}"
        );
    }

    #[test]
    fn persona_turn_items_expand_only_when_post_image_has_persona_evidence() {
        use crate::store_internal::unified_transcript::{
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        };
        let header = settled_turn_header_fixture("turn:persona", 1, 3, 3);
        let turn_key = header.storage_key();
        let persona_doc = persona_doc_for_turn(&header);
        let expected_item_keys: BTreeSet<String> = (1..=3)
            .map(|seq| {
                bm_core::memory::TranscriptItemRecord::storage_key_for(
                    &header.key,
                    &header.mounted_subject_id,
                    seq,
                )
            })
            .collect();

        // Case 1: PutJson TurnPersonaEvidence expands exactly seq 1..=3.
        let put_req = StoreTransactionRequest::new(
            "tx:v02:put_persona",
            Vec::new(),
            vec![StoreEngineMutation::PutJson {
                namespace: persona_doc.namespace.clone(),
                key: persona_doc.physical_key.clone(),
                value: bm_core::compact_runtime::json::to_value(&persona_doc).unwrap(),
            }],
            None,
        );
        let mut touched = BackendTransactionState::default();
        touched.json.insert(
            (
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                turn_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&header).unwrap(),
        );
        let mut read_items = BTreeSet::new();
        expand_owner_transaction_dependencies(
            &put_req,
            super::super::super::StoreCapacityBudget::full(),
            &mut touched,
            |_, _, _, _| Ok(Vec::new()),
            |namespace, key, _| {
                if namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
                    read_items.insert(key.to_string());
                }
                Ok(None)
            },
        )
        .unwrap();
        assert_eq!(read_items, expected_item_keys);

        // Case 2: Existing TurnPersonaEvidence + PutJson TranscriptTurnHeader expands seq 1..=3.
        let header_update_req = StoreTransactionRequest::new(
            "tx:v02:update_turn",
            Vec::new(),
            vec![StoreEngineMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                key: turn_key.clone(),
                value: bm_core::compact_runtime::json::to_value(&header).unwrap(),
            }],
            None,
        );
        let mut touched = BackendTransactionState::default();
        touched.json.insert(
            (
                persona_doc.namespace.clone(),
                persona_doc.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&persona_doc).unwrap(),
        );
        let mut read_items = BTreeSet::new();
        expand_owner_transaction_dependencies(
            &header_update_req,
            super::super::super::StoreCapacityBudget::full(),
            &mut touched,
            |_, _, _, _| Ok(Vec::new()),
            |namespace, key, _| {
                if namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
                    read_items.insert(key.to_string());
                }
                Ok(None)
            },
        )
        .unwrap();
        assert_eq!(read_items, expected_item_keys);

        // Case 3: DeleteJson TurnPersonaEvidence withdraws persona doc -> 0 item reads.
        let delete_req = StoreTransactionRequest::new(
            "tx:v02:delete_persona",
            Vec::new(),
            vec![StoreEngineMutation::DeleteJson {
                namespace: persona_doc.namespace.clone(),
                key: persona_doc.physical_key.clone(),
            }],
            None,
        );
        let mut touched = BackendTransactionState::default();
        touched.json.insert(
            (
                persona_doc.namespace.clone(),
                persona_doc.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&persona_doc).unwrap(),
        );
        touched.json.insert(
            (CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(), turn_key),
            bm_core::compact_runtime::json::to_value(&header).unwrap(),
        );
        let mut read_items = BTreeSet::new();
        expand_owner_transaction_dependencies(
            &delete_req,
            super::super::super::StoreCapacityBudget::full(),
            &mut touched,
            |_, _, _, _| Ok(Vec::new()),
            |namespace, key, _| {
                if namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
                    read_items.insert(key.to_string());
                }
                Ok(None)
            },
        )
        .unwrap();
        assert!(
            read_items.is_empty(),
            "deleting TurnPersonaEvidence must not expand transcript items"
        );
    }
}
