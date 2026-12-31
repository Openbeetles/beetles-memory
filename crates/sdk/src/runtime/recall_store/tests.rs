//! Comprehensive parity, negative, and independent golden-vector tests for `recall_store`.

use std::collections::BTreeSet;
use std::sync::Arc;

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    build_memory_graph_persistence_plan, canonical_recall_evidence_group,
    governed_evidence_document_content_digest, governed_evidence_source_ref_from_document,
    memory_graph_scope_manifest_key, plan_governed_evidence_document_upsert, EvidenceBacklink,
    EvidenceDocumentScope, GovernedEvidenceDocument, GovernedEvidenceDocumentChunk,
    GovernedEvidenceDocumentDraft, GovernedEvidenceDocumentPlan,
    GovernedEvidenceDocumentSourceKind, GovernedEvidenceSourceRef, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, MemoryEvidenceAuthority, MemoryGraphNode, MemoryGraphNodeKind,
    MemoryGraphOwnerBinding, MemoryPrivacyClass, PremiseTypedSource, SubjectDescriptor,
    SubjectRegistry, SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    MEMORY_GRAPH_MANIFEST_NAMESPACE,
};
use bm_core::skills::{AgentToolExperienceOwningScopeV1, RuntimeSkillOwningScope};
use bm_core::task_execution::{
    TaskLearningKind, TaskLearningRecord, TaskLearningRoute, TaskPlan, TaskRun, TaskRunKind,
    TaskRunRecord, TaskRunStatus,
};
use bm_core::Error;

use crate::runtime::subject_authority_store::SubjectAuthorityStore;
use crate::storage::backend::DomainMaintenanceHook;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, WriteBatch};
use crate::storage::MemoryStorage;

use super::evidence_and_bindings::{
    append_recall_owner_scope_binding_closure, plan_archive_blob_put,
    GovernedEvidenceExactReadRequest,
};
use super::graph_facet::{withdrawal_facts_in_snapshot, withdrawal_graph_manifests_in_snapshot};
use super::index::{
    ActiveTaskRunByChatIndex, ArchiveRecallAddress, ContinuityCapsuleScopeIndex,
    ConversationRecallManifest, ConversationTranscriptAuxManifest, ConversationTranscriptPageIndex,
    RecallIndexAddress, RecallIndexAddressKind, TaskLearningByChatIndex, TypedRecallIndex,
};
use super::manifests::{
    control_plane_scope_manifest_key, governed_evidence_source_claim_manifest_key,
    recall_owner_scope_binding_key, ControlPlaneScopeEntry, ControlPlaneScopeManifest,
    GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest,
    RecallOwnerScopeBinding, CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use super::verify::RecallDomainVerifier;
use super::RecallStore;

fn open_store() -> RecallStore {
    let cfg = StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap();
    RecallStore::new(MemoryStorage::open(cfg).unwrap())
}

fn current_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_secs())
}

fn sample_evidence_doc(
    space: &str,
    subject: &str,
    doc_id: &str,
    ts: u64,
) -> GovernedEvidenceDocument {
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "chunk-1".to_string(),
        ordinal: 0,
        body: "Evidence note observed during verification".to_string(),
    }];
    let body = "Evidence note observed during verification".to_string();
    let source_locator = format!("notes/{doc_id}.md");
    let canonical_evidence_group = canonical_recall_evidence_group("group-s2b");
    let content_digest = governed_evidence_document_content_digest(
        &source_locator,
        &canonical_evidence_group,
        None,
        &body,
        &chunks,
    );
    let draft = GovernedEvidenceDocumentDraft {
        memory_space_id: space.to_string(),
        mounted_subject_id: subject.to_string(),
        document_id: doc_id.to_string(),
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

#[test]
fn golden_vectors_for_all_7_recall_indexes_and_manifests_match_python() {
    let conv_head =
        ConversationRecallManifest::build(1, "space-a", "subject-1", "ch-1", "conv-1", 0, 0)
            .unwrap();
    assert_eq!(
        conv_head.physical_key,
        "ridx1:f380cfdb299eac1065ce55146949fb31f69d887a0e666fcf1661e1c4"
    );

    let conv_page = ConversationTranscriptPageIndex::build(
        1,
        "space-a",
        "subject-1",
        "ch-1",
        "conv-1",
        "00000000000000000000",
        std::iter::empty(),
    )
    .unwrap();
    assert_eq!(
        conv_page.physical_key,
        "ridx1:e061cbde2eda75795c502b23a265e00d84aa946895c4a0b8425f6944"
    );

    let conv_aux = ConversationTranscriptAuxManifest::build(
        1,
        "space-a",
        "subject-1",
        "ch-1",
        "conv-1",
        "turn-1",
        std::iter::empty(),
    )
    .unwrap();
    assert_eq!(
        conv_aux.physical_key,
        "ridx1:541fd722049d345f187741f001eadfdde13904dcb52e8d3319ec6811"
    );

    let capsule_idx = ContinuityCapsuleScopeIndex::build(
        1,
        "space-a",
        "subject-1",
        "subject",
        "s1",
        std::iter::empty(),
    )
    .unwrap();
    let expected_capsule_prefix = "109c48e01a9663816b745e9ee4bbd541bec8eb335ada8f0f:";
    assert_eq!(
        ContinuityCapsuleScopeIndex::owner_prefix("space-a", "subject-1").unwrap(),
        expected_capsule_prefix
    );
    assert_eq!(
        capsule_idx.physical_key,
        "109c48e01a9663816b745e9ee4bbd541bec8eb335ada8f0f:ridx1:6212b2595a9ae7a27a4241dabe0c2df0b1f991a25c02e9d27c9e5662"
    );
    assert!(capsule_idx
        .physical_key
        .starts_with(expected_capsule_prefix));

    let task_run_idx =
        ActiveTaskRunByChatIndex::build(1, "space-a", "ch-1", "chat-1", std::iter::empty())
            .unwrap();
    assert_eq!(
        task_run_idx.physical_key,
        "ridx1:20e59368a585af9a4977c229b83f91f9b2c9e43dbc1ad5e988a9f453"
    );

    let task_learn_idx =
        TaskLearningByChatIndex::build(1, "space-a", "ch-1", "chat-1", std::iter::empty()).unwrap();
    assert_eq!(
        task_learn_idx.physical_key,
        "ridx1:b7bc6086740bda0ac3b28d2caf3d58cb96a8e8913df9293f73bcb32d"
    );

    let arch_key = ArchiveRecallAddress::key(
        "space-a",
        "subject-1",
        RecallIndexAddressKind::Blob,
        "daily",
        "2026-01-01.md",
    )
    .unwrap();
    assert_eq!(
        arch_key,
        "ridx1:c92c31f80732e0a870fecf7583170c150219271f09a4bb07f3e667ed:ridx1:56a036117d004b83639524953710e16b55f0230df61ee63eccb192d1:ridx1:d77286aa7d3411ce1d675e094b40a59467a411f7373bc5db5c3034fc"
    );

    assert_eq!(
        control_plane_scope_manifest_key("space-a", "subject-1").unwrap(),
        "cpsm1:b7902e4449b4b27028340373327f0c49868cbfb76508bd98eccaeb3ddb3a0048"
    );
    assert_eq!(
        recall_owner_scope_binding_key("json", "task_run", "run-1").unwrap(),
        "rosb1:a55bf2626b6a9e9e32f81bde269cd168c8630b93b10058666c13fd49b38e08e1"
    );
    assert_eq!(
        governed_evidence_source_claim_manifest_key("space-a", "subject-1").unwrap(),
        "governed_evidence_source_claim_manifests:ebd14d94ea13f7978c06d6ee40cc4edd9f3c2dd56487654b1969012f1702e583"
    );
}

#[test]
fn read_session_lease_authority_transient_non_leakage_and_same_snapshot_soul() {
    let store = open_store();
    let now = current_secs();
    let authority_store = SubjectAuthorityStore::new(store.storage().clone());
    let mut reg = SubjectRegistry::empty("space-a");
    reg.upsert_subject(SubjectDescriptor::agent_persona("subject-1", "Subject 1"))
        .unwrap();
    let root = authority_store
        .initialize_subject_registry(reg)
        .expect("bootstrap authority");

    let mut batch = WriteBatch::new("seed-recall");
    batch.mutations.push(Mutation::PutJson {
        namespace: "task_run".to_string(),
        key: "cached-1".to_string(),
        value: serde_json::json!({"ok": true}),
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: "task_run".to_string(),
        key: "transient-1".to_string(),
        value: serde_json::json!({"secret": "do-not-leak"}),
    });
    store.storage().commit(batch).unwrap();

    let budget = store.storage().runtime_budget(now);

    // Negative 1: missing active RuntimeBudgetLease MUST fail
    assert!(store
        .with_read_session(&budget, Some(&root), |_| Ok(()))
        .is_err());

    let budget_auth = store.storage().runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&budget_auth)).expect("lease");
    let budget = lease.report().clone();
    // Negative 1b: issued-but-unentered lease MUST still fail active TLS check
    assert!(store
        .with_read_session(&budget, Some(&root), |_| Ok(()))
        .is_err());

    let _lease_scope = lease.enter_scope(&budget_auth).expect("enter lease");

    // Negative 2: stale SubjectAuthorityRoot MUST fail with Conflict
    let mut stale = root.clone();
    stale.revision += 99;
    let stale_res = store.with_read_session(&budget, Some(&stale), |_| Ok(()));
    assert!(matches!(stale_res, Err(Error::Conflict { .. })));

    // Positive: transient reads NEVER leak into RecallReadView or json_preconditions()
    let outcome = store
        .with_read_session(&budget, Some(&root), |ctx| {
            let v1 = ctx.read_json_value("task_run", "cached-1")?;
            assert!(v1.is_some());
            let trans = ctx.read_json_values_transient(&[(
                "task_run".to_string(),
                "transient-1".to_string(),
            )])?;
            assert_eq!(trans.len(), 1);
            assert!(trans[0].1.is_some());

            let soul_req = SubjectSoulReadRequestV1 {
                target_subject_id: "subject-1".to_string(),
                selector: SubjectSoulReadSelectorV1::Current,
                view: SubjectSoulReadViewV1::OperatorSafe,
            };
            let soul_read = ctx
                .read_verified_subject_soul("space-a", "soul-default", &soul_req, &budget)
                .expect("same-snapshot soul read");
            assert!(matches!(
                soul_read.outcome,
                bm_core::memory::SubjectSoulReadOutcomeV1::ImplicitUnseeded { .. }
            ));

            // Empty procedural & runtime skill scopes resolve cleanly on pristine space
            ctx.materialize_agent_tool_experience_scope(
                "space-a",
                &AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: "subject-1".to_string(),
                },
                16,
                4,
                None,
            )?;
            let (scope_count, owner_count) =
                ctx.materialize_runtime_skill_scopes("space-a", "subject-1", 16)?;
            assert_eq!(scope_count, 2);
            assert_eq!(owner_count, 0);

            // Empty premise evidence read succeeds cleanly
            ctx.materialize_runtime_skill_premise_evidence("space-a", "subject-1", 1, 8)?;
            Ok(())
        })
        .expect("read session ok");

    assert_eq!(outcome.metrics.json_doc_count, 2);
    assert!(outcome.view.json_value("task_run", "cached-1").is_some());
    assert!(outcome.view.json_value("task_run", "transient-1").is_none());
    assert!(outcome
        .view
        .agent_tool_experience_scope(
            "space-a",
            &AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: "subject-1".to_string(),
            },
        )
        .is_some());
    assert!(outcome
        .view
        .runtime_skill_scope(
            "space-a",
            &RuntimeSkillOwningScope::Subject {
                mounted_subject_id: "subject-1".to_string(),
            },
        )
        .is_some());

    let pre_keys: BTreeSet<String> = outcome
        .view
        .json_preconditions()
        .into_iter()
        .filter_map(|p| match p {
            crate::storage::types::Precondition::JsonExact { key, .. } => Some(key),
            _ => None,
        })
        .collect();
    assert!(pre_keys.contains("cached-1"));
    assert!(!pre_keys.contains("transient-1"));

    // Catalog read session + checkpoint_catalog_batch accumulates metrics across checkpoints
    let cat_out = store
        .with_catalog_read_session(&budget, Some(&root), |ctx| {
            assert!(ctx.pin_long_term_catalog_scope_root("space-a")?.is_none());
            ctx.read_json_value("task_run", "cached-1")?;
            ctx.checkpoint_catalog_batch()?;
            assert_eq!(ctx.cached_address_counts(), (0, 0));
            ctx.read_json_value("task_run", "transient-1")?;
            Ok(())
        })
        .expect("catalog session");
    assert_eq!(cat_out.metrics.json_doc_count, 2);
    assert_eq!(cat_out.metrics.entry_count, 3);
}

#[test]
fn long_term_join_budget_and_task_evidence_binding() {
    let store = open_store();
    let auth = store.storage().runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&auth)).unwrap();
    let _lease_scope = lease.enter_scope(&auth).unwrap();
    let budget = lease.report().clone();

    // IO-before join budget enforcement
    let res = store.with_read_session(&budget, None, |ctx| {
        let owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "fact-1");
        ctx.materialize_long_term_owner_closure("space-a", "space-a", &owner, 4, 0)
    });
    match res {
        Err(err) => assert_eq!(err.stage(), "store_budget_exceeded"),
        Ok(_) => panic!("expected store_budget_exceeded when max_distinct_owners == 0"),
    }

    // Bind TaskRun + TaskLearning evidence and check conflict detection on cross-chat binding
    let run_rec = TaskRunRecord {
        run: TaskRun {
            run_id: "run-1".to_string(),
            kind: TaskRunKind::default(),
            source_channel: "ch-1".to_string(),
            source_chat_id: "chat-1".to_string(),
            user_request: "Compile project".to_string(),
            title: "Build".to_string(),
            status: TaskRunStatus::Running,
            current_step_id: String::new(),
            planner_reason: String::new(),
            final_summary: String::new(),
            failure_reason: String::new(),
            plan_revision: 1,
            created_at: 100,
            updated_at: 101,
            finished_at: 0,
        },
        plan: TaskPlan {
            goal: "Compile".to_string(),
            completion_definition: "Zero errors".to_string(),
            risk_notes: Vec::new(),
            ordered_steps: Vec::new(),
        },
    };
    let learn_rec = TaskLearningRecord {
        learning_id: "learn-1".to_string(),
        source_channel: "ch-1".to_string(),
        source_chat_id: "chat-1".to_string(),
        run_id: "run-1".to_string(),
        step_id: String::new(),
        kind: TaskLearningKind::ReusableProcedure,
        route: TaskLearningRoute::default(),
        run_status: TaskRunStatus::Completed,
        topic: "build".to_string(),
        summary: "worked".to_string(),
        content: "cargo check succeeded".to_string(),
        memory_kind: None,
        review_summary: String::new(),
        source_artifact_ids: Vec::new(),
        provenance: String::new(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: None,
        candidate_state_updated_at: 0,
        last_failure_reason: String::new(),
        observed_at: 102,
    };
    let out = store
        .with_read_session(&budget, None, |ctx| {
            ctx.bind_runtime_skill_task_run_evidence("space-a", "ch-1", "chat-1", &run_rec)?;
            ctx.bind_runtime_skill_task_learning_evidence("space-a", "ch-1", "chat-1", &learn_rec)?;
            // Negative: mismatched channel rejected
            assert!(ctx
                .bind_runtime_skill_task_run_evidence("space-a", "ch-other", "chat-1", &run_rec)
                .is_err());
            Ok(())
        })
        .unwrap();
    assert!(out
        .view
        .runtime_skill_task_evidence_present(
            PremiseTypedSource::TaskRun,
            "run-1",
            "space-a",
            "ch-1",
            "chat-1",
        )
        .unwrap());
    assert!(out
        .view
        .runtime_skill_task_evidence_present(
            PremiseTypedSource::TaskLearning,
            "learn-1",
            "space-a",
            "ch-1",
            "chat-1",
        )
        .unwrap());
}

#[test]
fn recall_owner_scope_binding_cross_subject_hijack_and_archive_blob_put() {
    let store = open_store();
    let mut batch1 = WriteBatch::new("put-daily-1");
    store
        .storage()
        .with_snapshot(|snap| {
            plan_archive_blob_put(
                snap,
                "space-a",
                "subject-1",
                "daily",
                "2026-01-01.md",
                b"# Daily note",
                1000,
                &mut batch1,
            )
        })
        .expect("plan archive blob put");
    store.storage().commit(batch1).expect("commit archive blob");

    let mut hijack_batch = WriteBatch::new("hijack-daily-1");
    hijack_batch.mutations.push(Mutation::PutBlob {
        namespace: "daily".to_string(),
        key: "2026-01-01.md".to_string(),
        bytes: b"hijacked".to_vec(),
    });
    let hijack = store.storage().with_snapshot(|snap| {
        append_recall_owner_scope_binding_closure(snap, "space-a", "subject-2", &mut hijack_batch)
    });
    assert!(
        hijack.is_err(),
        "Cross-subject recall owner hijack MUST be rejected"
    );

    let findings = store
        .storage()
        .with_snapshot(|snap| RecallDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(findings.is_empty(), "Unexpected findings: {findings:?}");

    let mut tamper = WriteBatch::new("tamper-daily");
    tamper.mutations.push(Mutation::PutBlob {
        namespace: "daily".to_string(),
        key: "2026-01-01.md".to_string(),
        bytes: b"tampered bytes".to_vec(),
    });
    store.storage().commit(tamper).unwrap();
    let bad_findings = store
        .storage()
        .with_snapshot(|snap| RecallDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(bad_findings
        .iter()
        .any(|f| f.stage == "recall_index_owner_digest_drift"));
    assert!(bad_findings
        .iter()
        .any(|f| f.stage == "recall_owner_scope_binding_owner_drift"));
}

#[test]
fn governed_evidence_exact_read_graph_withdrawal_and_verifier_fault_detection() {
    let store = open_store();
    let now = current_secs().max(1000);
    let doc = sample_evidence_doc("space-a", "subject-1", "doc-1", now);
    let owner_key = doc.physical_key.clone();
    let claim: GovernedEvidenceSourceRef =
        governed_evidence_source_ref_from_document(&doc).unwrap();
    let binding = GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &claim).unwrap();
    let manifest =
        GovernedEvidenceSourceClaimManifest::build("space-a", "subject-1", [binding], 16).unwrap();

    let cp_entry = ControlPlaneScopeEntry::from_json(
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        &manifest.physical_key,
        &serde_json::to_value(&manifest).unwrap(),
    )
    .unwrap();
    let cp_manifest =
        ControlPlaneScopeManifest::build(1, "space-a", "subject-1", [cp_entry], 16).unwrap();

    let mut batch = WriteBatch::new("seed-evidence");
    batch.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        key: owner_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
        key: claim.physical_key.clone(),
        value: serde_json::to_value(&claim).unwrap(),
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
        key: manifest.physical_key.clone(),
        value: serde_json::to_value(&manifest).unwrap(),
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
        key: cp_manifest.physical_key.clone(),
        value: serde_json::to_value(&cp_manifest).unwrap(),
    });
    store.storage().commit(batch).unwrap();

    let auth = store.storage().runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&auth)).unwrap();
    let _lease_scope = lease.enter_scope(&auth).unwrap();
    let budget = lease.report().clone();
    let res = store
        .read_governed_evidence_exact(
            &budget,
            &GovernedEvidenceExactReadRequest {
                memory_space_id: "space-a".to_string(),
                mounted_subject_id: "subject-1".to_string(),
                owner_keys: vec![owner_key.clone()],
                include_all_manifest_bindings: false,
                allow_missing_manifest_for_empty_scope: false,
            },
        )
        .expect("exact evidence read");
    assert_eq!(res.reads.len(), 1);
    assert!(res.reads[0].owner.is_some());
    assert!(res.reads[0].claim.is_some());
    assert_eq!(res.scope_index.owner_count, 1);

    // Graph withdrawal discovery + RecallDomainVerifier graph checks
    let target_owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "fact-w1");
    let graph_plan = build_memory_graph_persistence_plan(
        "space-a",
        "subject-1",
        1,
        vec![MemoryGraphNode {
            node_id: "node-1".to_string(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: "Fact W1".to_string(),
            evidence_refs: vec!["ev:w1".to_string()],
        }],
        vec![],
        vec![EvidenceBacklink {
            source_kind: "long_term_memory".to_string(),
            source_id: "ev:w1".to_string(),
            fingerprint: "fp:w1".to_string(),
        }],
        vec![MemoryGraphOwnerBinding {
            node_id: "node-1".to_string(),
            owner_ref: target_owner.clone(),
            owner_revision: 1,
            visible: true,
        }],
    );
    assert!(graph_plan.accepted);
    let gmanifest = graph_plan.scope_manifest.unwrap();
    let gkey = memory_graph_scope_manifest_key("space-a", "subject-1");
    let mut gbatch = WriteBatch::new("seed-graph-manifest");
    gbatch.mutations.push(Mutation::PutJson {
        namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
        key: gkey,
        value: serde_json::to_value(&gmanifest).unwrap(),
    });
    store.storage().commit(gbatch).unwrap();

    // Withdrawal discovery finds matching graph scope & empty withdrawal_facts fences absent scope root
    let discovered = store
        .storage()
        .with_snapshot(|snap| {
            let mut pres = Vec::new();
            let facts = withdrawal_facts_in_snapshot(
                snap,
                "space-a",
                &BTreeSet::new(),
                &BTreeSet::new(),
                16,
                &mut pres,
            )?;
            assert!(facts.is_empty());
            assert_eq!(pres.len(), 1);
            withdrawal_graph_manifests_in_snapshot(snap, "space-a", [&target_owner].into_iter(), 16)
        })
        .expect("withdrawal discovery");
    assert_eq!(discovered.len(), 1);

    // Verifier detects missing graph revision/memberships AND missing evidence claim
    let mut del_claim = WriteBatch::new("del-claim");
    del_claim.mutations.push(Mutation::DeleteJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
        key: claim.physical_key.clone(),
    });
    store.storage().commit(del_claim).unwrap();
    assert!(store
        .read_governed_evidence_exact(
            &budget,
            &GovernedEvidenceExactReadRequest {
                memory_space_id: "space-a".to_string(),
                mounted_subject_id: "subject-1".to_string(),
                owner_keys: vec![owner_key],
                include_all_manifest_bindings: false,
                allow_missing_manifest_for_empty_scope: false,
            },
        )
        .is_err());
    let fault = store
        .storage()
        .with_snapshot(|snap| RecallDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(fault
        .iter()
        .any(|f| f.stage == "evidence_claim_manifest_missing_claim"));
    assert!(fault.iter().any(|f| f.stage == "graph_revision_missing"));
}

#[test]
fn recall_owner_scope_binding_canonical_validation_rejects_tamper() {
    let digest = format!("sha256:{}", "ab".repeat(32));
    let mut binding = RecallOwnerScopeBinding::build(
        "space-a",
        "subject-1",
        "json",
        "task_run",
        "run-1",
        &digest,
    )
    .unwrap();
    binding.validate().unwrap();
    binding.mounted_subject_id = "subject-2".to_string();
    assert!(binding.validate().is_err());

    let idx = ArchiveRecallAddress::from_address(
        1,
        "space-a",
        "subject-1",
        RecallIndexAddress::blob("daily", "2026-01-01.md", 1, 100, b"hi").unwrap(),
    )
    .unwrap();
    idx.validate().unwrap();
}

#[test]
fn procedural_read_fence_and_corrupt_validity_fail_closed() {
    let store = open_store();
    let auth = store.storage().runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&auth)).unwrap();
    let _lease_scope = lease.enter_scope(&auth).unwrap();
    let budget = lease.report().clone();

    // Corrupt procedural validity root MUST fail-closed (Err) rather than silently returning empty
    let scope = bm_core::memory::ProceduralSubjectScopeV1 {
        memory_space_id: "space-a".into(),
        mounted_subject_id: "subject-1".into(),
    };
    let mut corrupt = WriteBatch::new("corrupt-proc-root");
    corrupt.mutations.push(Mutation::PutJson {
        namespace: crate::runtime::recall_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_string(),
        key: scope.root_key().unwrap(),
        value: serde_json::json!({"corrupt": true}),
    });
    store.storage().commit(corrupt).unwrap();

    let err = match store.with_read_session(&budget, None, |ctx| {
        ctx.materialize_agent_tool_experience_scope(
            "space-a",
            &AgentToolExperienceOwningScopeV1::Subject {
                mounted_subject_id: "subject-1".to_string(),
            },
            16,
            4,
            None,
        )
    }) {
        Err(err) => err,
        Ok(_) => panic!("corrupt procedural validity root MUST fail-closed"),
    };
    assert_eq!(err.stage(), "recall_immutable_read_decode");

    // Corrupt procedural producer reference MUST fail-closed on verify_producer_in_snapshot
    let bad_producer_ref = bm_core::memory::ProceduralProducerRevisionRefV1 {
        binding_key: String::new(),
        revision: 0,
        content_digest: String::new(),
    };
    let prod_err = super::procedural_semantic::read_verified_procedural_producer_in_snapshot(
        &bad_producer_ref,
        |_ns, _k| Ok(serde_json::Value::Null),
    )
    .err()
    .expect("invalid producer ref MUST fail-closed");
    assert_eq!(prod_err.stage(), "procedural_producer_read");

    // HIGH-4: mixed LongTerm + EvidenceDocument facet batch MUST fail closed when space != subject
    let mut mixed = WriteBatch::new("mixed-facets");
    mixed.mutations.push(Mutation::PutJson {
        namespace: super::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
        key: "lt-1".to_string(),
        value: serde_json::json!({}),
    });
    mixed.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        key: "ev-1".to_string(),
        value: serde_json::json!({}),
    });
    let mixed_err = store
        .storage()
        .with_snapshot(|snap| {
            super::facet_post_image::validate_governed_owner_facet_closure_in_batch(
                snap,
                "space-a",
                "subject-1",
                &mixed,
            )
        })
        .expect_err("mixed LongTerm + EvidenceDocument facet batch MUST be rejected");
    assert_eq!(
        mixed_err.stage(),
        "memory_write_transaction_owner_facet_post_image_invalid"
    );

    // R2-HIGH-1a: deleting a GovernedEvidenceDocument with a dangling MemoryFacetIndexDoc MUST be rejected
    let doc = sample_evidence_doc("space-a", "subject-1", "doc-del-1", 1000);
    let ev_owner = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::EvidenceDocument,
        doc.document_id.clone(),
    );
    let ev_facet_key =
        bm_core::memory::scoped_memory_facet_owner_storage_key("space-a", "subject-1", &ev_owner)
            .unwrap();
    let ev_facet = bm_core::memory::build_governed_evidence_document_facet_index_doc(
        &doc,
        vec!["subject-1".to_string()],
        1,
    )
    .unwrap();
    let mut seed_ev = WriteBatch::new("seed-ev-del");
    seed_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        key: doc.physical_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    seed_ev.mutations.push(Mutation::PutJson {
        namespace: bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE.to_string(),
        key: ev_facet_key.clone(),
        value: serde_json::to_value(&ev_facet).unwrap(),
    });
    store.storage().commit(seed_ev).unwrap();

    let mut del_owner_only = WriteBatch::new("del-ev-owner-only");
    del_owner_only.mutations.push(Mutation::DeleteJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        key: doc.physical_key.clone(),
    });
    assert!(
        store
            .storage()
            .with_snapshot(|snap| {
                super::facet_post_image::validate_governed_owner_facet_closure_in_batch(
                    snap,
                    "space-a",
                    "subject-1",
                    &del_owner_only,
                )
            })
            .is_err(),
        "Deleting an EvidenceDocument while leaving its facet doc dangling MUST be rejected"
    );

    // R2-HIGH-1b: non-withdrawal turn PutJson co-batched with EvidenceDocument MUST NOT misclassify as source_withdrawal
    let mut non_withdrawal = WriteBatch::new("non-withdrawal-turn-with-ev");
    non_withdrawal.mutations.push(Mutation::PutJson {
        namespace: crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
        key: "turn-non-withdrawal".to_string(),
        value: serde_json::json!({"not_a_withdrawal": true}),
    });
    // Non-withdrawal turn alone should NOT trigger FullSnapshot validation or error
    store
        .storage()
        .with_snapshot(|snap| {
            super::facet_post_image::validate_governed_owner_facet_closure_in_batch(
                snap,
                "space-a",
                "subject-1",
                &non_withdrawal,
            )
        })
        .expect("non-withdrawal turn alone must not trigger facet failure");

    // R2-HIGH-1c: facet-only mixed LongTerm + EvidenceDocument batch MUST be rejected when space != subject
    let lt_owner = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "lt-mix-1");
    let lt_facet_key =
        bm_core::memory::scoped_memory_facet_owner_storage_key("space-a", "space-a", &lt_owner)
            .unwrap();
    let mut lt_facet = ev_facet.clone();
    lt_facet.owner_ref = lt_owner;
    let mut facet_only_mixed = WriteBatch::new("facet-only-mixed");
    facet_only_mixed.mutations.push(Mutation::PutJson {
        namespace: bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE.to_string(),
        key: lt_facet_key,
        value: serde_json::to_value(&lt_facet).unwrap(),
    });
    facet_only_mixed.mutations.push(Mutation::PutJson {
        namespace: bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE.to_string(),
        key: ev_facet_key,
        value: serde_json::to_value(&ev_facet).unwrap(),
    });
    assert!(
        store
            .storage()
            .with_snapshot(|snap| {
                super::facet_post_image::validate_governed_owner_facet_closure_in_batch(
                    snap,
                    "space-a",
                    "subject-1",
                    &facet_only_mixed,
                )
            })
            .is_err(),
        "Facet-only mixed LongTerm + EvidenceDocument batch MUST fail closed"
    );

    // R2-MEDIUM-2: non-adjacent duplicate claim_physical_key in GovernedEvidenceSourceClaimManifest MUST fail
    let mut docs = vec![
        sample_evidence_doc("space-a", "subject-1", "doc-a", 1000),
        sample_evidence_doc("space-a", "subject-1", "doc-b", 1001),
        sample_evidence_doc("space-a", "subject-1", "doc-c", 1002),
    ];
    docs.sort_by(|l, r| l.physical_key.cmp(&r.physical_key));
    let (doc_lo, doc_mid, doc_hi) = (&docs[0], &docs[1], &docs[2]);
    let claim_lo = governed_evidence_source_ref_from_document(doc_lo).unwrap();
    let claim_mid = governed_evidence_source_ref_from_document(doc_mid).unwrap();
    let claim_hi = governed_evidence_source_ref_from_document(doc_hi).unwrap();
    let b_lo = GovernedEvidenceOwnerClaimBinding::from_document_claim(doc_lo, &claim_lo).unwrap();
    let b_mid =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(doc_mid, &claim_mid).unwrap();
    // Re-sign b_hi cleanly with b_lo's claim_physical_key (guaranteed non-adjacent across doc_mid)
    // so b_hi.validate() and owner_claim_bindings.windows(2) both pass and claim_keys.windows(2) rejects.
    let b_hi = GovernedEvidenceOwnerClaimBinding::new(
        doc_hi.physical_key.clone(),
        b_lo.claim_physical_key.clone(),
        doc_hi.owner_revision,
        doc_hi.source_revision,
        doc_hi.content_digest.clone(),
        super::evidence_manifest::GovernedEvidenceOwnerClaimMetadata {
            owner_incarnation: doc_hi.owner_incarnation,
            document_id: doc_hi.document_id.clone(),
            scope: doc_hi.scope,
            collection_id: doc_hi.collection_id.clone(),
            logical_document_id: doc_hi.logical_document_id.clone(),
            part_index: doc_hi.part_index,
            part_count: doc_hi.part_count,
            source_kind: doc_hi.source_kind,
            source_locator_digest: claim_hi.source_locator_digest.clone(),
            privacy: doc_hi.privacy,
            valid_from: doc_hi.valid_from,
            valid_until: doc_hi.valid_until,
            updated_at: doc_hi.updated_at,
        },
    )
    .unwrap();
    b_hi.validate().unwrap();
    assert_ne!(b_lo.claim_physical_key, b_mid.claim_physical_key);
    let dup_err =
        GovernedEvidenceSourceClaimManifest::build("space-a", "subject-1", [b_lo, b_mid, b_hi], 16)
            .unwrap_err();
    assert!(
        dup_err.to_string().contains("duplicate claim physical key"),
        "Expected duplicate claim physical key rejection, got: {dup_err}"
    );
}

#[test]
fn non_terminal_long_term_head_missing_or_mismatched_material_fails_closed() {
    use bm_core::memory::{
        build_long_term_memory_facet_index_doc, long_term_version_head_key,
        long_term_version_material_key, plan_long_term_memory_upsert, LongTermMemoryDraft,
        LongTermMemoryEntryPlan, LongTermMemoryHeadManifest, LongTermMemoryKind,
        LongTermMemoryProvenance, LongTermMemoryRetainedRevisionDigest,
        LongTermMemoryVersionMaterial, MemorySubjectVisibilityPolicy,
        LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
    };

    let store = open_store();
    let space = "space-a";
    let ts = 1_700_000_000;
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: "coffee preference".to_string(),
        content: "User prefers dark espresso in the morning".to_string(),
        keywords: vec!["coffee".to_string()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat-1".to_string()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec!["synthetic:coffee".to_string()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(ts),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    };
    let entry = match plan_long_term_memory_upsert(None, &draft, ts, None) {
        LongTermMemoryEntryPlan::Created(entry) | LongTermMemoryEntryPlan::Updated(entry) => entry,
        other => panic!("expected Created/Updated LT entry, got {other:?}"),
    };
    let material = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry,
        ts,
        None,
        Vec::new(),
    )
    .unwrap();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        factual_owner_id: space.to_string(),
        owner_ref: material.owner_ref.clone(),
        current_revision: material.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: material.owner_revision,
            content_digest: material.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let owner_ref = head.owner_ref.clone();
    let head_key = long_term_version_head_key(space, space, &owner_ref).unwrap();
    let mat_key = long_term_version_material_key(space, space, &owner_ref, 1).unwrap();
    let facet = build_long_term_memory_facet_index_doc(
        &entry,
        space.to_string(),
        vec![space.to_string()],
        1,
    )
    .unwrap();
    let facet_key =
        bm_core::memory::scoped_memory_facet_owner_storage_key(space, space, &owner_ref).unwrap();

    // Case 1: non-terminal head exists in batch, material is missing -> MUST fail closed
    let mut missing_mat_batch = WriteBatch::new("lt-missing-mat");
    missing_mat_batch.mutations.push(Mutation::PutJson {
        namespace: super::LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
        key: head_key.clone(),
        value: serde_json::to_value(&head).unwrap(),
    });
    missing_mat_batch.mutations.push(Mutation::PutJson {
        namespace: bm_core::memory::MEMORY_FACET_INDEX_NAMESPACE.to_string(),
        key: facet_key.clone(),
        value: serde_json::to_value(&facet).unwrap(),
    });
    let err_missing = store
        .storage()
        .with_snapshot(|snap| {
            super::facet_post_image::validate_governed_owner_facet_closure_in_batch(
                snap,
                space,
                space,
                &missing_mat_batch,
            )
        })
        .unwrap_err();
    assert!(
        err_missing.to_string().contains("is missing"),
        "expected missing material error, got: {err_missing}"
    );

    // Case 2: material exists but content_digest differs from head's retained revision -> MUST fail closed
    let mut bad_material = material;
    bad_material.content_digest = format!("sha256:{}", "ff".repeat(32));
    let mut mismatch_batch = missing_mat_batch;
    mismatch_batch.mutations.push(Mutation::PutJson {
        namespace: super::LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
        key: mat_key,
        value: serde_json::to_value(&bad_material).unwrap(),
    });
    let err_mismatch = store
        .storage()
        .with_snapshot(|snap| {
            super::facet_post_image::validate_governed_owner_facet_closure_in_batch(
                snap,
                space,
                space,
                &mismatch_batch,
            )
        })
        .unwrap_err();
    assert!(
        err_mismatch
            .to_string()
            .contains("differs from its exact head binding")
            || err_mismatch.to_string().contains("head"),
        "expected head/material binding mismatch error, got: {err_mismatch}"
    );
}
