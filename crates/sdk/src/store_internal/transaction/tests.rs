use super::*;

#[test]
fn scoped_replacement_existing_search_posting_requires_exact_scope_key_and_root() {
    use crate::store_internal::transcript_query::{
        TranscriptPostingLocatorV1, TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
    };
    use bm_core::memory::{
        ConversationKey, TranscriptLifecycleState, TranscriptLocator, TranscriptRedactionState,
    };
    let root = TranscriptSearchPostingRootV1 {
        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
        memory_space_id: "space-a".into(),
        mounted_subject_id: "subject-a".into(),
        term_digest: term_digest("removed"),
        revision: 2,
        page_count: 1,
        entry_count: 1,
    };
    let page = TranscriptSearchPostingPageV1 {
        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
        memory_space_id: root.memory_space_id.clone(),
        mounted_subject_id: root.mounted_subject_id.clone(),
        term_digest: root.term_digest.clone(),
        page_id: 0,
        revision: 2,
        locators: vec![TranscriptPostingLocatorV1 {
            locator: TranscriptLocator::new(
                ConversationKey::new("space-a", "sdk", "conversation-a").unwrap(),
                "subject-a",
                "turn-a",
                Some("message-a".into()),
                1,
                100,
            )
            .unwrap(),
            lifecycle_state: TranscriptLifecycleState::RawDeleted,
            redaction_state: TranscriptRedactionState::RawDeleted,
            message_sequence: 1,
        }],
    };
    let key = search_posting_key(
        &root.memory_space_id,
        &root.mounted_subject_id,
        &root.term_digest,
        0,
    );
    let root_key = search_root_key(
        &root.memory_space_id,
        &root.mounted_subject_id,
        &root.term_digest,
    );
    let value = bm_core::compact_runtime::json::to_value(&page).unwrap();
    let scope = crate::StoreScopedProjectionScope::subject("space-a", "subject-a").unwrap();
    assert!(existing_scoped_search_owner_is_replaceable(
        TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
        &key,
        &value,
        &scope,
        |namespace, key| {
            assert_eq!(namespace, TRANSCRIPT_SEARCH_ROOT_NAMESPACE);
            assert_eq!(key, root_key);
            Ok(Some(
                bm_core::compact_runtime::json::to_value(&root).unwrap(),
            ))
        },
    )
    .unwrap());
    assert!(!existing_scoped_search_owner_is_replaceable(
        TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
        &key,
        &value,
        &crate::StoreScopedProjectionScope::subject("space-a", "subject-b").unwrap(),
        |_, _| panic!("cross-subject request must not read another subject root"),
    )
    .unwrap());
    let mut forged = page.clone();
    forged.mounted_subject_id = "subject-b".into();
    assert!(!existing_scoped_search_owner_is_replaceable(
        TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
        &key,
        &bm_core::compact_runtime::json::to_value(&forged).unwrap(),
        &crate::StoreScopedProjectionScope::subject("space-a", "subject-b").unwrap(),
        |_, _| panic!("forged same key must fail before root read"),
    )
    .unwrap());
    assert!(existing_scoped_search_owner_is_replaceable(
        TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
        &key,
        &value,
        &scope,
        |_, _| Ok(None),
    )
    .is_err());
    let mut wrong_root = root.clone();
    wrong_root.mounted_subject_id = "subject-b".into();
    assert!(!existing_scoped_search_owner_is_replaceable(
        TRANSCRIPT_SEARCH_POSTING_NAMESPACE,
        &key,
        &value,
        &scope,
        |_, _| Ok(Some(
            bm_core::compact_runtime::json::to_value(&wrong_root).unwrap()
        )),
    )
    .unwrap());
    assert!(!existing_scoped_search_owner_is_replaceable(
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        &key,
        &value,
        &scope,
        |_, _| panic!("must not broaden protected owner replacement"),
    )
    .unwrap());
}

#[test]
fn procedural_projection_roots_require_exact_complete_subject_owner_namespaces() {
    let namespaces = [
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    ]
    .map(str::to_string);
    let scope_a = crate::StoreScopedProjectionScope::subject("space-1", "agent-a").unwrap();
    let scope_b = crate::StoreScopedProjectionScope::subject("space-1", "agent-b").unwrap();
    let roots_a = scoped_projection_root_addresses(&namespaces, &scope_a).unwrap();
    let roots_b = scoped_projection_root_addresses(&namespaces, &scope_b).unwrap();
    assert!(!roots_a.is_empty());
    assert!(roots_a.iter().all(|address| !roots_b.contains(address)));
    assert!(scoped_projection_root_addresses(&namespaces[..2], &scope_a).is_err());
    assert!(scoped_projection_root_addresses(
        &namespaces,
        &crate::StoreScopedProjectionScope::shared_program("space-1").unwrap(),
    )
    .unwrap()
    .is_empty());
}

#[test]
fn procedural_projection_job_membership_is_exact_and_alias_expands_known_index() {
    let identity = bm_core::memory::ProceduralFeedbackIdentityV1::new(
        "space-1",
        "agent-a",
        "sdk",
        "chat-a",
        "conversation-a",
        "turn-a",
    )
    .unwrap();
    let job = ProceduralFeedbackJobV2::pending(
        identity.clone(),
        1,
        format!("sha256:{}", "a".repeat(64)),
        format!("sha256:{}", "b".repeat(64)),
        1,
        4,
        100,
    )
    .unwrap();
    let value = bm_core::compact_runtime::json::to_value(&job).unwrap();
    let scope = crate::StoreScopedProjectionScope::subject("space-1", "agent-a").unwrap();
    assert!(json_document_matches_scoped_projection(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        &job.job_id,
        &value,
        &scope,
    ));
    assert!(!json_document_matches_scoped_projection(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        &job.job_id,
        &value,
        &crate::StoreScopedProjectionScope::subject("space-1", "agent-b").unwrap(),
    ));
    let alias = TranscriptConversationAlias::new(
        "space-1",
        "agent-a",
        "sdk",
        "chat-a",
        "conversation-a",
        100,
    )
    .unwrap();
    let mut index = ProceduralFeedbackScopeIndexV2::empty(&identity.producer_scope(), 100).unwrap();
    index
        .active_jobs
        .push(bm_core::memory::ProceduralFeedbackJobRefV2::from_job(&job));
    let documents = BTreeMap::from([
        (
            ("conversation_transcript_alias".into(), alias.storage_key()),
            bm_core::compact_runtime::json::to_value(&alias).unwrap(),
        ),
        (
            (
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.into(),
                index.scope_index_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&index).unwrap(),
        ),
    ]);
    let dependencies = scoped_procedural_dependency_addresses(
        &documents,
        &BTreeSet::from([
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        ]),
        &scope,
    )
    .unwrap();
    assert!(dependencies.contains(&(
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.into(),
        identity.scope_id()
    )));
    assert!(dependencies.contains(&(PROCEDURAL_FEEDBACK_JOB_NAMESPACE.into(), job.job_id)));
    index.scope_index_key = format!("procedural_feedback_scope:sha256:{}", "f".repeat(64));
    assert!(!json_document_matches_scoped_projection(
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        &index.scope_index_key,
        &bm_core::compact_runtime::json::to_value(&index).unwrap(),
        &scope,
    ));
}

struct ExactEvidenceTestSession {
    json: BTreeMap<(String, String), Value>,
    read: StoreReadSessionState,
}

impl ExactEvidenceTestSession {
    fn new(json: BTreeMap<(String, String), Value>) -> Self {
        Self {
            json,
            read: StoreReadSessionState::new(StoreCapacityBudget::full()),
        }
    }
}

impl StoreImmutableReadSession for ExactEvidenceTestSession {
    fn read_json_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownJsonRead>> {
        addresses
            .iter()
            .map(|(namespace, key)| {
                self.read.record_json(
                    namespace,
                    key,
                    self.json.get(&(namespace.clone(), key.clone())).cloned(),
                )
            })
            .collect()
    }

    fn read_blob_known_keys(
        &mut self,
        addresses: &[(String, String)],
    ) -> Result<Vec<StoreBoundedKnownBlobRead>> {
        addresses
            .iter()
            .map(|(namespace, key)| self.read.record_blob(namespace, key, None))
            .collect()
    }

    fn receipt(&self) -> Result<StoreReadReceipt> {
        self.read.receipt()
    }
}

#[test]
fn immutable_read_session_failure_poison_blocks_later_reads_and_receipt() {
    let mut capacity = StoreCapacityBudget::full();
    capacity.kv_max_entries = 1;
    let mut read = StoreReadSessionState::new(capacity);

    read.record_json(
        "session",
        "first",
        Some(serde_json::json!({"generation": 1})),
    )
    .expect("first read fits the pinned budget");
    let error = read
        .record_json(
            "session",
            "second",
            Some(serde_json::json!({"generation": 1})),
        )
        .expect_err("entry plus one must fail closed");
    assert_eq!(error.stage(), "store_consistent_read_budget_exceeded");

    let later_error = read
        .record_json("session", "third", None)
        .expect_err("a failed immutable session cannot resume");
    assert_eq!(later_error.stage(), "store_immutable_read_session_poisoned");
    let receipt_error = read
        .receipt()
        .expect_err("a failed immutable session cannot attest a partial transcript");
    assert_eq!(
        receipt_error.stage(),
        "store_immutable_read_session_poisoned"
    );
}

#[test]
fn catalog_checkpoints_keep_one_compact_receipt_across_batches() {
    let mut read = StoreReadSessionState::new(StoreCapacityBudget::full());
    read.begin_catalog_scan().unwrap();
    let first = serde_json::json!({"generation": 1});
    let second = serde_json::json!({"generation": 2});
    read.record_json("catalog", "first", Some(first.clone()))
        .unwrap();
    let first_batch = read.checkpoint_catalog_batch().unwrap();
    assert_eq!(first_batch.entry_count, 1);
    assert!(read.json_reads.is_empty());
    assert_eq!(read.json_bytes, 0);
    read.record_json("catalog", "second", Some(second.clone()))
        .unwrap();
    let second_batch = read.checkpoint_catalog_batch().unwrap();
    let receipt = read.receipt().unwrap();
    assert_eq!(receipt.entry_count, 2);
    assert_eq!(receipt.json_doc_count, 2);
    assert_eq!(
        receipt.json_bytes,
        first_batch.json_bytes + second_batch.json_bytes
    );
    assert_eq!(receipt.blob_count, 0);
    assert_eq!(read.catalog_checkpoints, 2);

    let mut reversed = StoreReadSessionState::new(StoreCapacityBudget::full());
    reversed.begin_catalog_scan().unwrap();
    reversed
        .record_json("catalog", "second", Some(second))
        .unwrap();
    reversed.checkpoint_catalog_batch().unwrap();
    reversed
        .record_json("catalog", "first", Some(first))
        .unwrap();
    reversed.checkpoint_catalog_batch().unwrap();
    assert_ne!(
        receipt.state_digest,
        reversed.receipt().unwrap().state_digest
    );
}

#[test]
fn catalog_checkpoint_cap_poison_blocks_partial_receipt() {
    let mut capacity = StoreCapacityBudget::full();
    capacity.kv_max_entries = 1;
    let mut read = StoreReadSessionState::new(capacity);
    read.begin_catalog_scan().unwrap();
    read.record_json("catalog", "first", None).unwrap();
    read.checkpoint_catalog_batch().unwrap();
    read.record_json("catalog", "second", None).unwrap();
    let error = read.checkpoint_catalog_batch().unwrap_err();
    assert_eq!(error.stage(), "store_consistent_read_budget_exceeded");
    assert_eq!(
        read.receipt().unwrap_err().stage(),
        "store_immutable_read_session_poisoned"
    );
}

#[test]
fn catalog_checkpoint_overflow_never_commits_partial_counters() {
    let mut read = StoreReadSessionState::new(StoreCapacityBudget::full());
    read.begin_catalog_scan().unwrap();
    read.catalog_receipt.blob_bytes = usize::MAX;
    let before = read.catalog_receipt.clone();
    read.record_blob("catalog", "blob", Some(vec![1])).unwrap();
    let error = read.checkpoint_catalog_batch().unwrap_err();
    assert_eq!(error.stage(), "store_catalog_read_session");
    assert_eq!(read.catalog_receipt, before);
    assert_eq!(
        read.receipt().unwrap_err().stage(),
        "store_immutable_read_session_poisoned"
    );
}

#[test]
fn exact_evidence_absence_never_reads_an_owner_outside_the_subject_manifest() {
    let memory_space_id = "space:manifest-first";
    let mounted_subject_id = "subject:a";
    let other_subject_owner_key = "owner:subject-b";
    let missing_owner_key = "owner:missing";
    let manifest = GovernedEvidenceSourceClaimManifest::build(
        memory_space_id,
        mounted_subject_id,
        Vec::<GovernedEvidenceOwnerClaimBinding>::new(),
        8,
    )
    .expect("empty subject manifest");
    let json = BTreeMap::from([
        (
            (
                GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                manifest.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(&manifest).expect("manifest value"),
        ),
        (
            (
                GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                other_subject_owner_key.to_string(),
            ),
            serde_json::json!({"mounted_subject_id": "subject:b"}),
        ),
    ]);
    let read_absence = |owner_key: &str| {
        let mut session = ExactEvidenceTestSession::new(json.clone());
        read_governed_evidence_exact_in_session(
            &mut session,
            &StoreGovernedEvidenceExactReadRequest {
                memory_space_id: memory_space_id.to_string(),
                mounted_subject_id: mounted_subject_id.to_string(),
                owner_keys: vec![owner_key.to_string()],
                include_all_manifest_bindings: false,
                allow_missing_manifest_for_empty_scope: false,
            },
        )
        .expect("manifest-first exact absence")
    };

    let other_subject = read_absence(other_subject_owner_key);
    let missing = read_absence(missing_owner_key);

    assert_eq!(&other_subject.manifest, &missing.manifest);
    assert_eq!(&other_subject.scope_index, &missing.scope_index);
    assert_eq!(other_subject.entry_count, 1);
    assert_eq!(other_subject.entry_count, missing.entry_count);
    assert_eq!(other_subject.json_bytes, missing.json_bytes);
    assert_eq!(other_subject.blob_bytes, missing.blob_bytes);
    assert_eq!(&other_subject.receipt, &missing.receipt);
    for result in [&other_subject, &missing] {
        assert_eq!(result.reads.len(), 1);
        assert!(result.reads[0].owner.is_none());
        assert!(result.reads[0].claim_key.is_none());
        assert!(result.reads[0].claim.is_none());
    }
}

#[test]
fn scoped_recall_manifest_rejects_cross_subject_owner_smuggling() {
    let owner_value = serde_json::json!({"content": "subject-b session"});
    let owner = crate::store_internal::recall_index::RecallIndexAddress::json(
        "session",
        "session-b",
        1,
        1,
        &owner_value,
    )
    .expect("owner address");
    let manifest = ArchiveRecallManifest::build(1, "space-a", "subject-a", [owner.clone()])
        .expect("archive manifest");
    let binding = RecallOwnerScopeBinding::build(
        "space-a",
        "subject-b",
        "json",
        &owner.namespace,
        &owner.key,
        &owner.content_sha256,
    )
    .expect("subject-b binding");
    let json = BTreeMap::from([
        ((owner.namespace.clone(), owner.key.clone()), owner_value),
        (
            (
                RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                binding.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(binding).expect("binding value"),
        ),
        (
            (
                ARCHIVE_RECALL_MANIFEST_NAMESPACE.to_string(),
                manifest.physical_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(manifest).expect("manifest value"),
        ),
    ]);

    let error = validate_scoped_recall_manifest_documents(
        &json,
        &BTreeMap::new(),
        &crate::StoreScopedProjectionScope::subject("space-a", "subject-a").expect("scope"),
    )
    .expect_err("subject-b owner must not be admitted into subject-a recall manifest");

    assert_eq!(error.stage(), "typed_recall_manifest_closure");
    assert!(error.to_string().contains("subject scope"));
}

#[test]
fn scoped_control_manifest_rejects_cross_subject_control_record_smuggling() {
    let memory_space_id = "space-a";
    let mounted_subject_id = "subject-a";
    let revision = bm_core::memory::LongTermMemoryControlRevision {
        basis: bm_core::memory::LongTermTransitionBasis::ExplicitControl,
        schema_version: bm_core::memory::LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: "revision-b".to_string(),
        memory_space_id: memory_space_id.to_string(),
        factual_owner_id: "subject-b".to_string(),
        operation: bm_core::memory::LongTermControlOperation::Correct,
        transition: bm_core::memory::GovernedOwnerTransition {
            predecessor: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                bm_core::memory::GovernedMemoryOwnerRef::new(
                    bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                    "record-b",
                ),
                1,
            )
            .expect("predecessor"),
            terminated_at: 2,
            termination: bm_core::memory::GovernedOwnerTermination::Corrected,
            successor: Some(
                bm_core::memory::GovernedOwnerRevisionRef::try_new(
                    bm_core::memory::GovernedMemoryOwnerRef::new(
                        bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                        "record-b",
                    ),
                    2,
                )
                .expect("successor"),
            ),
        },
        predecessor_material_digest: "before".to_string(),
        successor_material_digest: Some("after".to_string()),
        governed_evidence_refs: Vec::new(),
        invalidation_reason_code: None,
        reason: "cross-subject fixture".to_string(),
        actor_subject_id: Some("governor".to_string()),
        created_at: 1,
        content_digest: "fixture".to_string(),
    };
    let revision_key = bm_core::memory::scoped_long_term_control_storage_key(
        memory_space_id,
        bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision.revision_id,
    )
    .expect("revision key");
    let revision_value =
        bm_core::compact_runtime::json::to_value(revision).expect("revision value");
    let entry = crate::store_internal::schema::ControlPlaneScopeEntry::from_json(
        bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &revision_key,
        &revision_value,
    )
    .expect("manifest entry");
    let manifest =
        ControlPlaneScopeManifest::build(1, memory_space_id, memory_space_id, [entry], 8)
            .expect("manifest");
    let mut json = BTreeMap::from([(
        (
            bm_core::memory::LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
            revision_key,
        ),
        revision_value,
    )]);
    json.insert(
        (
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            manifest.physical_key.clone(),
        ),
        bm_core::compact_runtime::json::to_value(manifest).expect("manifest value"),
    );

    let error = validate_scoped_control_plane_documents(
        &json,
        &crate::StoreScopedProjectionScope::subject(memory_space_id, mounted_subject_id)
            .expect("scope"),
        8,
    )
    .expect_err("subject-b record must not be admitted into subject-a manifest");

    assert_eq!(error.stage(), "control_plane_scope_manifest");
    assert!(error.to_string().contains("owner scope"));
}

#[test]
fn p8_scoped_projection_roots_are_typed_by_physical_owner() {
    let subject_scope =
        crate::StoreScopedProjectionScope::subject("space-a", "subject-a").expect("subject");
    let subject_roots = scoped_projection_root_addresses(
        &[
            crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
            crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
            crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            crate::store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
        ],
        &subject_scope,
    )
    .expect("subject roots")
    .into_iter()
    .collect_btree_set();
    assert_eq!(
        subject_roots,
        BTreeSet::from([
            (
                crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                    .to_string(),
                bm_core::memory::long_term_version_scope_manifest_key("space-a", "space-a")
                    .expect("long-term root"),
            ),
            (
                crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                bm_core::skills::runtime_skill_scope_manifest_key(
                    "space-a",
                    &bm_core::skills::RuntimeSkillOwningScope::Subject {
                        mounted_subject_id: "subject-a".to_string(),
                    },
                )
                .expect("runtime-skill subject root"),
            ),
        ])
    );

    let shared_scope =
        crate::StoreScopedProjectionScope::shared_program("space-a").expect("shared program");
    let shared_roots = scoped_projection_root_addresses(
        &[
            crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
            crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
            crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            crate::store_internal::schema::RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
        ],
        &shared_scope,
    )
    .expect("shared-program roots");
    assert_eq!(
        shared_roots,
        vec![(
            crate::store_internal::schema::RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            bm_core::skills::runtime_skill_scope_manifest_key(
                "space-a",
                &bm_core::skills::RuntimeSkillOwningScope::SharedProgram,
            )
            .expect("runtime-skill shared root"),
        )]
    );
}

#[test]
fn p8_scoped_projection_events_require_exact_physical_owner() {
    let subject_scope =
        crate::StoreScopedProjectionScope::subject("space-a", "subject-a").expect("subject");
    let shared_scope =
        crate::StoreScopedProjectionScope::shared_program("space-a").expect("shared program");
    let subject_event = MemoryStoreEvent::new(
        "subject-event",
        MemoryStoreEventKind::MemoryProjection,
        StoreEventScope::new("agent", "owner", "runtime", "chat")
            .with_memory_space("space-a")
            .with_subject("subject-a"),
        1,
    );
    let shared_event = MemoryStoreEvent::new(
        "shared-event",
        MemoryStoreEventKind::MemoryProjection,
        StoreEventScope::new("agent", "owner", "runtime", "chat")
            .with_memory_space("space-a")
            .with_subject("subject-a")
            .with_shared_program(),
        1,
    );

    assert!(event_matches_scoped_projection(
        &subject_event,
        &subject_scope
    ));
    assert!(!event_matches_scoped_projection(
        &shared_event,
        &subject_scope
    ));
    assert!(event_matches_scoped_projection(
        &shared_event,
        &shared_scope
    ));
    assert!(!event_matches_scoped_projection(
        &subject_event,
        &shared_scope
    ));
}

#[test]
fn p8_scoped_projection_manifests_expand_exact_known_key_closure() {
    let subject_scope =
        crate::StoreScopedProjectionScope::subject("space-a", "subject-a").expect("subject");
    let long_term_owner = bm_core::memory::GovernedMemoryOwnerRef::new(
        bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
        "memory-a",
    );
    let long_term_root_key =
        bm_core::memory::long_term_version_scope_manifest_key("space-a", "space-a")
            .expect("long-term root key");
    let long_term_head_key =
        bm_core::memory::long_term_version_head_key("space-a", "space-a", &long_term_owner)
            .expect("long-term head key");
    let long_term_root = bm_core::memory::LongTermMemoryVersionScopeManifest {
        schema_version: bm_core::memory::LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        physical_key: long_term_root_key.clone(),
        memory_space_id: "space-a".to_string(),
        factual_owner_id: "space-a".to_string(),
        manifest_revision: 1,
        head_bindings: vec![bm_core::memory::LongTermMemoryVersionHeadBinding {
            owner_ref: long_term_owner.clone(),
            head_physical_key: long_term_head_key.clone(),
            head_content_digest: "0".repeat(64),
            head_manifest_revision: 1,
        }],
        transition_bindings: Vec::new(),
        head_count: 1,
        material_count: 1,
        transition_count: 0,
        closure_digest: "0".repeat(64),
    };
    let long_term_head = bm_core::memory::LongTermMemoryHeadManifest {
        schema_version: bm_core::memory::LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: "space-a".to_string(),
        factual_owner_id: "space-a".to_string(),
        owner_ref: long_term_owner.clone(),
        current_revision: 1,
        retained_revision_digests: vec![bm_core::memory::LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: "0".repeat(64),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let long_term_docs = BTreeMap::from([
        (
            (
                LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
                long_term_root_key,
            ),
            bm_core::compact_runtime::json::to_value(long_term_root).expect("long-term root"),
        ),
        (
            (
                LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
                long_term_head_key.clone(),
            ),
            bm_core::compact_runtime::json::to_value(long_term_head).expect("long-term head"),
        ),
    ]);
    let long_term_dependencies = scoped_projection_dependency_addresses(
        &long_term_docs,
        &[
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
            LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
        ],
        &subject_scope,
    )
    .expect("long-term dependencies")
    .into_iter()
    .collect_btree_set();
    assert!(long_term_dependencies.contains(&(
        LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
        long_term_head_key,
    )));
    assert!(long_term_dependencies.contains(&(
        LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
        bm_core::memory::long_term_version_material_key("space-a", "space-a", &long_term_owner, 1,)
            .expect("long-term material key"),
    )));

    let shared_scope =
        crate::StoreScopedProjectionScope::shared_program("space-a").expect("shared program");
    let runtime_creation_ref = bm_core::skills::RuntimeSkillCreationRef::ReplayPromotion {
        candidate_ref: "test:shared-program-archive".to_string(),
        verification_receipt_digest:
            "sha256:0000000000000000000000000000000000000000000000000000000000000000".to_string(),
    };
    let runtime_owner_id = bm_core::skills::canonical_runtime_skill_owner_id(
        "space-a",
        &bm_core::skills::RuntimeSkillOwningScope::SharedProgram,
        &runtime_creation_ref,
    )
    .expect("canonical runtime owner id");
    let runtime_owner = bm_core::memory::GovernedMemoryOwnerRef::new(
        bm_core::memory::GovernedMemoryOwnerPlane::RuntimeSkill,
        runtime_owner_id.clone(),
    );
    let runtime_owning_scope = bm_core::skills::RuntimeSkillOwningScope::SharedProgram;
    let runtime_root_key =
        bm_core::skills::runtime_skill_scope_manifest_key("space-a", &runtime_owning_scope)
            .expect("runtime root key");
    let runtime_owner_key = bm_core::skills::canonical_runtime_skill_owner_key(
        "space-a",
        &runtime_owning_scope,
        &runtime_owner_id,
    )
    .expect("runtime owner key");
    let runtime_root = bm_core::skills::RuntimeSkillScopeManifest::build(
        1,
        "space-a",
        runtime_owning_scope,
        vec![bm_core::skills::RuntimeSkillOwnerBinding {
            owner_ref: runtime_owner,
            owner_revision: 1,
            owner_physical_key: runtime_owner_key.clone(),
            privacy_class: bm_core::memory::MemoryPrivacyClass::PublicRuntime,
            content_digest: format!("sha256:{}", "0".repeat(64)),
        }],
        8,
    )
    .expect("runtime root");
    let runtime_dependencies = scoped_projection_dependency_addresses(
        &BTreeMap::from([(
            (
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                runtime_root_key,
            ),
            bm_core::compact_runtime::json::to_value(runtime_root).expect("runtime root"),
        )]),
        &[
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
        ],
        &shared_scope,
    )
    .expect("runtime dependencies");
    assert_eq!(
        runtime_dependencies,
        vec![(
            RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
            runtime_owner_key
        )]
    );
}

#[test]
fn transaction_report_budget_comes_from_the_backend_locked_post_image() {
    let mut capacity = StoreCapacityBudget::full();
    capacity.kv_max_entries = 4;
    capacity.event_log_max_items = 4;
    let mut current = BackendTransactionState::default();
    current.json.insert(
        ("session".to_string(), "existing".to_string()),
        serde_json::json!({"revision": 1}),
    );
    let request = StoreTransactionRequest::new(
        "backend-budget",
        Vec::new(),
        vec![StoreEngineMutation::PutJson {
            namespace: "session".to_string(),
            key: "next".to_string(),
            value: serde_json::json!({"revision": 2}),
        }],
        None,
    );

    let authority = StoreAdmissionAuthority::new();
    let admission = StoreTransactionAdmission::for_nonproduction_harness(capacity, &authority);
    let plan = apply_transaction(
        &admission,
        &request,
        &StoreTransactionContext {
            touched: current,
            usage: StoreBackendUsage {
                kv_entries: 1,
                blob_bytes: 0,
                event_count: 0,
            },
            existing_event_ids: BTreeSet::new(),
        },
    )
    .unwrap();

    assert_eq!(plan.report.budget_report.required_kv_entries, 1);
    assert_eq!(plan.report.budget_report.remaining_kv_entries, 2);
    assert_eq!(plan.report.budget_report.remaining_events, 4);
    assert_eq!(
        plan.report.budget_report.admission_report_id,
        "nonproduction-replay-harness"
    );
}

#[test]
fn backend_budget_counts_json_and_blob_entries_together() {
    let mut capacity = StoreCapacityBudget::full();
    capacity.kv_max_entries = 1;
    let current = BackendTransactionState::default();
    let request = StoreTransactionRequest::new(
        "backend-kv-budget",
        Vec::new(),
        vec![
            StoreEngineMutation::PutJson {
                namespace: "session".to_string(),
                key: "json".to_string(),
                value: serde_json::json!({"revision": 1}),
            },
            StoreEngineMutation::PutBlob {
                namespace: "memory".to_string(),
                key: "blob".to_string(),
                value: vec![1],
            },
        ],
        None,
    );

    let authority = StoreAdmissionAuthority::new();
    let admission = StoreTransactionAdmission::for_nonproduction_harness(capacity, &authority);
    let error = apply_transaction(
        &admission,
        &request,
        &StoreTransactionContext {
            touched: current,
            usage: StoreBackendUsage::default(),
            existing_event_ids: BTreeSet::new(),
        },
    )
    .expect_err("json and blob entries share the kv entry budget");

    assert_eq!(error.stage(), "store_budget_exceeded");
}

#[test]
fn stale_blob_digest_precondition_rejects_without_a_post_image() {
    let mut current = BackendTransactionState::default();
    current.blobs.insert(
        ("skills".to_string(), "owner.md".to_string()),
        b"concurrent-owner".to_vec(),
    );
    let request = StoreTransactionRequest::new(
        "blob-cas",
        Vec::new(),
        vec![StoreEngineMutation::PutBlob {
            namespace: "skills".to_string(),
            key: "owner.md".to_string(),
            value: b"stale-plan".to_vec(),
        }],
        None,
    )
    .with_blob_preconditions(vec![StoreBlobPrecondition::ExactDigest {
        namespace: "skills".to_string(),
        key: "owner.md".to_string(),
        content_digest: format!("sha256:{:x}", Sha256::digest(b"observed-before")),
    }]);
    let authority = StoreAdmissionAuthority::new();
    let admission = StoreTransactionAdmission::for_nonproduction_harness(
        StoreCapacityBudget::full(),
        &authority,
    );
    let context = StoreTransactionContext {
        touched: current.clone(),
        usage: StoreBackendUsage {
            kv_entries: 1,
            blob_bytes: b"concurrent-owner".len(),
            event_count: 0,
        },
        existing_event_ids: BTreeSet::new(),
    };

    let error = apply_transaction(&admission, &request, &context)
        .expect_err("a stale SkillStorage plan must fail before mutation");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_precondition_failed"
    );
    assert_eq!(context.touched.blobs, current.blobs);
    assert!(context.touched.events.is_empty());
    let safe = crate::ProceduralLearningSdkError::from_owner_error(
        crate::ProceduralLearningSdkOperation::Reconcile,
        &error,
    );
    assert_eq!(
        safe.key,
        crate::ProceduralLearningErrorKeyV1::EvidenceConflict
    );
    assert_eq!(
        safe.disposition,
        crate::ProceduralLearningSdkErrorDisposition::ExpectedStateConflict
    );
    assert!(matches!(error, Error::Conflict { .. }));
}

#[test]
fn transaction_admission_rejects_a_different_store_authority() {
    let capacity = StoreCapacityBudget::full();
    let issuer = StoreAdmissionAuthority::new();
    let other_store = StoreAdmissionAuthority::new();
    let admission = StoreTransactionAdmission::for_nonproduction_harness(capacity, &issuer);

    let error = admission
        .validate_inside_engine_fence(capacity, &other_store)
        .expect_err("store admission authority must be instance-bound");

    assert_eq!(error.stage(), "memory_write_transaction_resource_admission");
    assert!(error.to_string().contains("different store authority"));
    let safe = crate::ProceduralLearningSdkError::from_owner_error(
        crate::ProceduralLearningSdkOperation::ProducerControl,
        &error,
    );
    assert_eq!(
        safe.disposition,
        crate::ProceduralLearningSdkErrorDisposition::RepairRequired
    );
}
