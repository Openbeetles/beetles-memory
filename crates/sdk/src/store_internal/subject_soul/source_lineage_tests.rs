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
}
