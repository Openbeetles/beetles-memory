//! Stage S-3a-3c unit tests covering all pre-cutover core-design blockers and API parity gaps:
//! - T1: PFI-2 intake authority & Soul turn admission in `write_intake` and `governed_commit`
//! - T2: Full memory graph post-image closure (`graph_repair_authorized`, orphan/missing transcript)
//! - T3: Composite Governance + Subject Soul governed completion atomicity & cross-plane validation
//! - T4: Multi-conversation transcript lifecycle planning & batched query index updates
//! - T5: Semantic event kinds (`MemoryPolicy`, `MemoryControl`, `MemoryWrite`)
//! - T6: Archive stream upfront `sqlite_store_required` preflight & `before_publish` abort guards
//! - T7: `RecallReadSessionOutcome` receipt fields, `Reader` impl, visual authority reader,
//!       `bind_authority`, budgeted procedural ledgers, and `replay_harness_ops`

#[cfg(feature = "sqlite-store")]
use std::ops::ControlFlow;
use std::sync::Arc;
#[cfg(feature = "sqlite-store")]
use std::time::{SystemTime, UNIX_EPOCH};

use bm_core::memory::{
    build_memory_graph_persistence_plan, memory_graph_scope_manifest_key,
    plan_subject_soul_provision_v1, post_turn_governance_transcript_digest, CanonicalTurnDelta,
    ConversationKey, ConversationScope, EvidenceBacklink, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, IngressKind, MemoryGraphNode, MemoryGraphNodeKind,
    MemoryGraphOwnerBinding, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryTurnDeliveryStatus, MemoryTurnProjectionReceiptV2, MemoryTurnProtocol, MemoryTurnSource,
    PerceptionEpisodeSourceRef, PerceptionSourceKey, PostTurnGovernanceAttemptAuthorityV3,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceDecisionSummaryV1,
    PostTurnGovernanceExecutionBindingV1, PostTurnGovernanceIdentityV2, PostTurnGovernanceJob,
    PostTurnGovernanceJobStatusV2, PostTurnGovernancePrivacyAuthorityV1,
    PostTurnGovernanceProviderProtocolV1, PostTurnLearningEvidenceV3,
    PostTurnSemanticGovernanceReport, PrivateFactScope, ProceduralApplicabilityContextV1,
    ProceduralFeedbackAuthorityV2, ProceduralProjectionIdentityV1, SubjectDescriptor,
    SubjectRegistry, SubjectScopedRuntime, SubjectSoulExpectedStateV1,
    SubjectSoulFoundingCharterSeedV1, SubjectSoulManifestAddressV1, SubjectSoulOwnerV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRevisionAddressBindingsV1, TranscriptAppendIntent, TranscriptAssistantMessage,
    TranscriptInputMessage, TranscriptLifecycleRequest, TranscriptLifecycleTransition,
    TranscriptRedactionState, TranscriptTurnHeader, TranscriptTurnRecord,
    LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE, PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
};
use serde_json::json;
use sha2::{Digest, Sha256};

#[cfg(feature = "sqlite-store")]
use crate::ops::{MemoryArchiveScope, MemorySpaceExportRequest, MemorySpacePrivateMaterialPolicy};
#[cfg(feature = "sqlite-store")]
use crate::runtime::archive_engine::stream_export::export_memory_space_stream_with_guard;
#[cfg(feature = "sqlite-store")]
use crate::runtime::archive_engine::stream_import::{
    import_memory_space_stream_with_guard, restore_memory_space_stream_with_guard,
};
use crate::runtime::perception_store::{
    compaction_visual_authority_in_snapshot, compaction_visual_authority_with_reader,
};
use crate::runtime::recall_store::{
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
    RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::keys::{
    soul_layer_key, subject_soul_revision_material_key, subject_soul_scope_key,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::write::{SubjectSoulStoreMutationPlan, SubjectSoulStorePostImage};
use crate::runtime::transcript_store::lifecycle_plan::{
    plan_multi_transcript_query_lifecycle_indexes_in_snapshot, TranscriptLifecyclePlanOptions,
};
use crate::runtime::transcript_store::message_index::MessageIndexRow;
use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::{CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, MESSAGE_INDEX_NAMESPACE};
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, WriteBatch, WritePrivilege,
};
use crate::store::sharing::recall::Reader as SharingReader;

use super::commit_validators::governed_put_event_kind;
use super::governed_commit::GovernedMutationPlan;
use super::{current_unix_secs, serialized_len, ScopedStoragePlatform};

fn open_mem() -> ScopedStoragePlatform {
    let profile = crate::runtime::test_host_profile();
    ScopedStoragePlatform::open_in_memory(StoreBackendConfig::in_memory(profile).unwrap()).unwrap()
}

fn sha(label: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(label.as_bytes()))
}

#[cfg(feature = "sqlite-store")]
fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "bm_s3a3c_{label}_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_private_scope(space: &str, subject: &str) -> PrivateFactScope {
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "Subject"))
        .unwrap();
    let mut rt = SubjectScopedRuntime::single_agent_default(space, "agent-1", None).unwrap();
    rt.memory_space_id = space.to_string();
    rt.mounted_subject_id = subject.to_string();
    rt.actor_subject_id = subject.to_string();
    PrivateFactScope::resolve(&reg, &rt).unwrap()
}

fn sample_turn_record(
    space: &str,
    subject: &str,
    conv: &str,
    turn_id: &str,
    sequence: u64,
    learning_evidence: Option<PostTurnLearningEvidenceV3>,
    now: u64,
) -> TranscriptTurnRecord {
    let delta = CanonicalTurnDelta {
        turn_id: turn_id.into(),
        conversation: ConversationScope {
            channel: "ch-s3a3c".into(),
            chat_id: conv.into(),
            conversation_id: Some(conv.into()),
        },
        subject: subject.into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "ch-s3a3c".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user(format!(
            "hello unique token {conv} {turn_id}"
        ))],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant(format!("reply for {conv} {turn_id}")),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        candidate_ids: Vec::new(),
    };
    let key = ConversationKey::from_delta(space, &delta).unwrap();
    let mut rec = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &key,
        sequence,
        &delta,
        Vec::new(),
        learning_evidence,
        now,
    )
    .unwrap();
    rec.source_scope = Some(Box::new(sample_private_scope(space, subject)));
    rec
}

fn make_soul_provision_plan(
    p: &ScopedStoragePlatform,
    soul_id: &str,
    op_id: &str,
    now: u64,
) -> SubjectSoulStoreMutationPlan {
    let budget = p.storage().runtime_budget(now);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        soul_id: soul_id.into(),
    };
    let pristine = p
        .soul_store()
        .read_verified_subject_soul(
            &space,
            soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.clone(),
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
    let scope_key = subject_soul_scope_key(&space, &subject, soul_id).unwrap();
    let mat_key = subject_soul_revision_material_key(&space, &subject, soul_id, 1, 1).unwrap();
    let expected_state = SubjectSoulExpectedStateV1::PristineAbsent;
    let SubjectSoulProvisionPlanV1::Commit {
        head,
        manifest,
        material,
        core,
        core_document,
        revision_ledger,
        revision_ledger_document,
        intent_digest,
        ..
    } = plan_subject_soul_provision_v1(
        &owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: op_id.into(),
            human_actor_subject_id: subject.clone(),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("steady".into()),
                    non_negotiables: vec!["honesty".into()],
                    boundary_doctrine: None,
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(now),
        },
        &expected_state,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: mat_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: soul_layer_key(&owner, "self_authored_core", "core").unwrap(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: soul_layer_key(&owner, "core_revision_ledger", "ledger").unwrap(),
            },
        }),
        now,
    )
    .unwrap()
    else {
        panic!("expected Commit");
    };
    let identity = MemoryMutationOperationIdentity::new(
        op_id,
        &space,
        &subject,
        &subject,
        MemoryMutationOperationKind::SoulProvision,
    )
    .unwrap();
    let ev = MemoryStoreEvent::new(
        format!("ev-{op_id}"),
        MemoryStoreEventKind::MemoryWrite,
        p.event_scope().clone(),
        now,
    )
    .with_plane(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE)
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
            current_core: Some(*core.clone()),
            current_core_document: Some(*core_document.clone()),
            current_ledger: Some(*revision_ledger.clone()),
            current_ledger_document: Some(*revision_ledger_document.clone()),
        },
        WritePrivilege::SoulGovernance,
        vec![
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_key.clone(),
            },
            Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
            },
        ],
        vec![
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&head).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                key: scope_key.clone(),
                value: serde_json::to_value(&manifest).unwrap(),
            },
            Mutation::PutJson {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                key: mat_key,
                value: serde_json::to_value(&material).unwrap(),
            },
            Mutation::PutJson {
                namespace: "self_authored_core".into(),
                key: soul_layer_key(&owner, "self_authored_core", "core").unwrap(),
                value: serde_json::to_value(&core_document).unwrap(),
            },
            Mutation::PutJson {
                namespace: "core_revision_ledger".into(),
                key: soul_layer_key(&owner, "core_revision_ledger", "ledger").unwrap(),
                value: serde_json::to_value(&revision_ledger_document).unwrap(),
            },
            Mutation::AppendEvent(ev),
        ],
        Vec::new(),
        Vec::new(),
        now,
    )
    .unwrap()
}

#[test]
fn t1_pfi2_intake_rejects_forged_receipt_in_intake_and_governed_commit() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();

    // Use a separate store's real signer so contract shape is 100% valid (passes intent.validate())
    // while its authority signature is invalid against `p` (must fail at `procedural_selection_authority`).
    let other = open_mem();
    let other_budget = other.storage().runtime_budget(now);
    other
        .procedural_store()
        .prepare_procedural_selection_authority(&space, now, &other_budget)
        .unwrap();
    let other_signer = other
        .procedural_store()
        .prepared_procedural_selection_signer(&space)
        .unwrap();

    let base = sample_turn_record(&space, &subject, "conv-pfi", "turn-forged", 1, None, now);
    let mut forged_receipt = MemoryTurnProjectionReceiptV2 {
        soul_source_admission: None,
        schema_version: PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
        receipt_ref: String::new(),
        signing_key_id: String::new(),
        issued_at: now - 10,
        expires_at: now + 3600,
        identity: ProceduralProjectionIdentityV1 {
            projection_id: "proj-forged".into(),
            memory_space_id: space.clone(),
            mounted_subject_id: subject.clone(),
            channel: "ch-s3a3c".into(),
            chat_id: "conv-pfi".into(),
            conversation_id: "conv-pfi".into(),
            turn_id: "turn-forged".into(),
        },
        applicability: ProceduralApplicabilityContextV1::try_new(None, None, None).unwrap(),
        standard_agent_skills: Vec::new(),
        runtime_skills: Vec::new(),
        agent_tool_experiences: Vec::new(),
        task_learnings: Vec::new(),
        selection_digest: String::new(),
        delivery_digest: sha("forged-del"),
        authority_tag: String::new(),
    };
    other_signer.sign(&mut forged_receipt).unwrap();
    let mut evidence = PostTurnLearningEvidenceV3 {
        schema_version: 3,
        memory_space_id: space.clone(),
        mounted_subject_id: subject.clone(),
        conversation_id: "conv-pfi".into(),
        turn_id: "turn-forged".into(),
        canonical_turn_digest: base.canonical_turn_digest.clone(),
        tool_call_count: 0,
        selection_receipt: Some(forged_receipt),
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
    };
    evidence.learning_evidence_digest = evidence.canonical_digest().unwrap();
    let rec = sample_turn_record(
        &space,
        &subject,
        "conv-pfi",
        "turn-forged",
        1,
        Some(evidence),
        now,
    );

    // 1. Direct transcript intake MUST reject forged selection receipt.
    let intent = TranscriptAppendIntent {
        record: rec.clone(),
        conversation_alias: None,
    };
    let err = p
        .transcript_store()
        .append_authorized_transcript_intake_atomic(&intent, None, None, Vec::new(), None)
        .unwrap_err();
    assert_eq!(err.stage(), "procedural_selection_authority");

    // 2. Governed commit writing a settled turn header MUST also enforce PFI-2 intake validation.
    let budget = p.storage().runtime_budget(now).transcript_governance_budget;
    let (header, _, _) =
        bm_core::memory::canonical_turn_to_v33_records(&rec, 1, 1, &budget).unwrap();
    let turn_key = TranscriptTurnHeader::storage_key_for(&rec.key, &subject, &rec.turn_id);
    let mut gplan = GovernedMutationPlan::new("tx-forged-turn", "write", p.event_scope().clone());
    gplan.mutations.push(Mutation::PutJson {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
        key: turn_key,
        value: serde_json::to_value(&header).unwrap(),
    });
    let gov_err = p.commit_governed_mutation_plan(gplan).unwrap_err();
    assert_eq!(gov_err.stage(), "procedural_selection_authority");
}

#[test]
fn t2_memory_graph_post_image_enforces_repair_flag_and_transcript_backlinks() {
    let p = open_mem();
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();

    let push_graph_plan_muts = |plan: &bm_core::memory::MemoryGraphPersistencePlan,
                                nodes: &[(String, MemoryGraphNode)],
                                backlinks: &[(String, EvidenceBacklink)]|
     -> Vec<Mutation> {
        let mut muts = Vec::new();
        let manifest = plan.scope_manifest.as_ref().unwrap();
        muts.push(Mutation::PutJson {
            namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.into(),
            key: memory_graph_scope_manifest_key(&space, &subject),
            value: serde_json::to_value(manifest).unwrap(),
        });
        if let Some(rev) = &plan.revision {
            muts.push(Mutation::PutJson {
                namespace: MEMORY_GRAPH_REVISION_NAMESPACE.into(),
                key: rev.revision_key.clone(),
                value: serde_json::to_value(rev).unwrap(),
            });
        }
        for nm in &plan.node_memberships {
            muts.push(Mutation::PutJson {
                namespace: MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.into(),
                key: nm.membership_key.clone(),
                value: serde_json::to_value(nm).unwrap(),
            });
        }
        for bm in &plan.backlink_memberships {
            muts.push(Mutation::PutJson {
                namespace: MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.into(),
                key: bm.membership_key.clone(),
                value: serde_json::to_value(bm).unwrap(),
            });
        }
        for idx in &plan.recall_indexes {
            muts.push(Mutation::PutJson {
                namespace: MEMORY_GRAPH_INDEX_NAMESPACE.into(),
                key: idx.index_key.clone(),
                value: serde_json::to_value(idx).unwrap(),
            });
        }
        for (k, n) in nodes {
            muts.push(Mutation::PutJson {
                namespace: MEMORY_GRAPH_NODE_NAMESPACE.into(),
                key: k.clone(),
                value: serde_json::to_value(n).unwrap(),
            });
        }
        for (k, b) in backlinks {
            muts.push(Mutation::PutJson {
                namespace: MEMORY_GRAPH_BACKLINK_NAMESPACE.into(),
                key: k.clone(),
                value: serde_json::to_value(b).unwrap(),
            });
        }
        muts
    };

    // Build a graph plan with a missing owner + unavailable `transcript:` backlink.
    let target_owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "fact-missing-1");
    let node = MemoryGraphNode {
        node_id: "node-t1".into(),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "Missing Transcript Backlink".into(),
        evidence_refs: vec!["transcript:missing-conv:missing-turn".into()],
    };
    let backlink = EvidenceBacklink {
        source_kind: "transcript".into(),
        source_id: "transcript:missing-conv:missing-turn".into(),
        fingerprint: sha("fp-missing"),
    };
    let plan = build_memory_graph_persistence_plan(
        &space,
        &subject,
        1,
        vec![node.clone()],
        vec![],
        vec![backlink.clone()],
        vec![MemoryGraphOwnerBinding {
            node_id: "node-t1".into(),
            owner_ref: target_owner,
            owner_revision: 1,
            visible: true,
        }],
    );
    assert!(plan.accepted, "plan failures: {:?}", plan.failures);
    let node_key = plan.node_memberships[0].document_key.clone();
    let backlink_key = plan.backlink_memberships[0].document_key.clone();
    let muts = push_graph_plan_muts(&plan, &[(node_key, node)], &[(backlink_key, backlink)]);

    // 1. Regular governed commit (`graph_repair_authorized == false`) MUST reject.
    let mut regular = GovernedMutationPlan::new("tx-graph-reg", "write", p.event_scope().clone());
    regular.mutations = muts.clone();
    let err = p.commit_governed_mutation_plan(regular).unwrap_err();
    assert!(
        err.stage() == "memory_write_transaction_graph_post_image_invalid"
            || err.stage() == "long_term_source_graph",
        "unexpected graph rejection stage: {}",
        err.stage()
    );

    // 2. Even with `graph_repair_authorized == true`, unavailable `transcript:` evidence MUST reject.
    let mut repair = GovernedMutationPlan::new("tx-graph-rep", "repair", p.event_scope().clone());
    repair.mutations = muts;
    let rep_err = p.commit_governed_graph_repair_plan(repair).unwrap_err();
    assert!(
        rep_err.stage() == "memory_write_transaction_graph_post_image_invalid"
            || rep_err.stage() == "long_term_source_graph",
        "unavailable transcript backlink must fail even during repair: {}",
        rep_err.stage()
    );

    // 3. Seed a valid live GovernedEvidenceDocument owner and verify:
    //    (a) valid gen 1 graph commits cleanly,
    //    (b) non-monotonic gen 1 over gen 1 is rejected,
    //    (c) after tampering away the before-owner, repairing to a fresh owner gen 2 is
    //        REJECTED by `commit_governed_mutation_plan` (`graph_repair_authorized == false`)
    //        and ACCEPTED by `commit_governed_graph_repair_plan` (`true`).
    let now = current_unix_secs().max(1_700_000_000);
    let seed_ev = |doc_id: &str| -> (String, bm_core::memory::GovernedEvidenceDocument) {
        let chunks = vec![bm_core::memory::GovernedEvidenceDocumentChunk {
            identity: "c0".into(),
            ordinal: 0,
            body: format!("body for {doc_id}"),
        }];
        let body = format!("body for {doc_id}");
        let locator = format!("docs/{doc_id}.md");
        let group = bm_core::memory::canonical_recall_evidence_group("grp-s3a3c");
        let digest = bm_core::memory::governed_evidence_document_content_digest(
            &locator, &group, None, &body, &chunks,
        );
        let draft = bm_core::memory::GovernedEvidenceDocumentDraft {
            memory_space_id: space.clone(),
            mounted_subject_id: subject.clone(),
            document_id: doc_id.into(),
            scope: bm_core::memory::EvidenceDocumentScope::SubjectPrivate,
            collection_id: None,
            logical_document_id: None,
            part_index: None,
            part_count: None,
            valid_from: None,
            valid_until: None,
            source_kind: bm_core::memory::GovernedEvidenceDocumentSourceKind::StructuredMaterial,
            source_locator: locator,
            canonical_evidence_group: group,
            evidence_family_group: None,
            source_revision: 1,
            privacy: bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
            authority: bm_core::memory::MemoryEvidenceAuthority::WorldObservation,
            content_digest: digest,
            body,
            chunks,
            observed_at: now,
        };
        let document =
            match bm_core::memory::plan_governed_evidence_document_upsert(None, &draft, now, 1) {
                bm_core::memory::GovernedEvidenceDocumentPlan::Created(doc) => doc,
                other => panic!("expected Created, got {other:?}"),
            };
        let key = document.physical_key.clone();
        p.tamper_json_document_for_nonproduction_harness(
            crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
            &key,
            serde_json::to_value(&document).unwrap(),
        )
        .unwrap();
        (key, document)
    };
    let (ev1_key, ev1_doc) = seed_ev("ev-doc-1");
    let ev1_owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, "ev-doc-1");
    let node1 = MemoryGraphNode {
        node_id: "node-ev1".into(),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "Evidence 1".into(),
        evidence_refs: vec!["ev:doc-1".into()],
    };
    let bl1 = EvidenceBacklink {
        source_kind: "evidence".into(),
        source_id: "ev:doc-1".into(),
        fingerprint: ev1_doc.content_digest.clone(),
    };
    let plan1 = build_memory_graph_persistence_plan(
        &space,
        &subject,
        1,
        vec![node1.clone()],
        vec![],
        vec![bl1.clone()],
        vec![MemoryGraphOwnerBinding {
            node_id: "node-ev1".into(),
            owner_ref: ev1_owner.clone(),
            owner_revision: ev1_doc.owner_revision,
            visible: true,
        }],
    );
    assert!(plan1.accepted, "plan1 failures: {:?}", plan1.failures);
    let muts1 = push_graph_plan_muts(
        &plan1,
        &[(
            plan1.node_memberships[0].document_key.clone(),
            node1.clone(),
        )],
        &[(
            plan1.backlink_memberships[0].document_key.clone(),
            bl1.clone(),
        )],
    );
    let mut init_plan =
        GovernedMutationPlan::new("tx-graph-init", "write", p.event_scope().clone());
    init_plan.mutations = muts1.clone();
    p.commit_governed_mutation_plan(init_plan).unwrap();

    // Non-monotonic generation (mutating node content while keeping gen 1 over existing gen 1) MUST fail.
    let mut node1_mut = node1;
    node1_mut.label = "Evidence 1 mutated".into();
    let plan1_mut = build_memory_graph_persistence_plan(
        &space,
        &subject,
        1,
        vec![node1_mut.clone()],
        vec![],
        vec![bl1.clone()],
        vec![MemoryGraphOwnerBinding {
            node_id: "node-ev1".into(),
            owner_ref: ev1_owner,
            owner_revision: ev1_doc.owner_revision,
            visible: true,
        }],
    );
    assert!(plan1_mut.accepted);
    let mut stale_gen =
        GovernedMutationPlan::new("tx-graph-stale", "write", p.event_scope().clone());
    stale_gen.mutations = push_graph_plan_muts(
        &plan1_mut,
        &[(
            plan1_mut.node_memberships[0].document_key.clone(),
            node1_mut,
        )],
        &[(plan1_mut.backlink_memberships[0].document_key.clone(), bl1)],
    );
    let stale_err = p.commit_governed_mutation_plan(stale_gen).unwrap_err();
    assert_eq!(
        stale_err.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );

    // Tamper away ev-doc-1 so the before-owner is missing, seed ev-doc-2, and plan gen 2 repair.
    p.delete_json_document_for_nonproduction_harness(
        crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        &ev1_key,
    )
    .unwrap();
    let (_ev2_key, ev2_doc) = seed_ev("ev-doc-2");
    let ev2_owner =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::EvidenceDocument, "ev-doc-2");
    let node2 = MemoryGraphNode {
        node_id: "node-ev2".into(),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "Evidence 2".into(),
        evidence_refs: vec!["ev:doc-2".into()],
    };
    let bl2 = EvidenceBacklink {
        source_kind: "evidence".into(),
        source_id: "ev:doc-2".into(),
        fingerprint: ev2_doc.content_digest.clone(),
    };
    let plan2 = build_memory_graph_persistence_plan(
        &space,
        &subject,
        2,
        vec![node2.clone()],
        vec![],
        vec![bl2.clone()],
        vec![MemoryGraphOwnerBinding {
            node_id: "node-ev2".into(),
            owner_ref: ev2_owner,
            owner_revision: ev2_doc.owner_revision,
            visible: true,
        }],
    );
    assert!(plan2.accepted, "plan2 failures: {:?}", plan2.failures);
    let mut muts2 = Vec::new();
    // Delete superseded gen 1 node/backlink/index documents so `ev-doc-1` membership transitions
    // `Some -> None` (do not delete singleton `revision_key`, which `plan2` overwrites via PutJson).
    for nm in &plan1.node_memberships {
        muts2.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.into(),
            key: nm.membership_key.clone(),
        });
        muts2.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_NODE_NAMESPACE.into(),
            key: nm.document_key.clone(),
        });
    }
    for bm in &plan1.backlink_memberships {
        muts2.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.into(),
            key: bm.membership_key.clone(),
        });
        muts2.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_BACKLINK_NAMESPACE.into(),
            key: bm.document_key.clone(),
        });
    }
    for idx in &plan1.recall_indexes {
        muts2.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_INDEX_NAMESPACE.into(),
            key: idx.index_key.clone(),
        });
    }
    muts2.extend(push_graph_plan_muts(
        &plan2,
        &[(plan2.node_memberships[0].document_key.clone(), node2)],
        &[(plan2.backlink_memberships[0].document_key.clone(), bl2)],
    ));
    let mut reg2 = GovernedMutationPlan::new("tx-graph-reg2", "write", p.event_scope().clone());
    reg2.mutations = muts2.clone();
    assert_eq!(
        p.commit_governed_mutation_plan(reg2).unwrap_err().stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    let mut rep2 = GovernedMutationPlan::new("tx-graph-rep2", "repair", p.event_scope().clone());
    rep2.mutations = muts2;
    p.commit_governed_graph_repair_plan(rep2).unwrap();
}

#[test]
fn t3_composite_governance_and_soul_completion_is_atomic_and_validates_cross_plane() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let budget = p.storage().runtime_budget(now);

    let snap_binding = PostTurnGovernanceBindingSnapshotV1::from_spec(
        bm_core::memory::GovernanceBindingSpecV1 {
            source_owner_id: "owner-1".to_string(),
            source_config_id: "config-1".to_string(),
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
    crate::runtime::governance_store::binding_and_index::ensure_binding_snapshot(
        p.storage(),
        &budget,
        &snap_binding,
        now,
    )
    .unwrap();
    let attempt_auth = PostTurnGovernanceAttemptAuthorityV3 {
        binding_id: snap_binding.binding_id.clone(),
        binding_revision: snap_binding.binding_revision,
        model_id: snap_binding.spec.model_id.clone(),
        privacy_authority: PostTurnGovernancePrivacyAuthorityV1 {
            policy_schema_version: 1,
            exact_policy_digest: format!("sha256:{}", "3".repeat(64)),
        },
        transcript_lifecycle_revision: 1,
        disclosure_authority_digest: format!("sha256:{}", "4".repeat(64)),
    };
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

    let seed_leased_job = |conv: &str, turn_id: &str| -> (String, u64) {
        let rec = sample_turn_record(&space, &subject, conv, turn_id, 1, None, now);
        p.transcript_store()
            .append_transcript_intake_atomic(
                &TranscriptAppendIntent {
                    record: rec.clone(),
                    conversation_alias: None,
                },
                None,
                Vec::new(),
                None,
            )
            .unwrap();
        let job = PostTurnGovernanceJob::pending(
            PostTurnGovernanceIdentityV2::new(&space, &subject, "ch-s3a3c", conv, conv, turn_id)
                .unwrap(),
            1,
            post_turn_governance_transcript_digest(&rec).unwrap(),
            "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            PostTurnGovernanceExecutionBindingV1::Unbound,
            PostTurnGovernancePrivacyAuthorityV1 {
                policy_schema_version: 1,
                exact_policy_digest: format!("sha256:{}", "3".repeat(64)),
            },
            Vec::new(),
            0,
            3,
            now,
        )
        .unwrap();
        let job_id = job.job_id.clone();
        let gov_scope =
            crate::storage::types::StoreEventScope::new("agent-1", "owner-1", "ch-s3a3c", conv)
                .with_memory_space(&space)
                .with_subject(&subject)
                .with_conversation(conv);
        p.governance_store()
            .reconcile_governance_intents(gov_scope, &budget, &[job], &rec, now)
            .unwrap();
        let claimed = p
            .governance_store()
            .claim_governance_job(
                &budget,
                &job_id,
                "worker-1",
                now + 120,
                attempt_auth.clone(),
                now + 1,
            )
            .unwrap();
        (job_id, claimed.lease_epoch)
    };

    // 1. Negative: Valid Soul plan combined with broken cross-plane Perception episode mutation
    //    MUST abort BOTH the governance job completion AND the Soul provision atomically.
    let (bad_job_id, bad_epoch) = seed_leased_job("conv-gov-bad", "turn-gov-bad");
    let bad_soul_plan = make_soul_provision_plan(&p, "soul-bad", "op-soul-bad", now + 2);
    let err = p
        .complete_governance_job_with_subject_soul_plan_governed(
            &budget,
            &bad_job_id,
            "worker-1",
            bad_epoch,
            decision.clone(),
            bad_soul_plan,
            vec![Mutation::PutJson {
                namespace: crate::runtime::perception_store::PERCEPTION_EPISODE_NAMESPACE.into(),
                key: "ep:broken-cross-plane".into(),
                value: json!({"corrupt": true}),
            }],
            Vec::new(),
            now + 2,
        )
        .unwrap_err();
    assert!(!err.stage().is_empty());
    let bad_job_after = p.governance_store().read_job(&bad_job_id).unwrap().unwrap();
    assert_ne!(
        bad_job_after.status,
        PostTurnGovernanceJobStatusV2::Succeeded
    );
    let bad_scope_key = subject_soul_scope_key(&space, &subject, "soul-bad").unwrap();
    assert!(p
        .storage()
        .get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &bad_scope_key)
        .unwrap()
        .is_none());

    // 2. Positive: Valid Soul plan + governance completion commits BOTH atomically.
    let (good_job_id, good_epoch) = seed_leased_job("conv-gov-ok", "turn-gov-ok");
    let good_soul_plan = make_soul_provision_plan(&p, "soul-ok", "op-soul-ok", now + 3);
    let outcome = p
        .complete_governance_job_with_subject_soul_plan_governed(
            &budget,
            &good_job_id,
            "worker-1",
            good_epoch,
            decision,
            good_soul_plan,
            Vec::new(),
            Vec::new(),
            now + 3,
        )
        .unwrap();
    assert_eq!(outcome.job.status, PostTurnGovernanceJobStatusV2::Succeeded);
    let ok_scope_key = subject_soul_scope_key(&space, &subject, "soul-ok").unwrap();
    assert!(p
        .storage()
        .get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &ok_scope_key)
        .unwrap()
        .is_some());
}

#[test]
fn t4_multi_conversation_transcript_lifecycle_plan_redacts_and_updates_indexes() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let budget = p.storage().runtime_budget(now).transcript_governance_budget;
    let scope = sample_private_scope(&space, &subject);

    for (conv, tid) in [("conv-multi-a", "t-a"), ("conv-multi-b", "t-b")] {
        let rec = sample_turn_record(&space, &subject, conv, tid, 1, None, now);
        p.transcript_store()
            .append_transcript_intake_atomic(
                &TranscriptAppendIntent {
                    record: rec,
                    conversation_alias: None,
                },
                None,
                Vec::new(),
                None,
            )
            .unwrap();
    }

    let make_req = |conv: &str| TranscriptLifecycleRequest {
        key: ConversationKey::new(&space, "ch-s3a3c", conv).unwrap(),
        turn_id: None,
        transition: TranscriptLifecycleTransition::DeleteRaw,
        requested_by: subject.clone(),
        requested_at: now + 5,
        reason: "multi-conversation erasure".into(),
    };
    let opts = TranscriptLifecyclePlanOptions {
        target_turn_ids: None,
        include_query_indexes: false,
        include_compaction_retraction: true,
    };
    let plan_a = p
        .transcript_store()
        .plan_scoped_transcript_lifecycle_request(
            &subject,
            &make_req("conv-multi-a"),
            &budget,
            opts,
            Some(&scope),
        )
        .unwrap();
    let plan_b = p
        .transcript_store()
        .plan_scoped_transcript_lifecycle_request(
            &subject,
            &make_req("conv-multi-b"),
            &budget,
            opts,
            Some(&scope),
        )
        .unwrap();
    let owner_a = plan_a.owner_plan.expect("owner plan a");
    let owner_b = plan_b.owner_plan.expect("owner plan b");

    let mut all_changed = Vec::new();
    all_changed.extend(owner_a.changed_records.clone());
    all_changed.extend(owner_b.changed_records.clone());
    let heads = vec![owner_a.catalog_head.clone(), owner_b.catalog_head.clone()];
    let (idx_muts, idx_pre) = p
        .storage()
        .with_snapshot(|snap| {
            plan_multi_transcript_query_lifecycle_indexes_in_snapshot(
                snap,
                &all_changed,
                &heads,
                &budget,
            )
        })
        .unwrap();

    let mut batch = WriteBatch::new("tx-multi-lifecycle");
    batch.preconditions.extend(owner_a.preconditions);
    batch.preconditions.extend(owner_b.preconditions);
    batch.preconditions.extend(idx_pre);
    batch.mutations.extend(owner_a.mutations);
    batch.mutations.extend(owner_b.mutations);
    batch.mutations.extend(idx_muts);
    p.storage().commit(batch).unwrap();

    for (conv, tid) in [("conv-multi-a", "t-a"), ("conv-multi-b", "t-b")] {
        let key = ConversationKey::new(&space, "ch-s3a3c", conv).unwrap();
        let turn_key = TranscriptTurnHeader::storage_key_for(&key, &subject, tid);
        let raw = p
            .storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)
            .unwrap()
            .unwrap();
        let hdr: TranscriptTurnHeader = serde_json::from_value(raw).unwrap();
        assert_eq!(hdr.redaction_state, TranscriptRedactionState::RawDeleted);
    }
    let rows = p
        .storage()
        .list_json_prefix(MESSAGE_INDEX_NAMESPACE, "")
        .unwrap();
    assert!(!rows.is_empty());
    for (_, raw) in rows {
        let row: MessageIndexRow = serde_json::from_value(raw).unwrap();
        assert_eq!(row.redaction, TranscriptRedactionState::RawDeleted);
        assert!(row.terms.is_empty());
    }
}

#[test]
fn t5_governed_put_event_kind_preserves_policy_and_control_kinds() {
    assert_eq!(
        governed_put_event_kind(LONG_TERM_GOVERNANCE_POLICY_NAMESPACE),
        MemoryStoreEventKind::MemoryPolicy
    );
    assert_eq!(
        governed_put_event_kind(crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE),
        MemoryStoreEventKind::MemoryPolicy
    );
    for control_ns in [
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE,
        RUNTIME_SKILL_RECORD_NAMESPACE,
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        crate::runtime::perception_store::PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
        crate::runtime::perception_store::PERCEPTION_TURN_TAINT_NAMESPACE,
        crate::runtime::perception_store::PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        crate::runtime::perception_store::PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
        crate::runtime::perception_store::PERCEPTION_SOURCE_FENCE_NAMESPACE,
        crate::runtime::perception_store::PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE,
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        "relationship_source_constitutions",
    ] {
        assert_eq!(
            governed_put_event_kind(control_ns),
            MemoryStoreEventKind::MemoryControl,
            "expected MemoryControl for {control_ns}"
        );
    }
    assert_eq!(
        governed_put_event_kind("conversation_meta"),
        MemoryStoreEventKind::MemoryWrite
    );
}

#[cfg(feature = "sqlite-store")]
#[test]
fn t6_archive_stream_preflight_rejects_non_sqlite_and_before_publish_aborts() {
    let mem = open_mem();
    let dir = temp_dir("non_sqlite");
    let dest = dir.join("out.bmscope");
    let scope = MemoryArchiveScope::SharedProgram {
        memory_space_id: mem.event_scope().memory_space_id.clone(),
    };
    let req = MemorySpaceExportRequest {
        scope: scope.clone(),
        private_material_policy: MemorySpacePrivateMaterialPolicy::ExcludePrivate,
    };
    let err = export_memory_space_stream_with_guard(
        &mem,
        req.clone(),
        &dest,
        false,
        None,
        |_| ControlFlow::Continue(()),
        || Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.stage(), "memory_space_archive_stream");
    assert!(
        err.to_string().contains("sqlite_store_required"),
        "unexpected error: {err}"
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);

    #[cfg(feature = "sqlite-store")]
    {
        let sdir = temp_dir("sqlite_guard");
        let db = sdir.join("live.sqlite3");
        let cfg = StoreBackendConfig::sqlite(&db, crate::runtime::test_host_profile()).unwrap();
        let sql = ScopedStoragePlatform::open(cfg).unwrap();

        // 1. Export guard aborts before publishing destination archive.
        let aborted_archive = sdir.join("aborted.bmscope");
        let guard_err = export_memory_space_stream_with_guard(
            &sql,
            req.clone(),
            &aborted_archive,
            false,
            None,
            |_| ControlFlow::Continue(()),
            || Err(bm_core::Error::conflict_code("test_guard", "abort_export")),
        )
        .unwrap_err();
        assert!(guard_err.to_string().contains("abort_export"));
        assert!(!aborted_archive.exists());

        // 2. Create one real archive, then confirm BOTH restore & import `before_publish` abort.
        let real_archive = sdir.join("real.bmscope");
        export_memory_space_stream_with_guard(
            &sql,
            req,
            &real_archive,
            false,
            None,
            |_| ControlFlow::Continue(()),
            || Ok(()),
        )
        .unwrap();
        assert!(real_archive.exists());

        let restored_db = sdir.join("restored.sqlite3");
        let restore_err = restore_memory_space_stream_with_guard(
            &sql,
            scope.clone(),
            MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            &real_archive,
            &restored_db,
            None,
            |_| ControlFlow::Continue(()),
            || Err(bm_core::Error::conflict_code("test_guard", "abort_restore")),
        )
        .unwrap_err();
        assert!(restore_err.to_string().contains("abort_restore"));
        assert!(!restored_db.exists());

        let import_err = import_memory_space_stream_with_guard(
            &sql,
            scope,
            MemorySpacePrivateMaterialPolicy::ExcludePrivate,
            &real_archive,
            None,
            |_| ControlFlow::Continue(()),
            || Err(bm_core::Error::conflict_code("test_guard", "abort_import")),
        )
        .unwrap_err();
        assert!(import_err.to_string().contains("abort_import"));
        let _ = std::fs::remove_dir_all(&sdir);
    }
}

#[test]
fn t7_parity_closure_recall_receipt_reader_visual_authority_ledgers_and_harness() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();

    // 1. bind_authority bootstraps on first mount and rejects mismatched registry.
    let mut reg = SubjectRegistry::empty(&space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(&subject, "Subject"))
        .unwrap();
    let (bound, stamp) = p.clone().bind_authority(None, &reg).unwrap();
    assert!(!stamp.authority_digest.is_empty());
    let (rebound, stamp2) = p.clone().bind_authority(None, &reg).unwrap();
    assert_eq!(stamp, stamp2);
    assert!(rebound.subject_authority().is_some());
    let mut bad_reg = SubjectRegistry::empty(&space);
    bad_reg
        .upsert_subject(SubjectDescriptor::agent_persona("other-subj", "Other"))
        .unwrap();
    assert!(bound.clone().bind_authority(None, &bad_reg).is_err());

    // 2. RecallReadSessionOutcome receipt fields + sharing::recall::Reader impl.
    let authority = bound.storage().runtime_budget_authority();
    let lease = crate::RuntimeBudgetLease::issue(Arc::clone(&authority)).unwrap();
    let _lease_scope = lease.enter_scope(&authority).unwrap();
    let budget = lease.report().clone();
    let out1 = bound
        .recall_store()
        .with_read_session(&budget, None, |ctx| {
            let _ = ctx.index("fact-reader:none")?;
            let _ = ctx.journal("share:none")?;
            Ok(())
        })
        .unwrap();
    let out2 = bound
        .recall_store()
        .with_read_session(&budget, None, |ctx| {
            let _ = ctx.index("fact-reader:none")?;
            let _ = ctx.journal("share:none")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(out1.state_digest.len(), 64);
    assert!(out1
        .state_digest
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    assert_eq!(out1.state_digest, out2.state_digest);
    assert_eq!(out1.event_count, 0);
    assert!(out1.read_set_exact);
    assert!(out1.metrics.entry_count >= 2);
    let cat_out = bound
        .recall_store()
        .with_catalog_read_session(&budget, None, |ctx| {
            let _ = ctx.index("fact-reader:none")?;
            ctx.checkpoint_catalog_batch()?;
            let _ = ctx.journal("share:none")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(cat_out.event_count, 0);
    assert!(cat_out.read_set_exact);
    assert_eq!(cat_out.state_digest.len(), 64);

    // 3. compaction_visual_authority_with_reader matches snapshot path.
    let src = PerceptionEpisodeSourceRef {
        memory_space_id: space.clone(),
        subject_id: subject.clone(),
        relationship_id: None,
        source: PerceptionSourceKey {
            subject_incarnation: 1,
            host_id: "host-1".into(),
            device_id: Some("cam-0".into()),
            source_id: "src-vis".into(),
            source_generation: 1,
        },
        revoke_epoch: 0,
        episode_id: "ep-absent".into(),
        content_digest: sha("ep-absent"),
    };
    let max_entries = bound.capacity().kv_max_entries;
    let (v_snap, v_reader) = bound
        .storage()
        .with_snapshot(|snap| {
            let mut c1 = Vec::new();
            let mut c2 = Vec::new();
            let a = compaction_visual_authority_in_snapshot(snap, &src, max_entries, now, &mut c1)?;
            let b = compaction_visual_authority_with_reader(
                &src,
                max_entries,
                now,
                &mut c2,
                &mut |ns, k| snap.get_json(ns, k),
            )?;
            Ok(((a, c1), (b, c2)))
        })
        .unwrap();
    assert_eq!(v_snap, v_reader);

    // 4. replay_harness_ops & budgeted procedural application ledgers.
    let bad_key = "ledger-s3a3c-invalid".to_string();
    bound
        .tamper_json_document_for_nonproduction_harness(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &bad_key,
            json!({"id": "not-a-valid-ledger"}),
        )
        .unwrap();
    let invalid_err = bound
        .read_procedural_application_ledgers_with_runtime_budget(
            &budget,
            std::slice::from_ref(&bad_key),
        )
        .unwrap_err();
    assert_eq!(invalid_err.stage(), "procedural_application_ledger_read");
    bound
        .delete_json_document_for_nonproduction_harness(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &bad_key,
        )
        .unwrap();

    let ledger_job_id = bm_core::memory::ProceduralFeedbackIdentityV1::new(
        &space, &subject, "cli", "chat-1", "chat-1", "t-ledger",
    )
    .unwrap();
    let ledger_job = bm_core::memory::ProceduralFeedbackJobV2::pending(
        ledger_job_id,
        1,
        format!("sha256:{}", "a".repeat(64)),
        format!("sha256:{}", "b".repeat(64)),
        1,
        3,
        now,
    )
    .unwrap();
    let valid_ledger = bm_core::memory::ProceduralFeedbackApplicationLedgerV3::build(
        &ledger_job,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        1,
        None,
        now + 1,
    )
    .unwrap();
    let lkey = ledger_job.job_id.clone();
    bound
        .tamper_json_document_for_nonproduction_harness(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &lkey,
            serde_json::to_value(&valid_ledger).unwrap(),
        )
        .unwrap();
    let unchecked = bound
        .read_json_namespace_unchecked_for_nonproduction_harness(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
        )
        .unwrap();
    assert_eq!(unchecked.len(), 1);
    let ok_ledgers = bound
        .read_procedural_application_ledgers_with_runtime_budget(
            &budget,
            std::slice::from_ref(&lkey),
        )
        .unwrap();
    assert_eq!(ok_ledgers.len(), 1);
    #[cfg(feature = "nonproduction-replay-harness")]
    {
        use bm_core::budget::{
            compile_nonproduction_runtime_budget, NonproductionRuntimeBudgetLimits,
            RuntimeBudgetInput,
        };
        let mut tight = budget.store_budget;
        tight.snapshot_max_bytes = 2;
        let tight_budget = compile_nonproduction_runtime_budget(
            RuntimeBudgetInput {
                profile: budget.profile,
                resource_snapshot: budget.resource_snapshot.clone(),
                static_platform_manifest: budget.static_platform_manifest.clone(),
                provider_model_context_limit: budget.provider_model_context_limit.clone(),
            },
            NonproductionRuntimeBudgetLimits::new()
                .try_with_store_budget_limit(tight)
                .unwrap(),
        )
        .unwrap();
        let budget_err = bound
            .read_procedural_application_ledgers_with_runtime_budget(
                &tight_budget,
                std::slice::from_ref(&lkey),
            )
            .unwrap_err();
        assert_eq!(budget_err.stage(), "store_budget_exceeded");
    }
    bound
        .delete_json_document_for_nonproduction_harness(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &lkey,
        )
        .unwrap();
    assert!(bound
        .read_json_namespace_unchecked_for_nonproduction_harness(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
        )
        .unwrap()
        .is_empty());
    let _ = bound
        .memory_space_long_term_memory_read_store(&space)
        .unwrap();
    let _ = bound
        .memory_space_long_term_memory_control_read_store(&space)
        .unwrap();
    bound.write_daily_note("2026-12-28", "s3a3c ok").unwrap();
    assert!(serialized_len(&json!({"ok": true})).unwrap() > 0);
}

#[test]
fn t8_round1_red_team_regressions_cas_fences_graph_rogue_scope_and_lifecycle_auth() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let budget = p.storage().runtime_budget(now).transcript_governance_budget;

    // 1. BLOCKER #1: `validate_governed_turn_intakes_in_snapshot` MUST unconditionally pin
    //    `turn_key` before-image (even when mutated by the same batch) AND reject a conflicting
    //    caller precondition on `turn_key` at `procedural_selection_authority`.
    let rec = sample_turn_record(&space, &subject, "conv-r1-cas", "t-r1-1", 1, None, now);
    let (hdr, _, _) = bm_core::memory::canonical_turn_to_v33_records(&rec, 1, 1, &budget).unwrap();
    let turn_key = TranscriptTurnHeader::storage_key_for(&rec.key, &subject, &rec.turn_id);
    let hdr_val = serde_json::to_value(&hdr).unwrap();
    p.storage()
        .with_snapshot(|snap| {
            let mut plain_batch = WriteBatch::new("tx-r1-pin").with_mutation(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                key: turn_key.clone(),
                value: hdr_val.clone(),
            });
            super::commit_validators::validate_governed_turn_intakes_in_snapshot(
                snap,
                &mut plain_batch,
                None,
            )?;
            assert!(plain_batch.preconditions.iter().any(|pre| matches!(
                pre,
                Precondition::JsonAbsent { namespace, key }
                    if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && key == &turn_key
            )));

            let mut stale_batch = WriteBatch::new("tx-r1-stale-turn")
                .with_precondition(Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: turn_key.clone(),
                    expected: json!({"stale": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: turn_key.clone(),
                    value: hdr_val.clone(),
                });
            let err = super::commit_validators::validate_governed_turn_intakes_in_snapshot(
                snap,
                &mut stale_batch,
                None,
            )
            .unwrap_err();
            assert_eq!(err.stage(), "procedural_selection_authority");
            assert_eq!(err.class(), Some(bm_core::ErrorClass::Conflict));
            Ok(())
        })
        .unwrap();

    // 2. BLOCKER #2: Rogue cross-scope graph node mutation MUST reject both standalone AND when
    //    smuggled alongside a valid manifest mutation for another scope.
    let rogue_mut = Mutation::PutJson {
        namespace: MEMORY_GRAPH_NODE_NAMESPACE.into(),
        key: "scope:0000000000000000000000000000000000000000000000000000000000000000:doc:rogue"
            .into(),
        value: json!({"rogue": true}),
    };
    let mut rogue_plan = GovernedMutationPlan::new("tx-r1-rogue", "write", p.event_scope().clone());
    rogue_plan.mutations.push(rogue_mut.clone());
    assert_eq!(
        p.commit_governed_mutation_plan(rogue_plan)
            .unwrap_err()
            .stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );

    // Seed a valid evidence doc & gen-1 graph plan, then smuggle `rogue_mut` into the same batch.
    let ev_chunks = vec![bm_core::memory::GovernedEvidenceDocumentChunk {
        identity: "c0".into(),
        ordinal: 0,
        body: "r1 graph ev".into(),
    }];
    let ev_body = "r1 graph ev".to_string();
    let ev_loc = "docs/r1-ev.md".to_string();
    let ev_grp = bm_core::memory::canonical_recall_evidence_group("grp-r1");
    let ev_dig = bm_core::memory::governed_evidence_document_content_digest(
        &ev_loc, &ev_grp, None, &ev_body, &ev_chunks,
    );
    let ev_draft = bm_core::memory::GovernedEvidenceDocumentDraft {
        memory_space_id: space.clone(),
        mounted_subject_id: subject.clone(),
        document_id: "r1-ev".into(),
        scope: bm_core::memory::EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: bm_core::memory::GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: ev_loc,
        canonical_evidence_group: ev_grp,
        evidence_family_group: None,
        source_revision: 1,
        privacy: bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
        authority: bm_core::memory::MemoryEvidenceAuthority::WorldObservation,
        content_digest: ev_dig,
        body: ev_body,
        chunks: ev_chunks,
        observed_at: now,
    };
    let bm_core::memory::GovernedEvidenceDocumentPlan::Created(ev_doc) =
        bm_core::memory::plan_governed_evidence_document_upsert(None, &ev_draft, now, 1)
    else {
        panic!("expected Created");
    };
    p.tamper_json_document_for_nonproduction_harness(
        crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        &ev_doc.physical_key,
        serde_json::to_value(&ev_doc).unwrap(),
    )
    .unwrap();
    let r1_node = MemoryGraphNode {
        node_id: "node-r1".into(),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "R1 Ev".into(),
        evidence_refs: vec!["ev:r1".into()],
    };
    let r1_bl = EvidenceBacklink {
        source_kind: "evidence".into(),
        source_id: "ev:r1".into(),
        fingerprint: ev_doc.content_digest.clone(),
    };
    let r1_gplan = build_memory_graph_persistence_plan(
        &space,
        &subject,
        1,
        vec![r1_node.clone()],
        vec![],
        vec![r1_bl.clone()],
        vec![MemoryGraphOwnerBinding {
            node_id: "node-r1".into(),
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                "r1-ev",
            ),
            owner_revision: ev_doc.owner_revision,
            visible: true,
        }],
    );
    assert!(r1_gplan.accepted);
    let mut smuggled =
        GovernedMutationPlan::new("tx-r1-smuggled", "write", p.event_scope().clone());
    smuggled.mutations.push(Mutation::PutJson {
        namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.into(),
        key: memory_graph_scope_manifest_key(&space, &subject),
        value: serde_json::to_value(r1_gplan.scope_manifest.as_ref().unwrap()).unwrap(),
    });
    if let Some(rev) = &r1_gplan.revision {
        smuggled.mutations.push(Mutation::PutJson {
            namespace: MEMORY_GRAPH_REVISION_NAMESPACE.into(),
            key: rev.revision_key.clone(),
            value: serde_json::to_value(rev).unwrap(),
        });
    }
    for nm in &r1_gplan.node_memberships {
        smuggled.mutations.push(Mutation::PutJson {
            namespace: MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.into(),
            key: nm.membership_key.clone(),
            value: serde_json::to_value(nm).unwrap(),
        });
        smuggled.mutations.push(Mutation::PutJson {
            namespace: MEMORY_GRAPH_NODE_NAMESPACE.into(),
            key: nm.document_key.clone(),
            value: serde_json::to_value(&r1_node).unwrap(),
        });
    }
    for bm in &r1_gplan.backlink_memberships {
        smuggled.mutations.push(Mutation::PutJson {
            namespace: MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.into(),
            key: bm.membership_key.clone(),
            value: serde_json::to_value(bm).unwrap(),
        });
        smuggled.mutations.push(Mutation::PutJson {
            namespace: MEMORY_GRAPH_BACKLINK_NAMESPACE.into(),
            key: bm.document_key.clone(),
            value: serde_json::to_value(&r1_bl).unwrap(),
        });
    }
    for idx in &r1_gplan.recall_indexes {
        smuggled.mutations.push(Mutation::PutJson {
            namespace: MEMORY_GRAPH_INDEX_NAMESPACE.into(),
            key: idx.index_key.clone(),
            value: serde_json::to_value(idx).unwrap(),
        });
    }
    smuggled.mutations.push(rogue_mut);
    assert_eq!(
        p.commit_governed_mutation_plan(smuggled)
            .unwrap_err()
            .stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );

    // 3. BLOCKER #3: `plan_scoped_transcript_lifecycle_request` MUST reject non-owned / empty
    //    conversation when `access` is Some (instead of silently returning empty_report), AND
    //    must unconditionally pin `CONVERSATION_META_NAMESPACE` even on `Mask`.
    let scope = sample_private_scope(&space, &subject);
    let empty_req = TranscriptLifecycleRequest {
        key: ConversationKey::new(&space, "ch-s3a3c", "conv-never-existed").unwrap(),
        turn_id: None,
        transition: TranscriptLifecycleTransition::Mask,
        requested_by: subject.clone(),
        requested_at: now + 5,
        reason: "unauthorized probe".into(),
    };
    assert!(p
        .transcript_store()
        .plan_scoped_transcript_lifecycle_request(
            &subject,
            &empty_req,
            &budget,
            TranscriptLifecyclePlanOptions::default(),
            Some(&scope),
        )
        .is_err());

    // Seed an active turn, plan Mask (meta unchanged), and assert meta_key is STILL CAS-pinned.
    let rec2 = sample_turn_record(&space, &subject, "conv-r1-meta", "t-r1-m", 1, None, now);
    p.transcript_store()
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: rec2.clone(),
                conversation_alias: None,
            },
            None,
            Vec::new(),
            None,
        )
        .unwrap();
    let mask_req = TranscriptLifecycleRequest {
        key: rec2.key.clone(),
        turn_id: None,
        transition: TranscriptLifecycleTransition::Mask,
        requested_by: subject.clone(),
        requested_at: now + 10,
        reason: "mask check".into(),
    };
    let mask_plan = p
        .transcript_store()
        .plan_scoped_transcript_lifecycle_request(
            &subject,
            &mask_req,
            &budget,
            TranscriptLifecyclePlanOptions::default(),
            Some(&scope),
        )
        .unwrap();
    let owner = mask_plan.owner_plan.expect("owner plan");
    let meta_key = bm_core::memory::ConversationMeta::storage_key_for(&rec2.key, &subject);
    assert!(owner.preconditions.iter().any(|pre| matches!(
        pre,
        Precondition::JsonExact { namespace, key, .. }
            if namespace == crate::storage::schema::CONVERSATION_META_NAMESPACE && key == &meta_key
    )));
}

#[test]
fn t9_round2_red_team_regressions_graph_evidence_phantom_open_turn_and_multi_rel() {
    let p = open_mem();
    let now = current_unix_secs().max(1_700_000_000);
    let space = p.event_scope().memory_space_id.clone();
    let subject = p.event_scope().subject_id.clone();
    let budget = p.storage().runtime_budget(now).transcript_governance_budget;

    // 1. Finding #1: Mutating GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE without a matching same-scope
    //    graph manifest mutation MUST fail closed both when store has 0 manifests AND when another
    //    subject's graph manifest exists in the batch.
    let ev_chunks = vec![bm_core::memory::GovernedEvidenceDocumentChunk {
        identity: "c0".into(),
        ordinal: 0,
        body: "r2 ev body".into(),
    }];
    let ev_body = "r2 ev body".to_string();
    let ev_loc = "docs/r2-ev.md".to_string();
    let ev_grp = bm_core::memory::canonical_recall_evidence_group("grp-r2");
    let ev_dig = bm_core::memory::governed_evidence_document_content_digest(
        &ev_loc, &ev_grp, None, &ev_body, &ev_chunks,
    );
    let ev_draft = bm_core::memory::GovernedEvidenceDocumentDraft {
        memory_space_id: space.clone(),
        mounted_subject_id: subject.clone(),
        document_id: "r2-ev-no-graph".into(),
        scope: bm_core::memory::EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: bm_core::memory::GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: ev_loc,
        canonical_evidence_group: ev_grp,
        evidence_family_group: None,
        source_revision: 1,
        privacy: bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
        authority: bm_core::memory::MemoryEvidenceAuthority::WorldObservation,
        content_digest: ev_dig,
        body: ev_body,
        chunks: ev_chunks,
        observed_at: now,
    };
    let bm_core::memory::GovernedEvidenceDocumentPlan::Created(ev_doc) =
        bm_core::memory::plan_governed_evidence_document_upsert(None, &ev_draft, now, 1)
    else {
        panic!("expected Created");
    };
    let ev_ns = crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
    let ev_val = serde_json::to_value(&ev_doc).unwrap();
    p.storage()
        .with_snapshot(|snap| {
            let mut no_manifest_batch =
                WriteBatch::new("tx-r2-ev-nomf").with_mutation(Mutation::PutJson {
                    namespace: ev_ns.into(),
                    key: ev_doc.physical_key.clone(),
                    value: ev_val.clone(),
                });
            let err0 = crate::runtime::recall_store::graph_post_image::validate_governed_graph_post_image_in_batch(
                snap,
                &space,
                &mut no_manifest_batch,
                false,
            )
            .unwrap_err();
            assert_eq!(err0.stage(), "memory_write_transaction_graph_post_image_invalid");

            let other_manifest_key = memory_graph_scope_manifest_key(&space, "subject-other");
            let mut wrong_scope_batch = WriteBatch::new("tx-r2-ev-wrong-mf")
                .with_mutation(Mutation::PutJson {
                    namespace: ev_ns.into(),
                    key: ev_doc.physical_key.clone(),
                    value: ev_val.clone(),
                })
                .with_mutation(Mutation::DeleteJson {
                    namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.into(),
                    key: other_manifest_key,
                });
            let err1 = crate::runtime::recall_store::graph_post_image::validate_governed_graph_post_image_in_batch(
                snap,
                &space,
                &mut wrong_scope_batch,
                false,
            )
            .unwrap_err();
            assert_eq!(err1.stage(), "memory_write_transaction_graph_post_image_invalid");

            // 2. Finding #2: source_withdrawal MUST pin JsonPrefixCount on MEMORY_GRAPH_MANIFEST_NAMESPACE
            //    even when 0 graph manifests exist in the snapshot.
            let mut withdraw_batch =
                WriteBatch::new("tx-r2-withdraw").with_mutation(Mutation::DeleteJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: "turn:nonexistent".into(),
                });
            crate::runtime::recall_store::graph_post_image::validate_governed_graph_post_image_in_batch(
                snap,
                &space,
                &mut withdraw_batch,
                false,
            )?;
            assert!(withdraw_batch.preconditions.iter().any(|pre| matches!(
                pre,
                Precondition::JsonPrefixCount {
                    namespace,
                    prefix,
                    expected_count: 0,
                } if namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE && prefix.is_empty()
            )));
            Ok(())
        })
        .unwrap();

    // 3. Finding #3: Open-turn DeleteRaw redacts items FIRST without synthesizing orphan
    //    ToolResult items, seals Settled(Cancelled), computes canonical_turn_digest over redacted
    //    state, preserves external_thread_id, and leaves owner_plan.changed_records empty.
    let open_key = ConversationKey::new(&space, "ch-s3a3c", "conv-r2-open").unwrap();
    let scope = sample_private_scope(&space, &subject);
    let begin_intent = bm_core::memory::BeginTurnIntent {
        key: open_key.clone(),
        turn_id: "turn-r2-open".into(),
        parent_turn_id: None,
        supersedes_turn_id: None,
        stale_open_turn_policy: bm_core::memory::StaleOpenTurnPolicy::default(),
        initial_items: vec![
            bm_core::memory::TranscriptItemInput::UserMessage {
                text: "secret open prompt".into(),
                attachments: Vec::new(),
                steering: false,
                observed_at: now,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            },
            bm_core::memory::TranscriptItemInput::ToolCall {
                call_id: "call-open-1".into(),
                tool_name: "lookup".into(),
                arguments_json: "{\"secret\":\"token\"}".into(),
                risk_level: None,
                observed_at: now,
                reply_to_item_id: None,
                actor: None,
            },
        ],
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "ch-s3a3c".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: Some("ext-thread-r2".into()),
        },
        actor: None,
        mounted_relationship_id: None,
        host_refs: Vec::new(),
        now_secs: now,
    };
    p.transcript_store()
        .begin_turn_with_scope(
            &subject,
            &begin_intent,
            &budget,
            Some(Box::new(scope)),
            None,
        )
        .unwrap();
    p.transcript_store()
        .remember_conversation_alias(&open_key, &subject, "ext-thread-r2", now)
        .unwrap();
    let open_del_req = TranscriptLifecycleRequest {
        key: open_key.clone(),
        turn_id: Some("turn-r2-open".into()),
        transition: TranscriptLifecycleTransition::DeleteRaw,
        requested_by: subject.clone(),
        requested_at: now + 5,
        reason: "redact open turn".into(),
    };
    let open_plan = p
        .transcript_store()
        .plan_transcript_lifecycle_request(
            &subject,
            &open_del_req,
            &budget,
            TranscriptLifecyclePlanOptions::default(),
        )
        .unwrap();
    let open_owner = open_plan.owner_plan.expect("open owner plan");
    assert!(open_owner.changed_records.is_empty());
    let mut open_batch = WriteBatch::new("tx-r2-open-del");
    open_batch.preconditions.extend(open_owner.preconditions);
    open_batch.mutations.extend(open_owner.mutations);
    p.storage().commit(open_batch).unwrap();

    let open_turn_key = TranscriptTurnHeader::storage_key_for(&open_key, &subject, "turn-r2-open");
    let hdr_after: TranscriptTurnHeader = serde_json::from_value(
        p.storage()
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &open_turn_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        hdr_after.turn_phase,
        bm_core::memory::TurnPhase::Settled(bm_core::memory::TurnTerminalStatus::Cancelled)
    );
    assert_eq!(hdr_after.item_count, 2);
    assert_eq!(
        hdr_after.redaction_state,
        TranscriptRedactionState::RawDeleted
    );
    let items_after = p
        .storage()
        .with_snapshot(|snap| {
            crate::runtime::transcript_store::keyring_and_pages::load_turn_items_in_snapshot(
                snap, &subject, &hdr_after,
            )
        })
        .unwrap();
    assert_eq!(items_after.len(), 2);
    assert_eq!(
        hdr_after.canonical_turn_digest,
        Some(bm_core::memory::compute_canonical_turn_digest_v3(&hdr_after, &items_after).unwrap())
    );
    let meta_after: bm_core::memory::ConversationMeta = serde_json::from_value(
        p.storage()
            .get_json(
                crate::storage::schema::CONVERSATION_META_NAMESPACE,
                &bm_core::memory::ConversationMeta::storage_key_for(&open_key, &subject),
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(meta_after.active_turn_id.is_none());
    assert_eq!(
        hdr_after
            .settled_summary
            .as_ref()
            .and_then(|s| s.session_chat_id.as_deref()),
        Some("ext-thread-r2")
    );

    // 4. Finding #4: Multi-relationship same-account conversation allows relationship B to run
    //    scoped lifecycle on turn B even when conversation metadata was created under relationship A.
    let rel_scope = |rel_id: &str| -> PrivateFactScope {
        let mut reg = SubjectRegistry::empty(&space);
        reg.upsert_subject(SubjectDescriptor::agent_persona(&subject, "Subject"))
            .unwrap();
        let mut rt = SubjectScopedRuntime::single_agent_default(&space, "agent-1", None).unwrap();
        rt.memory_space_id = space.clone();
        rt.mounted_subject_id = subject.clone();
        rt.actor_subject_id = subject.clone();
        rt.relationship_scope = Some(bm_core::memory::RelationshipScope {
            relationship_id: rel_id.into(),
            channel: "ch-s3a3c".into(),
            conversation_id: Some("conv-r2-rel".into()),
        });
        PrivateFactScope::resolve(&reg, &rt).unwrap()
    };
    let scope_a = rel_scope("rel-a");
    let scope_b = rel_scope("rel-b");
    let mut rec_a = sample_turn_record(&space, &subject, "conv-r2-rel", "turn-rel-a", 1, None, now);
    rec_a.source_scope = Some(Box::new(scope_a.clone()));
    rec_a.mounted_relationship_id = Some("rel-a".into());
    p.transcript_store()
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: rec_a,
                conversation_alias: None,
            },
            None,
            Vec::new(),
            None,
        )
        .unwrap();
    let mut rec_b = sample_turn_record(
        &space,
        &subject,
        "conv-r2-rel",
        "turn-rel-b",
        2,
        None,
        now + 1,
    );
    rec_b.source_scope = Some(Box::new(scope_b.clone()));
    rec_b.mounted_relationship_id = Some("rel-b".into());
    p.transcript_store()
        .append_transcript_intake_atomic(
            &TranscriptAppendIntent {
                record: rec_b.clone(),
                conversation_alias: None,
            },
            None,
            Vec::new(),
            None,
        )
        .unwrap();
    let rel_b_req = TranscriptLifecycleRequest {
        key: rec_b.key.clone(),
        turn_id: Some("turn-rel-b".into()),
        transition: TranscriptLifecycleTransition::Mask,
        requested_by: subject.clone(),
        requested_at: now + 10,
        reason: "rel-b mask own turn".into(),
    };
    let rel_b_plan = p
        .transcript_store()
        .plan_scoped_transcript_lifecycle_request(
            &subject,
            &rel_b_req,
            &budget,
            TranscriptLifecyclePlanOptions::default(),
            Some(&scope_b),
        )
        .unwrap();
    assert_eq!(rel_b_plan.report.affected_turns, 1);
    let rel_b_other_req = TranscriptLifecycleRequest {
        key: rec_b.key,
        turn_id: Some("turn-rel-a".into()),
        transition: TranscriptLifecycleTransition::Mask,
        requested_by: subject,
        requested_at: now + 10,
        reason: "rel-b cross-rel probe".into(),
    };
    assert!(p
        .transcript_store()
        .plan_scoped_transcript_lifecycle_request(
            &p.event_scope().subject_id,
            &rel_b_other_req,
            &budget,
            TranscriptLifecyclePlanOptions::default(),
            Some(&scope_b),
        )
        .is_err());
}

#[test]
fn import_store_snapshot_rejects_missing_facet_manifest_orphan_posting_and_tampered_posting() {
    use bm_core::memory::{
        memory_facet_manifest_key, memory_facet_posting_key, scoped_memory_facet_owner_storage_key,
        GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, LongTermMemoryKind, MemoryFacet,
        MemoryFacetIndexDoc, MemoryFacetIndexManifest, MemoryFacetNamespace,
        MemoryFacetOwnerVersion, MemoryFacetPostingDoc, MemoryFacetPostingRevision,
        MemoryFacetStatus, MemoryFacetValue, MemoryPrivacyClass, QueryFacetInput, QueryFacetParser,
        MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE, MEMORY_FACET_SCHEMA_VERSION,
    };

    let space = "space:facet-adm";
    let owner_ref = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "lt-owner-1");
    let owner_ver = MemoryFacetOwnerVersion {
        owner_ref: owner_ref.clone(),
        owner_revision: 1,
        facet_index_revision: 1,
    };
    let facet_doc = MemoryFacetIndexDoc {
        schema_version: MEMORY_FACET_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        subject_ids: vec![space.to_string()],
        owner_ref: owner_ref.clone(),
        owner_revision: 1,
        facet_index_revision: 1,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        status: MemoryFacetStatus::Active,
        exact_facets: vec![
            MemoryFacet {
                facet_id: "facet:kind:fact".to_string(),
                namespace: MemoryFacetNamespace::Kind,
                value: MemoryFacetValue::Kind {
                    normalized: "fact".to_string(),
                },
                source_evidence_refs: Vec::new(),
                derived_from_exact_facet_id: None,
                expansion_rule_id: None,
            },
            MemoryFacet {
                facet_id: "facet:keyword:alpha".to_string(),
                namespace: MemoryFacetNamespace::Keyword,
                value: MemoryFacetValue::Keyword {
                    normalized: "alpha".to_string(),
                },
                source_evidence_refs: Vec::new(),
                derived_from_exact_facet_id: None,
                expansion_rule_id: None,
            },
        ],
        expanded_facets: Vec::new(),
        canonical_evidence_refs: Vec::new(),
        updated_at: 1_800_000_000,
    };
    let posting_keys = facet_doc.posting_keys_for_subject(space).unwrap();
    assert_eq!(posting_keys.len(), 2);
    let facet_key = scoped_memory_facet_owner_storage_key(space, space, &owner_ref).unwrap();
    let manifest_key = memory_facet_manifest_key(space, space).unwrap();
    let manifest = MemoryFacetIndexManifest {
        schema_version: MEMORY_FACET_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        subject_id: space.to_string(),
        owner_doc_count: 1,
        posting_doc_count: posting_keys.len(),
        revision: 1,
        owner_versions: vec![owner_ver.clone()],
        posting_revisions: posting_keys
            .iter()
            .map(|k| MemoryFacetPostingRevision {
                posting_key: k.clone(),
                revision: 1,
            })
            .collect(),
    };
    let postings: Vec<MemoryFacetPostingDoc> = posting_keys
        .iter()
        .map(|k| MemoryFacetPostingDoc {
            schema_version: MEMORY_FACET_SCHEMA_VERSION,
            memory_space_id: space.to_string(),
            subject_id: space.to_string(),
            posting_key: k.clone(),
            revision: 1,
            owner_versions: vec![owner_ver.clone()],
        })
        .collect();

    let make_valid_snapshot = || {
        let mut snap = crate::storage::types::StoreSnapshot {
            schema_id: crate::storage::schema::STORE_SCHEMA_ID.to_string(),
            schema_version: crate::storage::schema::STORE_SCHEMA_VERSION,
            ..Default::default()
        };
        snap.json
            .entry(MEMORY_FACET_INDEX_NAMESPACE.to_string())
            .or_default()
            .insert(facet_key.clone(), serde_json::to_value(&facet_doc).unwrap());
        let pmap = snap
            .json
            .entry(MEMORY_FACET_POSTING_NAMESPACE.to_string())
            .or_default();
        pmap.insert(
            manifest_key.clone(),
            serde_json::to_value(&manifest).unwrap(),
        );
        for doc in &postings {
            pmap.insert(doc.posting_key.clone(), serde_json::to_value(doc).unwrap());
        }
        snap
    };

    let p = open_mem();
    // Positive control: valid exact closure imports cleanly.
    p.import_store_snapshot(&make_valid_snapshot()).unwrap();

    // Negative (a): missing manifest for active facet doc must fail closed.
    let mut missing_manifest = make_valid_snapshot();
    missing_manifest
        .json
        .get_mut(MEMORY_FACET_POSTING_NAMESPACE)
        .unwrap()
        .remove(&manifest_key);
    assert!(p.import_store_snapshot(&missing_manifest).is_err());

    // Negative (b): extra orphan posting doc not in manifest must fail closed.
    let mut orphan_posting = make_valid_snapshot();
    let extra_facet = QueryFacetParser::parse(QueryFacetInput::Kind(LongTermMemoryKind::Project))
        .facets
        .pop()
        .unwrap();
    let extra_key = memory_facet_posting_key(space, space, &extra_facet).unwrap();
    let extra_doc = MemoryFacetPostingDoc {
        schema_version: MEMORY_FACET_SCHEMA_VERSION,
        memory_space_id: space.to_string(),
        subject_id: space.to_string(),
        posting_key: extra_key.clone(),
        revision: 1,
        owner_versions: Vec::new(),
    };
    orphan_posting
        .json
        .get_mut(MEMORY_FACET_POSTING_NAMESPACE)
        .unwrap()
        .insert(extra_key, serde_json::to_value(&extra_doc).unwrap());
    assert!(p.import_store_snapshot(&orphan_posting).is_err());

    // Negative (c): tampered posting owner_versions with matching revision must fail closed.
    let mut tampered = make_valid_snapshot();
    let mut bad_posting = postings[0].clone();
    bad_posting.owner_versions = vec![MemoryFacetOwnerVersion {
        owner_ref: GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, "lt-ghost"),
        owner_revision: 99,
        facet_index_revision: 1,
    }];
    tampered
        .json
        .get_mut(MEMORY_FACET_POSTING_NAMESPACE)
        .unwrap()
        .insert(
            bad_posting.posting_key.clone(),
            serde_json::to_value(&bad_posting).unwrap(),
        );
    assert!(p.import_store_snapshot(&tampered).is_err());

    // Negative (d): coordinated removal of 1 derived posting from BOTH manifest and postings map must fail closed.
    let mut coordinated_drop = make_valid_snapshot();
    let dropped_key = postings[1].posting_key.clone();
    let mut reduced_manifest = manifest.clone();
    reduced_manifest
        .posting_revisions
        .retain(|r| r.posting_key != dropped_key);
    reduced_manifest.posting_doc_count = reduced_manifest.posting_revisions.len();
    let pmap = coordinated_drop
        .json
        .get_mut(MEMORY_FACET_POSTING_NAMESPACE)
        .unwrap();
    pmap.remove(&dropped_key);
    pmap.insert(
        manifest_key.clone(),
        serde_json::to_value(&reduced_manifest).unwrap(),
    );
    assert!(p.import_store_snapshot(&coordinated_drop).is_err());

    // Positive (e): active facet doc with zero derived postings and NO manifest imports cleanly.
    let mut zero_posting_doc = facet_doc.clone();
    zero_posting_doc.exact_facets.clear();
    let mut zero_posting_snap = crate::storage::types::StoreSnapshot {
        schema_id: crate::storage::schema::STORE_SCHEMA_ID.to_string(),
        schema_version: crate::storage::schema::STORE_SCHEMA_VERSION,
        ..Default::default()
    };
    zero_posting_snap
        .json
        .entry(MEMORY_FACET_INDEX_NAMESPACE.to_string())
        .or_default()
        .insert(facet_key, serde_json::to_value(&zero_posting_doc).unwrap());
    p.import_store_snapshot(&zero_posting_snap).unwrap();
}
