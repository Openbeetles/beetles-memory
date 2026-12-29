//! Unit, negative, SQLite WAL/`DeleteStrict`, and independent Python golden-vector tests
//! for `procedural_store` Stage S-2c-2a (selection authority, signer, intake, experience, runtime skills).

use std::collections::BTreeMap;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::authorization::LearningControls;
use bm_core::memory::{
    ActorAttribution, ConversationKey, IngressKind, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryPrivacyClass, MemoryTurnDeliveryStatus,
    MemoryTurnProjectionReceiptV2, MemoryTurnProtocol, MemoryTurnSource,
    PostTurnLearningEvidenceV3, ProceduralApplicabilityContextV1, ProceduralExecutionOutcomeV1,
    ProceduralFeedbackAuthorityV2, ProceduralFeedbackScopeIndexV2, ProceduralProducerBindingV1,
    ProceduralProducerClaimsV1, ProceduralProducerHeadV1, ProceduralProducerPrincipalV1,
    ProceduralProducerScopeV1, ProceduralProducerSourceAuthorityV1, ProceduralProducerSpecV1,
    ProceduralProducerStateV1, ProceduralProjectionIdentityV1, RuntimeSkillSelectionV1,
    RuntimeSkillUsageFeedbackV1, SoulTurnSourceAdmissionV1, SoulTurnSourcePurposeV1,
    SubjectSoulExpectedStateV1, SubjectSoulOwnerV1, ToolExecutionCountsV1,
    TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnHeader,
    TranscriptTurnSettledSummaryV1, TurnPhase, TurnTerminalStatus,
    MEMORY_MUTATION_RECEIPT_NAMESPACE, PROCEDURAL_FEEDBACK_SCOPE_INDEX_SCHEMA_VERSION,
    PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
};
use bm_core::skills::{
    runtime_skill_scope_manifest_key, AgentToolExperienceBodyV1, AgentToolExperienceHeadBindingV1,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRetainedRevisionDigestV3, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceScopeManifestV1, AgentToolExperienceStatus, AgentToolRegistryScope,
    RuntimeSkillApplicability, RuntimeSkillCapabilityAffinity, RuntimeSkillCreationRef,
    RuntimeSkillEvidenceBinding, RuntimeSkillEvidenceKind, RuntimeSkillFailureMode,
    RuntimeSkillIntrinsicContract, RuntimeSkillLifecycle, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord, RuntimeSkillOwningScope,
    RuntimeSkillProceduralContent, RuntimeSkillProjectionPolicy, RuntimeSkillScopeManifest,
    RuntimeSkillTrigger, RuntimeSkillTriggerKind, RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
};
use bm_core::Error;
use serde_json::Value;

use crate::runtime::recall_store::verify::RecallDomainVerifier;
use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
};
use crate::storage::backend::DomainMaintenanceHook;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::experience::{
    combine_agent_tool_experience_plans, validate_agent_tool_experience_transition_preconditions,
    AgentToolExperienceStoreBudget, AgentToolExperienceStoreMutationOutcomeV1,
    AgentToolExperienceStoreMutationPlanV1,
};
use super::experience_graph::{
    validate_experience_graph_in_snapshot, validate_experience_graph_with_overlay,
    validate_runtime_skill_owner_post_image_in_snapshot,
};
use super::selection::{
    assert_selection_authority_immutable_in_batch, validate_new_intakes_in_snapshot,
    validate_selection_store_image_in_snapshot, validate_soul_turn_admission_in_snapshot,
    verify_receipt_in_snapshot, ProceduralIntakeProof,
};
use super::{
    authority_key, current_unix_secs, digest_serialized, encode, put_json,
    ProceduralSelectionAuthority, ProceduralSelectionSigner, ProceduralStore,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE, PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

fn open_in_memory() -> ProceduralStore {
    let config = StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap();
    ProceduralStore::new(MemoryStorage::open(config).unwrap())
}

fn test_budget(store: &ProceduralStore) -> RuntimeBudgetReport {
    store.storage().runtime_budget(current_unix_secs())
}

fn sample_receipt(space: &str) -> MemoryTurnProjectionReceiptV2 {
    MemoryTurnProjectionReceiptV2 {
        soul_source_admission: None,
        schema_version: PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
        receipt_ref: String::new(),
        signing_key_id: String::new(),
        issued_at: 100,
        expires_at: 86_500,
        identity: ProceduralProjectionIdentityV1 {
            projection_id: "projection-a".into(),
            memory_space_id: space.into(),
            mounted_subject_id: "subject-a".into(),
            channel: "desktop".into(),
            chat_id: "chat-a".into(),
            conversation_id: "conversation-a".into(),
            turn_id: "turn-a".into(),
        },
        applicability: ProceduralApplicabilityContextV1::try_new(None, None, None).unwrap(),
        standard_agent_skills: Vec::new(),
        runtime_skills: Vec::new(),
        agent_tool_experiences: Vec::new(),
        task_learnings: Vec::new(),
        selection_digest: String::new(),
        delivery_digest: format!("sha256:{}", "a".repeat(64)),
        authority_tag: String::new(),
    }
}

fn sample_material(
    space: &str,
    subject: &str,
    tool_id: &str,
    revision: u64,
    predecessor: Option<AgentToolExperienceRetainedRevisionDigestV3>,
) -> AgentToolExperienceRevisionMaterialV4 {
    AgentToolExperienceRevisionMaterialV4::build(
        space,
        AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: subject.to_string(),
        },
        "tools",
        AgentToolRegistryScope::Global,
        tool_id,
        "schema-v1",
        revision,
        AgentToolExperienceBodyV1::Execution {
            counts: ToolExecutionCountsV1::default(),
            contributions: Vec::new(),
        },
        AgentToolExperienceStatus::Active,
        MemoryPrivacyClass::SharedWithSubject,
        100,
        100 + revision,
        predecessor,
    )
    .expect("sample material")
}

fn subject_scope(space: &str, subject: &str) -> StoreEventScope {
    StoreEventScope::new(subject, "human", "test", "chat")
        .with_memory_space(space)
        .with_subject(subject)
}

fn sample_runtime_skill(
    space: &str,
    scope: RuntimeSkillOwningScope,
    title: &str,
    retired: bool,
) -> RuntimeSkillOwnerRecord {
    let lifecycle = RuntimeSkillLifecycle::created(100).unwrap();
    let digest = format!("sha256:{}", "7".repeat(64));
    let v1 = RuntimeSkillOwnerRecord::build(
        space,
        scope,
        RuntimeSkillCreationRef::GovernedCandidate {
            candidate_id: format!("cand-{title}"),
            candidate_digest: digest.clone(),
        },
        1,
        RuntimeSkillIntrinsicContract {
            schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
            applicability: RuntimeSkillApplicability::Global,
            triggers: vec![RuntimeSkillTrigger {
                kind: RuntimeSkillTriggerKind::QueryIntent,
                canonical_ref: format!("cand-{title}"),
            }],
            constraints: Vec::new(),
            premises: Vec::new(),
            failure_modes: vec![RuntimeSkillFailureMode::ExecutionFailed],
            evidence_bindings: vec![RuntimeSkillEvidenceBinding {
                kind: RuntimeSkillEvidenceKind::GovernedEvidence,
                safe_ref: format!("cand-{title}"),
                source_digest: digest,
            }],
            projection_policy: RuntimeSkillProjectionPolicy {
                privacy_class: MemoryPrivacyClass::SharedWithSubject,
                model_projection_allowed: true,
                require_all_mandatory_premises: true,
            },
            capability_affinities: vec![RuntimeSkillCapabilityAffinity::ProceduralRecall],
        },
        RuntimeSkillProceduralContent {
            title: title.into(),
            topic: "ops".into(),
            summary: "test skill".into(),
            procedure: "step 1".into(),
        },
        lifecycle,
        MemoryPrivacyClass::SharedWithSubject,
    )
    .unwrap();
    if retired {
        v1.retire(101).unwrap()
    } else {
        v1
    }
}

#[test]
fn independent_python_golden_vectors_match_authority_receipt_and_digest_serialized() {
    let secret: [u8; 32] = core::array::from_fn(|i| i as u8);
    let space = "space:golden-s2c2a";
    let authority = ProceduralSelectionAuthority::from_secret_for_test(space, 1, secret).unwrap();

    assert_eq!(
        authority_key(space),
        "sha256:273c01451e04bb3d60c54f77db4b8e556d2e594975e67f29017badd6cff3c02a"
    );
    assert_eq!(
        authority.incarnation(),
        "sha256:5929e81844b5e62b633fb8ef698b425adc7ad2a5882ffe19355ebdeb686dc410"
    );

    let mut receipt = MemoryTurnProjectionReceiptV2 {
        soul_source_admission: None,
        schema_version: PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
        receipt_ref: String::new(),
        signing_key_id: String::new(),
        issued_at: 100,
        expires_at: 86_500,
        identity: ProceduralProjectionIdentityV1 {
            projection_id: "projection-golden".into(),
            memory_space_id: space.into(),
            mounted_subject_id: "subject-golden".into(),
            channel: "desktop".into(),
            chat_id: "chat-golden".into(),
            conversation_id: "conv-golden".into(),
            turn_id: "turn-golden".into(),
        },
        applicability: ProceduralApplicabilityContextV1::try_new(None, None, None).unwrap(),
        standard_agent_skills: Vec::new(),
        runtime_skills: Vec::new(),
        agent_tool_experiences: Vec::new(),
        task_learnings: Vec::new(),
        selection_digest: String::new(),
        delivery_digest: format!("sha256:{}", "a".repeat(64)),
        authority_tag: String::new(),
    };
    ProceduralSelectionSigner::from_authority(authority.clone())
        .sign(&mut receipt)
        .unwrap();

    assert_eq!(
        receipt.signing_key_id,
        "sha256:4a9b795f05be79ee23c488009ca5257f01360fdf287c80b02cbdac85446fd80b"
    );
    assert_eq!(
        receipt.applicability.context_digest,
        "sha256:944081a9ae05dce58417ea00609aca6a0a49fb7a432166450021b0e76ce283f5"
    );
    assert_eq!(
        receipt.selection_digest,
        "sha256:64983261ee52c84d880da10071c8e00ccaccde7faccccdf8870f1159ee68b63b"
    );
    assert_eq!(
        receipt.receipt_ref,
        "procedural_selection_receipt:sha256:56ab35d9e22d048c30f234cc5db0f3dc4035535d0e15d7a7ffc7ec4b89eacd22"
    );
    assert_eq!(
        receipt.authority_tag,
        "sha256:32decc9feaca7ac9bf4dbbead9ab63611626cb8f65587e4a0a7b33bbb14f461b"
    );
    authority.verify(&receipt).unwrap();

    let post_image = digest_serialized(
        "procedural_reconciliation_post_image_v1",
        &(
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "sha256:2222222222222222222222222222222222222222222222222222222222222222",
        ),
        "golden_test",
    )
    .unwrap();
    assert_eq!(
        post_image,
        "sha256:255ff7718bf9c44cf8bc7968520e7ab889e35c792ede482e0d4418251c664119"
    );
}

#[test]
fn soul_basis_is_authenticated_and_pristine_requires_both_roots_absent() {
    let store = open_in_memory();
    let authority = ProceduralSelectionAuthority::fresh("space-a", 10).unwrap();
    let mut receipt = sample_receipt("space-a");
    receipt.soul_source_admission = Some(SoulTurnSourceAdmissionV1 {
        purpose: SoulTurnSourcePurposeV1::Growth,
        owner: SubjectSoulOwnerV1 {
            memory_space_id: "space-a".into(),
            subject_id: "subject-a".into(),
            soul_id: "soul-a".into(),
        },
        basis: SubjectSoulExpectedStateV1::PristineAbsent {
            closure_certificate_digest: "a".repeat(64),
        },
    });
    authority.sign(&mut receipt).unwrap();
    authority.verify(&receipt).unwrap();
    store
        .storage()
        .with_snapshot(|snap| validate_soul_turn_admission_in_snapshot(snap, &receipt))
        .unwrap();

    let mut altered = receipt.clone();
    altered
        .soul_source_admission
        .as_mut()
        .expect("basis")
        .owner
        .soul_id = "soul-b".into();
    altered.selection_digest = altered.canonical_selection_digest().unwrap();
    altered.receipt_ref = altered.canonical_receipt_ref().unwrap();
    assert!(authority
        .verify(&altered)
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    let key = subject_soul_scope_key("space-a", "subject-a", "soul-a").unwrap();
    store
        .storage()
        .commit(
            WriteBatch::new("half-soul-root")
                .with_privilege(crate::storage::types::WritePrivilege::SoulGovernance)
                .with_mutation(put_json(
                    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
                    &key,
                    serde_json::json!({}),
                )),
        )
        .unwrap();
    assert!(store
        .storage()
        .with_snapshot(|snap| validate_soul_turn_admission_in_snapshot(snap, &receipt))
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));
}

#[test]
fn procedural_selection_signing_authenticates_all_claims_and_store_incarnation() {
    let store = open_in_memory();
    let authority = ProceduralSelectionAuthority::fresh("space-a", 10).unwrap();
    let mut receipt = sample_receipt("space-a");
    authority.sign(&mut receipt).unwrap();
    authority.verify(&receipt).unwrap();

    // Missing authority is never auto-created by verification.
    assert!(store
        .storage()
        .with_snapshot(|snap| verify_receipt_in_snapshot(snap, &receipt))
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    // Persist authority and verify store image + receipt.
    let key = authority_key("space-a");
    store
        .storage()
        .commit(WriteBatch::new("seed-auth").with_mutation(put_json(
            PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
            &key,
            encode(&authority, "test").unwrap(),
        )))
        .unwrap();
    store
        .storage()
        .with_snapshot(validate_selection_store_image_in_snapshot)
        .unwrap();
    store
        .storage()
        .with_snapshot(|snap| verify_receipt_in_snapshot(snap, &receipt))
        .unwrap();

    // Tampered incarnation in persisted authority fails store image check.
    let mut damaged = encode(&authority, "test").unwrap();
    damaged["incarnation"] = Value::from("sha256:tampered");
    store
        .storage()
        .commit(WriteBatch::new("damage-auth").with_mutation(put_json(
            PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
            &key,
            damaged,
        )))
        .unwrap();
    assert!(store
        .storage()
        .with_snapshot(validate_selection_store_image_in_snapshot)
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    // Fresh incarnation rejects old receipt.
    assert!(ProceduralSelectionAuthority::fresh("space-a", 10)
        .unwrap()
        .verify(&receipt)
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    for field in [
        "issued_at",
        "expires_at",
        "delivery_digest",
        "authority_tag",
    ] {
        let mut changed = bm_core::compact_runtime::json::to_value(&receipt).unwrap();
        changed[field] = if field.ends_with("_at") {
            Value::from(101)
        } else {
            Value::from(format!("sha256:{}", "b".repeat(64)))
        };
        let altered: MemoryTurnProjectionReceiptV2 =
            bm_core::compact_runtime::json::from_value(changed).unwrap();
        assert!(authority
            .verify(&altered)
            .unwrap_err()
            .to_string()
            .contains("procedural selection authority or authentication is invalid"));
    }

    // Wrong key address or malformed secret hex rejects.
    assert!(authority
        .validate(&authority_key("space-b"))
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));
    let mut bad_secret = encode(&authority, "test").unwrap();
    bad_secret["secret_hex"] = Value::from("BAD");
    assert!(
        bm_core::compact_runtime::json::from_value::<ProceduralSelectionAuthority>(bad_secret)
            .unwrap()
            .validate(&authority_key("space-a"))
            .unwrap_err()
            .to_string()
            .contains("procedural selection authority or authentication is invalid")
    );
}

#[test]
fn selection_signer_canonicalization_and_authority_immutability_guards() {
    let store = open_in_memory();
    let now = current_unix_secs();
    let budget = test_budget(&store);

    // can_initialize=false never creates authority.
    assert!(store
        .selection_signer_for_mount("space-init", now, &budget, false)
        .unwrap()
        .is_none());
    assert!(store
        .procedural_store_incarnation("space-init")
        .unwrap_err()
        .to_string()
        .contains("authority was not prepared"));

    // Prepare + idempotent repeat keeps exact same incarnation.
    let signer = store
        .selection_signer_for_mount("space-init", now, &budget, true)
        .unwrap()
        .expect("initialized signer");
    let first_incarnation = store.procedural_store_incarnation("space-init").unwrap();
    store
        .prepare_procedural_selection_authority("space-init", now + 5, &budget)
        .unwrap();
    assert_eq!(
        store.procedural_store_incarnation("space-init").unwrap(),
        first_incarnation
    );

    // Debug output redacts secret material.
    assert_eq!(
        format!("{signer:?}"),
        "ProceduralSelectionSigner([redacted])"
    );

    // Duplicate selection items are rejected during canonicalize.
    let dup_sel = RuntimeSkillSelectionV1 {
        locator: RuntimeSkillOwnerLocator::try_new(
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: "subject-a".into(),
            },
            "runtime_skill:sha256:1111111111111111111111111111111111111111111111111111111111111111",
            1,
        )
        .unwrap(),
        content_digest: format!("sha256:{}", "2".repeat(64)),
    };
    let mut dup_receipt = sample_receipt("space-init");
    dup_receipt.runtime_skills = vec![dup_sel.clone(), dup_sel];
    assert!(signer
        .sign(&mut dup_receipt)
        .unwrap_err()
        .to_string()
        .contains("duplicate delivered owner binding"));

    // Immutability guard blocks delete, non-init put, and put missing JsonAbsent CAS.
    let key = authority_key("space-init");
    let del_batch = WriteBatch::new("del-auth").with_mutation(Mutation::DeleteJson {
        namespace: PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE.to_string(),
        key: key.clone(),
    });
    assert!(
        assert_selection_authority_immutable_in_batch(&del_batch, true)
            .unwrap_err()
            .to_string()
            .contains("cannot be deleted")
    );

    let auth = ProceduralSelectionAuthority::fresh("space-init", now).unwrap();
    let put_batch = WriteBatch::new("put-auth").with_mutation(put_json(
        PROCEDURAL_SELECTION_AUTHORITY_NAMESPACE,
        &key,
        encode(&auth, "test").unwrap(),
    ));
    assert!(
        assert_selection_authority_immutable_in_batch(&put_batch, false)
            .unwrap_err()
            .to_string()
            .contains("can only be created via initialization")
    );
    assert!(
        assert_selection_authority_immutable_in_batch(&put_batch, true)
            .unwrap_err()
            .to_string()
            .contains("requires JsonAbsent CAS")
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn prepare_selection_authority_concurrent_cas_race_converges_on_wal_and_delete_strict() {
    use crate::storage::error::SqliteJournalMode;

    for (idx, mode) in [SqliteJournalMode::Wal, SqliteJournalMode::DeleteStrict]
        .into_iter()
        .enumerate()
    {
        let dir = std::env::temp_dir().join(format!(
            "bm-sel-race-{}-{}-{idx}",
            std::process::id(),
            current_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("selection_race.sqlite3");
        let mut config =
            StoreBackendConfig::sqlite(&path, crate::runtime::test_host_profile()).unwrap();
        config.sqlite_journal_mode = mode;
        let storage = MemoryStorage::open(config).unwrap();
        let store = ProceduralStore::new(storage);
        let now = current_unix_secs();

        let s1 = store.clone();
        let s2 = store.clone();
        let b1 = test_budget(&s1);
        let b2 = test_budget(&s2);
        let t1 = std::thread::spawn(move || {
            s1.prepare_procedural_selection_authority("space:race", now, &b1)
        });
        let t2 = std::thread::spawn(move || {
            s2.prepare_procedural_selection_authority("space:race", now, &b2)
        });
        t1.join().unwrap().unwrap();
        t2.join().unwrap().unwrap();

        let inc = store.procedural_store_incarnation("space:race").unwrap();
        assert!(inc.starts_with("sha256:"));
        let signer = store
            .prepared_procedural_selection_signer("space:race")
            .unwrap();
        let mut receipt = sample_receipt("space:race");
        signer.sign(&mut receipt).unwrap();
        store.verify_procedural_selection_receipt(&receipt).unwrap();
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn sample_open_header(
    conv_key: ConversationKey,
    subject_id: &str,
    turn_id: &str,
    evidence: Option<PostTurnLearningEvidenceV3>,
) -> TranscriptTurnHeader {
    TranscriptTurnHeader {
        key: conv_key,
        mounted_subject_id: subject_id.into(),
        turn_id: turn_id.into(),
        turn_seq: 1,
        first_item_seq: 1,
        last_item_seq: 1,
        item_count: 1,
        turn_phase: TurnPhase::Open,
        lifecycle_state: TranscriptLifecycleState::Active,
        redaction_state: TranscriptRedactionState::RawAvailable,
        parent_turn_id: None,
        supersedes_turn_id: None,
        open_tool_call_ids: Vec::new(),
        open_seen_tool_call_ids: Vec::new(),
        open_tool_result_digests: Vec::new(),
        actor: ActorAttribution::for_subject(subject_id),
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
        source_scope: None,
        mounted_relationship_id: None,
        learning_ceiling: LearningControls {
            learn_facts: true,
            learn_procedures: true,
            grow_persona: true,
            run_idle: true,
        },
        factual_admission_revision: 1,
        canonical_turn_digest: None,
        external_content_used: false,
        external_content_manifest: None,
        perception_source_uses: Vec::new(),
        execution_observation: None,
        host_refs: Vec::new(),
        learning_evidence: evidence.map(Box::new),
        selection_receipt_id: None,
        created_at: 100,
        updated_at: 100,
        settled_at: None,
        settled_summary: None,
    }
}

fn finalize_evidence(mut ev: PostTurnLearningEvidenceV3) -> PostTurnLearningEvidenceV3 {
    ev.learning_evidence_digest = ev.canonical_digest().unwrap();
    ev
}

#[test]
fn validate_new_intakes_rejects_open_retroactive_expired_prefix_and_retired_skill() {
    let store = open_in_memory();
    let now = current_unix_secs();
    let budget = test_budget(&store);
    store
        .prepare_procedural_selection_authority("space-a", now, &budget)
        .unwrap();
    let signer = store
        .prepared_procedural_selection_signer("space-a")
        .unwrap();
    let conv_key = ConversationKey::new("space-a", "desktop", "conversation-a").unwrap();

    let mut receipt = sample_receipt("space-a");
    signer.sign(&mut receipt).unwrap();

    let turn_digest = format!("sha256:{}", "3".repeat(64));
    let evidence = finalize_evidence(PostTurnLearningEvidenceV3 {
        schema_version: 3,
        memory_space_id: "space-a".into(),
        mounted_subject_id: "subject-a".into(),
        conversation_id: "conversation-a".into(),
        turn_id: "turn-a".into(),
        canonical_turn_digest: turn_digest.clone(),
        tool_call_count: 0,
        selection_receipt: Some(receipt.clone()),
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: Vec::new(),
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: None,
        authority: ProceduralFeedbackAuthorityV2::Empty,
        learning_evidence_digest: String::new(),
    });
    let turn_key = TranscriptTurnHeader::storage_key_for(&conv_key, "subject-a", "turn-a");

    // 1. Open turn carrying learning_evidence is rejected.
    let open_header = sample_open_header(
        conv_key.clone(),
        "subject-a",
        "turn-a",
        Some(evidence.clone()),
    );
    let open_val = encode(&open_header, "test").unwrap();
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(snap, &[(turn_key.clone(), open_val.clone())], None)
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    // 2. Expired receipt (settled_at >= expires_at) is rejected.
    let mut expired_header = open_header.clone();
    expired_header.turn_phase = TurnPhase::Settled(TurnTerminalStatus::Completed);
    expired_header.settled_at = Some(receipt.expires_at);
    expired_header.updated_at = receipt.expires_at;
    expired_header.canonical_turn_digest = Some(turn_digest.clone());
    expired_header.settled_summary = Some(TranscriptTurnSettledSummaryV1 {
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        session_chat_id: Some("chat-a".into()),
        visible_message_count: 0,
        first_observed_at: 100,
        last_observed_at: 100,
        host_ui_visible_count: 0,
        host_ui_first_observed_at: None,
        host_ui_last_observed_at: None,
        message_refs: Vec::new(),
        tool_observations: Vec::new(),
        candidate_ids: Vec::new(),
    });
    expired_header.validate_header().unwrap();
    let expired_val = encode(&expired_header, "test").unwrap();
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(snap, &[(turn_key.clone(), expired_val.clone())], None)
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    // 3. Valid fresh settled intake passes, then retroactive modification on already-settled turn rejects.
    let mut valid_header = expired_header.clone();
    valid_header.settled_at = Some(receipt.issued_at + 10);
    valid_header.updated_at = receipt.issued_at + 10;
    valid_header.validate_header().unwrap();
    let valid_val = encode(&valid_header, "test").unwrap();
    store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(snap, &[(turn_key.clone(), valid_val.clone())], None)
        })
        .unwrap();

    // Seed settled turn without learning_evidence, then attempt retroactive addition.
    let mut bare_settled = valid_header.clone();
    bare_settled.learning_evidence = None;
    store
        .storage()
        .commit(WriteBatch::new("seed-settled-turn").with_mutation(put_json(
            super::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &turn_key,
            encode(&bare_settled, "test").unwrap(),
        )))
        .unwrap();
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(snap, &[(turn_key.clone(), valid_val.clone())], None)
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    // 3b. Forged selection_receipt HMAC, mismatched receipt channel, and tool_call_count mismatch
    //     are all rejected pre-commit by validate_new_intakes_in_snapshot.
    let turn_key_forged = TranscriptTurnHeader::storage_key_for(&conv_key, "subject-a", "turn-f");
    let mut forged_receipt = receipt.clone();
    forged_receipt.identity.turn_id = "turn-f".into();
    signer.sign(&mut forged_receipt).unwrap();
    forged_receipt.authority_tag = format!("sha256:{}", "f".repeat(64));
    let mut forged_ev = evidence.clone();
    forged_ev.turn_id = "turn-f".into();
    forged_ev.selection_receipt = Some(forged_receipt);
    let forged_ev = finalize_evidence(forged_ev);
    assert!(forged_ev.validate_contract());
    let mut forged_header = valid_header.clone();
    forged_header.turn_id = "turn-f".into();
    forged_header.learning_evidence = Some(Box::new(forged_ev));
    let forged_val = encode(&forged_header, "test").unwrap();
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(
                snap,
                &[(turn_key_forged.clone(), forged_val.clone())],
                None,
            )
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    let mut bad_chan_receipt = receipt.clone();
    bad_chan_receipt.identity.turn_id = "turn-f".into();
    bad_chan_receipt.identity.channel = "wrong-channel".into();
    signer.sign(&mut bad_chan_receipt).unwrap();
    let mut bad_chan_ev = evidence.clone();
    bad_chan_ev.turn_id = "turn-f".into();
    bad_chan_ev.selection_receipt = Some(bad_chan_receipt);
    let bad_chan_ev = finalize_evidence(bad_chan_ev);
    assert!(bad_chan_ev.validate_contract());
    forged_header.learning_evidence = Some(Box::new(bad_chan_ev));
    let bad_chan_val = encode(&forged_header, "test").unwrap();
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(
                snap,
                &[(turn_key_forged.clone(), bad_chan_val.clone())],
                None,
            )
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    let mut bad_count_receipt = receipt.clone();
    bad_count_receipt.identity.turn_id = "turn-f".into();
    signer.sign(&mut bad_count_receipt).unwrap();
    let mut bad_count_ev = evidence.clone();
    bad_count_ev.turn_id = "turn-f".into();
    bad_count_ev.tool_call_count = 1;
    bad_count_ev.selection_receipt = Some(bad_count_receipt);
    let bad_count_ev = finalize_evidence(bad_count_ev);
    assert!(bad_count_ev.validate_contract());
    forged_header.learning_evidence = Some(Box::new(bad_count_ev));
    let bad_count_val = encode(&forged_header, "test").unwrap();
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(
                snap,
                &[(turn_key_forged.clone(), bad_count_val.clone())],
                None,
            )
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    // Seed a valid Producer (binding + head + scope index) + active & retired RuntimeSkills
    // so Cases 4 and 5 pass evidence.validate_contract() and positive control before flipping
    // the exact target negative condition.
    let prod_scope = ProceduralProducerScopeV1 {
        memory_space_id: "space-a".into(),
        mounted_subject_id: "subject-a".into(),
        channel_id: "desktop".into(),
        chat_id: "chat-a".into(),
    };
    let prod_op = MemoryMutationOperationIdentity::new(
        "op-prod-seed",
        "space-a",
        "subject-a",
        "subject-a",
        MemoryMutationOperationKind::ProceduralProducerControl,
    )
    .unwrap();
    let prod_binding = ProceduralProducerBindingV1::build(
        ProceduralProducerSpecV1 {
            binding_id: "prod-1".into(),
            scope: prod_scope.clone(),
            principal: ProceduralProducerPrincipalV1::LocalCapability {
                capability_id: "executor:test".into(),
            },
            source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
            claims: ProceduralProducerClaimsV1 {
                usage_feedback: true,
                execution_facts: false,
                method_declarations: false,
                method_learning_materials: false,
                method_adoptions: false,
                method_task_evaluations: false,
                source_classifications: Vec::new(),
            },
            tools: Vec::new(),
            method_evaluators: Vec::new(),
            source_config_ref: "synthetic:test".into(),
        },
        ProceduralProducerStateV1::Active,
        prod_op,
        100,
        None,
    )
    .unwrap();
    let prod_head = ProceduralProducerHeadV1::advance(&prod_binding, None).unwrap();
    let prod_ref = prod_head.current.clone();
    let scope_idx = ProceduralFeedbackScopeIndexV2 {
        schema_version: PROCEDURAL_FEEDBACK_SCOPE_INDEX_SCHEMA_VERSION,
        scope_index_key: prod_scope.scope_index_key().unwrap(),
        memory_space_id: "space-a".into(),
        mounted_subject_id: "subject-a".into(),
        channel_id: "desktop".into(),
        chat_id: "chat-a".into(),
        index_revision: 1,
        producer_heads: vec![prod_ref.clone()],
        active_jobs: Vec::new(),
        recent_terminal_jobs: Vec::new(),
        reconciliation_cursors: Vec::new(),
        created_at: 100,
        updated_at: 100,
    };
    let active_skill = sample_runtime_skill(
        "space-a",
        RuntimeSkillOwningScope::Subject {
            mounted_subject_id: "subject-a".into(),
        },
        "active-op",
        false,
    );
    let retired_skill = sample_runtime_skill(
        "space-a",
        RuntimeSkillOwningScope::Subject {
            mounted_subject_id: "subject-a".into(),
        },
        "retired-op",
        true,
    );
    store
        .storage()
        .commit(
            WriteBatch::new("seed-producer-and-skills")
                .with_mutation(put_json(
                    super::PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
                    &prod_ref.material_key(),
                    encode(&prod_binding, "test").unwrap(),
                ))
                .with_mutation(put_json(
                    super::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
                    &prod_head.binding_key,
                    encode(&prod_head, "test").unwrap(),
                ))
                .with_mutation(put_json(
                    super::PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &scope_idx.scope_index_key,
                    encode(&scope_idx, "test").unwrap(),
                ))
                .with_mutation(put_json(
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                    &active_skill.physical_key,
                    encode(&active_skill, "test").unwrap(),
                ))
                .with_mutation(put_json(
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                    &retired_skill.physical_key,
                    encode(&retired_skill, "test").unwrap(),
                )),
        )
        .unwrap();

    // 4. Positive control passes; flipping ONLY source_preconditions to JsonPrefixCount rejects.
    let active_loc = RuntimeSkillOwnerLocator::from_record(&active_skill);
    let mut prod_receipt = receipt.clone();
    prod_receipt.identity.turn_id = "turn-b".into();
    prod_receipt.runtime_skills = vec![RuntimeSkillSelectionV1 {
        locator: active_loc.clone(),
        content_digest: active_skill.content_digest.clone(),
    }];
    signer.sign(&mut prod_receipt).unwrap();
    let mut prod_evidence = evidence.clone();
    prod_evidence.turn_id = "turn-b".into();
    prod_evidence.authority = ProceduralFeedbackAuthorityV2::Producer {
        producer_revision: prod_ref.clone(),
        source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
        confirmation: None,
    };
    prod_evidence.submitted_input_commitment = Some(format!("sha256:{}", "4".repeat(64)));
    prod_evidence.selection_receipt = Some(prod_receipt);
    prod_evidence.runtime_skill_feedback = vec![RuntimeSkillUsageFeedbackV1 {
        locator: active_loc,
        selected_content_digest: active_skill.content_digest.clone(),
        outcome: ProceduralExecutionOutcomeV1::Succeeded,
        observation_ref: "obs-active".into(),
    }];
    let prod_evidence = finalize_evidence(prod_evidence);
    assert!(prod_evidence.validate_contract());
    let turn_key_2 = TranscriptTurnHeader::storage_key_for(&conv_key, "subject-a", "turn-b");
    let mut prod_header = valid_header.clone();
    prod_header.turn_id = "turn-b".into();
    prod_header.learning_evidence = Some(Box::new(prod_evidence.clone()));
    let prod_val = encode(&prod_header, "test").unwrap();

    let good_proof = ProceduralIntakeProof {
        store_authority_digest: format!("sha256:{}", "6".repeat(64)),
        store_incarnation: store.procedural_store_incarnation("space-a").unwrap(),
        current_head: prod_head.clone(),
        evidence: prod_evidence.clone(),
        source_preconditions: vec![Precondition::JsonAbsent {
            namespace: "world_sense".into(),
            key: "absent-key".into(),
        }],
    };
    store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(
                snap,
                &[(turn_key_2.clone(), prod_val.clone())],
                Some(&good_proof),
            )
        })
        .expect("positive control with active skill and JsonAbsent precondition must pass");

    let mut bad_proof = good_proof.clone();
    bad_proof.source_preconditions = vec![Precondition::JsonPrefixCount {
        namespace: "world_sense".into(),
        prefix: "p".into(),
        expected_count: 0,
    }];
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(
                snap,
                &[(turn_key_2.clone(), prod_val.clone())],
                Some(&bad_proof),
            )
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));

    // 5. Same valid producer + retired RuntimeSkill in runtime_skill_feedback rejects specifically
    //    at the retired skill gate (evidence.validate_contract() == true and producer proof valid).
    let retired_loc = RuntimeSkillOwnerLocator::from_record(&retired_skill);
    let mut rs_receipt = receipt.clone();
    rs_receipt.identity.turn_id = "turn-c".into();
    rs_receipt.runtime_skills = vec![RuntimeSkillSelectionV1 {
        locator: retired_loc.clone(),
        content_digest: retired_skill.content_digest.clone(),
    }];
    signer.sign(&mut rs_receipt).unwrap();
    let mut rs_evidence = evidence.clone();
    rs_evidence.turn_id = "turn-c".into();
    rs_evidence.authority = ProceduralFeedbackAuthorityV2::Producer {
        producer_revision: prod_ref,
        source_authority: ProceduralProducerSourceAuthorityV1::RuntimeObservation,
        confirmation: None,
    };
    rs_evidence.submitted_input_commitment = Some(format!("sha256:{}", "4".repeat(64)));
    rs_evidence.selection_receipt = Some(rs_receipt);
    rs_evidence.runtime_skill_feedback = vec![RuntimeSkillUsageFeedbackV1 {
        locator: retired_loc,
        selected_content_digest: retired_skill.content_digest.clone(),
        outcome: ProceduralExecutionOutcomeV1::Succeeded,
        observation_ref: "obs-retired".into(),
    }];
    let rs_evidence = finalize_evidence(rs_evidence);
    assert!(rs_evidence.validate_contract());
    let mut rs_header = valid_header.clone();
    rs_header.turn_id = "turn-c".into();
    rs_header.learning_evidence = Some(Box::new(rs_evidence.clone()));
    let rs_key = TranscriptTurnHeader::storage_key_for(&conv_key, "subject-a", "turn-c");
    let rs_val = encode(&rs_header, "test").unwrap();
    let rs_proof = ProceduralIntakeProof {
        store_authority_digest: format!("sha256:{}", "6".repeat(64)),
        store_incarnation: store.procedural_store_incarnation("space-a").unwrap(),
        current_head: prod_head,
        evidence: rs_evidence,
        source_preconditions: Vec::new(),
    };
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_new_intakes_in_snapshot(
                snap,
                &[(rs_key.clone(), rs_val.clone())],
                Some(&rs_proof),
            )
        })
        .unwrap_err()
        .to_string()
        .contains("procedural selection authority or authentication is invalid"));
}

#[test]
fn raw_material_delete_requires_exact_same_subject_before_image() {
    let own = sample_material("space", "agent-a", "read", 1, None);
    let other = sample_material("space", "agent-b", "read", 1, None);
    let scope = subject_scope("space", "agent-a");

    for (source, allowed) in [(own, true), (other, false)] {
        let mutations = vec![Mutation::DeleteJson {
            namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
            key: source.physical_key.clone(),
        }];
        let before = Precondition::JsonExact {
            namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
            key: source.physical_key.clone(),
            expected: encode(&source, "test").unwrap(),
        };
        let res =
            validate_agent_tool_experience_transition_preconditions(&scope, &mutations, &[before]);
        if allowed {
            res.expect("same-subject delete with exact CAS must pass");
        } else {
            assert!(res
                .unwrap_err()
                .to_string()
                .contains("material deletion crosses exact operation scope"));
        }
        assert!(
            validate_agent_tool_experience_transition_preconditions(&scope, &mutations, &[])
                .unwrap_err()
                .to_string()
                .contains("material deletion requires exact prior material CAS")
        );
    }
}

#[test]
fn terminal_commitment_cannot_be_resurrected_or_rewritten_and_rejects_residual_material() {
    let store = open_in_memory();
    let material = sample_material("space", "agent-a", "read", 1, None);
    let retained = AgentToolExperienceRetainedRevisionDigestV3::from_material(&material).unwrap();
    let active = AgentToolExperienceOwnerHeadV3::build(
        &material.memory_space_id,
        material.owning_scope.clone(),
        material.owner_ref.clone(),
        1,
        vec![retained],
    )
    .unwrap();
    let terminal = active
        .tombstone_from_materials(std::slice::from_ref(&material))
        .unwrap();
    let manifest = AgentToolExperienceScopeManifestV1::build(
        2,
        &terminal.memory_space_id,
        terminal.owning_scope.clone(),
        vec![AgentToolExperienceHeadBindingV1::from_head(&terminal).unwrap()],
        1,
    )
    .unwrap();

    store
        .storage()
        .commit(
            WriteBatch::new("seed-terminal")
                .with_mutation(put_json(
                    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                    &terminal.physical_key,
                    encode(&terminal, "test").unwrap(),
                ))
                .with_mutation(put_json(
                    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                    &manifest.physical_key,
                    encode(&manifest, "test").unwrap(),
                )),
        )
        .unwrap();

    let budget = AgentToolExperienceStoreBudget {
        max_owners_per_subject: 1,
        max_revisions_per_owner: 1,
        max_evidence_refs_per_owner: 1,
    };
    store
        .storage()
        .with_snapshot(|snap| {
            validate_experience_graph_in_snapshot(snap, budget, "experience_test")
        })
        .expect("terminal closure without raw materials must pass");

    // Residual raw material under tombstoned head must fail closed.
    let mut overlay = BTreeMap::new();
    overlay.insert(
        (
            AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
            material.physical_key.clone(),
        ),
        Some(encode(&material, "test").unwrap()),
    );
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_experience_graph_with_overlay(snap, &overlay, None, budget, "experience_test")
        })
        .unwrap_err()
        .to_string()
        .contains("tombstoned experience retains raw material"));

    // Transition validator accepts valid tombstone and rejects resurrect/rewrite of terminal head.
    let scope = subject_scope("space", "agent-a");
    let before_active = Precondition::JsonExact {
        namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_string(),
        key: active.physical_key.clone(),
        expected: encode(&active, "test").unwrap(),
    };
    let before_terminal = Precondition::JsonExact {
        namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_string(),
        key: terminal.physical_key.clone(),
        expected: encode(&terminal, "test").unwrap(),
    };
    let before_mat = Precondition::JsonExact {
        namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
        key: material.physical_key.clone(),
        expected: encode(&material, "test").unwrap(),
    };
    let tombstone_mutations = vec![
        put_json(
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            &terminal.physical_key,
            encode(&terminal, "test").unwrap(),
        ),
        Mutation::DeleteJson {
            namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
            key: material.physical_key.clone(),
        },
    ];
    validate_agent_tool_experience_transition_preconditions(
        &scope,
        &tombstone_mutations,
        &[before_active, before_mat],
    )
    .expect("valid tombstone transition");

    for rewritten in [&active, &terminal] {
        let rewrite_mutations = vec![put_json(
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            &rewritten.physical_key,
            encode(rewritten, "test").unwrap(),
        )];
        assert!(validate_agent_tool_experience_transition_preconditions(
            &scope,
            &rewrite_mutations,
            std::slice::from_ref(&before_terminal),
        )
        .unwrap_err()
        .to_string()
        .contains("tombstoned owner commitment cannot be rewritten or resurrected"));
    }
}

#[test]
fn commit_experience_single_receipt_replay_conflict_combine_and_recall_verifier_cross_check() {
    let store = open_in_memory();
    let budget = test_budget(&store);
    let scope = subject_scope("space:exp", "agent-a");
    let mat1 = sample_material("space:exp", "agent-a", "read", 1, None);
    let ret1 = AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat1).unwrap();
    let head1 = AgentToolExperienceOwnerHeadV3::build(
        "space:exp",
        mat1.owning_scope.clone(),
        mat1.owner_ref.clone(),
        1,
        vec![ret1.clone()],
    )
    .unwrap();
    let manifest1 = AgentToolExperienceScopeManifestV1::build(
        1,
        "space:exp",
        mat1.owning_scope.clone(),
        vec![AgentToolExperienceHeadBindingV1::from_head_and_material(&head1, &mat1).unwrap()],
        budget
            .governed_state_budget
            .max_agent_tool_experience_owners_per_subject,
    )
    .unwrap();

    let plan1 = AgentToolExperienceStoreMutationPlanV1::try_new(
        "op-exp-1",
        "agent-a",
        scope.clone(),
        None,
        None,
        mat1.clone(),
        head1.clone(),
        manifest1.clone(),
        101,
    )
    .unwrap();

    // 1. First commit succeeds with single MemoryMutationReceipt.
    let first_receipt = match store
        .commit_agent_tool_experience_mutation_with_runtime_budget(plan1.clone(), &budget)
        .unwrap()
    {
        AgentToolExperienceStoreMutationOutcomeV1::Committed { receipt, report } => {
            assert_eq!(report.changed_json, 4); // material + head + manifest + receipt
            assert_eq!(report.events, 4);
            assert_eq!(report.mutations, 8);
            receipt
        }
        other => panic!("expected Committed, got {other:?}"),
    };
    store
        .storage()
        .with_snapshot(|snap| {
            assert!(snap
                .get_json(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE,
                    &first_receipt.identity.storage_key()
                )?
                .is_some());
            // Fixed RecallDomainVerifier MUST see and accept the committed experience closure!
            let findings = RecallDomainVerifier.verify_domain(snap)?;
            assert!(findings.is_empty(), "unexpected findings: {findings:?}");
            Ok(())
        })
        .unwrap();

    // 2. Exact replay returns Replayed with identical receipt.
    match store
        .commit_agent_tool_experience_mutation_with_runtime_budget(plan1, &budget)
        .unwrap()
    {
        AgentToolExperienceStoreMutationOutcomeV1::Replayed { receipt } => {
            assert_eq!(receipt, first_receipt);
        }
        other => panic!("expected Replayed, got {other:?}"),
    }

    // 3. Reusing op-exp-1 with divergent intent rejects with idempotency_intent_digest_conflict.
    let mat_diff = sample_material("space:exp", "agent-a", "write", 1, None);
    let head_diff = AgentToolExperienceOwnerHeadV3::build(
        "space:exp",
        mat_diff.owning_scope.clone(),
        mat_diff.owner_ref.clone(),
        1,
        vec![AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat_diff).unwrap()],
    )
    .unwrap();
    let manifest_diff = AgentToolExperienceScopeManifestV1::build(
        1,
        "space:exp",
        mat_diff.owning_scope.clone(),
        vec![
            AgentToolExperienceHeadBindingV1::from_head_and_material(&head_diff, &mat_diff)
                .unwrap(),
        ],
        budget
            .governed_state_budget
            .max_agent_tool_experience_owners_per_subject,
    )
    .unwrap();
    let divergent_plan = AgentToolExperienceStoreMutationPlanV1::try_new(
        "op-exp-1",
        "agent-a",
        scope.clone(),
        None,
        None,
        mat_diff.clone(),
        head_diff.clone(),
        manifest_diff,
        102,
    )
    .unwrap();
    let conflict = store
        .commit_agent_tool_experience_mutation_with_runtime_budget(divergent_plan, &budget)
        .unwrap_err();
    match conflict {
        Error::Conflict { message, .. } => {
            assert_eq!(message, "idempotency_intent_digest_conflict");
        }
        other => panic!("expected Conflict, got {other:?}"),
    }

    // 4. combine_agent_tool_experience_plans merges 2 sequential plans into 1 final manifest write.
    let mat2 = sample_material("space:exp", "agent-a", "read", 2, Some(ret1.clone()));
    let ret2 = AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat2).unwrap();
    let head2 = AgentToolExperienceOwnerHeadV3::build(
        "space:exp",
        mat2.owning_scope.clone(),
        mat2.owner_ref.clone(),
        2,
        vec![ret1, ret2],
    )
    .unwrap();
    let manifest2 = AgentToolExperienceScopeManifestV1::build(
        2,
        "space:exp",
        mat2.owning_scope.clone(),
        vec![AgentToolExperienceHeadBindingV1::from_head_and_material(&head2, &mat2).unwrap()],
        16,
    )
    .unwrap();
    let manifest3 = AgentToolExperienceScopeManifestV1::build(
        3,
        "space:exp",
        mat_diff.owning_scope.clone(),
        vec![
            AgentToolExperienceHeadBindingV1::from_head_and_material(&head2, &mat2).unwrap(),
            AgentToolExperienceHeadBindingV1::from_head_and_material(&head_diff, &mat_diff)
                .unwrap(),
        ],
        16,
    )
    .unwrap();
    let step_a = AgentToolExperienceStoreMutationPlanV1::try_new(
        "op-batch-1",
        "agent-a",
        scope.clone(),
        Some(head1),
        Some(manifest1),
        mat2,
        head2,
        manifest2.clone(),
        103,
    )
    .unwrap();
    let step_b = AgentToolExperienceStoreMutationPlanV1::try_new(
        "op-batch-1",
        "agent-a",
        scope,
        None,
        Some(manifest2),
        mat_diff,
        head_diff,
        manifest3,
        103,
    )
    .unwrap();
    let (mutations, preconditions, owner_revs) =
        combine_agent_tool_experience_plans(&[step_a, step_b], 16).unwrap();
    assert_eq!(owner_revs.len(), 2);
    let manifest_puts = mutations
        .iter()
        .filter(|m| {
            matches!(
                m,
                Mutation::PutJson { namespace, .. }
                    if namespace == AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
            )
        })
        .count();
    let manifest_pres = preconditions
        .iter()
        .filter(|p| {
            matches!(
                p,
                Precondition::JsonExact { namespace, .. } | Precondition::JsonAbsent { namespace, .. }
                    if namespace == AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
            )
        })
        .count();
    assert_eq!(manifest_puts, 1);
    assert_eq!(manifest_pres, 1);
}

#[cfg(feature = "sqlite-store")]
#[test]
fn commit_experience_on_sqlite_wal_and_delete_strict_has_zero_deadlock() {
    use crate::storage::error::SqliteJournalMode;

    for (idx, mode) in [SqliteJournalMode::Wal, SqliteJournalMode::DeleteStrict]
        .into_iter()
        .enumerate()
    {
        let dir = std::env::temp_dir().join(format!(
            "bm-exp-commit-{}-{}-{idx}",
            std::process::id(),
            current_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("exp_commit.sqlite3");
        let mut config =
            StoreBackendConfig::sqlite(&path, crate::runtime::test_host_profile()).unwrap();
        config.sqlite_journal_mode = mode;
        let store = ProceduralStore::new(MemoryStorage::open(config).unwrap());
        let budget = test_budget(&store);
        let scope = subject_scope("space:sql", "agent-a");
        let mat = sample_material("space:sql", "agent-a", "grep", 1, None);
        let head = AgentToolExperienceOwnerHeadV3::build(
            "space:sql",
            mat.owning_scope.clone(),
            mat.owner_ref.clone(),
            1,
            vec![AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat).unwrap()],
        )
        .unwrap();
        let manifest = AgentToolExperienceScopeManifestV1::build(
            1,
            "space:sql",
            mat.owning_scope.clone(),
            vec![AgentToolExperienceHeadBindingV1::from_head_and_material(&head, &mat).unwrap()],
            16,
        )
        .unwrap();
        let plan = AgentToolExperienceStoreMutationPlanV1::try_new(
            "op-sql-1", "agent-a", scope, None, None, mat, head, manifest, 101,
        )
        .unwrap();
        let committed = match store
            .commit_agent_tool_experience_mutation_with_runtime_budget(plan.clone(), &budget)
            .unwrap()
        {
            AgentToolExperienceStoreMutationOutcomeV1::Committed { receipt, .. } => receipt,
            other => panic!("expected Committed, got {other:?}"),
        };
        let replayed = match store
            .commit_agent_tool_experience_mutation_with_runtime_budget(plan, &budget)
            .unwrap()
        {
            AgentToolExperienceStoreMutationOutcomeV1::Replayed { receipt } => receipt,
            other => panic!("expected Replayed, got {other:?}"),
        };
        assert_eq!(committed, replayed);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn runtime_skill_post_image_rejects_empty_manifest_cross_scope_and_invalid_successor() {
    let store = open_in_memory();
    let owning_scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: "agent-a".into(),
    };
    let skill_v1 = sample_runtime_skill("space-rs", owning_scope.clone(), "skill-1", false);
    let binding_v1 = RuntimeSkillOwnerBinding::from_record(&skill_v1).unwrap();
    let manifest_v1 =
        RuntimeSkillScopeManifest::build(1, "space-rs", owning_scope.clone(), [binding_v1], 8)
            .unwrap();
    let manifest_key = runtime_skill_scope_manifest_key("space-rs", &owning_scope).unwrap();
    let scope = subject_scope("space-rs", "agent-a");

    // 1. Valid creation passes post-image validation, then seed into storage.
    let create_mutations = vec![
        put_json(
            RUNTIME_SKILL_RECORD_NAMESPACE,
            &skill_v1.physical_key,
            encode(&skill_v1, "test").unwrap(),
        ),
        put_json(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
            encode(&manifest_v1, "test").unwrap(),
        ),
    ];
    store
        .storage()
        .with_snapshot(|snap| {
            validate_runtime_skill_owner_post_image_in_snapshot(snap, &scope, &create_mutations, 8)
        })
        .unwrap();
    let mut seed_batch = WriteBatch::new("seed-rs");
    seed_batch.mutations = create_mutations;
    store.storage().commit(seed_batch).unwrap();

    // 2. Deleting the sole skill while retaining the manifest must fail closed.
    let delete_only = vec![Mutation::DeleteJson {
        namespace: RUNTIME_SKILL_RECORD_NAMESPACE.to_string(),
        key: skill_v1.physical_key.clone(),
    }];
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_runtime_skill_owner_post_image_in_snapshot(snap, &scope, &delete_only, 8)
        })
        .unwrap_err()
        .to_string()
        .contains("empty runtime skill scope must not retain a manifest"));

    // 3. Cross-scope mutation (SharedProgram transaction mutating Subject skill) rejects.
    let shared_scope = subject_scope("space-rs", "agent-a").with_shared_program();
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_runtime_skill_owner_post_image_in_snapshot(
                snap,
                &shared_scope,
                &delete_only,
                8,
            )
        })
        .unwrap_err()
        .to_string()
        .contains("differs from the transaction physical authority"));

    // 4. Invalid successor (jumping revision 1 -> 3) rejects.
    let skill_v2 = skill_v1
        .revise_availability(bm_core::skills::RuntimeSkillAvailability::Disabled, 101)
        .unwrap();
    let bad_successor = skill_v2
        .revise_availability(bm_core::skills::RuntimeSkillAvailability::Enabled, 102)
        .unwrap();
    let mut bad_mut = vec![put_json(
        RUNTIME_SKILL_RECORD_NAMESPACE,
        &skill_v1.physical_key,
        encode(&bad_successor, "test").unwrap(),
    )];
    let bad_manifest = RuntimeSkillScopeManifest::build(
        2,
        "space-rs",
        owning_scope,
        [RuntimeSkillOwnerBinding::from_record(&bad_successor).unwrap()],
        8,
    )
    .unwrap();
    bad_mut.push(put_json(
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        &manifest_key,
        encode(&bad_manifest, "test").unwrap(),
    ));
    let succ_err = store
        .storage()
        .with_snapshot(|snap| {
            validate_runtime_skill_owner_post_image_in_snapshot(snap, &scope, &bad_mut, 8)
        })
        .unwrap_err();
    assert!(
        succ_err.to_string().contains("revision") || succ_err.to_string().contains("successor"),
        "unexpected successor error: {succ_err}"
    );

    // 5. Wrong-key RuntimeSkillOwnerRecord is rejected.
    let wrong_key_mut = vec![put_json(
        RUNTIME_SKILL_RECORD_NAMESPACE,
        "wrong:key",
        encode(&skill_v1, "test").unwrap(),
    )];
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_runtime_skill_owner_post_image_in_snapshot(snap, &scope, &wrong_key_mut, 8)
        })
        .unwrap_err()
        .to_string()
        .contains("runtime skill owner physical key mismatch"));

    // 6. Bogus-key or malformed JSON in RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE is rejected
    //    even alongside a valid manifest write.
    let bogus_manifest_mut = vec![
        put_json(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
            encode(&manifest_v1, "test").unwrap(),
        ),
        put_json(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            "bogus:manifest:key",
            encode(&manifest_v1, "test").unwrap(),
        ),
    ];
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_runtime_skill_owner_post_image_in_snapshot(
                snap,
                &scope,
                &bogus_manifest_mut,
                8,
            )
        })
        .unwrap_err()
        .to_string()
        .contains("runtime skill scope manifest physical key mismatch"));

    let corrupt_manifest_mut = vec![
        put_json(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
            encode(&manifest_v1, "test").unwrap(),
        ),
        put_json(
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
            "corrupt:manifest",
            serde_json::json!({"not": "a manifest"}),
        ),
    ];
    assert!(store
        .storage()
        .with_snapshot(|snap| {
            validate_runtime_skill_owner_post_image_in_snapshot(
                snap,
                &scope,
                &corrupt_manifest_mut,
                8,
            )
        })
        .unwrap_err()
        .to_string()
        .contains("runtime skill scope manifest decode failed"));
}

#[test]
fn stale_cas_experience_race_returns_conflict_not_config_error() {
    let store = open_in_memory();
    let budget = test_budget(&store);
    let scope = subject_scope("space:cas", "agent-a");

    let mat_a = sample_material("space:cas", "agent-a", "read", 1, None);
    let head_a = AgentToolExperienceOwnerHeadV3::build(
        "space:cas",
        mat_a.owning_scope.clone(),
        mat_a.owner_ref.clone(),
        1,
        vec![AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat_a).unwrap()],
    )
    .unwrap();
    let manifest_a = AgentToolExperienceScopeManifestV1::build(
        1,
        "space:cas",
        mat_a.owning_scope.clone(),
        vec![AgentToolExperienceHeadBindingV1::from_head_and_material(&head_a, &mat_a).unwrap()],
        16,
    )
    .unwrap();
    let plan_a = AgentToolExperienceStoreMutationPlanV1::try_new(
        "op-cas-a",
        "agent-a",
        scope.clone(),
        None,
        None,
        mat_a,
        head_a,
        manifest_a,
        101,
    )
    .unwrap();
    store
        .commit_agent_tool_experience_mutation_with_runtime_budget(plan_a, &budget)
        .unwrap();

    // Concurrent Writer 2 built its plan from the same empty scope (`previous_manifest = None`)
    // for a different tool ("write"). It MUST fail with retryable Conflict, NOT Config!
    let mat_b = sample_material("space:cas", "agent-a", "write", 1, None);
    let head_b = AgentToolExperienceOwnerHeadV3::build(
        "space:cas",
        mat_b.owning_scope.clone(),
        mat_b.owner_ref.clone(),
        1,
        vec![AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat_b).unwrap()],
    )
    .unwrap();
    let manifest_b = AgentToolExperienceScopeManifestV1::build(
        1,
        "space:cas",
        mat_b.owning_scope.clone(),
        vec![AgentToolExperienceHeadBindingV1::from_head_and_material(&head_b, &mat_b).unwrap()],
        16,
    )
    .unwrap();
    let plan_b = AgentToolExperienceStoreMutationPlanV1::try_new(
        "op-cas-b", "agent-a", scope, None, None, mat_b, head_b, manifest_b, 102,
    )
    .unwrap();
    match store
        .commit_agent_tool_experience_mutation_with_runtime_budget(plan_b, &budget)
        .unwrap_err()
    {
        Error::Conflict { stage, message } => {
            assert_eq!(stage, crate::storage::backend::STORAGE_TX_STAGE);
            assert_eq!(message, "precondition_json_not_absent");
        }
        other => panic!("expected retryable Conflict, got {other:?}"),
    }
}

#[test]
fn validate_experience_post_image_rejects_cross_subject_material_deletion() {
    use bm_core::memory::{MemoryMutationEffect, MemoryMutationReceipt};

    let store = open_in_memory();
    let budget = test_budget(&store);
    let scope_b = subject_scope("space:xdel", "agent-b");
    let mat_b = sample_material("space:xdel", "agent-b", "read", 1, None);
    let head_b = AgentToolExperienceOwnerHeadV3::build(
        "space:xdel",
        mat_b.owning_scope.clone(),
        mat_b.owner_ref.clone(),
        1,
        vec![AgentToolExperienceRetainedRevisionDigestV3::from_material(&mat_b).unwrap()],
    )
    .unwrap();
    let manifest_b = AgentToolExperienceScopeManifestV1::build(
        1,
        "space:xdel",
        mat_b.owning_scope.clone(),
        vec![AgentToolExperienceHeadBindingV1::from_head_and_material(&head_b, &mat_b).unwrap()],
        16,
    )
    .unwrap();
    let plan_b = AgentToolExperienceStoreMutationPlanV1::try_new(
        "op-xdel-seed",
        "agent-b",
        scope_b,
        None,
        None,
        mat_b.clone(),
        head_b,
        manifest_b,
        101,
    )
    .unwrap();
    store
        .commit_agent_tool_experience_mutation_with_runtime_budget(plan_b, &budget)
        .unwrap();

    let scope_a = subject_scope("space:xdel", "agent-a");
    let receipt = MemoryMutationReceipt::new(
        MemoryMutationOperationIdentity::new(
            "op-xdel-attack",
            "space:xdel",
            "agent-a",
            "agent-a",
            MemoryMutationOperationKind::ProceduralLifecycle,
        )
        .unwrap(),
        format!("sha256:{}", "a".repeat(64)),
        format!("sha256:{}", "b".repeat(64)),
        format!("sha256:{}", "c".repeat(64)),
        MemoryMutationEffect::Changed,
        1,
        102,
    )
    .unwrap();
    let receipt_val = encode(&receipt, "xdel_test").unwrap();
    let exp_budget = AgentToolExperienceStoreBudget::from_runtime_budget(&budget);

    for del_mutation in [
        Mutation::DeleteJson {
            namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
            key: mat_b.physical_key.clone(),
        },
        Mutation::DeleteJsonIfPresent {
            namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
            key: mat_b.physical_key.clone(),
        },
    ] {
        let batch = WriteBatch::new("tx-xdel-attack")
            .with_mutation(put_json(
                MEMORY_MUTATION_RECEIPT_NAMESPACE,
                &receipt.identity.storage_key(),
                receipt_val.clone(),
            ))
            .with_mutation(del_mutation);
        let err = store
            .storage()
            .with_snapshot(|snap| {
                super::experience_graph::validate_agent_tool_experience_post_image_in_snapshot(
                    snap, &scope_a, &batch, exp_budget,
                )
            })
            .expect_err("cross-subject ATE material deletion must fail closed");
        assert!(
            err.to_string()
                .contains("crosses the operation subject scope"),
            "{err}"
        );
    }
}
