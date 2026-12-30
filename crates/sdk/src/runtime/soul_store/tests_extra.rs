//! Stage S-2a golden-vector parity & security regression tests (B1–B3, H2–H4, M1–M2).

use bm_core::memory::authorization::SubjectAuthorityRoot;
use bm_core::memory::{
    canonical_recall_evidence_group, governed_evidence_document_content_digest,
    governed_evidence_source_ref_from_document, plan_governed_evidence_document_upsert,
    plan_subject_soul_provision_v1, EvidenceDocumentScope, GovernedEvidenceDocument,
    GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, MemoryEvidenceAuthority, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryPrivacyClass, PerceptionSourceKey, ResidueCounts,
    ResidueSelection, SubjectDescriptor, SubjectKind, SubjectRegistry, SubjectSoulExpectedStateV1,
    SubjectSoulLifecycleErrorKey, SubjectSoulManifestAddressV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadRequestV1,
    SubjectSoulReadSelectorV1, SubjectSoulReadViewV1, SubjectSoulRevisionAddressBindingsV1,
    SubjectSoulSourceRefV1, SubjectVisibility, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::ErrorClass;
use serde_json::json;

use crate::runtime::soul_store::keys::{
    canonical_subject_soul_full_intent_digest, perception_episode_storage_key,
    relationship_source_revision_key, relationship_source_scope_key, soul_layer_key,
    subject_soul_generation_tombstone_key, subject_soul_relationship_projection_key,
    subject_soul_revision_material_key, subject_soul_scope_key, validate_soul_layer_doc,
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE, SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::read::has_live_source;
use crate::runtime::soul_store::tests::{
    native_profile, now_secs, safe_soul_event, sample_charter, sample_owner,
};
use crate::runtime::soul_store::write::{SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage};
use crate::runtime::soul_store::{SoulStore, SubjectSoulStoreFailureStage};
use crate::runtime::subject_authority_store::{subject_authority_key, SubjectAuthorityStore};
use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE;
use crate::storage::types::{Mutation, Precondition, WriteBatch, WritePrivilege};
use crate::storage::MemoryStorage;

#[test]
fn canonical_keys_match_independent_golden_literals_and_legacy_encoders() {
    let owner = sample_owner();

    // Independent hardcoded golden SHA-256 literal vectors (anti-tautology).
    const GOLDEN_AUTHORITY_KEY: &str =
        "scope:sha256:5a5eb0307789b7d10b32f2ae62c2ea2fa98405603744e595253e68607e98344e";
    const GOLDEN_SOUL_SCOPE_KEY: &str =
        "s:395daa2e8dad1dd3e2d3eed05e99a36d:013e3ec978cfcbf87457159216ae890c:root";
    const GOLDEN_REL_SCOPE_KEY: &str =
        "r:a4d2e2fd8ebbaf572df7c9e54df5859a:10280c51a28b597c5afec662e5a65d50:root";
    const GOLDEN_PERCEPTION_KEY: &str =
        "episode:sha256:c9c265a7bfc3027300cdc6285aa081d48022bdf87ffcc5fd1777f2503057d800";
    const GOLDEN_SOUL_MAT_KEY: &str =
        "s:395daa2e8dad1dd3e2d3eed05e99a36d:013e3ec978cfcbf87457159216ae890c:mat:6977eaf24ec1fff1ceb0ecef64fd81a5";
    const GOLDEN_SOUL_TOMB_KEY: &str =
        "s:395daa2e8dad1dd3e2d3eed05e99a36d:013e3ec978cfcbf87457159216ae890c:tomb:63a831bdfe25a0ceef3118be79a9aa72";
    const GOLDEN_SOUL_REL_PROJ_KEY: &str =
        "s:395daa2e8dad1dd3e2d3eed05e99a36d:013e3ec978cfcbf87457159216ae890c:rel:d92d1fb906ea14234c06a295b82b2ac9";
    const GOLDEN_REL_REV_KEY: &str =
        "r:a4d2e2fd8ebbaf572df7c9e54df5859a:10280c51a28b597c5afec662e5a65d50:rev:2e01c353b72175aacbaf5c8238eef2c4";
    const GOLDEN_PG_KEY: &str =
        "s:395daa2e8dad1dd3e2d3eed05e99a36d:013e3ec978cfcbf87457159216ae890c:lay:7d4d25a4e3d81c297635aef63e5d154e:cefddcaaa584e51edc70f3044ff9d1d72bb00c206ef8d5a6b9d27eaad3bb7c38";

    let auth_k = subject_authority_key("space-s2a").unwrap();
    assert_eq!(auth_k, GOLDEN_AUTHORITY_KEY);

    let soul_k =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id).unwrap();
    assert_eq!(soul_k, GOLDEN_SOUL_SCOPE_KEY);

    let rel_k = relationship_source_scope_key(&owner.memory_space_id, "rel-1").unwrap();
    assert_eq!(rel_k, GOLDEN_REL_SCOPE_KEY);

    let p_src = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-a".to_string(),
        device_id: Some("cam-0".to_string()),
        source_id: "front".to_string(),
        source_generation: 1,
    };
    let ep_k =
        perception_episode_storage_key("space-s2a", "subject:agent:alpha", &p_src, "ep-1").unwrap();
    assert_eq!(ep_k, GOLDEN_PERCEPTION_KEY);

    assert_eq!(
        subject_soul_revision_material_key(
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            2,
            3,
        )
        .unwrap(),
        GOLDEN_SOUL_MAT_KEY
    );
    assert_eq!(
        subject_soul_generation_tombstone_key(
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            1,
        )
        .unwrap(),
        GOLDEN_SOUL_TOMB_KEY
    );
    assert_eq!(
        subject_soul_relationship_projection_key(
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            "rel-1",
            1,
        )
        .unwrap(),
        GOLDEN_SOUL_REL_PROJ_KEY
    );
    assert_eq!(
        relationship_source_revision_key(&owner.memory_space_id, "rel-1", 1).unwrap(),
        GOLDEN_REL_REV_KEY
    );

    // Opaque private_garden locator rejects unnormalized path and never leaks raw path in key.
    let pg_key = soul_layer_key(&owner, "private_garden", "notes/daily.md").unwrap();
    assert_eq!(pg_key, GOLDEN_PG_KEY);
    assert!(!pg_key.contains("daily.md"));
    let valid_pg_doc = SubjectSoulOwnedDocumentV1::new(
        &owner,
        1,
        None,
        &SubjectSoulManifestAddressV1 {
            namespace: "private_garden".to_string(),
            physical_key: pg_key,
        },
        &json!({"path": "notes/daily.md", "body": "quiet thought"}),
    )
    .unwrap();
    assert!(validate_soul_layer_doc(&valid_pg_doc).is_ok());
    let mut bad_pg_doc = valid_pg_doc;
    bad_pg_doc.body = json!({"path": "/notes//daily.md"});
    assert!(validate_soul_layer_doc(&bad_pg_doc).is_err());

    // Non-empty `canonical_subject_soul_full_intent_digest` changes when extra mutations/preconditions change.
    let base = "a".repeat(64);
    let d_empty = canonical_subject_soul_full_intent_digest(&base, &[], &[]).unwrap();
    assert_eq!(d_empty, base);
    let extra_mut = [Mutation::PutJson {
        namespace: "world_sense".to_string(),
        key: "k1".to_string(),
        value: json!({"v": 1}),
    }];
    let d_with_mut = canonical_subject_soul_full_intent_digest(&base, &extra_mut, &[]).unwrap();
    assert_ne!(d_with_mut, base);
    let extra_pre = [Precondition::JsonAbsent {
        namespace: "world_sense".to_string(),
        key: "k1".to_string(),
    }];
    let d_with_both =
        canonical_subject_soul_full_intent_digest(&base, &extra_mut, &extra_pre).unwrap();
    assert_ne!(d_with_both, d_with_mut);
}

fn sample_evidence_document(ts: u64) -> GovernedEvidenceDocument {
    let owner = sample_owner();
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "chunk-1".to_string(),
        ordinal: 0,
        body: "Evidence note observed during verification".to_string(),
    }];
    let body = "Evidence note observed during verification".to_string();
    let source_locator = "notes/s2a.md".to_string();
    let canonical_evidence_group = canonical_recall_evidence_group("group-s2a");
    let content_digest = governed_evidence_document_content_digest(
        &source_locator,
        &canonical_evidence_group,
        None,
        &body,
        &chunks,
    );
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: owner.memory_space_id,
        mounted_subject_id: owner.subject_id,
        document_id: "doc-s2a-1".to_string(),
        scope: EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator,
        canonical_evidence_group,
        evidence_family_group: None,
        source_revision: 1,
        body,
        chunks,
        content_digest,
        authority: MemoryEvidenceAuthority::WorldObservation,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: ts,
    };
    match plan_governed_evidence_document_upsert(None, &draft, ts, 1) {
        GovernedEvidenceDocumentPlan::Created(doc) => doc,
        other => panic!("expected Created governed evidence doc, got {other:?}"),
    }
}

fn run_authority_and_security_regressions(storage: MemoryStorage) {
    let soul_store = SoulStore::new(storage.clone());
    let auth_store = SubjectAuthorityStore::new(storage.clone());
    let owner = sample_owner();
    let ts = now_secs();
    let budget = storage.runtime_budget(ts);

    // B1 regression: non-empty store MUST reject first-space authority bootstrap.
    {
        let used_storage =
            MemoryStorage::open(StoreBackendConfig::in_memory(native_profile()).unwrap()).unwrap();
        used_storage
            .commit(
                WriteBatch::new("tx-preexisting").with_mutation(Mutation::PutJson {
                    namespace: "world_sense".to_string(),
                    key: "k1".to_string(),
                    value: json!({"v": 1}),
                }),
            )
            .unwrap();
        let used_auth = SubjectAuthorityStore::new(used_storage);
        let mut reg = SubjectRegistry::empty("space-s2a");
        reg.upsert_subject(SubjectDescriptor::agent_persona(
            "subject:agent:alpha",
            "Alpha",
        ))
        .unwrap();
        let err = used_auth.initialize_subject_registry(reg).unwrap_err();
        assert!(
            err.to_string().contains("nonempty_store_without_authority"),
            "expected nonempty_store_without_authority, got: {err}"
        );
    }

    // SubjectAuthorityStore: initialize, anti-reinit, CAS, stale rejection, restore.
    assert!(!auth_store.has_directory().unwrap());
    let mut reg1 = SubjectRegistry::empty("space-s2a");
    reg1.upsert_subject(SubjectDescriptor::agent_persona(
        "subject:agent:alpha",
        "Alpha",
    ))
    .unwrap();
    let root1: SubjectAuthorityRoot = auth_store
        .initialize_subject_registry(reg1.clone())
        .unwrap();
    assert!(auth_store.has_directory().unwrap());
    assert_eq!(
        auth_store.read_root("space-s2a").unwrap(),
        Some(root1.clone())
    );
    auth_store.validate_mounted_authority(&root1).unwrap();

    let dup_root = SubjectAuthorityStore::initial_subject_root(reg1.clone()).unwrap();
    assert_eq!(
        auth_store
            .bootstrap_authority(&dup_root)
            .unwrap_err()
            .class(),
        Some(ErrorClass::Conflict)
    );

    let mut reg2 = reg1.clone();
    reg2.upsert_subject(SubjectDescriptor::new(
        "subject:human:owner",
        SubjectKind::HumanUser,
        "Owner",
        SubjectVisibility::Visible,
    ))
    .unwrap();
    let root2 = auth_store
        .compare_exchange_subject_registry(&root1, reg2)
        .unwrap();
    assert_eq!(root2.revision, root1.revision + 1);
    assert_eq!(
        auth_store
            .validate_mounted_authority(&root1)
            .unwrap_err()
            .class(),
        Some(ErrorClass::Conflict)
    );

    let fresh_storage =
        MemoryStorage::open(StoreBackendConfig::in_memory(native_profile()).unwrap()).unwrap();
    let fresh_auth = SubjectAuthorityStore::new(fresh_storage);
    fresh_auth.initialize_restored_authority(&root2).unwrap();
    let restored = fresh_auth.read_root("space-s2a").unwrap().unwrap();
    assert_eq!(restored.registry, root2.registry);
    assert_ne!(restored.digest, root2.digest);

    let root_key = subject_authority_key("space-s2a").unwrap();
    storage
        .commit(
            WriteBatch::new("tx-corrupt-del-root")
                .with_privilege(WritePrivilege::SubjectAuthority)
                .with_mutation(Mutation::DeleteJson {
                    namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                    key: root_key,
                }),
        )
        .unwrap();
    assert!(auth_store
        .read_root("space-s2a")
        .unwrap_err()
        .to_string()
        .contains("registered_root_missing"));

    // Deferred source lineage positive & negative checks via canonical single owner `deferred_codec`.
    use crate::runtime::recall_store::manifests::{
        GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
    };

    let doc = sample_evidence_document(ts);
    let claim = governed_evidence_source_ref_from_document(&doc).unwrap();
    let ev_ref = SubjectSoulSourceRefV1::Evidence(claim.clone());
    #[cfg(feature = "deferred-source-proof")]
    {
        use crate::runtime::subject_cognition::deferred_codec::check_deferred_source_lineage_in_storage;

        check_deferred_source_lineage_in_storage(&storage, &[], &budget, ts).unwrap();
        assert!(check_deferred_source_lineage_in_storage(
            &storage,
            std::slice::from_ref(&ev_ref),
            &budget,
            ts,
        )
        .is_err());
    }
    let binding = GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &claim).unwrap();
    let manifest = GovernedEvidenceSourceClaimManifest::build(
        &doc.memory_space_id,
        &doc.mounted_subject_id,
        [binding],
        budget.store_budget.kv_max_entries,
    )
    .unwrap();
    storage
        .commit(
            WriteBatch::new("tx-put-evidence-1")
                .with_mutation(Mutation::PutJson {
                    namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                    key: doc.physical_key.clone(),
                    value: serde_json::to_value(&doc).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    key: claim.physical_key.clone(),
                    value: serde_json::to_value(&claim).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                    key: manifest.physical_key.clone(),
                    value: serde_json::to_value(&manifest).unwrap(),
                }),
        )
        .unwrap();
    #[cfg(feature = "deferred-source-proof")]
    {
        use crate::runtime::subject_cognition::deferred_codec::check_deferred_source_lineage_in_storage;

        check_deferred_source_lineage_in_storage(
            &storage,
            std::slice::from_ref(&ev_ref),
            &budget,
            ts,
        )
        .unwrap();
        let mut wrong_claim = claim.clone();
        wrong_claim.content_digest = format!("sha256:{}", "ff".repeat(32));
        let wrong_ref = SubjectSoulSourceRefV1::Evidence(wrong_claim);
        assert_eq!(
            check_deferred_source_lineage_in_storage(
                &storage,
                std::slice::from_ref(&wrong_ref),
                &budget,
                ts,
            )
            .unwrap_err()
            .class(),
            Some(ErrorClass::Conflict)
        );
    }

    // B2 regression: unchanged read-only `JsonExact` precondition must NOT trigger withdrawal or pin head!
    let mut ro_batch =
        WriteBatch::new("tx-readonly-ev").with_precondition(Precondition::JsonExact {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
            key: doc.physical_key.clone(),
            expected: serde_json::to_value(&doc).unwrap(),
        });
    assert!(!soul_store
        .append_evidence_withdrawal_to_batch(
            &owner,
            "op-ro",
            "subject:human:owner",
            &mut ro_batch,
            ts + 1,
            &budget,
        )
        .unwrap());
    assert_eq!(ro_batch.preconditions.len(), 1);

    // Deleting evidence on pristine Soul pins `JsonAbsent` without elevating privilege.
    let scope_key =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id).unwrap();
    let mut del_batch = WriteBatch::new("tx-del-evidence-1")
        .with_precondition(Precondition::JsonExact {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
            key: doc.physical_key.clone(),
            expected: serde_json::to_value(&doc).unwrap(),
        })
        .with_mutation(Mutation::DeleteJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
            key: doc.physical_key.clone(),
        });
    assert!(!soul_store
        .append_evidence_withdrawal_to_batch(
            &owner,
            "op-ev-withdraw-1",
            "subject:human:owner",
            &mut del_batch,
            ts + 1,
            &budget,
        )
        .unwrap());
    assert_eq!(del_batch.privilege, WritePrivilege::Standard);
    assert!(del_batch.preconditions.iter().any(|p| matches!(
        p,
        Precondition::JsonAbsent { namespace, key }
            if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE && key == &scope_key
    )));
    storage.commit(del_batch).unwrap();

    // M1 regression: missing relationship manifest returns `RepairRequired` (not `ExpectedState`).
    let rel_missing = soul_store
        .read_verified_relationship_source(&owner.memory_space_id, "rel-nonexistent", None, &budget)
        .unwrap_err();
    assert_eq!(
        rel_missing.stage(),
        SubjectSoulStoreFailureStage::RepairRequired
    );
    assert_eq!(
        rel_missing.lifecycle_error_key(),
        SubjectSoulLifecycleErrorKey::RepairRequired
    );

    // H3 + B2.4 + H2/H4 regressions:
    let pristine = soul_store
        .read_verified_subject_soul(
            &owner.memory_space_id,
            &owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: owner.subject_id.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            &budget,
        )
        .unwrap();
    assert!(matches!(
        pristine.outcome,
        bm_core::memory::SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
    ));
    let mat1_key = subject_soul_revision_material_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        1,
        1,
    )
    .unwrap();
    let prov_intent = SubjectSoulProvisionIntentV1::Founding {
        operation_id: "op-h3-test".to_string(),
        human_actor_subject_id: "subject:human:owner".to_string(),
        charter: Box::new(sample_charter()),
        source_asserted_at: Some(ts),
    };
    let SubjectSoulProvisionPlanV1::Commit {
        expected_state,
        intent_digest,
        head,
        mut manifest,
        material,
        core,
        core_document,
        revision_ledger,
        revision_ledger_document,
        ..
    } = plan_subject_soul_provision_v1(
        &owner,
        &prov_intent,
        &SubjectSoulExpectedStateV1::PristineAbsent,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
                physical_key: mat1_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".to_string(),
                physical_key: scope_key.clone(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".to_string(),
                physical_key: scope_key.clone(),
            },
        }),
        ts,
    )
    .unwrap()
    else {
        panic!("expected Founding Commit");
    };

    // B2.4: `has_live_source` returns false when source is already in `withdrawn_sources`.
    manifest.entries[0].source_lineage.push(ev_ref.clone());
    assert!(has_live_source(&manifest, &[], &ev_ref));
    manifest
        .source_review
        .withdrawn_sources
        .push(ev_ref.clone());
    assert!(!has_live_source(&manifest, &[], &ev_ref));
    manifest.entries[0].source_lineage.pop();
    manifest.source_review.withdrawn_sources.pop();

    let h3_id = MemoryMutationOperationIdentity::new(
        "op-h3-test",
        &owner.memory_space_id,
        &owner.subject_id,
        "subject:human:owner",
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let post_img = SubjectSoulStorePostImage {
        head: *head.clone(),
        manifest: *manifest.clone(),
        current_material: Some(*material.clone()),
        current_core: Some(*core.clone()),
        current_core_document: Some(*core_document.clone()),
        current_ledger: Some(*revision_ledger.clone()),
        current_ledger_document: Some(*revision_ledger_document.clone()),
    };
    let base_pres = vec![
        Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: scope_key.clone(),
        },
        Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: scope_key.clone(),
        },
    ];
    let base_muts = vec![
        Mutation::PutJson {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: scope_key.clone(),
            value: serde_json::to_value(&head).unwrap(),
        },
        Mutation::PutJson {
            namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: scope_key.clone(),
            value: serde_json::to_value(&manifest).unwrap(),
        },
        Mutation::AppendEvent(safe_soul_event("ev-h3", &owner, "provision", ts)),
    ];

    // H3.1: `additional_mutations` targeting protected Soul namespace MUST be rejected!
    let smuggled = vec![Mutation::PutJson {
        namespace: "private_garden".to_string(),
        key: "smuggled".to_string(),
        value: json!({"x": 1}),
    }];
    assert!(SubjectSoulStoreMutationPlan::new(
        h3_id.clone(),
        "tx-h3".to_string(),
        &intent_digest,
        expected_state.clone(),
        post_img.clone(),
        WritePrivilege::SoulGovernance,
        base_pres.clone(),
        base_muts.clone(),
        Vec::new(),
        smuggled.clone(),
        ts,
    )
    .is_err());

    let mut valid_plan = SubjectSoulStoreMutationPlan::new(
        h3_id.clone(),
        "tx-h3-ok".to_string(),
        &intent_digest,
        expected_state,
        post_img,
        WritePrivilege::SoulGovernance,
        base_pres,
        base_muts,
        Vec::new(),
        Vec::new(),
        ts,
    )
    .unwrap();
    // H3.2: `bind_governance_completion` rejects empty tx_id AND protected extra mutations.
    assert!(valid_plan
        .bind_governance_completion("   ", Vec::new(), Vec::new())
        .is_err());
    assert!(valid_plan
        .bind_governance_completion("gov-tx", Vec::new(), smuggled)
        .is_err());
    // H3.3: `bind_visual_withdrawal` rejects missing tombstone & `bind_retirement` rejects incarnation 0.
    assert!(valid_plan
        .bind_visual_withdrawal_business_result(1)
        .is_err());
    // R3-H1 + R3-M1 regression: committing an unbound VisualMemoryWithdrawal plan MUST fail
    // BEFORE mutating storage, and failed `bind_retirement` MUST NOT escalate privilege!
    let orig_priv = valid_plan.privilege;
    let orig_receipt = valid_plan.receipt.clone();
    assert!(valid_plan
        .bind_retirement_erasure_business_result(
            ResidueSelection {
                soul: true,
                ..Default::default()
            },
            ResidueCounts {
                souls: 1,
                ..Default::default()
            },
            ResidueCounts::default(),
        )
        .is_err());
    assert_eq!(valid_plan.privilege, orig_priv);
    assert_eq!(valid_plan.batch.privilege, orig_priv);
    assert_eq!(valid_plan.receipt, orig_receipt);

    let unbound_vis_id = MemoryMutationOperationIdentity::new(
        "op-unbound-visual-1",
        &owner.memory_space_id,
        &owner.subject_id,
        "subject:human:owner",
        MemoryMutationOperationKind::VisualMemoryWithdrawal,
    )
    .unwrap();
    let unbound_vis_plan = SubjectSoulStoreMutationPlan::new(
        unbound_vis_id.clone(),
        "tx-unbound-vis".to_string(),
        &intent_digest,
        valid_plan.expected_state.clone(),
        valid_plan.post_image.clone(),
        WritePrivilege::SoulGovernance,
        vec![
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&valid_plan.post_image.head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&valid_plan.post_image.manifest).unwrap(),
            },
            Mutation::AppendEvent(safe_soul_event("ev-unbound-vis", &owner, "withdraw", ts)),
        ],
        Vec::new(),
        Vec::new(),
        ts,
    )
    .unwrap();
    assert!(soul_store
        .commit_subject_soul_mutation(unbound_vis_plan, &budget)
        .is_err());
    assert!(storage
        .get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &scope_key)
        .unwrap()
        .is_none());
    assert!(storage
        .get_json(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            &unbound_vis_id.storage_key()
        )
        .unwrap()
        .is_none());

    // H2/H4 regression: corrupt stored receipt fails closed as `RepairRequired` (NOT `OperationConflict`).
    let corrupt_key = h3_id.storage_key();
    let corrupt_op_key =
        crate::runtime::soul_store::keys::subject_soul_operation_result_key(&h3_id).unwrap();
    let mut corrupt_receipt = serde_json::to_value(&valid_plan.receipt).unwrap();
    corrupt_receipt["committed_at_unix_secs"] = json!(0);
    storage
        .commit(
            WriteBatch::new("tx-seed-corrupt-receipt")
                .with_privilege(WritePrivilege::NonproductionTamper)
                .with_mutation(Mutation::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: corrupt_key,
                    value: corrupt_receipt,
                })
                .with_mutation(Mutation::PutJson {
                    namespace:
                        crate::runtime::soul_store::keys::SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE
                            .to_string(),
                    key: corrupt_op_key,
                    value: serde_json::to_value(&valid_plan.durable_result).unwrap(),
                }),
        )
        .unwrap();
    let preflight_err = soul_store
        .preflight_subject_soul_operation(&h3_id, &intent_digest, &budget)
        .unwrap_err();
    assert_eq!(
        preflight_err.stage(),
        SubjectSoulStoreFailureStage::RepairRequired
    );
    let commit_err = soul_store
        .commit_subject_soul_mutation(valid_plan, &budget)
        .unwrap_err();
    assert_ne!(
        commit_err.lifecycle_error_key(),
        SubjectSoulLifecycleErrorKey::OperationConflict
    );
}

#[test]
fn perception_episode_decoder_enforces_deny_unknown_fields_privacy_and_id_len() {
    use crate::runtime::soul_store::read_verify::decode_episode_source_identity;
    use bm_core::memory::{
        AttributionConfidence, PerceptionScope, PerceptionSourceRef, SubjectAttribution,
        VisualClassification, VisualEvidenceOrigin, VisualObservation,
        VisualObservationUncertainty, VisualSensitivity,
    };

    let valid_150_id = "e".repeat(150);
    let too_long_161_id = "e".repeat(161);
    let sha = format!("sha256:{}", "a".repeat(64));
    let make_ep = |episode_id: &str, device_id: Option<&str>, minor_present: bool| {
        let src_key = PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-a".to_string(),
            device_id: device_id.map(str::to_string),
            source_id: "front".to_string(),
            source_generation: 1,
        };
        let obs = VisualObservation {
            input_id: "in-1".to_string(),
            source_key: src_key.clone(),
            scope: PerceptionScope {
                memory_space_id: "space-s2a".to_string(),
                subject_id: "subject:agent:alpha".to_string(),
                relationship_id: None,
                session_id: "sess-1".to_string(),
                turn_id: Some("turn-1".to_string()),
                step_id: None,
            },
            revoke_epoch: 0,
            observed_at_unix_ms: Some(1_700_000_000_000),
            text: "User holds a notebook.".to_string(),
            search_terms: Vec::new(),
            uncertainty: VisualObservationUncertainty::Low,
            classification: VisualClassification {
                subject_attribution: SubjectAttribution::VerifiedCurrentUser,
                attribution_confidence: AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: VisualSensitivity::Ordinary,
                minor_present,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["face-match-1".to_string()],
                conflicting_evidence: false,
            },
            evidence_origin: VisualEvidenceOrigin::HostAttestedReply {
                delivery_receipt_digest: sha.clone(),
                reply_digest: sha.clone(),
            },
        };
        json!({
            "schema_version": 1,
            "memory_space_id": "space-s2a",
            "subject_id": "subject:agent:alpha",
            "relationship_id": null,
            "source": src_key,
            "revoke_epoch": 0,
            "authorization_generation": 1,
            "episode_id": episode_id,
            "input_id": "in-1",
            "modality": "visual",
            "source_kind": "host_visual_observation",
            "origin_ref": PerceptionSourceRef::Sensor { sensor_id: "cam-0".to_string() },
            "time": {
                "observed_at_unix_ms": 1_700_000_000_000u64,
                "presented_at_unix_ms": 1_700_000_000_100u64
            },
            "retention_ceiling": "durable_semantic",
            "audio_free_video_sha256": null,
            "observation": obs,
            "delivery": {
                "input_id": "in-1",
                "packet_id": "pkt-1",
                "turn_id": "turn-1",
                "final_request_sha256": sha,
                "sent_media_sha256": sha,
                "receipt_sha256": sha
            },
            "media": null
        })
    };

    // Valid 150-byte episode_id STRICTLY passes (fixes 128 vs 160 drift).
    let valid_val = make_ep(&valid_150_id, Some("cam-0"), false);
    let (src_ref, sp, subj) = decode_episode_source_identity(&valid_val).unwrap();
    assert_eq!(src_ref.episode_id, valid_150_id);
    assert_eq!(sp, "space-s2a");
    assert_eq!(subj, "subject:agent:alpha");

    // 161-byte episode_id MUST fail closed!
    assert!(
        decode_episode_source_identity(&make_ep(&too_long_161_id, Some("cam-0"), false)).is_err()
    );

    // Unknown field MUST fail closed (`deny_unknown_fields`)!
    let mut injected = valid_val;
    injected["unexpected_extra"] = json!(true);
    assert!(decode_episode_source_identity(&injected).is_err());

    // HostVisualObservation missing `device_id` MUST fail closed!
    assert!(decode_episode_source_identity(&make_ep("ep-2", None, false)).is_err());

    // `minor_present: true` MUST fail closed!
    assert!(decode_episode_source_identity(&make_ep("ep-3", Some("cam-0"), true)).is_err());
}

#[test]
fn authority_and_security_regressions_pass_on_in_memory() {
    let storage =
        MemoryStorage::open(StoreBackendConfig::in_memory(native_profile()).unwrap()).unwrap();
    run_authority_and_security_regressions(storage);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn authority_and_security_regressions_pass_on_sqlite_wal() {
    let dir = std::env::temp_dir().join(format!(
        "bm-s2a-reg-wal-{}-{}",
        std::process::id(),
        now_secs()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let db_path = dir.join("s2a-reg.sqlite3");
    let storage =
        MemoryStorage::open(StoreBackendConfig::sqlite(&db_path, native_profile()).unwrap())
            .unwrap();
    run_authority_and_security_regressions(storage);
    let _ = std::fs::remove_dir_all(&dir);
}
