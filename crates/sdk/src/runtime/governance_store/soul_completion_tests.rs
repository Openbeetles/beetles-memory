//! Tests for `GovernanceStore::complete_governance_job_with_subject_soul_plan`.

use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    plan_subject_soul_provision_v1, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    PostTurnGovernanceAttemptAuthorityV3, PostTurnGovernanceBindingSnapshotV1,
    PostTurnGovernanceDecisionSummaryV1, PostTurnGovernanceJobStatusV2,
    PostTurnGovernancePrivacyAuthorityV1, PostTurnGovernanceProviderProtocolV1,
    PostTurnSemanticGovernanceReport, SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1,
    SubjectSoulManifestAddressV1, SubjectSoulMutationOutcomeV1, SubjectSoulOwnerV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRevisionAddressBindingsV1,
};

use crate::runtime::governance_store::binding_and_index::ensure_binding_snapshot;
use crate::runtime::governance_store::tests::seed_turn_and_job;
use crate::runtime::governance_store::GovernanceStore;
use crate::runtime::soul_store::keys::{
    subject_soul_revision_material_key, subject_soul_scope_key,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::write::{SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage};
use crate::runtime::soul_store::SoulStore;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WritePrivilege,
};
use crate::storage::MemoryStorage;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        .max(2_000)
}

fn sample_charter() -> SubjectSoulFoundingCharterSeedV1 {
    SubjectSoulFoundingCharterSeedV1 {
        identity_anchor: Some("An evidence-led collaborator".into()),
        character_tendencies: vec!["curious before certain".into()],
        priority_constitution: vec!["truth before fluency".into()],
        non_negotiables: vec!["never fabricate evidence".into()],
        default_response_mode: Some("direct and concise".into()),
        default_initiative_posture: None,
        default_relationship_posture: None,
        boundary_doctrine: None,
        truth_seeking_commitment: Some("state uncertainty explicitly".into()),
        self_preservation_doctrine: None,
        repair_doctrine: None,
        change_principle: None,
    }
    .canonicalize()
    .unwrap()
}

fn build_founding_plan(
    storage: &MemoryStorage,
    owner: &SubjectSoulOwnerV1,
    op_id: &str,
    ts: u64,
) -> SubjectSoulStoreMutationPlan {
    let soul_store = SoulStore::new(storage.clone());
    let scope_key =
        subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id).unwrap();
    let budget = storage.runtime_budget(ts);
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
        SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
    ));
    let expected_pristine = SubjectSoulExpectedStateV1::PristineAbsent;
    let mat1_key = subject_soul_revision_material_key(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        1,
        1,
    )
    .unwrap();
    let prov_intent = SubjectSoulProvisionIntentV1::Founding {
        operation_id: op_id.to_string(),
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
        owner,
        &prov_intent,
        &expected_pristine,
        Some(&rev_bindings),
        ts,
    )
    .unwrap()
    else {
        panic!("expected Founding Commit plan");
    };
    let identity = MemoryMutationOperationIdentity::new(
        op_id,
        &owner.memory_space_id,
        &owner.subject_id,
        "subject:human:owner",
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let ev_scope = StoreEventScope::new("agent", &owner.subject_id, "runtime", "soul")
        .with_memory_space(&owner.memory_space_id)
        .with_subject(&owner.subject_id);
    let safe_event = MemoryStoreEvent::new(
        format!("ev-{op_id}"),
        MemoryStoreEventKind::MemoryControl,
        ev_scope,
        ts,
    )
    .with_plane("subject_soul")
    .with_record_key(&scope_key);
    SubjectSoulStoreMutationPlan::new(
        identity,
        format!("tx-{op_id}"),
        &intent_digest,
        expected_state,
        SubjectSoulStorePostImage {
            head: *head.clone(),
            manifest: *manifest.clone(),
            current_material: Some(*material.clone()),
            current_core: Some(*core),
            current_core_document: Some(*core_document.clone()),
            current_ledger: Some(*revision_ledger),
            current_ledger_document: Some(*revision_ledger_document.clone()),
        },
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
        ],
        vec![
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
                key: mat1_key,
                value: serde_json::to_value(&material).unwrap(),
            },
            Mutation::PutJson {
                namespace: "self_authored_core".to_string(),
                key: scope_key.clone(),
                value: serde_json::to_value(&core_document).unwrap(),
            },
            Mutation::PutJson {
                namespace: "core_revision_ledger".to_string(),
                key: scope_key,
                value: serde_json::to_value(&revision_ledger_document).unwrap(),
            },
            Mutation::AppendEvent(safe_event),
        ],
        Vec::new(),
        Vec::new(),
        ts,
    )
    .unwrap()
}

#[test]
fn governance_subject_soul_completion_commits_replays_and_rejects_protected_extras() {
    let storage = MemoryStorage::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap(),
    )
    .unwrap();
    let now = now_secs();
    let budget = storage.runtime_budget(now);
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: "space-gov-soul".to_string(),
        subject_id: "subject:agent:gov".to_string(),
        soul_id: "soul:gov".to_string(),
    };
    let (record, job) = seed_turn_and_job(
        &storage,
        &owner.memory_space_id,
        &owner.subject_id,
        "conv",
        "t-soul-1",
        1,
        now,
    );
    let gov = GovernanceStore::new(storage.clone());
    let scope = StoreEventScope::new("agent-1", "owner-1", "llm.gateway", "conv")
        .with_memory_space(&owner.memory_space_id)
        .with_subject(&owner.subject_id)
        .with_conversation("conv");
    gov.reconcile_governance_intents(scope, &budget, std::slice::from_ref(&job), &record, now)
        .unwrap();
    let snap = PostTurnGovernanceBindingSnapshotV1::from_spec(
        bm_core::memory::GovernanceBindingSpecV1 {
            source_owner_id: "owner-1".to_string(),
            source_config_id: "cfg-1".to_string(),
            source_revision: 1,
            protocol: PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
            endpoint: "https://api.example.invalid/v1".to_string(),
            model_id: "model-x".to_string(),
            credential_reference: Some("cred-safe".into()),
            request_timeout_ms: 30_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        },
        now,
    )
    .unwrap();
    ensure_binding_snapshot(&storage, &budget, &snap, now).unwrap();
    let auth = PostTurnGovernanceAttemptAuthorityV3 {
        binding_id: snap.binding_id.clone(),
        binding_revision: snap.binding_revision,
        model_id: snap.spec.model_id.clone(),
        privacy_authority: PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "3".repeat(64)),
        },
        transcript_lifecycle_revision: 1,
        disclosure_authority_digest: format!("sha256:{}", "4".repeat(64)),
    };
    let claimed = gov
        .claim_governance_job(&budget, &job.job_id, "worker-s", now + 60, auth, now)
        .unwrap();
    let decision = PostTurnGovernanceDecisionSummaryV1::from_semantic_report(
        &PostTurnSemanticGovernanceReport {
            attempted: true,
            executed: true,
            skipped_reason: None,
            proposal_count: 0,
            accepted_count: 0,
            accepted_candidate_ids: Vec::new(),
            rejected_count: 0,
            deferred_count: 0,
            plane_reports: Vec::new(),
            soul_candidate_handoffs: Vec::new(),
        },
    )
    .unwrap();

    let soul_plan = build_founding_plan(&storage, &owner, "op-gov-soul-1", now);

    // Negative: protected Soul namespace in additional_mutations MUST be rejected.
    let protected_err = gov.complete_governance_job_with_subject_soul_plan(
        &budget,
        &job.job_id,
        "worker-s",
        claimed.lease_epoch,
        decision.clone(),
        soul_plan.clone(),
        vec![Mutation::PutJson {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
            key: "illegal".to_string(),
            value: serde_json::json!({}),
        }],
        Vec::new(),
        now + 1,
    );
    assert!(
        protected_err
            .unwrap_err()
            .to_string()
            .contains("protected Soul/Relationship"),
        "expected protected Soul/Relationship rejection"
    );

    // First commit succeeds atomically for both governance job and Soul.
    let first = gov
        .complete_governance_job_with_subject_soul_plan(
            &budget,
            &job.job_id,
            "worker-s",
            claimed.lease_epoch,
            decision.clone(),
            soul_plan.clone(),
            Vec::new(),
            Vec::new(),
            now + 1,
        )
        .expect("atomic soul governance completion");
    assert_eq!(first.job.status, PostTurnGovernanceJobStatusV2::Succeeded);
    assert_eq!(
        first.soul.report.outcome,
        SubjectSoulMutationOutcomeV1::Committed
    );
    assert!(!first.soul.report.replayed);

    // Exact replay returns Replayed cleanly without touching stale scope_index.
    let replayed = gov
        .complete_governance_job_with_subject_soul_plan(
            &budget,
            &job.job_id,
            "worker-s",
            claimed.lease_epoch,
            decision,
            soul_plan,
            Vec::new(),
            Vec::new(),
            now + 1,
        )
        .expect("idempotent soul governance replay");
    assert_eq!(
        replayed.job.status,
        PostTurnGovernanceJobStatusV2::Succeeded
    );
    assert_eq!(
        replayed.soul.report.outcome,
        SubjectSoulMutationOutcomeV1::Replayed
    );
    assert!(replayed.soul.report.replayed);
}
