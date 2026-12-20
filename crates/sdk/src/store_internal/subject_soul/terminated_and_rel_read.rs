#![allow(unused_imports)]
use super::*;

pub(super) fn read_terminated_subject_soul_in_session(
    session: &mut dyn StoreImmutableReadSession,
    head: &SubjectSoulLifecycleHeadV1,
    manifest: &SubjectSoulScopeManifestV1,
    scope_key: &str,
    selector: TerminatedSubjectSoulSelector<'_>,
    issue_receipt: bool,
) -> std::result::Result<SubjectSoulVerifiedStoreRead, SubjectSoulStoreFailure> {
    let addresses = head
        .retained_tombstone_refs
        .iter()
        .map(|key| {
            (
                SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
                key.clone(),
            )
        })
        .collect::<Vec<_>>();
    let reads = session
        .read_json_known_keys(&addresses)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let mut matched = None;
    let mut observed_generation = false;
    let mut closure_documents = vec![
        (
            (
                SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                scope_key.to_string(),
            ),
            bm_core::compact_runtime::json::to_value(head)
                .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?,
        ),
        (
            (
                SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                scope_key.to_string(),
            ),
            bm_core::compact_runtime::json::to_value(manifest)
                .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?,
        ),
    ];
    for read in reads {
        let value = read
            .value
            .ok_or_else(|| SubjectSoulStoreFailure::repair("retained Soul tombstone is missing"))?;
        let tombstone: SubjectSoulGenerationTombstoneV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| SubjectSoulStoreFailure::repair(error.to_string()))?;
        tombstone
            .validate_contract()
            .map_err(SubjectSoulStoreFailure::contract)?;
        let canonical_key = subject_soul_generation_tombstone_key(
            &tombstone.memory_space_id,
            &tombstone.subject_id,
            &tombstone.soul_id,
            tombstone.generation,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
        if canonical_key != read.key
            || tombstone.memory_space_id != head.memory_space_id
            || tombstone.subject_id != head.subject_id
            || tombstone.soul_id != head.soul_id
        {
            return Err(SubjectSoulStoreFailure::repair(
                "retained Soul tombstone owner/address mismatch",
            ));
        }
        if tombstone.generation == selector.generation {
            observed_generation = true;
            if tombstone.terminal_revision == Some(selector.revision)
                && tombstone.terminal_material_digest.as_deref() == Some(selector.material_digest)
            {
                matched = Some(tombstone.clone());
            }
        }
        closure_documents.push(((read.namespace, read.key), value));
    }
    let Some(tombstone) = matched else {
        return Err(expected_state_failure(if observed_generation {
            "terminated Soul selector revision/material digest conflicts with its tombstone"
        } else {
            "exact Soul selector is outside current and terminated generation metadata"
        }));
    };
    let terminal = SubjectSoulTerminatedGenerationV1 {
        generation: tombstone.generation,
        terminal_revision: tombstone.terminal_revision,
        terminal_material_digest: tombstone.terminal_material_digest,
        terminal_action: tombstone.terminal_action,
        tombstone_digest: tombstone.tombstone_digest,
        terminated_at: tombstone.terminated_at,
        current_generation: head.generation,
        current_state: head.state,
    };
    terminal
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    let outcome = SubjectSoulReadOutcomeV1::TerminatedGeneration {
        memory_space_id: head.memory_space_id.clone(),
        subject_id: head.subject_id.clone(),
        soul_id: head.soul_id.clone(),
        terminal: Box::new(terminal),
    };
    outcome
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    let receipt = subject_soul_session_receipt(session, issue_receipt)?;
    let VerifiedRelationshipRoots {
        sources: relationship_sources,
        manifests: relationship_source_manifests,
    } = relationship_roots_from_closure(&closure_documents)?;
    Ok(SubjectSoulVerifiedStoreRead {
        outcome,
        head: Some(head.clone()),
        manifest: Some(manifest.clone()),
        selected_material: None,
        current_material: None,
        current_core: None,
        current_core_document: None,
        current_ledger: None,
        current_ledger_document: None,
        closure_documents,
        relationship_sources,
        relationship_source_manifests,
        receipt,
    })
}

pub(super) fn read_optional_current_relationship_source_in_session(
    session: &mut dyn StoreImmutableReadSession,
    memory_space_id: &str,
    relationship_id: &str,
) -> std::result::Result<
    Option<(
        RelationshipSourceConstitutionV1,
        RelationshipSourceScopeManifestV1,
    )>,
    SubjectSoulStoreFailure,
> {
    let manifest_key =
        super::super::schema::relationship_source_scope_key(memory_space_id, relationship_id)
            .map_err(SubjectSoulStoreFailure::from_store)?;
    let manifest_reads = session
        .read_json_known_keys(&[(
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            manifest_key.clone(),
        )])
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let manifest_value = manifest_reads
        .iter()
        .find(|read| {
            read.namespace == RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE
                && read.key == manifest_key
        })
        .and_then(|read| read.value.as_ref());
    let Some(manifest_value) = manifest_value else {
        return Ok(None);
    };
    let manifest: RelationshipSourceScopeManifestV1 =
        bm_core::compact_runtime::json::from_value(manifest_value.clone()).map_err(|error| {
            SubjectSoulStoreFailure::repair(format!(
                "invalid relationship source manifest: {error}"
            ))
        })?;
    manifest
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    if manifest.memory_space_id != memory_space_id || manifest.relationship_id != relationship_id {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship source manifest is bound to a different owner",
        ));
    }
    let source_key = relationship_source_revision_key(
        memory_space_id,
        relationship_id,
        manifest.current_revision,
    )
    .map_err(SubjectSoulStoreFailure::from_store)?;
    let source_reads = session
        .read_json_known_keys(&[(
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
            source_key.clone(),
        )])
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let source: RelationshipSourceConstitutionV1 = decode_required_read(
        &source_reads,
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
        &source_key,
    )?;
    source
        .validate_contract()
        .map_err(SubjectSoulStoreFailure::contract)?;
    if source.memory_space_id != memory_space_id
        || source.relationship_id != relationship_id
        || source.revision != manifest.current_revision
        || source.content_digest != manifest.current_digest
    {
        return Err(SubjectSoulStoreFailure::repair(
            "relationship source current post-image differs from its manifest root",
        ));
    }
    Ok(Some((source, manifest)))
}

pub(super) fn decode_required_read<T: DeserializeOwned>(
    reads: &[super::super::transaction::StoreBoundedKnownJsonRead],
    namespace: &str,
    key: &str,
) -> std::result::Result<T, SubjectSoulStoreFailure> {
    let value = reads
        .iter()
        .find(|read| read.namespace == namespace && read.key == key)
        .and_then(|read| read.value.as_ref())
        .ok_or_else(|| SubjectSoulStoreFailure::repair(format!("missing {namespace}/{key}")))?;
    bm_core::compact_runtime::json::from_value(value.clone()).map_err(|error| {
        SubjectSoulStoreFailure::repair(format!("invalid {namespace}/{key}: {error}"))
    })
}

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
pub(in super::super) mod tests {
    use super::super::*;
    use bm_core::feature_gate::ProfileId;
    use bm_core::memory::{
        plan_relationship_source_control, MemoryMutationEffect, MemoryMutationOperationIdentity,
        MemoryMutationOperationKind, RelationshipAccessConstraintV1,
        RelationshipDisclosureCeilingV1, RelationshipSourceClausesV1,
        RelationshipSourceControlAuthorityV1, RelationshipSourceControlIntentActionV1,
        RelationshipSourceControlIntentV1, SubjectSoulLifecycleStateV1,
        SubjectSoulManifestAddressV1, SubjectSoulOwnerV1, SubjectSoulReadViewV1,
    };
    use std::sync::Arc;

    struct KnownKeySession {
        documents: BTreeMap<(String, String), Value>,
        read_state: super::super::super::transaction::StoreReadSessionState,
    }

    impl KnownKeySession {
        fn new(documents: BTreeMap<(String, String), Value>) -> Self {
            Self {
                documents,
                read_state: super::super::super::transaction::StoreReadSessionState::new(
                    StoreCapacityBudget::full(),
                ),
            }
        }
    }

    impl StoreImmutableReadSession for KnownKeySession {
        fn read_json_known_keys(
            &mut self,
            addresses: &[(String, String)],
        ) -> Result<Vec<super::super::super::transaction::StoreBoundedKnownJsonRead>> {
            addresses
                .iter()
                .map(|(namespace, key)| {
                    self.read_state.record_json(
                        namespace,
                        key,
                        self.documents
                            .get(&(namespace.clone(), key.clone()))
                            .cloned(),
                    )
                })
                .collect()
        }

        fn read_blob_known_keys(
            &mut self,
            addresses: &[(String, String)],
        ) -> Result<Vec<super::super::super::transaction::StoreBoundedKnownBlobRead>> {
            addresses
                .iter()
                .map(|(namespace, key)| self.read_state.record_blob(namespace, key, None))
                .collect()
        }

        fn receipt(&self) -> Result<StoreReadReceipt> {
            self.read_state.receipt()
        }
    }

    fn relationship_source_fixture() -> (
        RelationshipSourceConstitutionV1,
        RelationshipSourceScopeManifestV1,
    ) {
        let intent = RelationshipSourceControlIntentV1 {
            operation_id: "relationship-source-known-key-read".to_string(),
            memory_space_id: "space:relationship-read".to_string(),
            relationship_id: "relationship:known-key".to_string(),
            mounted_subject_id: "subject:agent".to_string(),
            counterparty_subject_ids: vec!["subject:human".to_string()],
            expected_state: RelationshipSourceExpectedStateV1::PristineAbsent {
                closure_certificate_digest: "a".repeat(64),
            },
            authority: RelationshipSourceControlAuthorityV1::HumanUser {
                actor_subject_id: "subject:human".to_string(),
            },
            action: RelationshipSourceControlIntentActionV1::Create {
                clauses: RelationshipSourceClausesV1 {
                    disclosure_ceiling: RelationshipDisclosureCeilingV1::GovernedSummary,
                    access_constraints: vec![
                        RelationshipAccessConstraintV1::NoPrivateRaw,
                        RelationshipAccessConstraintV1::GovernedDisclosureOnly,
                    ],
                    truth_commitments: vec!["state uncertainty".to_string()],
                    mutual_boundary_commitments: vec!["respect refusal".to_string()],
                    repair_commitments: vec!["repair before escalation".to_string()],
                },
                source_asserted_at: Some(7),
                evidence_digest: "b".repeat(64),
            },
        };
        let plan = plan_relationship_source_control(&intent, None, None, 11)
            .expect("relationship fixture post-image");
        (plan.post_source, plan.post_manifest)
    }

    fn native_profile() -> ProfileId {
        ProfileId::native_dev_full().expect("native test profile")
    }

    #[cfg(feature = "sqlite-store")]
    fn persistent_profile() -> ProfileId {
        #[cfg(target_os = "macos")]
        return ProfileId::DesktopMacosEmbeddedSdk;
        #[cfg(target_os = "windows")]
        return ProfileId::DesktopWindowsEmbeddedSdk;
        #[cfg(target_os = "linux")]
        return ProfileId::DesktopLinuxEmbeddedSdk;
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        compile_error!("SPV1 Store contracts require a supported host target");
    }

    pub(crate) fn unseeded_plan_for_scope(
        platform: &StorePlatform,
        operation_id: &str,
        memory_space_id: &str,
        subject_id: &str,
        soul_id: &str,
        now: u64,
        scope: super::super::super::StoreEventScope,
    ) -> SubjectSoulStoreMutationPlan {
        let mut manifest = SubjectSoulScopeManifestV1 {
            source_review: bm_core::memory::SubjectSoulSourceReviewStateV1::empty(),
            schema_version: bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION,
            memory_space_id: memory_space_id.to_string(),
            subject_id: subject_id.to_string(),
            soul_id: soul_id.to_string(),
            generation: 1,
            manifest_revision: 1,
            entries: Vec::new(),
            closure_digest: String::new(),
        };
        manifest.refresh_digest().expect("manifest digest");
        let mut head = SubjectSoulLifecycleHeadV1 {
            schema_version: bm_core::memory::SUBJECT_SOUL_SCHEMA_VERSION,
            memory_space_id: memory_space_id.to_string(),
            subject_id: subject_id.to_string(),
            soul_id: soul_id.to_string(),
            generation: 1,
            state: SubjectSoulLifecycleStateV1::Unseeded,
            current_revision: None,
            current_material_digest: None,
            current_ledger_digest: None,
            scope_manifest_digest: manifest.closure_digest.clone(),
            retained_revision_refs: Vec::new(),
            retained_tombstone_refs: Vec::new(),
            updated_at: now,
            head_digest: String::new(),
        };
        head.refresh_digest().expect("head digest");
        let identity = MemoryMutationOperationIdentity::new(
            operation_id,
            memory_space_id,
            subject_id,
            subject_id,
            MemoryMutationOperationKind::SoulEvidence,
        )
        .expect("operation identity");
        let operation = StoreMutationOperationPlan::new(
            identity,
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            MemoryMutationEffect::Changed,
            2,
            subject_id,
            now,
        )
        .expect("operation plan");
        let scope_key =
            subject_soul_scope_key(memory_space_id, subject_id, soul_id).expect("scope key");
        let event = super::super::super::MemoryStoreEvent::new(
            format!("{operation_id}-event"),
            super::super::super::MemoryStoreEventKind::MemoryControl,
            scope.clone(),
            now,
        )
        .with_payload("operation", "soul_evidence")
        .with_payload("result", "explicit_unseeded_created");
        let batch = StoreMutationBatch {
            transaction_id: operation.transaction_id().to_string(),
            operation: "soul.evidence".to_string(),
            scope,
            mutations: vec![
                StoreMutation::PutJson {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                    key: scope_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&head).expect("head json"),
                    event_kind: super::super::super::MemoryStoreEventKind::MemoryControl,
                    plane: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                    record_key: scope_key.clone(),
                },
                StoreMutation::PutJson {
                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    key: scope_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&manifest)
                        .expect("manifest json"),
                    event_kind: super::super::super::MemoryStoreEventKind::MemoryControl,
                    plane: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    record_key: scope_key.clone(),
                },
                StoreMutation::AppendEvent {
                    event: Box::new(event),
                },
            ],
        };
        let preconditions = vec![
            StoreJsonPrecondition::Absent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key,
            },
        ];
        SubjectSoulStoreMutationPlan::new(
            &"a".repeat(64),
            &"a".repeat(64),
            SubjectSoulExpectedStateV1::PristineAbsent {
                closure_certificate_digest: platform
                    .subject_soul_open_closure_certificate()
                    .digest()
                    .to_string(),
            },
            SubjectSoulStorePostImage {
                head,
                manifest,
                current_material: None,
                current_core: None,
                current_core_document: None,
                current_ledger: None,
                current_ledger_document: None,
            },
            batch,
            preconditions,
            operation,
        )
        .expect("typed Subject Soul plan")
    }

    fn unseeded_plan(platform: &StorePlatform, operation_id: &str) -> SubjectSoulStoreMutationPlan {
        unseeded_plan_for_scope(
            platform,
            operation_id,
            "space-spv1",
            "agent-spv1",
            "soul-spv1",
            current_unix_secs(),
            super::super::super::StoreEventScope::new("agent", "owner", "local", "chat")
                .with_memory_space("space-spv1")
                .with_subject("agent-spv1"),
        )
    }

    fn commit_and_read_unseeded(platform: &StorePlatform) {
        let authority = platform.runtime_budget_authority();
        let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("budget lease");
        let outcome = lease
            .execute(&authority, || {
                platform
                    .commit_subject_soul_mutation_with_runtime_budget(
                        unseeded_plan(platform, "spv1-unseeded-create"),
                        lease.report(),
                    )
                    .map_err(SubjectSoulStoreFailure::into_store_error)
            })
            .expect("commit explicit unseeded");
        assert!(matches!(
            outcome,
            SubjectSoulStoreMutationOutcome::Committed { .. }
        ));
        let read = platform
            .read_verified_subject_soul(
                "space-spv1",
                "soul-spv1",
                &SubjectSoulReadRequestV1 {
                    target_subject_id: "agent-spv1".to_string(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                },
                lease.report(),
            )
            .expect("verified persisted unseeded read");
        assert!(matches!(
            read.outcome,
            SubjectSoulReadOutcomeV1::Verified { .. }
        ));
        assert_eq!(read.head.as_ref().map(|head| head.generation), Some(1));
        assert!(read.selected_material.is_none());

        let replay_lease =
            crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("replay budget lease");
        let replay = replay_lease
            .execute(&authority, || {
                platform
                    .commit_subject_soul_mutation_with_runtime_budget(
                        unseeded_plan(platform, "spv1-unseeded-create"),
                        replay_lease.report(),
                    )
                    .map_err(SubjectSoulStoreFailure::into_store_error)
            })
            .expect("replay explicit unseeded");
        let SubjectSoulStoreMutationOutcome::Replayed { result, .. } = replay else {
            panic!("same operation must replay")
        };
        assert_eq!(result.generation, 1);
        assert_eq!(result.state_after, SubjectSoulLifecycleStateV1::Unseeded);
        assert!(result.replayed);
    }

    #[test]
    fn pristine_read_is_typed_implicit_unseeded_without_fake_roots() {
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(native_profile())
                .expect("in-memory config"),
        )
        .expect("open store");
        let authority = platform.runtime_budget_authority();
        let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("budget lease");
        let read = platform
            .read_verified_subject_soul(
                "space-pristine",
                "soul-pristine",
                &SubjectSoulReadRequestV1 {
                    target_subject_id: "agent-pristine".to_string(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                },
                lease.report(),
            )
            .expect("implicit unseeded read");
        assert!(matches!(
            read.outcome,
            SubjectSoulReadOutcomeV1::ImplicitUnseeded { generation: 1, .. }
        ));
        assert!(read.head.is_none());
        assert!(read.manifest.is_none());
    }

    #[test]
    fn relationship_source_known_key_read_is_bounded_receipted_and_fail_closed() {
        let (source, manifest) = relationship_source_fixture();
        let manifest_key = super::super::super::schema::relationship_source_scope_key(
            &source.memory_space_id,
            &source.relationship_id,
        )
        .expect("relationship manifest key");
        let source_key = relationship_source_revision_key(
            &source.memory_space_id,
            &source.relationship_id,
            source.revision,
        )
        .expect("relationship source key");

        let mut absent = KnownKeySession::new(BTreeMap::new());
        assert!(read_optional_current_relationship_source_in_session(
            &mut absent,
            &source.memory_space_id,
            &source.relationship_id,
        )
        .expect("an absent manifest is a legal absent relationship root")
        .is_none());
        let absent_receipt = absent.receipt().expect("absent receipt");
        assert_eq!(absent_receipt.entry_count, 1);
        assert_eq!(absent_receipt.json_doc_count, 0);

        let mut valid_documents = BTreeMap::from([
            (
                (
                    RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                    manifest_key.clone(),
                ),
                bm_core::compact_runtime::json::to_value(&manifest).expect("manifest JSON"),
            ),
            (
                (
                    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                    source_key.clone(),
                ),
                bm_core::compact_runtime::json::to_value(&source).expect("source JSON"),
            ),
        ]);
        let mut valid = KnownKeySession::new(valid_documents.clone());
        let (read_source, read_manifest) = read_optional_current_relationship_source_in_session(
            &mut valid,
            &source.memory_space_id,
            &source.relationship_id,
        )
        .expect("valid exact relationship root")
        .expect("relationship root must be present");
        assert_eq!(read_source, source);
        assert_eq!(read_manifest, manifest);
        let valid_receipt = valid.receipt().expect("valid receipt");
        assert_eq!(valid_receipt.entry_count, 2);
        assert_eq!(valid_receipt.json_doc_count, 2);

        valid_documents.remove(&(
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
            source_key.clone(),
        ));
        let mut partial = KnownKeySession::new(valid_documents.clone());
        assert!(read_optional_current_relationship_source_in_session(
            &mut partial,
            &source.memory_space_id,
            &source.relationship_id,
        )
        .is_err());
        assert_eq!(
            partial.receipt().expect("partial receipt").entry_count,
            2,
            "the attempted missing current source must remain in the exact read transcript"
        );

        let corruptions = [
            ("owner", {
                let mut value = source.clone();
                value.memory_space_id = "space:other".to_string();
                value.refresh_digest().expect("owner-corrupt digest");
                value
            }),
            ("revision", {
                let mut value = source.clone();
                value.revision = 2;
                value.supersedes_revision = Some(1);
                value.refresh_digest().expect("revision-corrupt digest");
                value
            }),
            ("digest", {
                let mut value = source.clone();
                value.content_digest = "f".repeat(64);
                value
            }),
        ];
        for (label, corrupted_source) in corruptions {
            let mut documents = valid_documents.clone();
            documents.insert(
                (
                    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                    source_key.clone(),
                ),
                bm_core::compact_runtime::json::to_value(corrupted_source)
                    .expect("corrupted source JSON"),
            );
            let mut session = KnownKeySession::new(documents);
            assert!(
                read_optional_current_relationship_source_in_session(
                    &mut session,
                    &source.memory_space_id,
                    &source.relationship_id,
                )
                .is_err(),
                "{label} corruption must fail closed"
            );
            assert_eq!(
                session.receipt().expect("corrupt receipt").entry_count,
                2,
                "{label} corruption must be decided from the same bounded read session"
            );
        }
    }

    #[test]
    fn canonical_envelope_cannot_bypass_typed_lifecycle_authority() {
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(native_profile())
                .expect("in-memory config"),
        )
        .expect("open store");
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: "space-envelope".to_string(),
            subject_id: "agent-envelope".to_string(),
            soul_id: "soul-envelope".to_string(),
        };
        let key = crate::store_internal::schema::soul_layer::key(
            &owner,
            "self_model",
            "canonical-envelope-without-lifecycle",
        )
        .unwrap();
        let envelope = SubjectSoulOwnedDocumentV1::new(
            &owner,
            1,
            None,
            &SubjectSoulManifestAddressV1 {
                namespace: "self_model".to_string(),
                physical_key: key.to_string(),
            },
            &serde_json::json!({"observations": []}),
        )
        .expect("canonical owner envelope");
        let error = platform
            .commit_governed_memory_transaction_with_preconditions(
                StoreMutationBatch {
                    transaction_id: "forged-canonical-envelope".to_string(),
                    operation: "forged.soul".to_string(),
                    scope: super::super::super::StoreEventScope::system("forged.soul"),
                    mutations: vec![StoreMutation::PutJson {
                        namespace: "self_model".to_string(),
                        key: key.to_string(),
                        value: bm_core::compact_runtime::json::to_value(envelope)
                            .expect("envelope json"),
                        event_kind: super::super::super::MemoryStoreEventKind::MemoryControl,
                        plane: "self_model".to_string(),
                        record_key: key.to_string(),
                    }],
                },
                &[StoreJsonPrecondition::Absent {
                    namespace: "self_model".to_string(),
                    key: key.to_string(),
                }],
            )
            .expect_err("primitive canonical envelope must fail closed");
        assert_eq!(
            error.stage(),
            "memory_write_transaction_subject_soul_authority_missing"
        );
    }

    #[test]
    fn generic_operation_cannot_reuse_a_valid_soul_batch_without_typed_authority() {
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(native_profile())
                .expect("in-memory config"),
        )
        .expect("open store");
        let typed = unseeded_plan(&platform, "spv1-sealed-operation-authority");
        let unauthorized_operation = StoreMutationOperationPlan::new(
            typed.operation.identity().clone(),
            typed.operation.intent_digest().to_string(),
            MemoryMutationEffect::Changed,
            2,
            "agent-spv1",
            current_unix_secs(),
        )
        .expect("generic MOR operation");
        assert_eq!(
            unauthorized_operation.transaction_id(),
            typed.batch.transaction_id
        );
        let before = platform
            .export_store_snapshot()
            .expect("snapshot before unauthorized operation");
        let authority = platform.runtime_budget_authority();
        let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("budget lease");
        let error = lease
            .execute(&authority, || {
                platform.commit_memory_mutation_operation_with_runtime_budget(
                    typed.batch,
                    &typed.preconditions,
                    unauthorized_operation,
                    lease.report(),
                )
            })
            .expect_err("generic MOR operation must not inherit typed Soul authority");
        assert_eq!(
            error.stage(),
            "memory_write_transaction_subject_soul_authority_missing"
        );
        assert_eq!(
            platform
                .export_store_snapshot()
                .expect("snapshot after unauthorized operation"),
            before,
            "rejected generic MOR operation must not create Soul roots, receipt, audit, or events"
        );
    }

    #[test]
    fn in_memory_typed_unseeded_commit_and_replay_are_exact() {
        let platform = StorePlatform::open(
            super::super::super::StoreBackendConfig::in_memory(native_profile())
                .expect("in-memory config"),
        )
        .expect("open store");
        commit_and_read_unseeded(&platform);
    }

    #[cfg(feature = "sqlite-store")]
    #[test]
    fn sqlite_reopen_preserves_typed_unseeded_closure_and_durable_result() {
        let path = std::env::temp_dir().join(format!(
            "bm-spv1-sqlite-reopen-{}-{}.sqlite3",
            std::process::id(),
            current_unix_secs()
        ));
        let config = super::super::super::StoreBackendConfig::sqlite(&path, persistent_profile())
            .expect("sqlite config");
        {
            let platform = StorePlatform::open(config.clone()).expect("open sqlite store");
            commit_and_read_unseeded(&platform);
        }
        let reopened = StorePlatform::open(config).expect("reopen sqlite store");
        let authority = reopened.runtime_budget_authority();
        let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).expect("budget lease");
        let read = reopened
            .read_verified_subject_soul(
                "space-spv1",
                "soul-spv1",
                &SubjectSoulReadRequestV1 {
                    target_subject_id: "agent-spv1".to_string(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                },
                lease.report(),
            )
            .expect("reopen verified read");
        assert!(matches!(
            read.outcome,
            SubjectSoulReadOutcomeV1::Verified { .. }
        ));
        // The pinned owner now exists. A different operation cannot reuse
        // the original creation's receipt to claim that it is still absent.
        let new_identity = reopened
            .commit_subject_soul_mutation_with_runtime_budget(
                unseeded_plan(&reopened, "spv1-different-create"),
                lease.report(),
            )
            .expect_err("new creation cannot replay another operation");
        assert_eq!(
            new_identity.into_store_error().stage(),
            "subject_soul_store_expected_state"
        );

        let db = rusqlite::Connection::open(&path).unwrap();
        assert_eq!(db.execute(
            "UPDATE bm_kv_rows SET value_json=json_set(value_json,'$.content_digest',?1) WHERE namespace=?2",
            rusqlite::params!["0".repeat(64), SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE],
        ).unwrap(), 1);
        drop(db);
        let before = std::fs::read(&path).unwrap();
        let corrupt = reopened
            .commit_subject_soul_mutation_with_runtime_budget(
                unseeded_plan(&reopened, "spv1-unseeded-create"),
                lease.report(),
            )
            .expect_err("an invalid durable result cannot turn into a replay");
        assert_eq!(
            corrupt.into_store_error().stage(),
            "subject_soul_store_repair_required"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        drop(reopened);
        std::fs::remove_file(path).expect("remove sqlite test store");
    }
}

pub(super) fn subject_soul_source_address(
    source: &bm_core::memory::SubjectSoulSourceRefV1,
) -> Result<(String, String)> {
    match source {
        bm_core::memory::SubjectSoulSourceRefV1::Transcript(source) => {
            let key = bm_core::memory::ConversationKey::new(
                &source.memory_space_id,
                &source.channel_id,
                &source.conversation_id,
            )?;
            Ok((
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    .into(),
                bm_core::memory::TranscriptTurnHeader::storage_key_for(
                    &key,
                    &source.subject_id,
                    &source.turn_id,
                ),
            ))
        }
        bm_core::memory::SubjectSoulSourceRefV1::Perception(source) => Ok((
            crate::store_internal::perception::PERCEPTION_EPISODE_NAMESPACE.into(),
            crate::store_internal::perception::perception_episode_storage_key(
                &source.memory_space_id,
                &source.subject_id,
                &source.source,
                &source.episode_id,
            )?,
        )),
        bm_core::memory::SubjectSoulSourceRefV1::Evidence(source) => Ok((
            super::super::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            bm_core::memory::scoped_governed_evidence_document_key(
                &source.memory_space_id,
                &source.owner_ref.owner_id,
            )?,
        )),
    }
}

/// Address discovery only. Every backend resolves these keys inside its own
/// transaction fence; callers cannot omit a referencing Soul from a raw delete.
/// This follows existing signed admission and manifest roots, never a scan or
/// a second dependency index.
pub(crate) fn subject_soul_transaction_dependencies(
    namespace: &str,
    value: &Value,
    mut emit: impl FnMut((String, String)) -> Result<()>,
) -> Result<()> {
    let mut owner = None;
    if namespace == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
        let manifest: SubjectSoulScopeManifestV1 = decode_value(value)?;
        manifest
            .validate_contract()
            .map_err(|error| closure_error(error.to_string()))?;
        owner = Some((
            manifest.memory_space_id,
            manifest.subject_id,
            manifest.soul_id,
        ));
        for entry in manifest.entries {
            emit((entry.namespace, entry.physical_key))?;
            for source in entry.source_lineage {
                emit(subject_soul_source_address(&source)?)?;
            }
        }
    } else if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE {
        let head: SubjectSoulLifecycleHeadV1 = decode_value(value)?;
        head.validate_contract()
            .map_err(|error| closure_error(error.to_string()))?;
        owner = Some((head.memory_space_id, head.subject_id, head.soul_id));
        for key in head.retained_revision_refs {
            emit((SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(), key))?;
        }
        for key in head.retained_tombstone_refs {
            emit((SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.into(), key))?;
        }
    } else if namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
        let material: SubjectSoulRevisionMaterialV1 = decode_value(value)?;
        material
            .validate_contract()
            .map_err(|error| closure_error(error.to_string()))?;
        owner = Some((
            material.memory_space_id,
            material.subject_id,
            material.soul_id,
        ));
        for source in material.source_lineage {
            emit(subject_soul_source_address(&source)?)?;
        }
    } else if namespace == RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE {
        let manifest: RelationshipSourceScopeManifestV1 = decode_value(value)?;
        manifest
            .validate_contract()
            .map_err(|error| closure_error(error.to_string()))?;
        emit((
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.into(),
            relationship_source_revision_key(
                &manifest.memory_space_id,
                &manifest.relationship_id,
                manifest.current_revision,
            )?,
        ))?;
        for key in manifest.retained_revision_refs {
            emit((RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.into(), key))?;
        }
    } else if namespace == SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE {
        let projection: SubjectSoulRelationshipProjectionV1 = decode_value(value)?;
        // Its cross-root contract is checked after both exact roots have been
        // materialized. Address discovery grants no read/write authority.
        emit((
            SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
            subject_soul_revision_material_key(
                &projection.memory_space_id,
                &projection.subject_id,
                &projection.soul_id,
                projection.generation,
                projection.soul_revision,
            )?,
        ))?;
        emit((
            RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.into(),
            relationship_source_revision_key(
                &projection.memory_space_id,
                &projection.relationship_id,
                projection.relationship_source_revision,
            )?,
        ))?;
        emit((
            RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.into(),
            super::super::schema::relationship_source_scope_key(
                &projection.memory_space_id,
                &projection.relationship_id,
            )?,
        ))?;
        owner = Some((
            projection.memory_space_id,
            projection.subject_id,
            projection.soul_id,
        ));
    } else if is_subject_global_soul_json_namespace(namespace) {
        let document: SubjectSoulOwnedDocumentV1 = decode_value(value)?;
        document
            .validate_contract()
            .map_err(|error| closure_error(error.to_string()))?;
        owner = Some((
            document.memory_space_id,
            document.subject_id,
            document.soul_id,
        ));
        for source in document.source_lineage {
            emit(subject_soul_source_address(&source)?)?;
        }
    } else if namespace
        == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
    {
        let header: bm_core::memory::TranscriptTurnHeader = decode_value(value)?;
        if header.turn_phase.is_settled() {
            if let Some(admission) = header
                .learning_evidence
                .as_deref()
                .and_then(|evidence| evidence.selection_receipt.as_ref())
                .and_then(|receipt| receipt.soul_source_admission.as_ref())
            {
                admission
                    .owner
                    .validate_contract()
                    .map_err(|error| closure_error(error.to_string()))?;
                if admission.owner.memory_space_id != header.key.memory_space_id
                    || admission.owner.subject_id != header.mounted_subject_id
                {
                    return Err(closure_error(
                        "Transcript Soul admission differs from source owner",
                    ));
                }
                owner = Some((
                    admission.owner.memory_space_id.clone(),
                    admission.owner.subject_id.clone(),
                    admission.owner.soul_id.clone(),
                ));
            }
            if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
                for seq in header.first_item_seq..=header.last_item_seq {
                    emit((
                        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                            .into(),
                        bm_core::memory::TranscriptItemRecord::storage_key_for(
                            &header.key,
                            &header.mounted_subject_id,
                            seq,
                        ),
                    ))?;
                }
            }
        }
    }
    if let Some((space, subject, soul)) = owner {
        let root = subject_soul_scope_key(&space, &subject, &soul)?;
        emit((SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(), root.clone()))?;
        emit((SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), root))?;
    }
    Ok(())
}

pub(super) fn subject_soul_persona_item_addresses(
    json: &BTreeMap<(String, String), Value>,
) -> Result<Vec<(String, String)>> {
    let mut addresses = BTreeSet::new();
    let persona_ns = bm_core::memory::SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence
        .canonical_namespace();
    for ((namespace, _), value) in json {
        if namespace != persona_ns {
            continue;
        }
        let document: SubjectSoulOwnedDocumentV1 = decode_value(value)?;
        for source in &document.source_lineage {
            if !matches!(
                source,
                bm_core::memory::SubjectSoulSourceRefV1::Transcript(_)
            ) {
                continue;
            }
            let turn_addr = subject_soul_source_address(source)?;
            let Some(turn_val) = json.get(&turn_addr) else {
                continue;
            };
            let header: bm_core::memory::TranscriptTurnHeader = decode_value(turn_val)?;
            if header.turn_phase.is_settled()
                && header.item_count > 0
                && header.first_item_seq <= header.last_item_seq
            {
                for seq in header.first_item_seq..=header.last_item_seq {
                    let addr = (
                        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                            .into(),
                        bm_core::memory::TranscriptItemRecord::storage_key_for(
                            &header.key,
                            &header.mounted_subject_id,
                            seq,
                        ),
                    );
                    if !json.contains_key(&addr) {
                        addresses.insert(addr);
                    }
                }
            }
        }
    }
    Ok(addresses.into_iter().collect())
}

pub(crate) fn project_turn_from_json_map(
    json: &BTreeMap<(String, String), Value>,
    header: &bm_core::memory::TranscriptTurnHeader,
) -> Result<bm_core::memory::TranscriptTurnRecord> {
    let mut items = Vec::new();
    if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
        for seq in header.first_item_seq..=header.last_item_seq {
            let key = bm_core::memory::TranscriptItemRecord::storage_key_for(
                &header.key,
                &header.mounted_subject_id,
                seq,
            );
            if let Some(val) = json.get(&(
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                    .to_string(),
                key,
            )) {
                let item: bm_core::memory::TranscriptItemRecord = decode_value(val)?;
                if item.turn_id == header.turn_id {
                    items.push(item);
                }
            }
        }
    }
    bm_core::memory::project_settled_turn_record(header, &items, |_| Ok(None))
        .map_err(|error| closure_error(error.to_string()))
}

pub(super) fn subject_soul_source_addresses(
    json: &BTreeMap<(String, String), Value>,
) -> Result<BTreeSet<(String, String)>> {
    let mut addresses = BTreeSet::new();
    for ((namespace, _), value) in json {
        if namespace != SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
            continue;
        }
        let manifest: SubjectSoulScopeManifestV1 = decode_value(value)?;
        manifest
            .validate_contract()
            .map_err(|error| closure_error(error.to_string()))?;
        for entry in &manifest.entries {
            for source in &entry.source_lineage {
                if !manifest.source_review.withdrawn_sources.contains(source) {
                    addresses.insert(subject_soul_source_address(source)?);
                }
            }
        }
    }
    Ok(addresses)
}

pub(super) fn validate_perception_soul_transcript_binding(
    json: &BTreeMap<(String, String), Value>,
    lineage: &[bm_core::memory::SubjectSoulSourceRefV1],
) -> Result<()> {
    use bm_core::memory::SubjectSoulSourceRefV1;
    let visual = lineage
        .iter()
        .filter_map(|source| match source {
            SubjectSoulSourceRefV1::Perception(source) => Some(source),
            _ => None,
        })
        .collect::<Vec<_>>();
    if visual.is_empty() {
        return Ok(());
    }
    let transcripts = lineage
        .iter()
        .filter(|source| matches!(source, SubjectSoulSourceRefV1::Transcript(_)))
        .map(|source| {
            let header: bm_core::memory::TranscriptTurnHeader = decode_value(
                json.get(&subject_soul_source_address(source)?)
                    .ok_or_else(|| closure_error("visual Soul source lacks Transcript owner"))?,
            )?;
            if !source.matches_turn_header(&header) {
                return Err(closure_error("visual Soul Transcript source is withdrawn"));
            }
            Ok(header)
        })
        .collect::<Result<Vec<_>>>()?;
    if visual.iter().any(|source| {
        !transcripts.iter().any(|header| {
            header
                .perception_source_uses
                .iter()
                .any(|use_ref| &use_ref.source == *source)
        })
    }) {
        return Err(closure_error(
            "visual Soul lineage lacks exact Transcript-bound episode",
        ));
    }
    Ok(())
}

pub(super) fn validate_subject_soul_sources(
    json: &BTreeMap<(String, String), Value>,
) -> Result<()> {
    for ((namespace, key), value) in json {
        if !is_subject_global_soul_json_namespace(namespace) {
            continue;
        }
        let document: SubjectSoulOwnedDocumentV1 = decode_value(value)?;
        if namespace
            == bm_core::memory::SubjectSoulGenerationLayerKindV1::TurnPersonaEvidence
                .canonical_namespace()
        {
            let evidence: bm_core::memory::GovernedTurnPersonaEvidenceV1 =
                decode_value(&document.body)?;
            let source = document
                .source_lineage
                .iter()
                .find(|source| source.transcript().is_some())
                .ok_or_else(|| closure_error("persona evidence requires a Transcript source"))?;
            let header: bm_core::memory::TranscriptTurnHeader = decode_value(
                json.get(&subject_soul_source_address(source)?)
                    .ok_or_else(|| closure_error("persona evidence source is missing"))?,
            )?;
            if document.source_lineage
                != bm_core::memory::SubjectSoulSourceRefV1::closure_from_turn_header(&header)
                    .map_err(|error| closure_error(error.to_string()))?
            {
                return Err(closure_error(
                    "persona evidence lacks exact visual and Transcript causal closure",
                ));
            }
            let admission = header
                .learning_evidence
                .as_deref()
                .and_then(|value| value.selection_receipt.as_ref())
                .and_then(|value| value.soul_source_admission.as_ref())
                .ok_or_else(|| closure_error("persona evidence lacks signed source admission"))?;
            let record = project_turn_from_json_map(json, &header)?;
            evidence.validate_source(admission, &record).map_err(|_| {
                closure_error("persona interpretation differs from canonical evidence")
            })?;
            if evidence.owner.memory_space_id != document.memory_space_id
                || evidence.owner.subject_id != document.subject_id
                || evidence.owner.soul_id != document.soul_id
                || evidence.generation != document.generation
                || !source.matches_turn_header(&header)
            {
                return Err(closure_error("persona evidence owner or source differs"));
            }
        }
        if document.source_lineage.is_empty() {
            continue;
        }
        let root = subject_soul_scope_key(
            &document.memory_space_id,
            &document.subject_id,
            &document.soul_id,
        )?;
        let manifest: SubjectSoulScopeManifestV1 = decode_value(
            json.get(&(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), root))
                .ok_or_else(|| closure_error("source-owned Soul layer has no owning manifest"))?,
        )?;
        if !manifest.entries.iter().any(|entry| {
            entry.namespace == *namespace
                && entry.physical_key == *key
                && entry.source_lineage == document.source_lineage
                && entry.content_digest == document.content_digest
                && entry.generation == document.generation
        }) {
            return Err(closure_error(
                "source-owned Soul layer is orphaned from its exact manifest",
            ));
        }
    }
    for ((namespace, _), value) in json {
        if namespace != SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
            continue;
        }
        let manifest: SubjectSoulScopeManifestV1 = decode_value(value)?;
        manifest
            .validate_contract()
            .map_err(|error| closure_error(error.to_string()))?;
        for entry in &manifest.entries {
            if !entry
                .source_lineage
                .iter()
                .any(|source| manifest.source_review.withdrawn_sources.contains(source))
            {
                validate_perception_soul_transcript_binding(json, &entry.source_lineage)?;
            }
            if !entry.source_lineage.is_empty() {
                let value = json
                    .get(&(entry.namespace.clone(), entry.physical_key.clone()))
                    .ok_or_else(|| closure_error("source-owned Soul layer is missing"))?;
                let (lineage, digest) =
                    if entry.namespace == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
                        let material: SubjectSoulRevisionMaterialV1 = decode_value(value)?;
                        (material.source_lineage, material.content_digest)
                    } else {
                        let document: SubjectSoulOwnedDocumentV1 = decode_value(value)?;
                        (document.source_lineage, document.content_digest)
                    };
                if lineage != entry.source_lineage || digest != entry.content_digest {
                    return Err(closure_error(
                        "source-owned Soul layer differs from its manifest",
                    ));
                }
            }
            for source in &entry.source_lineage {
                if manifest.source_review.withdrawn_sources.contains(source)
                    && matches!(
                        entry.namespace.as_str(),
                        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE
                            | "self_authored_core"
                            | "core_revision_ledger"
                    )
                {
                    // Immutable history and its ledger retain provenance. The
                    // typed review state removes all content authority.
                    continue;
                }
                let value = json
                    .get(&subject_soul_source_address(source)?)
                    .ok_or_else(|| {
                        closure_error("Soul source lineage is missing its exact owner")
                    })?;
                match source {
                    bm_core::memory::SubjectSoulSourceRefV1::Transcript(_) => {
                        let header: bm_core::memory::TranscriptTurnHeader = decode_value(value)?;
                        if !source.matches_turn_header(&header) {
                            return Err(closure_error(
                                "withdrawn or corrected Transcript remains in Soul closure",
                            ));
                        }
                        let admission = header
                            .learning_evidence
                            .as_deref()
                            .and_then(|evidence| evidence.selection_receipt.as_ref())
                            .and_then(|receipt| receipt.soul_source_admission.as_ref())
                            .ok_or_else(|| closure_error("source lacks signed Soul admission"))?;
                        if admission.owner.memory_space_id != manifest.memory_space_id
                            || admission.owner.subject_id != manifest.subject_id
                            || admission.owner.soul_id != manifest.soul_id
                            || admission
                                .generation()
                                .map_err(|error| closure_error(error.to_string()))?
                                != manifest.generation
                        {
                            return Err(closure_error(
                                "source admission differs from retained Soul generation",
                            ));
                        }
                    }
                    bm_core::memory::SubjectSoulSourceRefV1::Perception(expected) => {
                        let (source_ref, ep_space, ep_subject) =
                            crate::store_internal::perception::decode_episode_source_identity(
                                value,
                            )
                            .map_err(|_| closure_error("invalid perception source episode"))?;
                        if source_ref != *expected
                            || ep_space != manifest.memory_space_id
                            || ep_subject != manifest.subject_id
                        {
                            return Err(closure_error(
                                "Perception episode differs from exact Soul source",
                            ));
                        }
                    }
                    bm_core::memory::SubjectSoulSourceRefV1::Evidence(expected) => {
                        validate_evidence_source(value, expected)?;
                    }
                }
            }
        }
    }
    for ((namespace, _), value) in json {
        if namespace != SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE {
            continue;
        }
        let material: SubjectSoulRevisionMaterialV1 = decode_value(value)?;
        let root = subject_soul_scope_key(
            &material.memory_space_id,
            &material.subject_id,
            &material.soul_id,
        )?;
        let manifest: SubjectSoulScopeManifestV1 = decode_value(
            json.get(&(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), root))
                .ok_or_else(|| closure_error("Soul revision lineage lacks current owner root"))?,
        )?;
        if manifest.source_review.denies_revision(&material) {
            continue;
        }
        validate_perception_soul_transcript_binding(json, &material.source_lineage)?;
        for source in &material.source_lineage {
            let value = json
                .get(&subject_soul_source_address(source)?)
                .ok_or_else(|| closure_error("retained revision source is missing"))?;
            let exact = match source {
                bm_core::memory::SubjectSoulSourceRefV1::Transcript(_) => {
                    let header: bm_core::memory::TranscriptTurnHeader = decode_value(value)?;
                    source.matches_turn_header(&header)
                }
                bm_core::memory::SubjectSoulSourceRefV1::Perception(expected) => {
                    let (source_ref, _, _) =
                        crate::store_internal::perception::decode_episode_source_identity(value)
                            .map_err(|_| closure_error("invalid perception source episode"))?;
                    source_ref == *expected
                }
                bm_core::memory::SubjectSoulSourceRefV1::Evidence(expected) => {
                    validate_evidence_source(value, expected)?;
                    true
                }
            };
            if !exact {
                return Err(closure_error(
                    "retained Soul revision has an unrecorded source withdrawal",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn valid_source_review_resolution(
    before: &BackendTransactionState,
    after: &BackendTransactionState,
    root: &str,
    prior: &SubjectSoulScopeManifestV1,
    current: &SubjectSoulScopeManifestV1,
) -> Result<bool> {
    if prior.source_review.pending.is_none()
        || current.source_review.pending.is_some()
        || prior.source_review.epoch != current.source_review.epoch
        || prior.source_review.withdrawn_sources != current.source_review.withdrawn_sources
        || prior.source_review.denied_revisions != current.source_review.denied_revisions
    {
        return Ok(false);
    }
    let head_key = (SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(), root.into());
    let old: SubjectSoulLifecycleHeadV1 = decode_value(
        before
            .json
            .get(&head_key)
            .ok_or_else(|| closure_error("prior review head missing"))?,
    )?;
    let new: SubjectSoulLifecycleHeadV1 = decode_value(
        after
            .json
            .get(&head_key)
            .ok_or_else(|| closure_error("review head missing"))?,
    )?;
    if old.generation != new.generation
        || new.current_revision != old.current_revision.unwrap_or(0).checked_add(1)
    {
        return Ok(false);
    }
    let key = subject_soul_revision_material_key(
        &new.memory_space_id,
        &new.subject_id,
        &new.soul_id,
        new.generation,
        new.current_revision
            .ok_or_else(|| closure_error("review correction has no revision"))?,
    )?;
    let material: SubjectSoulRevisionMaterialV1 = decode_value(
        after
            .json
            .get(&(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(), key))
            .ok_or_else(|| closure_error("review correction material missing"))?,
    )?;
    material
        .validate_contract()
        .map_err(|error| closure_error(error.to_string()))?;
    if material.source_review_basis != prior.source_review.pending_basis()
        || material.source_lineage.is_empty()
        || material
            .source_lineage
            .iter()
            .any(|source| current.source_review.withdrawn_sources.contains(source))
        || new.current_material_digest.as_ref() != Some(&material.content_digest)
    {
        return Ok(false);
    }
    if let Some(digest) = prior
        .source_review
        .pending
        .as_ref()
        .and_then(|pending| pending.founding_material_digest.as_ref())
    {
        let founding = new
            .retained_revision_refs
            .iter()
            .filter_map(|key| {
                after
                    .json
                    .get(&(SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(), key.clone()))
            })
            .map(decode_value::<SubjectSoulRevisionMaterialV1>)
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .find(|candidate| candidate.content_digest == *digest)
            .ok_or_else(|| closure_error("review lawful founding commitment missing"))?;
        bm_core::memory::validate_subject_soul_review_boundaries_v1(&founding, &material.core)
            .map_err(|error| closure_error(error.to_string()))?;
    }
    let entry = current
        .entries
        .iter()
        .find(|entry| entry.namespace == "core_revision_ledger")
        .ok_or_else(|| closure_error("review correction ledger missing"))?;
    let document: SubjectSoulOwnedDocumentV1 = decode_value(
        after
            .json
            .get(&(entry.namespace.clone(), entry.physical_key.clone()))
            .ok_or_else(|| closure_error("review correction ledger document missing"))?,
    )?;
    let ledger: bm_core::memory::CoreRevisionLedger = decode_value(&document.body)?;
    Ok(ledger.entries.last().is_some_and(|entry| {
        entry.correction_kind == Some(bm_core::memory::CoreRevisionCorrectionKind::Correction)
            && entry.corrects_revision == old.current_revision
    }))
}

/// Primitive transactions cannot silently drop lineage or clear a privacy hold.
/// All backends call this before applying the atomic post-image.
pub(crate) fn validate_subject_soul_source_transition(
    before: &BackendTransactionState,
    after: &BackendTransactionState,
) -> Result<()> {
    validate_subject_soul_sources(&after.json)?;
    for (address, previous) in &before.json {
        if address.0 == SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE {
            let prior: SubjectSoulScopeManifestV1 = decode_value(previous)?;
            if let Some(current) = after.json.get(address) {
                let current: SubjectSoulScopeManifestV1 = decode_value(current)?;
                if current.generation == prior.generation {
                    if current.source_review.epoch < prior.source_review.epoch
                        || prior
                            .source_review
                            .withdrawn_sources
                            .iter()
                            .any(|source| !current.source_review.withdrawn_sources.contains(source))
                        || prior.source_review.denied_revisions.iter().any(|revision| {
                            !current.source_review.denied_revisions.contains(revision)
                        })
                    {
                        return Err(closure_error(
                            "same-generation mutation discarded source denial history",
                        ));
                    }
                    if prior.source_review.requires_review()
                        && !current.source_review.requires_review()
                    {
                        let head: SubjectSoulLifecycleHeadV1 = decode_value(
                            after
                                .json
                                .get(&(
                                    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                                    address.1.clone(),
                                ))
                                .ok_or_else(|| closure_error("review root is missing"))?,
                        )?;
                        if head.state != SubjectSoulLifecycleStateV1::Deleted
                            && !valid_source_review_resolution(
                                before, after, &address.1, &prior, &current,
                            )?
                        {
                            return Err(closure_error(
                                "same-generation review requires an exact correction revision",
                            ));
                        }
                    }
                }
            }
        } else if is_subject_global_soul_json_namespace(&address.0) {
            let prior: SubjectSoulOwnedDocumentV1 = decode_value(previous)?;
            if let Some(current) = after.json.get(address) {
                let current: SubjectSoulOwnedDocumentV1 = decode_value(current)?;
                if current.generation == prior.generation
                    && prior
                        .source_lineage
                        .iter()
                        .any(|source| !current.source_lineage.contains(source))
                {
                    let root = subject_soul_scope_key(
                        &current.memory_space_id,
                        &current.subject_id,
                        &current.soul_id,
                    )?;
                    let prior_manifest: SubjectSoulScopeManifestV1 = decode_value(
                        before
                            .json
                            .get(&(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), root.clone()))
                            .ok_or_else(|| closure_error("review prior manifest missing"))?,
                    )?;
                    let current_manifest: SubjectSoulScopeManifestV1 = decode_value(
                        after
                            .json
                            .get(&(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(), root.clone()))
                            .ok_or_else(|| closure_error("review current manifest missing"))?,
                    )?;
                    if !matches!(
                        address.0.as_str(),
                        "self_authored_core" | "core_revision_ledger"
                    ) || !valid_source_review_resolution(
                        before,
                        after,
                        &root,
                        &prior_manifest,
                        &current_manifest,
                    )? {
                        return Err(closure_error(
                            "Soul update discarded inherited source lineage",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Compose source erasure with Transcript/page/job changes while the caller
/// holds the existing Store transaction lock. This function does not commit.
pub(crate) struct SubjectSoulWithdrawalContext<'a> {
    pub(crate) additional_mutations: &'a [StoreMutation],
    pub(crate) additional_preconditions: &'a [StoreJsonPrecondition],
    pub(crate) additional_blob_preconditions: &'a [StoreBlobPrecondition],
    pub(crate) withdrawn_perception_sources: &'a [bm_core::memory::PerceptionEpisodeSourceRef],
    pub(crate) withdrawal_operation: Option<&'a StoreMutationOperationPlan>,
    pub(crate) runtime_budget: &'a RuntimeBudgetReport,
}

pub(crate) fn plan_transcript_subject_soul_withdrawal(
    platform: &StorePlatform,
    scope: &super::super::StoreEventScope,
    records: &[(
        bm_core::memory::TranscriptTurnRecord,
        bm_core::memory::TranscriptTurnRecord,
    )],
    request: &bm_core::memory::TranscriptLifecycleRequest,
    context: SubjectSoulWithdrawalContext<'_>,
) -> Result<Option<SubjectSoulStoreMutationPlan>> {
    let SubjectSoulWithdrawalContext {
        additional_mutations,
        additional_preconditions,
        additional_blob_preconditions,
        withdrawn_perception_sources,
        withdrawal_operation,
        runtime_budget,
    } = context;
    use super::super::{MemoryStoreEvent, MemoryStoreEventKind};
    use bm_core::memory::{
        MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
        SubjectSoulSourceRefV1, SubjectSoulSourceWithdrawalIntentV1,
    };
    let mut owners = BTreeMap::<(String, String, String, u64), Vec<SubjectSoulSourceRefV1>>::new();
    let withdrawn_perception_sources = withdrawn_perception_sources
        .iter()
        .cloned()
        .collect_btree_set();
    for (before, after) in records {
        if !before.permits_post_turn_learning() {
            continue;
        }
        let source = SubjectSoulSourceRefV1::from_transcript(before)
            .map_err(|error| closure_error(error.to_string()))?;
        if source.matches_transcript(after) {
            continue;
        }
        let Some(receipt) = before
            .learning_evidence
            .as_ref()
            .and_then(|evidence| evidence.selection_receipt.as_ref())
        else {
            continue;
        };
        let Some(admission) = &receipt.soul_source_admission else {
            continue;
        };
        platform.verify_procedural_selection_receipt(receipt)?;
        let owner = &admission.owner;
        if owner.memory_space_id != scope.memory_space_id || owner.subject_id != scope.subject_id {
            return Err(closure_error(
                "Transcript withdrawal differs from its admitted Soul owner",
            ));
        }
        let owner_sources = owners
            .entry((
                owner.memory_space_id.clone(),
                owner.subject_id.clone(),
                owner.soul_id.clone(),
                admission
                    .generation()
                    .map_err(|error| closure_error(error.to_string()))?,
            ))
            .or_default();
        owner_sources.push(source);
        for use_ref in &before.perception_source_uses {
            if withdrawn_perception_sources.contains(&use_ref.source) {
                owner_sources.push(SubjectSoulSourceRefV1::Perception(use_ref.source.clone()));
            }
        }
    }
    let mut result = None;
    for ((space, subject, soul_id, generation), sources) in owners {
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: space,
            subject_id: subject,
            soul_id,
        };
        let current = platform
            .read_verified_subject_soul(
                &owner.memory_space_id,
                &owner.soul_id,
                &SubjectSoulReadRequestV1 {
                    target_subject_id: owner.subject_id.clone(),
                    selector: SubjectSoulReadSelectorV1::Current,
                    view: SubjectSoulReadViewV1::OperatorSafe,
                },
                runtime_budget,
            )
            .map_err(SubjectSoulStoreFailure::into_store_error)?;
        let Some(head) = &current.head else {
            continue;
        };
        if head.generation != generation {
            continue;
        } // A completed reset already erased this source generation.
        let sources = bm_core::memory::merge_subject_soul_source_lineage_v1(&owner, [&sources[..]])
            .map_err(|error| closure_error(error.to_string()))?;
        let operation_id = if let Some(op) = withdrawal_operation {
            if op.identity().operation_kind() != MemoryMutationOperationKind::VisualMemoryWithdrawal
                || op.identity().actor_subject_id() != request.requested_by
                || !sources
                    .iter()
                    .any(|source| matches!(source, SubjectSoulSourceRefV1::Perception(_)))
            {
                return Err(closure_error("invalid visual withdrawal authority"));
            }
            op.identity().storage_key()
        } else {
            let request_bytes = bm_core::compact_runtime::json::to_vec(&(request, &sources))
                .map_err(|error| closure_error(error.to_string()))?;
            format!("soul-source-withdrawal:{:x}", Sha256::digest(request_bytes))
        };
        let intent = SubjectSoulSourceWithdrawalIntentV1 {
            operation_id: operation_id.clone(),
            actor_subject_id: request.requested_by.clone(),
            withdrawn_sources: sources,
        };
        let Some(StagedWithdrawal {
            expected_state,
            intent_digest,
            post_head,
            post_manifest,
            snapshot,
            root,
            mut preconditions,
            mut mutations,
        }) = stage_source_withdrawal(
            &owner,
            &current,
            &current.retained_withdrawal_materials()?,
            &intent,
            request.requested_at,
        )?
        else {
            continue;
        };
        if result.is_some() {
            return Err(closure_error(
                "one Transcript withdrawal exceeds its single exact Soul owner transaction",
            ));
        }
        let full_digest = canonical_subject_soul_full_intent_digest(
            &intent_digest,
            additional_mutations,
            additional_preconditions,
            additional_blob_preconditions,
        )?;
        let operation = if let Some(op) = withdrawal_operation {
            op.clone()
        } else {
            let identity = MemoryMutationOperationIdentity::new(
                &operation_id,
                &owner.memory_space_id,
                &owner.subject_id,
                &request.requested_by,
                MemoryMutationOperationKind::ProceduralLifecycle,
            )?;
            StoreMutationOperationPlan::new(
                identity.clone(),
                canonical_mor_intent_digest_from_core_digest(&full_digest)?,
                MemoryMutationEffect::Changed,
                mutations.len() + additional_mutations.len(),
                &request.requested_by,
                request.requested_at,
            )?
        };
        let identity = operation.identity();
        mutations.extend_from_slice(additional_mutations);
        crate::store_internal::merge_json_preconditions(
            &mut preconditions,
            additional_preconditions.iter().cloned(),
        )?;
        mutations.push(StoreMutation::AppendEvent {
            event: Box::new(
                MemoryStoreEvent::new(
                    format!("subject-soul-event:{}", identity.storage_key()),
                    MemoryStoreEventKind::MemoryControl,
                    scope.clone(),
                    request.requested_at,
                )
                .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
                .with_record_key(&root)
                .with_content_hash(&post_head.head_digest)
                .with_payload("action", "source_withdrawal")
                .with_payload("source_review_required", "true"),
            ),
        });
        let batch = StoreMutationBatch {
            transaction_id: operation.transaction_id().to_string(),
            operation: "conversation.transcript.lifecycle.subject_soul".into(),
            scope: scope.clone(),
            mutations,
        };
        let plan = SubjectSoulStoreMutationPlan::new(
            &intent_digest,
            &full_digest,
            expected_state,
            SubjectSoulStorePostImage {
                head: *post_head,
                manifest: *post_manifest,
                current_material: snapshot.current_material,
                current_core: snapshot.current_core,
                current_core_document: snapshot.current_core_document,
                current_ledger: snapshot.current_revision_ledger,
                current_ledger_document: snapshot.current_revision_ledger_document,
            },
            batch,
            preconditions,
            operation,
        )
        .map_err(SubjectSoulStoreFailure::into_store_error)?
        .bind_additional_owner_plan(
            additional_mutations,
            additional_preconditions,
            additional_blob_preconditions,
        )
        .map_err(SubjectSoulStoreFailure::into_store_error)?;
        result = Some(plan);
    }
    Ok(result)
}
