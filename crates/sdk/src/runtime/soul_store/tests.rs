//! Stage S-2a functional parity tests for `runtime::soul_store` & `runtime::subject_authority_store`
//! across `InMemory` and `Sqlite(Wal)`.

use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::feature_gate::ProfileId;
use bm_core::memory::authorization::SubjectRef;
use bm_core::memory::{
    plan_relationship_source_control, plan_subject_soul_lifecycle_v1,
    plan_subject_soul_provision_v1, plan_subject_soul_relationship_projection_v1,
    HumanSoulLifecycleConfirmationV1, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    RelationshipAccessConstraintV1, RelationshipDisclosureCeilingV1, RelationshipSourceClausesV1,
    RelationshipSourceControlAuthorityV1, RelationshipSourceControlIntentActionV1,
    RelationshipSourceControlIntentV1, RelationshipSourceControlOutcomeV1,
    RelationshipSourceExpectedStateV1, RelationshipSourceStateV1, ResidueCounts, ResidueSelection,
    SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1, SubjectSoulLifecycleActionV1,
    SubjectSoulLifecycleAuthorityV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulLifecycleStateV1,
    SubjectSoulManifestAddressV1, SubjectSoulMutationOutcomeV1, SubjectSoulOwnerV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRelationshipProjectionPlanV1, SubjectSoulRevisionAddressBindingsV1,
    SubjectSoulTerminalActionV1, SubjectSoulVerifiedSnapshotV1, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
};
use serde_json::json;

use crate::runtime::soul_store::keys::{
    relationship_source_revision_key, relationship_source_scope_key,
    subject_soul_generation_tombstone_key, subject_soul_relationship_projection_key,
    subject_soul_revision_material_key, subject_soul_scope_key, validate_composite_result,
    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
    SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::write::{
    RelationshipSourceStoreMutationPlan, SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage,
};
use crate::runtime::soul_store::{SoulStore, SubjectSoulStoreFailureStage};
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WritePrivilege,
};
use crate::storage::MemoryStorage;

pub(super) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_700_000_000)
}

pub(super) fn native_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::ServerLinuxMemoryGateway
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

pub(super) fn sample_owner() -> SubjectSoulOwnerV1 {
    SubjectSoulOwnerV1 {
        memory_space_id: "space-s2a".to_string(),
        subject_id: "subject:agent:alpha".to_string(),
        soul_id: "soul:alpha".to_string(),
    }
}

pub(super) fn sample_charter() -> SubjectSoulFoundingCharterSeedV1 {
    SubjectSoulFoundingCharterSeedV1 {
        identity_anchor: Some("An independent evidence-led collaborator".to_string()),
        character_tendencies: vec!["curious before certain".to_string()],
        priority_constitution: vec!["truth before fluency".to_string()],
        non_negotiables: vec!["never fabricate evidence".to_string()],
        default_response_mode: Some("direct and concise".to_string()),
        default_initiative_posture: None,
        default_relationship_posture: None,
        boundary_doctrine: None,
        truth_seeking_commitment: Some("state uncertainty explicitly".to_string()),
        self_preservation_doctrine: None,
        repair_doctrine: None,
        change_principle: None,
    }
    .canonicalize()
    .unwrap()
}

fn sample_clauses(extra: Option<&str>) -> RelationshipSourceClausesV1 {
    let mut repair_commitments = vec!["repair before escalation".to_string()];
    if let Some(e) = extra {
        repair_commitments.push(e.to_string());
        repair_commitments.sort();
    }
    RelationshipSourceClausesV1 {
        disclosure_ceiling: RelationshipDisclosureCeilingV1::GovernedSummary,
        access_constraints: vec![
            RelationshipAccessConstraintV1::NoPrivateRaw,
            RelationshipAccessConstraintV1::GovernedDisclosureOnly,
        ],
        truth_commitments: vec!["state uncertainty".to_string()],
        mutual_boundary_commitments: vec!["respect refusal".to_string()],
        repair_commitments,
    }
}

pub(super) fn safe_soul_event(
    id: &str,
    owner: &SubjectSoulOwnerV1,
    action: &str,
    ts: u64,
) -> MemoryStoreEvent {
    MemoryStoreEvent::new(
        id,
        MemoryStoreEventKind::MemoryControl,
        StoreEventScope::system("subject_soul")
            .with_memory_space(owner.memory_space_id.clone())
            .with_subject(owner.subject_id.clone()),
        ts,
    )
    .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
    .with_payload("action", action)
}

fn run_full_soul_parity(storage: MemoryStorage) {
    let soul_store = SoulStore::new(storage.clone());
    let owner = sample_owner();
    let ts = now_secs();
    let budget = storage.runtime_budget(ts);
    let scope_key =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id).unwrap();

    // 1. Pristine absent Soul read -> ImplicitUnseeded + Growth turn admission.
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
    let cert_digest = match &pristine.outcome {
        SubjectSoulReadOutcomeV1::ImplicitUnseeded {
            closure_certificate_digest,
            ..
        } => closure_certificate_digest.clone(),
        other => panic!("expected ImplicitUnseeded, got {other:?}"),
    };
    let adm = pristine.turn_source_admission().unwrap().unwrap();
    assert_eq!(
        adm.purpose,
        bm_core::memory::SoulTurnSourcePurposeV1::Growth
    );

    // 2. Provision Founding under WritePrivilege::SoulGovernance.
    let expected_pristine = SubjectSoulExpectedStateV1::PristineAbsent {
        closure_certificate_digest: cert_digest.clone(),
    };
    let mat1_key = subject_soul_revision_material_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        1,
        1,
    )
    .unwrap();
    let prov_intent = SubjectSoulProvisionIntentV1::Founding {
        operation_id: "op-founding-1".to_string(),
        human_actor_subject_id: "subject:human:owner".to_string(),
        charter: Box::new(sample_charter()),
        source_asserted_at: Some(ts),
    };
    let rev_bindings = SubjectSoulRevisionAddressBindingsV1 {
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
    };
    let SubjectSoulProvisionPlanV1::Commit {
        expected_state,
        intent_digest,
        head,
        manifest,
        material,
        core,
        core_document,
        revision_ledger,
        revision_ledger_document,
        ..
    } = plan_subject_soul_provision_v1(
        &owner,
        &prov_intent,
        &expected_pristine,
        Some(&rev_bindings),
        ts,
    )
    .unwrap()
    else {
        panic!("expected Founding Commit plan");
    };

    let prov_identity = MemoryMutationOperationIdentity::new(
        "op-founding-1",
        &owner.memory_space_id,
        &owner.subject_id,
        "subject:human:owner",
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    assert!(soul_store
        .preflight_subject_soul_operation(&prov_identity, &intent_digest, &budget)
        .unwrap()
        .is_none());

    let prov_preconditions = vec![
        Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: scope_key.clone(),
        },
        Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: scope_key.clone(),
        },
        Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
            key: mat1_key.clone(),
        },
        Precondition::JsonAbsent {
            namespace: "self_authored_core".to_string(),
            key: scope_key.clone(),
        },
        Precondition::JsonAbsent {
            namespace: "core_revision_ledger".to_string(),
            key: scope_key.clone(),
        },
    ];
    let prov_mutations = vec![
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
        Mutation::PutJson {
            namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.to_string(),
            key: mat1_key.clone(),
            value: serde_json::to_value(&material).unwrap(),
        },
        Mutation::PutJson {
            namespace: "self_authored_core".to_string(),
            key: scope_key.clone(),
            value: serde_json::to_value(&core_document).unwrap(),
        },
        Mutation::PutJson {
            namespace: "core_revision_ledger".to_string(),
            key: scope_key.clone(),
            value: serde_json::to_value(&revision_ledger_document).unwrap(),
        },
        Mutation::AppendEvent(safe_soul_event("ev-founding-1", &owner, "provision", ts)),
    ];
    let mut prov_plan = SubjectSoulStoreMutationPlan::new(
        prov_identity.clone(),
        "tx-founding-1".to_string(),
        &intent_digest,
        expected_state,
        SubjectSoulStorePostImage {
            head: *head.clone(),
            manifest: *manifest.clone(),
            current_material: Some(*material.clone()),
            current_core: Some(*core.clone()),
            current_core_document: Some(*core_document.clone()),
            current_ledger: Some(*revision_ledger.clone()),
            current_ledger_document: Some(*revision_ledger_document.clone()),
        },
        WritePrivilege::SoulGovernance,
        prov_preconditions,
        prov_mutations,
        Vec::new(),
        Vec::new(),
        ts,
    )
    .unwrap();
    // Exercise `bind_governance_completion` + `learning_work_enqueued` detection.
    prov_plan
        .bind_governance_completion(
            "gov-job-1:epoch-1",
            Vec::new(),
            vec![Mutation::PutJson {
                namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                key: "job-1".to_string(),
                value: json!({"status": "completed"}),
            }],
        )
        .unwrap();
    let prov_outcome = soul_store
        .commit_subject_soul_mutation(prov_plan.clone(), &budget)
        .unwrap();
    assert_eq!(
        prov_outcome.report.outcome,
        SubjectSoulMutationOutcomeV1::Committed
    );
    assert!(prov_outcome.learning_work_enqueued());

    // 3. OperatorSafe withholds `runtime_private_core`, RuntimePrivate exposes it.
    let op_safe = soul_store
        .read_verified_subject_soul(
            &owner.memory_space_id,
            &owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: owner.subject_id.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            &budget,
        )
        .unwrap();
    match &op_safe.outcome {
        SubjectSoulReadOutcomeV1::Verified { view } => assert!(view.runtime_private_core.is_none()),
        other => panic!("expected Verified OperatorSafe, got {other:?}"),
    }
    let priv_read = soul_store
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
    match &priv_read.outcome {
        SubjectSoulReadOutcomeV1::Verified { view } => {
            assert!(view.runtime_private_core.is_some());
        }
        other => panic!("expected Verified RuntimePrivate, got {other:?}"),
    }

    // 4. Idempotent replay vs OperationConflict vs GenerationConflict error separation.
    // Note: `bind_governance_completion` rebound `prov_plan.full_intent_digest` to include the
    // appended governance job mutation!
    let preflight_replay = soul_store
        .preflight_subject_soul_operation(&prov_identity, &prov_plan.full_intent_digest, &budget)
        .unwrap()
        .expect("preflight replay");
    assert_eq!(
        preflight_replay.outcome,
        SubjectSoulMutationOutcomeV1::Replayed
    );
    assert!(preflight_replay.replayed);

    let commit_replay = soul_store
        .commit_subject_soul_mutation(prov_plan.clone(), &budget)
        .unwrap();
    assert_eq!(
        commit_replay.report.outcome,
        SubjectSoulMutationOutcomeV1::Replayed
    );
    assert!(!commit_replay.learning_work_enqueued());

    let diff_digest = "d".repeat(64);
    let op_conflict = soul_store
        .preflight_subject_soul_operation(&prov_identity, &diff_digest, &budget)
        .unwrap_err();
    assert_eq!(
        op_conflict.stage(),
        SubjectSoulStoreFailureStage::ExpectedState
    );
    assert_eq!(
        op_conflict.lifecycle_error_key(),
        SubjectSoulLifecycleErrorKey::OperationConflict
    );

    // Distinct new operation with stale Absent precondition -> GenerationConflict (NOT OperationConflict).
    let fresh_id = MemoryMutationOperationIdentity::new(
        "op-founding-stale-cas",
        &owner.memory_space_id,
        &owner.subject_id,
        "subject:human:owner",
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let stale_plan = SubjectSoulStoreMutationPlan::new(
        fresh_id,
        "tx-stale".to_string(),
        &intent_digest,
        expected_pristine,
        prov_plan.post_image.clone(),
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
                value: serde_json::to_value(&prov_plan.post_image.head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&prov_plan.post_image.manifest).unwrap(),
            },
            Mutation::AppendEvent(safe_soul_event("ev-stale", &owner, "provision", ts)),
        ],
        Vec::new(),
        Vec::new(),
        ts,
    )
    .unwrap();
    let gen_conflict = soul_store
        .commit_subject_soul_mutation(stale_plan, &budget)
        .unwrap_err();
    assert_eq!(
        gen_conflict.stage(),
        SubjectSoulStoreFailureStage::ExpectedState
    );
    assert_eq!(
        gen_conflict.lifecycle_error_key(),
        SubjectSoulLifecycleErrorKey::GenerationConflict
    );

    // 5. Relationship Source Control + atomic Soul Projection Upsert under RelationshipGovernance!
    let rel_id = "relationship:alpha-owner";
    let rel_create_intent = RelationshipSourceControlIntentV1 {
        operation_id: "op-rel-create-1".to_string(),
        memory_space_id: owner.memory_space_id.clone(),
        relationship_id: rel_id.to_string(),
        mounted_subject_id: owner.subject_id.clone(),
        counterparty_subject_ids: vec!["subject:human:owner".to_string()],
        expected_state: RelationshipSourceExpectedStateV1::PristineAbsent {
            closure_certificate_digest: cert_digest.clone(),
        },
        authority: RelationshipSourceControlAuthorityV1::HumanUser {
            actor_subject_id: "subject:human:owner".to_string(),
        },
        action: RelationshipSourceControlIntentActionV1::Create {
            clauses: sample_clauses(None),
            source_asserted_at: Some(ts),
            evidence_digest: "c".repeat(64),
        },
    };
    let rel_plan = plan_relationship_source_control(&rel_create_intent, None, None, ts).unwrap();
    let rel_source_key =
        relationship_source_revision_key(&owner.memory_space_id, rel_id, 1).unwrap();
    let rel_manifest_key = relationship_source_scope_key(&owner.memory_space_id, rel_id).unwrap();
    let proj_key = subject_soul_relationship_projection_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        rel_id,
        1,
    )
    .unwrap();
    let snap_for_proj = SubjectSoulVerifiedSnapshotV1 {
        head: priv_read.head.clone().unwrap(),
        manifest: priv_read.manifest.clone().unwrap(),
        current_material: priv_read.current_material.clone(),
        current_core: priv_read.current_core.clone(),
        current_core_document: priv_read.current_core_document.clone(),
        current_revision_ledger: priv_read.current_ledger.clone(),
        current_revision_ledger_document: priv_read.current_ledger_document.clone(),
    };
    let SubjectSoulRelationshipProjectionPlanV1::Upsert {
        projection,
        post_head: proj_head,
        post_manifest: proj_manifest,
    } = plan_subject_soul_relationship_projection_v1(
        &snap_for_proj,
        &rel_plan.post_source,
        &rel_plan.post_manifest,
        None,
        &SubjectSoulManifestAddressV1 {
            namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE.to_string(),
            physical_key: proj_key.clone(),
        },
        RelationshipDisclosureCeilingV1::GovernedSummary,
        RelationshipDisclosureCeilingV1::GovernedSummary,
        ts,
    )
    .unwrap()
    else {
        panic!("expected Upsert projection plan");
    };
    let rel_identity = MemoryMutationOperationIdentity::new(
        "op-rel-create-1",
        &owner.memory_space_id,
        &owner.subject_id,
        "subject:human:owner",
        MemoryMutationOperationKind::RelationshipControl,
    )
    .unwrap();
    let rel_store_plan = RelationshipSourceStoreMutationPlan::new(
        rel_identity,
        rel_plan.action,
        "tx-rel-1".to_string(),
        &rel_plan.intent_digest,
        rel_plan.expected_state,
        rel_plan.post_source.clone(),
        rel_plan.post_manifest.clone(),
        vec![
            Precondition::JsonAbsent {
                namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                key: rel_source_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: rel_manifest_key.clone(),
            },
            Precondition::JsonExact {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                expected: serde_json::to_value(priv_read.head.as_ref().unwrap()).unwrap(),
            },
            Precondition::JsonExact {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                expected: serde_json::to_value(priv_read.manifest.as_ref().unwrap()).unwrap(),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.to_string(),
                key: rel_source_key,
                value: serde_json::to_value(&rel_plan.post_source).unwrap(),
            },
            Mutation::PutJson {
                namespace: RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: rel_manifest_key,
                value: serde_json::to_value(&rel_plan.post_manifest).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&proj_head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&proj_manifest).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE.to_string(),
                key: proj_key,
                value: serde_json::to_value(&projection).unwrap(),
            },
            Mutation::AppendEvent(safe_soul_event("ev-rel-create-1", &owner, "rel_create", ts)),
        ],
        ts,
    )
    .unwrap();
    let rel_outcome = soul_store
        .commit_relationship_source_mutation(rel_store_plan, &budget)
        .unwrap();
    assert_eq!(
        rel_outcome.report.outcome,
        RelationshipSourceControlOutcomeV1::Committed
    );
    assert_eq!(rel_outcome.report.state, RelationshipSourceStateV1::Active);

    // Verify autonomous-cycle read hydrates both Soul and Relationship projection + purge CAS!
    let auto_read = soul_store
        .read_verified_subject_soul_for_autonomous_cycle(
            &owner.memory_space_id,
            &owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: owner.subject_id.clone(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::RuntimePrivate,
            },
            Some(rel_id),
            &budget,
        )
        .unwrap();
    assert!(auto_read.relationship_projection(rel_id).unwrap().is_some());
    assert!(auto_read
        .relationship_runtime_input(rel_id)
        .unwrap()
        .is_some());

    // 6. Terminal Retirement Erasure -> Deleted state + Tombstone + TerminatedGeneration Exact Read!
    let del_req = SubjectSoulLifecycleMutationRequestV1 {
        operation_id: "op-retire-delete-1".to_string(),
        target_subject_id: owner.subject_id.clone(),
        action: SubjectSoulLifecycleActionV1::Delete {
            reason_code: "retire_subject".to_string(),
        },
        authority: SubjectSoulLifecycleAuthorityV1::Destructive {
            system_actor_subject_id: "subject:system:governor".to_string(),
            human_confirmation: HumanSoulLifecycleConfirmationV1 {
                human_subject_id: "subject:human:owner".to_string(),
                target_subject_id: owner.subject_id.clone(),
                expected_generation: proj_head.generation,
                action: SubjectSoulTerminalActionV1::Delete,
                reason_code: "retire_subject".to_string(),
                confirmed_at: ts + 1,
                evidence_digest: "e".repeat(64),
            },
        },
        expected_state: SubjectSoulExpectedStateV1::Exact {
            generation: proj_head.generation,
            revision: proj_head.current_revision,
            lifecycle_state: proj_head.state,
            head_digest: proj_head.head_digest.clone(),
            manifest_digest: proj_head.scope_manifest_digest.clone(),
        },
    };
    let tomb_key = subject_soul_generation_tombstone_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        1,
    )
    .unwrap();
    let prev_snap = SubjectSoulVerifiedSnapshotV1 {
        head: auto_read.head.clone().unwrap(),
        manifest: auto_read.manifest.clone().unwrap(),
        current_material: auto_read.current_material.clone(),
        current_core: auto_read.current_core.clone(),
        current_core_document: auto_read.current_core_document.clone(),
        current_revision_ledger: auto_read.current_ledger.clone(),
        current_revision_ledger_document: auto_read.current_ledger_document.clone(),
    };
    let del_plan =
        plan_subject_soul_lifecycle_v1(&owner, &del_req, &prev_snap, None, Some(&tomb_key), ts + 1)
            .unwrap();
    let mut del_preconditions = vec![
        Precondition::JsonExact {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: scope_key.clone(),
            expected: serde_json::to_value(auto_read.head.as_ref().unwrap()).unwrap(),
        },
        Precondition::JsonExact {
            namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: scope_key.clone(),
            expected: serde_json::to_value(auto_read.manifest.as_ref().unwrap()).unwrap(),
        },
        Precondition::JsonAbsent {
            namespace: SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
            key: tomb_key.clone(),
        },
    ];
    del_preconditions.extend(
        auto_read
            .relationship_projection_purge_preconditions(&del_plan.purge_manifest_addresses)
            .unwrap(),
    );
    let mut del_mutations = vec![
        Mutation::PutJson {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: scope_key.clone(),
            value: serde_json::to_value(&del_plan.post_head).unwrap(),
        },
        Mutation::PutJson {
            namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            key: scope_key.clone(),
            value: serde_json::to_value(&del_plan.post_manifest).unwrap(),
        },
        Mutation::PutJson {
            namespace: SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.to_string(),
            key: tomb_key,
            value: serde_json::to_value(del_plan.tombstone.as_ref().unwrap()).unwrap(),
        },
        Mutation::AppendEvent(safe_soul_event("ev-retire-del-1", &owner, "delete", ts + 1)),
    ];
    for addr in &del_plan.purge_manifest_addresses {
        del_mutations.push(Mutation::DeleteJson {
            namespace: addr.namespace.clone(),
            key: addr.physical_key.clone(),
        });
    }
    let mounted_ref = SubjectRef {
        space_id: owner.memory_space_id.clone(),
        subject_id: owner.subject_id.clone(),
        incarnation: 1,
    };
    let actor_ref = SubjectRef {
        space_id: owner.memory_space_id.clone(),
        subject_id: "subject:human:owner".to_string(),
        incarnation: 1,
    };
    let retire_id = MemoryMutationOperationIdentity::for_subjects(
        "op-retire-delete-1",
        &mounted_ref,
        &actor_ref,
        MemoryMutationOperationKind::RetiredSubjectResidueErase,
    )
    .unwrap();
    let mut retire_store_plan = SubjectSoulStoreMutationPlan::new(
        retire_id,
        "tx-retire-1".to_string(),
        &del_plan.intent_digest,
        del_plan.expected_state,
        SubjectSoulStorePostImage {
            head: *del_plan.post_head.clone(),
            manifest: *del_plan.post_manifest.clone(),
            current_material: None,
            current_core: None,
            current_core_document: None,
            current_ledger: None,
            current_ledger_document: None,
        },
        WritePrivilege::Retirement,
        del_preconditions,
        del_mutations,
        Vec::new(),
        Vec::new(),
        ts + 1,
    )
    .unwrap();
    let mut erased = ResidueCounts::default();
    erased.souls = 1;
    retire_store_plan
        .bind_retirement_erasure_business_result(
            ResidueSelection {
                soul: true,
                ..Default::default()
            },
            erased,
            ResidueCounts::default(),
        )
        .unwrap();
    validate_composite_result(
        &retire_store_plan.receipt,
        Some(&retire_store_plan.durable_result),
    )
    .unwrap();
    let retire_out = soul_store
        .commit_subject_soul_mutation(retire_store_plan, &budget)
        .unwrap();
    assert_eq!(
        retire_out.report.state_after,
        SubjectSoulLifecycleStateV1::Deleted
    );
    // H1 regression: composite retirement receipt satisfies bm-core `business_result_digest()`!
    assert!(retire_out.receipt.business_result_digest().is_ok());
    assert_eq!(retire_out.receipt.changed_count, 1);
    assert!(storage
        .get_json(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            &retire_out.receipt.identity.storage_key()
        )
        .unwrap()
        .is_some());

    // Exact historical read targeting terminated gen 1 resolves via tombstone!
    let term_read = soul_store
        .read_verified_subject_soul(
            &owner.memory_space_id,
            &owner.soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: owner.subject_id.clone(),
                selector: SubjectSoulReadSelectorV1::Exact {
                    generation: 1,
                    revision: 1,
                    material_digest: material.content_digest.clone(),
                },
                view: SubjectSoulReadViewV1::OperatorSafe,
            },
            &budget,
        )
        .unwrap();
    assert!(matches!(
        term_read.outcome,
        SubjectSoulReadOutcomeV1::TerminatedGeneration { .. }
    ));
}

#[test]
fn soul_store_passes_full_parity_on_in_memory() {
    let storage =
        MemoryStorage::open(StoreBackendConfig::in_memory(native_profile()).unwrap()).unwrap();
    run_full_soul_parity(storage);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn soul_store_passes_full_parity_on_sqlite_wal() {
    let dir = std::env::temp_dir().join(format!(
        "bm-s2a-sqlite-wal-{}-{}",
        std::process::id(),
        now_secs()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let db_path = dir.join("s2a.sqlite3");
    let storage =
        MemoryStorage::open(StoreBackendConfig::sqlite(&db_path, native_profile()).unwrap())
            .unwrap();
    run_full_soul_parity(storage);
    let _ = std::fs::remove_dir_all(&dir);
}
