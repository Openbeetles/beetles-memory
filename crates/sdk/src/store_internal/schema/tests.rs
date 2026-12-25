use std::collections::BTreeSet;

use bm_core::memory::{
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2, PostTurnGovernanceJobRefV2,
    PostTurnGovernancePrivacyAuthorityV1,
};

use super::*;
use crate::manifest::validate_store_schema_identity;

#[test]
fn pfi2_producer_documents_have_typed_store_admission_before_first_turn() {
    use bm_core::memory::*;
    let binding = ProceduralProducerBindingV1::build(
        ProceduralProducerSpecV1 {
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
            source_config_ref: "synthetic-host-config".into(),
        },
        ProceduralProducerStateV1::Active,
        MemoryMutationOperationIdentity::new(
            "grant-usage",
            "space-a",
            "agent-a",
            "governor-a",
            MemoryMutationOperationKind::ProceduralProducerControl,
        )
        .unwrap(),
        100,
        None,
    )
    .unwrap();
    let head = ProceduralProducerHeadV1::advance(&binding, None).unwrap();
    let root = ProceduralSubjectValidityRootV1::initialize(
        ProceduralSubjectScopeV1 {
            memory_space_id: binding.spec.scope.memory_space_id.clone(),
            mounted_subject_id: binding.spec.scope.mounted_subject_id.clone(),
        },
        binding.spec.scope.clone(),
        MAX_PROCEDURAL_SUBJECT_SCOPES,
    )
    .unwrap();
    let initialization =
        ProceduralSubjectInitializationV1::new(root.scope.clone(), &binding).unwrap();
    let cases = [
        (
            "procedural_producer_bindings",
            binding.revision_ref().unwrap().material_key(),
            bm_core::compact_runtime::json::to_value(&binding).unwrap(),
        ),
        (
            "procedural_producer_heads",
            head.binding_key.clone(),
            bm_core::compact_runtime::json::to_value(&head).unwrap(),
        ),
        (
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            root.physical_key.clone(),
            bm_core::compact_runtime::json::to_value(&root).unwrap(),
        ),
        (
            PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
            initialization.physical_key.clone(),
            bm_core::compact_runtime::json::to_value(&initialization).unwrap(),
        ),
    ];
    for (namespace, key, value) in cases {
        admit_store_json_document(namespace, &key, &value, "pfi2_typed_admission").expect(
            "producer registration is a typed Store contract independent of first Transcript",
        );
        assert!(admit_store_json_document(
            namespace,
            "foreign-key",
            &value,
            "pfi2_typed_admission"
        )
        .is_err());
        let mut invalid = value;
        invalid["content_digest"] = serde_json::json!("sha256:forged");
        assert!(
            admit_store_json_document(namespace, &key, &invalid, "pfi2_typed_admission").is_err()
        );
    }
}

fn binding(owner: &str, claim: &str, revision: u64) -> GovernedEvidenceOwnerClaimBinding {
    GovernedEvidenceOwnerClaimBinding::new(
        bm_core::memory::scoped_governed_evidence_document_key("space:a", owner).unwrap(),
        claim,
        revision,
        revision,
        format!("content:{revision}"),
        crate::store_internal::schema::namespace_validators::GovernedEvidenceOwnerClaimMetadata {
            owner_incarnation: 1,
            document_id: owner.to_string(),
            scope: bm_core::memory::EvidenceDocumentScope::SubjectPrivate,
            collection_id: None,
            logical_document_id: None,
            part_index: None,
            part_count: None,
            source_kind: bm_core::memory::GovernedEvidenceDocumentSourceKind::StructuredMaterial,
            source_locator_digest: format!("{revision:064x}"),
            privacy: bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
            valid_from: None,
            valid_until: None,
            updated_at: revision,
        },
    )
    .unwrap()
}

#[test]
fn source_claim_manifest_is_order_independent_and_rejects_extra_claims() {
    let manifest = GovernedEvidenceSourceClaimManifest::build(
        "space:a",
        "subject:a",
        [
            binding("owner:b", "claim:b", 2),
            binding("owner:a", "claim:a", 1),
        ],
        8,
    )
    .unwrap();
    validate_governed_evidence_source_claim_scope_closure(
        Some(&manifest),
        "space:a",
        "subject:a",
        [
            binding("owner:a", "claim:a", 1),
            binding("owner:b", "claim:b", 2),
        ],
        8,
    )
    .unwrap();
    assert!(validate_governed_evidence_source_claim_scope_closure(
        Some(&manifest),
        "space:a",
        "subject:a",
        [
            binding("owner:a", "claim:a", 1),
            binding("owner:b", "claim:b", 2),
            binding("owner:extra", "claim:extra", 3),
        ],
        8,
    )
    .is_err());
    assert!(validate_governed_evidence_source_claim_scope_closure(
        None,
        "space:a",
        "subject:a",
        [
            binding("owner:a", "claim:a", 1),
            binding("owner:b", "claim:b", 2)
        ],
        8,
    )
    .is_err());
}

#[test]
fn source_claim_manifest_binds_each_incarnation_and_rejects_replayed_identity() {
    use crate::store_internal::{
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
    };
    use bm_core::memory::*;
    let locator = "opaque://probe/1";
    let group = canonical_recall_evidence_group("observation:probe");
    let body = "temperature: 42 C";
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: "space-a".into(),
        mounted_subject_id: "subject-a".into(),
        document_id: "probe-1".into(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: locator.into(),
        content_digest: governed_evidence_document_content_digest(locator, &group, None, body, &[]),
        canonical_evidence_group: group,
        evidence_family_group: None,
        source_revision: 1,
        body: body.into(),
        chunks: Vec::new(),
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: 90,
    };
    let create = |incarnation| {
        let mut d = draft.clone();
        let subject = bm_core::memory::authorization::SubjectRef::new(
            &d.memory_space_id,
            &d.mounted_subject_id,
            incarnation,
        )
        .unwrap();
        d.mounted_subject_id = subject.owner_component();
        d.document_id = d
            .scope
            .bind_document_id(&d.mounted_subject_id, incarnation, &draft.document_id)
            .unwrap();
        plan_governed_evidence_document_upsert(None, &d, 100, incarnation)
            .changed_document()
            .unwrap()
            .clone()
    };
    let owner = create(7);
    let claim = governed_evidence_source_ref_from_document(&owner).unwrap();
    let original = GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &claim).unwrap();
    assert_eq!(original.owner_incarnation, 7);
    let mut other = owner.clone();
    other.owner_incarnation += 1;
    assert!(governed_evidence_source_ref_from_document(&other).is_err());
    let other = create(8);
    let replacement = governed_evidence_source_ref_from_document(&other).unwrap();
    assert_ne!(owner.physical_key, other.physical_key);
    assert_ne!(claim.physical_key, replacement.physical_key);
    assert!(GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &replacement).is_err());
    let rebound =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&other, &replacement).unwrap();
    assert_ne!(original.binding_digest, rebound.binding_digest);
    let root = |owner: &GovernedEvidenceDocument, binding| {
        GovernedEvidenceSourceClaimManifest::build(
            &owner.memory_space_id,
            &owner.mounted_subject_id,
            [binding],
            8,
        )
        .unwrap()
    };
    let manifest = root(&owner, original);
    assert_ne!(
        manifest.closure_digest,
        root(&other, rebound.clone()).closure_digest
    );
    assert!(manifest
        .validate_exact(
            &owner.memory_space_id,
            &owner.mounted_subject_id,
            [rebound],
            8
        )
        .is_err());

    for (namespace, key, mut value) in [
        (
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
            &owner.physical_key,
            serde_json::to_value(&owner).unwrap(),
        ),
        (
            GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
            &claim.physical_key,
            serde_json::to_value(&claim).unwrap(),
        ),
        (
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
            &manifest.physical_key,
            serde_json::to_value(&manifest).unwrap(),
        ),
    ] {
        let admit = |v: &serde_json::Value| {
            admit_store_json_document(namespace, key, v, "evidence_identity")
        };
        admit(&value).unwrap();
        let identity = |v: &mut serde_json::Value, n: u64| {
            if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE {
                v["owner_claim_bindings"][0]["owner_incarnation"] = n.into();
            } else {
                v["owner_incarnation"] = n.into();
            }
        };
        identity(&mut value, 0);
        assert!(admit(&value).is_err());
        if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE {
            identity(&mut value, 8);
            assert!(admit(&value).is_err());
        }
    }
}

#[test]
fn source_claim_manifest_v1_shape_fails_closed() {
    let old = serde_json::json!({
        "schema_version": 1,
        "physical_key": "manifest",
        "memory_space_id": "space:a",
        "mounted_subject_id": "subject:a",
        "owner_count": 1,
        "claim_count": 1,
        "owner_keys": ["owner:a"],
        "claim_keys": ["claim:a"],
        "owner_keys_digest": "old",
        "claim_keys_digest": "old"
    });
    assert!(
        bm_core::compact_runtime::json::from_value::<GovernedEvidenceSourceClaimManifest>(old)
            .is_err()
    );
}

#[test]
fn source_claim_manifest_key_is_scope_bound() {
    let first = governed_evidence_source_claim_manifest_key("space:a", "subject:a").unwrap();
    let other_space = governed_evidence_source_claim_manifest_key("space:b", "subject:a").unwrap();
    let other_subject =
        governed_evidence_source_claim_manifest_key("space:a", "subject:b").unwrap();
    assert_ne!(first, other_space);
    assert_ne!(first, other_subject);
}

#[test]
fn store_schema_identity_keeps_a_stable_name_and_rejects_old_generations() {
    assert_eq!(STORE_SCHEMA_ID, "beetle_memory_store_schema");
    assert!(validate_store_schema_identity(STORE_SCHEMA_ID, STORE_SCHEMA_VERSION, "test").is_ok());
    for other in [STORE_SCHEMA_VERSION - 1, STORE_SCHEMA_VERSION + 1] {
        assert!(validate_store_schema_identity(STORE_SCHEMA_ID, other, "test").is_err());
    }
    assert!(validate_store_schema_identity("unknown_store", STORE_SCHEMA_VERSION, "test").is_err());
}

#[test]
fn store_rejects_obsolete_governance_job_and_scope_payloads() {
    let identity = PostTurnGovernanceIdentityV2::new(
        "space:v2-reject",
        "subject:v2-reject",
        "llm.gateway",
        "chat:v2-reject",
        "conversation:v2-reject",
        "turn:v2-reject",
    )
    .unwrap();
    let job = PostTurnGovernanceJob::pending(
        identity.clone(),
        1,
        "sha256:1111111111111111111111111111111111111111111111111111111111111111",
        "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        PostTurnGovernanceExecutionBindingV1::Unbound,
        PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest:
                "sha256:3333333333333333333333333333333333333333333333333333333333333333"
                    .to_string(),
        },
        Vec::new(),
        0,
        3,
        1_800_000_000,
    )
    .unwrap();
    let mut v2_job = bm_core::compact_runtime::json::to_value(&job).unwrap();
    let object = v2_job.as_object_mut().unwrap();
    object.insert("schemaVersion".to_string(), serde_json::json!(2));
    object.insert(
        "governanceContractVersion".to_string(),
        serde_json::json!(2),
    );
    object.remove("executionBinding");
    object.remove("privacyAuthority");
    object.insert(
        "governanceModelPolicyRevision".to_string(),
        serde_json::json!(1),
    );
    object.insert("pinnedPrivacyRevision".to_string(), serde_json::json!(1));
    object.insert(
        "pinnedPrivacyDigest".to_string(),
        serde_json::json!(
            "sha256:3333333333333333333333333333333333333333333333333333333333333333"
        ),
    );
    assert!(admit_store_json_document(
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        &job.job_id,
        &v2_job,
        "test",
    )
    .is_err());

    let mut index = PostTurnGovernanceScopeIndexV4::empty(&identity, 1_800_000_000);
    index
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(&job));
    let mut v2_index = bm_core::compact_runtime::json::to_value(&index).unwrap();
    v2_index["schemaVersion"] = serde_json::json!(2);
    v2_index["activeJobs"][0]
        .as_object_mut()
        .unwrap()
        .remove("jobSchemaVersion");
    assert!(admit_store_json_document(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        &index.scope_index_key,
        &v2_index,
        "test",
    )
    .is_err());
}

#[test]
fn relationship_revision_address_and_mor_digest_bridge_have_single_canonical_owners() {
    let revision_key = relationship_source_revision_key("space:a", "relationship:a", 7)
        .expect("relationship revision key");
    assert_eq!(
        revision_key,
        bm_core::memory::canonical_relationship_source_revision_ref_v1(
            "space:a",
            "relationship:a",
            7,
        )
        .expect("Core canonical revision ref")
    );

    let bare = "a".repeat(64);
    assert_eq!(
        canonical_mor_intent_digest_from_core_digest(&bare).expect("canonical bridge"),
        format!("sha256:{bare}")
    );
    assert!(canonical_mor_intent_digest_from_core_digest(&format!("sha256:{bare}")).is_err());
    assert!(canonical_mor_intent_digest_from_core_digest(&"A".repeat(64)).is_err());
    assert!(canonical_mor_intent_digest_from_core_digest(&"a".repeat(63)).is_err());
}

#[test]
fn mutation_receipt_and_audit_are_typed_v10_namespaces() {
    use bm_core::memory::{
        MemoryMutationAuditRecord, MemoryMutationEffect, MemoryMutationOperationIdentity,
        MemoryMutationOperationKind, MemoryMutationReceipt, MEMORY_MUTATION_AUDIT_NAMESPACE,
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
    };

    let identity = MemoryMutationOperationIdentity::new(
        "operation-store-contract",
        "memory-space-main",
        "subject-main",
        "actor-main",
        MemoryMutationOperationKind::Write,
    )
    .unwrap();
    let key = identity.storage_key();
    let transaction_id = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    let intent_digest = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let effect_plan_digest =
        "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    let audit = MemoryMutationAuditRecord::new(
        identity.clone(),
        intent_digest,
        effect_plan_digest,
        transaction_id,
        MemoryMutationEffect::Changed,
        1,
        "actor-main",
        1_800_000_000,
    )
    .unwrap();
    let receipt = MemoryMutationReceipt::new(
        identity,
        intent_digest,
        effect_plan_digest,
        transaction_id,
        MemoryMutationEffect::Changed,
        1,
        1_800_000_000,
    )
    .unwrap();

    assert_eq!(
        classify_store_json_address(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key).unwrap(),
        StoreAddressAdmission::Active(StoreJsonDecoderKind::MemoryMutationReceipt)
    );
    assert_eq!(
        classify_store_json_address(MEMORY_MUTATION_AUDIT_NAMESPACE, &key).unwrap(),
        StoreAddressAdmission::Active(StoreJsonDecoderKind::MemoryMutationAudit)
    );
    admit_store_json_document(
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &key,
        &bm_core::compact_runtime::json::to_value(receipt).unwrap(),
        "test",
    )
    .unwrap();
    admit_store_json_document(
        MEMORY_MUTATION_AUDIT_NAMESPACE,
        &key,
        &bm_core::compact_runtime::json::to_value(audit).unwrap(),
        "test",
    )
    .unwrap();
}

#[test]
fn p8_typed_namespaces_have_one_canonical_registry() {
    let active = store_json_namespaces().collect_btree_set();
    assert_eq!(active.len(), STORE_JSON_NAMESPACE_REGISTRY.len());
    assert_eq!(
        store_blob_namespaces().collect_btree_set().len(),
        STORE_BLOB_NAMESPACE_REGISTRY.len()
    );
    for namespace in [
        LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        RUNTIME_SKILL_RECORD_NAMESPACE,
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
    ] {
        assert!(active.contains(namespace));
    }
    assert!(!active.contains(LEGACY_LONG_TERM_OWNER_NAMESPACE));
    assert!(!active.contains(LEGACY_RUNTIME_SKILL_RECALL_MANIFEST_NAMESPACE));

    assert_eq!(
        classify_store_json_address(LONG_TERM_VERSION_MATERIAL_NAMESPACE, "material:key").unwrap(),
        StoreAddressAdmission::Active(StoreJsonDecoderKind::LongTermVersionMaterial)
    );
    assert_eq!(
        classify_store_json_address(LONG_TERM_HEAD_MANIFEST_NAMESPACE, "head:key").unwrap(),
        StoreAddressAdmission::Active(StoreJsonDecoderKind::LongTermHeadManifest)
    );
    assert_eq!(
        classify_store_json_address(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE, "scope:key")
            .unwrap(),
        StoreAddressAdmission::Active(StoreJsonDecoderKind::LongTermVersionScopeManifest)
    );
    assert_eq!(
        classify_store_json_address(RUNTIME_SKILL_RECORD_NAMESPACE, "skill:key").unwrap(),
        StoreAddressAdmission::Active(StoreJsonDecoderKind::RuntimeSkillOwnerRecord)
    );
    assert_eq!(
        classify_store_json_address(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE, "scope:key").unwrap(),
        StoreAddressAdmission::Active(StoreJsonDecoderKind::RuntimeSkillScopeManifest)
    );
}

#[test]
fn p8_legacy_json_owners_are_explicitly_forbidden() {
    assert_eq!(
        classify_store_json_address(LEGACY_LONG_TERM_OWNER_NAMESPACE, "legacy-owner").unwrap(),
        StoreAddressAdmission::ForbiddenLegacy(StoreLegacyAddressKind::LongTermOwner)
    );
    assert_eq!(
        classify_store_json_address(
            LEGACY_RUNTIME_SKILL_RECALL_MANIFEST_NAMESPACE,
            "legacy-manifest"
        )
        .unwrap(),
        StoreAddressAdmission::ForbiddenLegacy(StoreLegacyAddressKind::RuntimeSkillRecallManifest)
    );
    assert_eq!(
        classify_store_json_address("unknown_namespace", "key").unwrap(),
        StoreAddressAdmission::Unknown
    );
}

#[test]
fn generic_skills_blob_rejects_only_legacy_runtime_skill_addresses() {
    assert_eq!(
        classify_store_blob_address("skills", "agent_skill__pdf", Some(b"# Agent skill")).unwrap(),
        StoreAddressAdmission::Active(StoreBlobDecoderKind::GenericSkill)
    );
    assert_eq!(
        classify_store_blob_address(
            "skills",
            "runtime_skill__release",
            Some(b"not a valid runtime record")
        )
        .unwrap(),
        StoreAddressAdmission::ForbiddenLegacy(StoreLegacyAddressKind::RuntimeSkillBlobKeyPrefix)
    );
    assert_eq!(
        classify_store_blob_address(
            "skills",
            "renamed_runtime_record",
            Some(b" \n<!-- beetle:runtime-skill -->\n# Release")
        )
        .unwrap(),
        StoreAddressAdmission::ForbiddenLegacy(StoreLegacyAddressKind::RuntimeSkillBlobMarker)
    );
    assert_eq!(
        classify_store_blob_address("unknown_blob", "key", Some(b"value")).unwrap(),
        StoreAddressAdmission::Unknown
    );
}

#[test]
fn store_manifest_rejects_unknown_fields() {
    let manifest =
        StoreSchemaManifest::new(StoreBackendKind::InMemory, ProfileId::EspEmbeddedSdk, 1);
    let mut value = bm_core::compact_runtime::json::to_value(manifest).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("legacy_alias".to_string(), serde_json::Value::Bool(true));
    assert!(bm_core::compact_runtime::json::from_value::<StoreSchemaManifest>(value).is_err());
}

#[test]
fn terminal_visibility_tombstone_admission_is_exact_v5_and_canonical() {
    let tombstone = bm_core::memory::LongTermMemoryTombstone {
        source_scope: bm_core::memory::LongTermTombstoneScope::User,
        schema_version: bm_core::memory::LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
        tombstone_id: "tombstone-v5".to_string(),
        record_id: "owner-v5".to_string(),
        operation: bm_core::memory::LongTermControlOperation::Delete,
        last_owner_revision: 2,
        last_source_revision: Some(1),
        previous_digest: "a".repeat(64),
        subject_visibility: bm_core::memory::MemorySubjectVisibilityPolicy::OnlySubjects(vec![
            "agent-a".to_string(),
        ]),
        reason: "terminal visibility contract".to_string(),
        factual_owner_id: "space-v5".to_string(),
        actor_subject_id: Some("agent-a".to_string()),
        memory_space_id: "space-v5".to_string(),
        created_at: 10,
    };
    let key = scoped_long_term_control_storage_key(
        "space-v5",
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        "owner-v5",
    )
    .expect("tombstone key");
    let valid = bm_core::compact_runtime::json::to_value(tombstone).expect("tombstone value");
    admit_store_json_document(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &key,
        &valid,
        "test_tombstone_admission",
    )
    .expect("canonical v5 tombstone");

    let mut missing_policy = valid.clone();
    missing_policy
        .as_object_mut()
        .expect("tombstone object")
        .remove("subject_visibility");
    let error = admit_store_json_document(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &key,
        &missing_policy,
        "test_tombstone_admission",
    )
    .expect_err("missing policy must fail closed");
    assert_eq!(error.stage(), "test_tombstone_admission");

    let mut old_schema = valid.clone();
    old_schema["schema_version"] = serde_json::json!(4);
    admit_store_json_document(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &key,
        &old_schema,
        "test_tombstone_admission",
    )
    .expect_err("old v4 tombstone must fail closed");

    let mut noncanonical = valid;
    noncanonical["subject_visibility"] = bm_core::compact_runtime::json::to_value(
        bm_core::memory::MemorySubjectVisibilityPolicy::OnlySubjects(Vec::new()),
    )
    .expect("invalid policy shape");
    admit_store_json_document(
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        &key,
        &noncanonical,
        "test_tombstone_admission",
    )
    .expect_err("noncanonical policy must fail closed");
}

#[test]
fn unrecognized_transcript_namespace_is_rejected() {
    assert_eq!(crate::manifest::STORE_SCHEMA_VERSION, 36);
    assert_eq!(
        classify_store_json_address("conversation_transcript", "any-turn-key").unwrap(),
        StoreAddressAdmission::ForbiddenLegacy(
            StoreLegacyAddressKind::LegacyConversationTranscript
        )
    );
    let err = admit_store_json_document(
        "conversation_transcript",
        "any-turn-key",
        &serde_json::json!({"turn_id": "legacy"}),
        "test_v33_legacy_rejection",
    )
    .expect_err("legacy conversation_transcript must be rejected in the current Store");
    assert_eq!(err.stage(), "test_v33_legacy_rejection");
}

#[test]
fn single_registry_has_111_json_6_blob_unique_entries_and_fixes_six_privacy_leaks() {
    use std::collections::BTreeSet;

    assert_eq!(STORE_JSON_NAMESPACE_REGISTRY.len(), 111);
    assert_eq!(STORE_BLOB_NAMESPACE_REGISTRY.len(), 6);

    let json_names: BTreeSet<&str> = STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .map(|c| c.namespace)
        .collect();
    assert_eq!(
        json_names.len(),
        111,
        "duplicate JSON namespace in registry"
    );

    let blob_names: BTreeSet<&str> = STORE_BLOB_NAMESPACE_REGISTRY
        .iter()
        .map(|c| c.namespace)
        .collect();
    assert_eq!(blob_names.len(), 6, "duplicate Blob namespace in registry");

    let domains: std::collections::HashSet<StoreNamespaceOwnerDomain> =
        STORE_JSON_NAMESPACE_REGISTRY
            .iter()
            .map(|c| c.owner_domain)
            .collect();
    assert_eq!(
        domains.len(),
        22,
        "all 22 owner domains must be represented"
    );

    // 1. PostTurnGovernance 4 tables & SubjectWorkingContinuity must be LocalProtected/ProtectedLocalOnly.
    for ns in [
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
    ] {
        let c = lookup_json_namespace_contract(ns).expect(ns);
        assert_eq!(
            c.archive_document_policy,
            StoreArchiveDocumentPolicy::LocalProtected
        );
        assert_eq!(
            c.event_disclosure_policy,
            ArchiveEventDisclosurePolicy::ProtectedLocalOnly
        );
    }

    // 2. Local perception policy/tombstone 4 tables & gateway_response_turn_map must be ProtectedLocalOnly.
    for ns in [
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        PERCEPTION_SOURCE_FENCE_NAMESPACE,
        PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        crate::store_internal::unified_transcript::GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
    ] {
        let c = lookup_json_namespace_contract(ns).expect(ns);
        assert_eq!(
            c.archive_document_policy,
            StoreArchiveDocumentPolicy::LocalProtected
        );
        assert_eq!(
            c.event_disclosure_policy,
            ArchiveEventDisclosurePolicy::ProtectedLocalOnly
        );
    }

    // 3. Three conversation recall/transcript index tables must be PrivateArchiveOnly.
    for ns in [
        CONVERSATION_RECALL_MANIFEST_NAMESPACE,
        CONVERSATION_TRANSCRIPT_PAGE_NAMESPACE,
        CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE,
    ] {
        let c = lookup_json_namespace_contract(ns).expect(ns);
        assert_eq!(
            c.archive_document_policy,
            StoreArchiveDocumentPolicy::PrivateArchiveOnly
        );
        assert_eq!(
            c.event_disclosure_policy,
            ArchiveEventDisclosurePolicy::PrivateArchiveOnly
        );
    }

    // 3b. Recall owner scope bindings keep public document closure but redact event history from public archives.
    let rosb = lookup_json_namespace_contract(RECALL_OWNER_SCOPE_BINDING_NAMESPACE)
        .expect("recall_owner_scope_bindings");
    assert_eq!(
        rosb.archive_document_policy,
        StoreArchiveDocumentPolicy::PublicClosure
    );
    assert_eq!(
        rosb.event_disclosure_policy,
        ArchiveEventDisclosurePolicy::PrivateArchiveOnly
    );

    // 4. All 20 SubjectGlobalSoul tables must be covered (no 6 missing tables).
    let global_soul_count = STORE_JSON_NAMESPACE_REGISTRY
        .iter()
        .filter(|c| c.owner_domain == StoreNamespaceOwnerDomain::SubjectGlobalSoul)
        .count();
    assert_eq!(global_soul_count, 20);
}
