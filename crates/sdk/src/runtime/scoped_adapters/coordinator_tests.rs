//! Stage S-3a-1b unit and SQLite WAL / DeleteStrict integration tests covering:
//! - `OverlayStorageBackend` & `ScopedStoragePlatform::with_atomic_write`
//! - `facet_planner`, `graph_closure`, & `graph_factual_planner` wired into `SdkTranscriptLifecycleHooks`
//! - `GovernedCommitCoordinator`, `commit_validators`, & `evidence_validators`
//! - `SdkDomainMaintenanceHook` (online/offline SQLite verify, derived repair, compaction,
//!   and authoritative fault detection across all domains)

use std::collections::BTreeMap;
use std::sync::Arc;

use bm_core::memory::{
    build_governed_evidence_document_facet_index_doc, build_long_term_memory_facet_index_doc,
    build_memory_graph_persistence_plan, canonical_recall_evidence_group,
    governed_evidence_document_content_digest, governed_evidence_source_ref_from_document,
    governed_memory_recall_candidate_id, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    memory_facet_manifest_key, memory_graph_scope_manifest_key,
    plan_governed_evidence_document_upsert, plan_long_term_memory_upsert,
    plan_subject_soul_generation_layer_delta_v1, plan_subject_soul_provision_v1,
    plan_temporal_memory_graph_write, scoped_long_term_control_storage_key,
    scoped_memory_facet_owner_storage_key, CanonicalTurnDelta, ControlEffectRef, ConversationKey,
    ConversationScope, ConversationTranscriptStore, EvidenceBacklink, EvidenceDocumentScope,
    GovernedEvidenceDocument, GovernedEvidenceDocumentChunk, GovernedEvidenceDocumentDraft,
    GovernedEvidenceDocumentPlan, GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, GovernedOwnerTermination,
    GovernedOwnerTransition, IngressKind, LongTermControlOperation, LongTermInvalidationReasonCode,
    LongTermMemoryControlAuditEvent, LongTermMemoryControlRevision,
    LongTermMemoryControlRevisionIntent, LongTermMemoryDraft, LongTermMemoryEntryPlan,
    LongTermMemoryHeadManifest, LongTermMemoryKind, LongTermMemoryProvenance,
    LongTermMemoryRetainedRevisionDigest, LongTermMemoryVersionHeadBinding,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest, LongTermTransitionBasis,
    MemoryEvidenceAuthority, MemoryGraphEdge, MemoryGraphEdgeKind, MemoryGraphNode,
    MemoryGraphNodeKind, MemoryGraphOwnerBinding, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    MemoryPrivacyClass, MemorySubjectVisibilityPolicy, MemoryTurnDeliveryStatus,
    MemoryTurnProtocol, MemoryTurnSource, PrivateFactScope, SubjectDescriptor, SubjectRegistry,
    SubjectScopedRuntime, SubjectSoulExpectedStateV1, SubjectSoulFoundingCharterSeedV1,
    SubjectSoulGenerationLayerAuthorityV1, SubjectSoulGenerationLayerBasisV1,
    SubjectSoulGenerationLayerDeltaPlanV1, SubjectSoulGenerationLayerIntentV1,
    SubjectSoulGenerationLayerKindV1, SubjectSoulGenerationLayerMutationV1,
    SubjectSoulManifestAddressV1, SubjectSoulOwnedDocumentV1, SubjectSoulOwnerV1,
    SubjectSoulProvisionIntentV1, SubjectSoulProvisionPlanV1, SubjectSoulReadOutcomeV1,
    SubjectSoulReadRequestV1, SubjectSoulReadSelectorV1, SubjectSoulReadViewV1,
    SubjectSoulRevisionAddressBindingsV1, SubjectSoulScopeManifestV1, SubjectSoulSourceRefV1,
    SubjectSoulVerifiedSnapshotV1, TemporalValidity, TranscriptAppendIntent,
    TranscriptAssistantMessage, TranscriptEvidenceRef, TranscriptInputMessage,
    TranscriptLifecycleRequest, TranscriptLifecycleTransition, TranscriptReplayView,
    TranscriptTurnRecord, LONG_TERM_CONTROL_AUDIT_NAMESPACE, LONG_TERM_CONTROL_REVISION_NAMESPACE,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION, MEMORY_FACET_INDEX_NAMESPACE,
    MEMORY_FACET_POSTING_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::runtime::{
    RuntimeLifecycleEffect, RuntimeLifecycleEngine, RuntimeLifecycleEvent,
    RuntimeLifecycleEventKind, RuntimeLifecycleModeInput, RuntimeLifecycleOperation,
    RuntimeLifecycleReport, RuntimeLifecycleTrigger,
};
use bm_core::ErrorClass;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::runtime::recall_store::manifests::{
    control_plane_scope_manifest_key, ControlPlaneScopeManifest, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use crate::runtime::recall_store::verify::RecallDomainVerifier;
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::keys::{
    soul_layer_key, subject_soul_revision_material_key, subject_soul_scope_key,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::subject_authority_store::SubjectAuthorityStore;
use crate::storage::backend::DomainMaintenanceHook;
use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::COMPACTION_CHECKPOINT_NAMESPACE;
use crate::storage::transcript_index::{CatalogWindowQuery, MessageIndexWindowQuery};
use crate::storage::types::{
    IdempotencySpec, Mutation, Precondition, StoreEventScope, WriteBatch, WritePrivilege,
};

use super::facet_planner::plan_governed_owner_facet_index_changes_in_snapshot;
use super::governed_commit::{GovernedCommitOutcome, GovernedMutationPlan, GovernedOperationSpec};
use super::graph_closure::temporal_memory_graph_plan_mutations;
use super::{
    current_unix_secs, materialize_runtime_lifecycle_store_event, RuntimeLifecycleStoreBinding,
    ScopedStoragePlatform,
};

fn host_profile() -> bm_core::feature_gate::ProfileId {
    crate::runtime::test_host_profile()
}

fn sha256_prefixed(label: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(label.as_bytes()))
}

fn open_in_memory_platform(space: &str, subject: &str) -> ScopedStoragePlatform {
    let cfg = StoreBackendConfig::in_memory(host_profile())
        .unwrap()
        .with_event_scope(
            StoreEventScope::new("agent-a", "owner-a", "cli", "chat-1")
                .with_memory_space(space)
                .with_subject(subject),
        );
    ScopedStoragePlatform::open(cfg).unwrap()
}

fn append_evidence_graph_closure(
    p: &ScopedStoragePlatform,
    space: &str,
    subject: &str,
    doc: Option<&GovernedEvidenceDocument>,
    plan: &mut GovernedMutationPlan,
) {
    let manifest_key = memory_graph_scope_manifest_key(space, subject);
    let previous = p
        .storage()
        .with_snapshot(|snap| {
            let Some(raw) = snap.get_json(MEMORY_GRAPH_MANIFEST_NAMESPACE, &manifest_key)? else {
                return Ok(None);
            };
            let manifest: bm_core::memory::MemoryGraphScopeManifest =
                serde_json::from_value(raw).unwrap();
            let closure = super::graph_closure::load_memory_graph_closure_in_snapshot(
                snap,
                &manifest,
                &manifest.recall_indexes,
                None,
            )
            .unwrap();
            Ok(Some(closure))
        })
        .unwrap();
    plan.preconditions.extend(
        super::graph_closure::memory_graph_closure_preconditions(previous.as_ref(), space, subject)
            .unwrap(),
    );
    let Some(doc) = doc else {
        if let Some(prev) = previous.as_ref() {
            plan.mutations
                .extend(super::graph_closure::memory_graph_closure_delete_mutations(
                    prev,
                ));
        }
        return;
    };
    let generation = previous
        .as_ref()
        .map_or(1, |c| c.manifest.manifest_generation + 1);
    let node = MemoryGraphNode {
        node_id: format!("node-{}", doc.document_id),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: format!("Evidence {}", doc.document_id),
        evidence_refs: vec![format!("ev:{}", doc.document_id)],
    };
    let backlink = EvidenceBacklink {
        source_kind: "evidence".into(),
        source_id: format!("ev:{}", doc.document_id),
        fingerprint: doc.content_digest.clone(),
    };
    let persistence = build_memory_graph_persistence_plan(
        space,
        subject,
        generation,
        vec![node.clone()],
        vec![],
        vec![backlink.clone()],
        vec![MemoryGraphOwnerBinding {
            node_id: node.node_id.clone(),
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                doc.document_id.clone(),
            ),
            owner_revision: doc.owner_revision,
            visible: true,
        }],
    );
    assert!(persistence.accepted, "{:?}", persistence.failures);
    let write_plan = bm_core::memory::MemoryGraphWritePlan {
        nodes: vec![node],
        backlinks: vec![backlink],
        ..Default::default()
    };
    let planned =
        temporal_memory_graph_plan_mutations(&write_plan, &persistence, previous.as_ref()).unwrap();
    plan.mutations.extend(planned.mutations);
}

fn sample_turn_intent(
    space: &str,
    subject: &str,
    channel: &str,
    conv: &str,
    turn_id: &str,
    seq: u64,
    text: &str,
    ts: u64,
) -> TranscriptAppendIntent {
    let key = ConversationKey::new(space, channel, conv).unwrap();
    let delta = CanonicalTurnDelta {
        turn_id: turn_id.to_string(),
        subject: subject.to_string(),
        conversation: ConversationScope {
            channel: channel.to_string(),
            chat_id: conv.to_string(),
            conversation_id: Some(conv.to_string()),
        },
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: channel.to_string(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        input_messages: vec![TranscriptInputMessage::user(text).with_observed_at(ts)],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant(format!("reply:{text}")).with_observed_at(ts + 1),
        )],
        tool_observations: Vec::new(),
        external_content_used: false,
        actor: None,
        candidate_ids: Vec::new(),
    };
    let mut record =
        TranscriptTurnRecord::from_delta(&key, seq, &delta, Vec::new(), ts + 1).unwrap();
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "TestSubject"))
        .unwrap();
    let mut rt = SubjectScopedRuntime::single_agent_default(space, "agent-a", None).unwrap();
    rt.memory_space_id = space.into();
    rt.mounted_subject_id = subject.into();
    rt.actor_subject_id = subject.into();
    record.source_scope = Some(Box::new(PrivateFactScope::resolve(&reg, &rt).unwrap()));
    TranscriptAppendIntent {
        record,
        conversation_alias: None,
    }
}

fn make_op_identity(
    space: &str,
    subject: &str,
    kind: MemoryMutationOperationKind,
    op_id: &str,
) -> MemoryMutationOperationIdentity {
    MemoryMutationOperationIdentity::new(op_id, space, subject, subject, kind).unwrap()
}

fn make_receipt(
    identity: &MemoryMutationOperationIdentity,
    intent_label: &str,
    tx_label: &str,
    now: u64,
) -> (String, MemoryMutationReceipt) {
    let intent_digest = sha256_prefixed(intent_label);
    let receipt = MemoryMutationReceipt::new(
        identity.clone(),
        intent_digest.clone(),
        sha256_prefixed(&format!("plan:{tx_label}")),
        sha256_prefixed(tx_label),
        MemoryMutationEffect::Changed,
        1,
        now,
    )
    .unwrap();
    (intent_digest, receipt)
}

fn make_maintain_lifecycle_event(
    operation: &str,
    transaction_id: &str,
    now: u64,
) -> crate::storage::types::MemoryStoreEvent {
    let mode_input = RuntimeLifecycleModeInput {
        profile: host_profile(),
        ..RuntimeLifecycleModeInput::default()
    };
    let admission = RuntimeLifecycleEngine.admit(
        RuntimeLifecycleOperation::Maintain,
        RuntimeLifecycleTrigger::SdkCall,
        mode_input,
    );
    let report =
        RuntimeLifecycleReport::from_admission(admission, now).finish_success(now, true, "ok");
    let lc_event = RuntimeLifecycleEvent::from_report(
        RuntimeLifecycleEventKind::RuntimeLifecycle,
        RuntimeLifecycleEffect::RunMaintenance,
        &report,
        now,
    );
    materialize_runtime_lifecycle_store_event(
        &lc_event,
        RuntimeLifecycleStoreBinding::Transaction {
            operation,
            transaction_id,
        },
    )
    .unwrap()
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
        body: "Pour-over recipe notes observed during test".to_string(),
    }];
    let body = "Pour-over recipe notes observed during test".to_string();
    let source_locator = format!("notes/{doc_id}.md");
    let canonical_evidence_group = canonical_recall_evidence_group("group-s3a1b");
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

fn verify_all_domains(platform: &ScopedStoragePlatform) -> Vec<String> {
    let hook = platform.domain_maintenance_hook();
    platform
        .storage()
        .with_snapshot(|snap| hook.verify_domain(snap))
        .unwrap()
        .into_iter()
        .map(|f| format!("{}:{:?}:derived={}", f.stage, f.namespace, f.derived_index))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn seed_lt_fact_with_facet(
    platform: &ScopedStoragePlatform,
    space: &str,
    topic: &str,
    content: &str,
    turn: &TranscriptTurnRecord,
    now: u64,
    existing_bindings: &mut Vec<LongTermMemoryVersionHeadBinding>,
    scope_rev: u64,
) -> (
    bm_core::memory::LongTermMemoryEntry,
    LongTermMemoryVersionMaterial,
) {
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: topic.into(),
        content: content.into(),
        keywords: vec![topic.into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some(turn.key.conversation_id.clone()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::Private(
            turn.source_scope.clone().unwrap(),
        ),
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec!["synthetic:seed".into()],
        canonical_entities: Vec::new(),
        evidence_count: Some(1),
        observed_at: Some(now),
        source_revision: Some(1),
        governed_evidence_refs: Vec::new(),
    };
    let mut entry = match plan_long_term_memory_upsert(None, &draft, now, None) {
        LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("expected Created/Updated LT entry, got {other:?}"),
    };
    let ev_ref = TranscriptEvidenceRef::from_turn(turn);
    entry.supporting_citations = vec![ev_ref.display_citation()];
    entry.transcript_sources.push(ev_ref);

    let material = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry,
        now,
        None,
        Vec::new(),
    )
    .unwrap();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: material.owner_ref.clone(),
        current_revision: material.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: material.owner_revision,
            content_digest: material.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let head_key = long_term_version_head_key(space, space, &head.owner_ref).unwrap();
    let mat_key = long_term_version_material_key(space, space, &head.owner_ref, 1).unwrap();
    let scope_key = long_term_version_scope_manifest_key(space, space).unwrap();
    existing_bindings.push(LongTermMemoryVersionHeadBinding::from_head(&head).unwrap());
    let manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
        space,
        space,
        scope_rev,
        existing_bindings.clone(),
        Vec::new(),
    )
    .unwrap();

    let facet_doc =
        build_long_term_memory_facet_index_doc(&entry, space, vec![space.into()], 1).unwrap();
    let mut facet_changes = BTreeMap::new();
    facet_changes.insert(head.owner_ref.clone(), Some(Box::new(facet_doc)));
    let facet_plan = platform
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, space, facet_changes, space)
        })
        .unwrap();

    let mut plan = GovernedMutationPlan::new(
        format!("seed-lt-{}", entry.id),
        "test.seed_long_term",
        platform.event_scope().clone(),
    );
    plan.preconditions = facet_plan.preconditions;
    plan.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
        key: head_key,
        value: serde_json::to_value(&head).unwrap(),
    });
    plan.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
        key: mat_key,
        value: serde_json::to_value(&material).unwrap(),
    });
    plan.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
        key: scope_key,
        value: serde_json::to_value(&manifest).unwrap(),
    });
    plan.mutations.extend(facet_plan.mutations);
    platform.commit_governed_mutation_plan(plan).unwrap();
    (entry, material)
}

#[test]
fn overlay_multi_commit_read_your_own_writes_rollback_and_readonly_noop() {
    let p = open_in_memory_platform("space-ov", "subject:ov");
    let now = current_unix_secs().max(1_700_000_000);
    let initial_gen = p.storage().with_snapshot(|s| s.generation()).unwrap();

    // 1. Read-only closure does NOT commit or bump generation.
    let ro_gen = p
        .with_atomic_write("readonly_check", |writer| {
            writer.storage().with_snapshot(|s| s.generation())
        })
        .unwrap();
    assert_eq!(ro_gen, initial_gen);
    assert_eq!(
        p.storage().with_snapshot(|s| s.generation()).unwrap(),
        initial_gen
    );

    // 2. Failing closure rolls back all staged commits (zero base mutations).
    let err = p
        .with_atomic_write::<()>("rollback_check", |writer| {
            writer.json_put("execution_state", "k-temp", &json!({"v": 1}))?;
            writer.blob_put("skills", "b-temp", b"transient")?;
            assert!(writer
                .storage()
                .get_json("execution_state", "k-temp")?
                .is_some());
            assert_eq!(
                writer.storage().get_blob("skills", "b-temp")?,
                Some(b"transient".to_vec())
            );
            Err(bm_core::Error::invalid_input("rollback_check", "abort"))
        })
        .unwrap_err();
    assert!(err.to_string().contains("abort"));
    assert!(p
        .storage()
        .get_json("execution_state", "k-temp")
        .unwrap()
        .is_none());
    assert!(p.storage().get_blob("skills", "b-temp").unwrap().is_none());
    assert_eq!(
        p.storage().with_snapshot(|s| s.generation()).unwrap(),
        initial_gen
    );

    // 3. Multi-commit closure sees JSON, blob, catalog window, and message index window,
    //    and flushes in ONE atomic generation increment.
    let intent = sample_turn_intent(
        "space-ov",
        "subject:ov",
        "cli",
        "conv-ov",
        "turn-ov-1",
        1,
        "overlay espresso note",
        now,
    );
    p.with_atomic_write("multi_commit", |writer| {
        writer.json_put("execution_state", "k1", &json!({"step": 1}))?;
        writer.json_put("execution_state", "k2", &json!({"step": 2}))?;
        writer.blob_put("skills", "b1", b"blob-alpha")?;
        assert!(writer.json_delete("execution_state", "k1")?);
        assert!(writer
            .storage()
            .get_json("execution_state", "k1")?
            .is_none());
        assert_eq!(
            writer.storage().get_json("execution_state", "k2")?,
            Some(json!({"step": 2}))
        );
        ConversationTranscriptStore::append_turn_intent(&writer, &intent)?;

        // Verify catalog window and message index window inside overlay read-your-own-writes.
        let (catalog_hits, msg_hits) = writer.storage().with_snapshot(|snap| {
            let cat = snap.query_catalog_window(&CatalogWindowQuery {
                space: "space-ov",
                subject: "subject:ov",
                channel: None,
                conversation: None,
                view: TranscriptReplayView::HostUi,
                include_archived: true,
                after: None,
                limit: 10,
            })?;
            let msgs = snap.query_message_index_window(&MessageIndexWindowQuery {
                space: "space-ov",
                subject: "subject:ov",
                channel: Some("cli"),
                conversation: Some("conv-ov"),
                range: None,
                include_archived: true,
                terms: &[],
                after_observed_at: None,
                after_key: None,
                limit: 10,
            })?;
            Ok((cat, msgs))
        })?;
        assert_eq!(catalog_hits.len(), 1);
        assert!(!msg_hits.is_empty());
        Ok(())
    })
    .unwrap();

    assert_eq!(
        p.storage().with_snapshot(|s| s.generation()).unwrap(),
        initial_gen + 1
    );
    assert!(p
        .storage()
        .get_json("execution_state", "k1")
        .unwrap()
        .is_none());
    assert_eq!(
        p.storage().get_json("execution_state", "k2").unwrap(),
        Some(json!({"step": 2}))
    );
    assert_eq!(
        p.storage().get_blob("skills", "b1").unwrap(),
        Some(b"blob-alpha".to_vec())
    );
    assert!(verify_all_domains(&p).is_empty());
}

#[test]
fn overlay_multi_receipt_idempotency_intra_overlay_replay_and_fences() {
    let p = open_in_memory_platform("space-idem", "subject:idem");
    let now = current_unix_secs().max(1_700_000_000);
    let id1 = make_op_identity(
        "space-idem",
        "subject:idem",
        MemoryMutationOperationKind::Write,
        "op-batch-1",
    );
    let id2 = make_op_identity(
        "space-idem",
        "subject:idem",
        MemoryMutationOperationKind::Write,
        "op-batch-2",
    );
    let (d1, r1) = make_receipt(&id1, "intent-1", "tx-1", now);
    let (d2, r2) = make_receipt(&id2, "intent-2", "tx-2", now);

    p.with_atomic_write("multi_receipt", |writer| {
        let rep1 = writer.storage().commit(
            WriteBatch::new("inner-1")
                .with_mutation(Mutation::PutJson {
                    namespace: "execution_state".into(),
                    key: "r1".into(),
                    value: json!({"ok": 1}),
                })
                .with_idempotency(IdempotencySpec {
                    receipt_storage_key: id1.storage_key(),
                    intent_digest: d1.clone(),
                    receipt: r1.clone(),
                    quota: None,
                    max_receipts: Some(16),
                }),
        )?;
        assert!(rep1.replayed_receipt.is_none());

        // Intra-overlay replay of receipt 1 returns Replayed without double-mutating.
        let rep1_replay = writer.storage().commit(
            WriteBatch::new("inner-1-replay")
                .with_mutation(Mutation::PutJson {
                    namespace: "execution_state".into(),
                    key: "r1".into(),
                    value: json!({"ok": 999}),
                })
                .with_idempotency(IdempotencySpec {
                    receipt_storage_key: id1.storage_key(),
                    intent_digest: d1.clone(),
                    receipt: r1.clone(),
                    quota: None,
                    max_receipts: Some(16),
                }),
        )?;
        assert_eq!(rep1_replay.replayed_receipt.as_ref(), Some(&r1));
        assert_eq!(
            writer.storage().get_json("execution_state", "r1")?,
            Some(json!({"ok": 1}))
        );

        // Second distinct receipt in the same overlay succeeds and persists alongside first.
        let rep2 = writer.storage().commit(
            WriteBatch::new("inner-2")
                .with_mutation(Mutation::PutJson {
                    namespace: "execution_state".into(),
                    key: "r2".into(),
                    value: json!({"ok": 2}),
                })
                .with_idempotency(IdempotencySpec {
                    receipt_storage_key: id2.storage_key(),
                    intent_digest: d2.clone(),
                    receipt: r2.clone(),
                    quota: None,
                    max_receipts: Some(16),
                }),
        )?;
        assert!(rep2.replayed_receipt.is_none());

        // Verify SQLite maintenance operations fail closed inside overlay.
        assert!(writer.verify_sqlite().is_err());
        assert!(writer.repair_sqlite().is_err());
        Ok(())
    })
    .unwrap();

    assert!(p
        .storage()
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &id1.storage_key())
        .unwrap()
        .is_some());
    assert!(p
        .storage()
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &id2.storage_key())
        .unwrap()
        .is_some());

    // Incompatible orthogonal privileged scopes fail closed inside overlay.
    let priv_err = p
        .with_atomic_write::<()>("priv_conflict", |writer| {
            writer.storage().commit(
                WriteBatch::new("priv-soul")
                    .with_privilege(WritePrivilege::SoulGovernance)
                    .with_mutation(Mutation::PutJson {
                        namespace: "execution_state".into(),
                        key: "p1".into(),
                        value: json!({"a": 1}),
                    }),
            )?;
            writer.storage().commit(
                WriteBatch::new("priv-rel")
                    .with_privilege(WritePrivilege::RelationshipGovernance)
                    .with_mutation(Mutation::PutJson {
                        namespace: "execution_state".into(),
                        key: "p2".into(),
                        value: json!({"a": 2}),
                    }),
            )?;
            Ok(())
        })
        .unwrap_err();
    assert!(priv_err
        .to_string()
        .contains("incompatible_overlay_privilege_scopes"));

    // Concurrent outer generation bump fails flush with ErrorClass::Conflict.
    let outer = p.storage().clone();
    let conflict = p
        .with_atomic_write::<()>("concurrent_writer", |writer| {
            writer.json_put("execution_state", "overlay-write", &json!({"v": 1}))?;
            outer.commit(WriteBatch::new("interleaved-outer").with_mutation(
                Mutation::PutJson {
                    namespace: "execution_state".into(),
                    key: "other".into(),
                    value: json!({"v": 2}),
                },
            ))?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(conflict.class(), Some(ErrorClass::Conflict));
    assert!(p
        .storage()
        .get_json("execution_state", "overlay-write")
        .unwrap()
        .is_none());
}

#[test]
fn transcript_delete_raw_atomically_prunes_and_updates_facet_and_memory_graph_clean() {
    let space = "space-graph-w";
    let subject = "subject:gw";
    let p = open_in_memory_platform(space, subject);
    let now = current_unix_secs().max(1_700_000_000);
    let key = ConversationKey::new(space, "cli", "conv-gw").unwrap();

    // Seed two settled turns and two LongTerm facts citing them.
    let i1 = sample_turn_intent(
        space,
        subject,
        "cli",
        "conv-gw",
        "turn-gw-1",
        1,
        "alpha fact",
        now,
    );
    let i2 = sample_turn_intent(
        space,
        subject,
        "cli",
        "conv-gw",
        "turn-gw-2",
        2,
        "beta fact",
        now + 10,
    );
    ConversationTranscriptStore::append_turn_intent(&p, &i1).unwrap();
    ConversationTranscriptStore::append_turn_intent(&p, &i2).unwrap();

    let mut bindings = Vec::new();
    let (e1, _) = seed_lt_fact_with_facet(
        &p,
        space,
        "coffee",
        "Alice prefers pour-over coffee.",
        &i1.record,
        now,
        &mut bindings,
        1,
    );
    let (e2, _) = seed_lt_fact_with_facet(
        &p,
        space,
        "schedule",
        "Alice schedules reviews on Tuesdays.",
        &i2.record,
        now + 10,
        &mut bindings,
        2,
    );

    // Seed persistent Memory Graph with 2 nodes, 1 edge, 2 backlinks citing turn-gw-1 & turn-gw-2.
    let cit1 = e1.supporting_citations[0].clone();
    let cit2 = e2.supporting_citations[0].clone();
    let owner1 = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, e1.id.clone());
    let owner2 = GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, e2.id.clone());
    let node1 = MemoryGraphNode {
        node_id: governed_memory_recall_candidate_id(&owner1),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "pour-over coffee".into(),
        evidence_refs: vec![cit1.clone()],
    };
    let node2 = MemoryGraphNode {
        node_id: governed_memory_recall_candidate_id(&owner2),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "tuesday reviews".into(),
        evidence_refs: vec![cit2.clone()],
    };
    let edge = MemoryGraphEdge {
        edge_id: "edge:1-2".into(),
        from_node_id: node1.node_id.clone(),
        to_node_id: node2.node_id.clone(),
        kind: MemoryGraphEdgeKind::RelatesTo,
        validity: TemporalValidity {
            valid_from: now + 10,
            valid_until: None,
            observed_at: now + 10,
            superseded_by: None,
        },
        evidence_refs: vec![cit1.clone()],
    };
    let backlinks = vec![
        EvidenceBacklink {
            source_kind: "transcript_turn".into(),
            source_id: cit1,
            fingerprint: "fp:gw-1".into(),
        },
        EvidenceBacklink {
            source_kind: "transcript_turn".into(),
            source_id: cit2,
            fingerprint: "fp:gw-2".into(),
        },
    ];
    let graph_plan = plan_temporal_memory_graph_write(
        "seed.graph",
        vec![node1.clone(), node2.clone()],
        vec![edge],
        backlinks,
    );
    assert!(graph_plan.accepted, "{:?}", graph_plan.gate_failures);
    let owner_bindings = vec![
        MemoryGraphOwnerBinding {
            node_id: node1.node_id.clone(),
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::LongTerm,
                e1.id.clone(),
            ),
            owner_revision: 1,
            visible: true,
        },
        MemoryGraphOwnerBinding {
            node_id: node2.node_id.clone(),
            owner_ref: GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::LongTerm,
                e2.id.clone(),
            ),
            owner_revision: 1,
            visible: true,
        },
    ];
    let persistence = build_memory_graph_persistence_plan(
        space,
        subject,
        1,
        graph_plan.nodes.clone(),
        graph_plan.edges.clone(),
        graph_plan.backlinks.clone(),
        owner_bindings,
    );
    assert!(persistence.accepted, "{:?}", persistence.failures);
    let planned = temporal_memory_graph_plan_mutations(&graph_plan, &persistence, None).unwrap();
    let mut seed_graph_batch = WriteBatch::new("seed-graph");
    seed_graph_batch.mutations.extend(planned.mutations);
    p.storage().commit(seed_graph_batch).unwrap();
    assert_eq!(verify_all_domains(&p), Vec::<String>::new());

    // 1. DeleteRaw turn-gw-1 -> facet for e1 pruned, node1 & edge pruned, node2 survives!
    ConversationTranscriptStore::apply_lifecycle_request(
        &p,
        subject,
        &TranscriptLifecycleRequest {
            key: key.clone(),
            turn_id: Some("turn-gw-1".into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "erase_1".into(),
            requested_by: subject.into(),
            requested_at: now + 20,
        },
    )
    .unwrap();

    let f1_key = scoped_memory_facet_owner_storage_key(
        space,
        space,
        &GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, e1.id.clone()),
    )
    .unwrap();
    let f2_key = scoped_memory_facet_owner_storage_key(
        space,
        space,
        &GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, e2.id.clone()),
    )
    .unwrap();
    assert!(p
        .storage()
        .get_json(MEMORY_FACET_INDEX_NAMESPACE, &f1_key)
        .unwrap()
        .is_none());
    assert!(p
        .storage()
        .get_json(MEMORY_FACET_INDEX_NAMESPACE, &f2_key)
        .unwrap()
        .is_some());
    let gm_key = memory_graph_scope_manifest_key(space, subject);
    let gm_after_1: bm_core::memory::MemoryGraphScopeManifest = serde_json::from_value(
        p.storage()
            .get_json(MEMORY_GRAPH_MANIFEST_NAMESPACE, &gm_key)
            .unwrap()
            .expect("surviving node2 graph manifest"),
    )
    .unwrap();
    assert_eq!(gm_after_1.manifest_generation, 2);
    assert_eq!(gm_after_1.node_memberships.len(), 1);
    assert!(gm_after_1.edge_memberships.is_empty());
    assert_eq!(verify_all_domains(&p), Vec::<String>::new());

    // 2. DeleteRaw turn-gw-2 -> last facet & entire graph closure deleted cleanly!
    ConversationTranscriptStore::apply_lifecycle_request(
        &p,
        subject,
        &TranscriptLifecycleRequest {
            key,
            turn_id: Some("turn-gw-2".into()),
            transition: TranscriptLifecycleTransition::DeleteRaw,
            reason: "erase_2".into(),
            requested_by: subject.into(),
            requested_at: now + 30,
        },
    )
    .unwrap();
    assert!(p
        .storage()
        .get_json(MEMORY_FACET_INDEX_NAMESPACE, &f2_key)
        .unwrap()
        .is_none());
    let manifest_key = memory_facet_manifest_key(space, space).unwrap();
    assert!(p
        .storage()
        .get_json(MEMORY_FACET_POSTING_NAMESPACE, &manifest_key)
        .unwrap()
        .is_none());
    assert!(p
        .storage()
        .get_json(MEMORY_GRAPH_MANIFEST_NAMESPACE, &gm_key)
        .unwrap()
        .is_none());
    assert_eq!(verify_all_domains(&p), Vec::<String>::new());
}

#[test]
fn governed_commit_idempotency_control_plane_evidence_soul_withdrawal_and_guards() {
    let space = "space-gov";
    let subject = "subject:gov";
    let now = current_unix_secs().max(1_700_000_000);

    // Initialize SubjectAuthorityRoot with canonical Soul binding on subject:gov (incarnation 1).
    let mut reg = SubjectRegistry::empty(space);
    let desc = SubjectDescriptor::agent_persona(subject, "GovAgent");
    let soul_id = desc.soul_binding.as_ref().unwrap().soul_id.clone();
    reg.upsert_subject(desc).unwrap();
    let root = SubjectAuthorityStore::initial_subject_root(reg).unwrap();

    let p = open_in_memory_platform(space, subject)
        .with_subject_authority(Some(Arc::new(root.clone())));
    SubjectAuthorityStore::new(p.storage().clone())
        .bootstrap_authority(&root)
        .unwrap();
    let scope = p.event_scope().clone();

    // 1. Single-record idempotency: Committed -> Replayed -> Conflict.
    let op_id = make_op_identity(
        space,
        subject,
        MemoryMutationOperationKind::Write,
        "gov-op-1",
    );
    let tx_id = sha256_prefixed("gov-tx-1");
    let intent_a = sha256_prefixed("gov-intent-a");
    let mut plan = GovernedMutationPlan::new(tx_id.clone(), "test.gov_write", scope.clone());
    plan.mutations.push(Mutation::PutJson {
        namespace: "execution_state".into(),
        key: "gov-k1".into(),
        value: json!({"v": 1}),
    });
    plan.idempotency_operation = Some(GovernedOperationSpec {
        identity: op_id,
        intent_digest: intent_a,
        effect_plan_digest: None,
        transaction_id: tx_id,
        effect: MemoryMutationEffect::Changed,
        committed_at_unix_secs: now,
        business_result: None,
        quota: None,
        max_receipts: Some(32),
        changed_count_override: None,
    });

    let first_receipt = match p.commit_governed_mutation_plan(plan.clone()).unwrap() {
        GovernedCommitOutcome::Committed { receipt, .. } => receipt.expect("receipt"),
        GovernedCommitOutcome::Replayed { .. } => panic!("first commit must not replay"),
    };
    match p.commit_governed_mutation_plan(plan.clone()).unwrap() {
        GovernedCommitOutcome::Replayed { receipt } => assert_eq!(receipt, first_receipt),
        GovernedCommitOutcome::Committed { .. } => panic!("second commit must replay"),
    }
    let mut conflicting = plan.clone();
    conflicting
        .idempotency_operation
        .as_mut()
        .unwrap()
        .intent_digest = sha256_prefixed("gov-intent-b");
    let conflict_err = p.commit_governed_mutation_plan(conflicting).unwrap_err();
    assert_eq!(conflict_err.class(), Some(ErrorClass::Conflict));

    // Stale runtime budget rejected fail-closed.
    let mut stale_budget = p.runtime_budget_authority().current_report(now);
    stale_budget.resource_snapshot.stale = true;
    let mut stale_plan = GovernedMutationPlan::new("tx-stale", "test.stale", scope.clone());
    stale_plan.runtime_budget = Some(stale_budget);
    assert!(p.commit_governed_mutation_plan(stale_plan).is_err());

    // 2. Compaction checkpoint guard rejects non-ConversationCompaction operation.
    let mut bad_cp = GovernedMutationPlan::new("tx-cp-bad", "test.cp", scope.clone());
    bad_cp.mutations.push(Mutation::PutJson {
        namespace: COMPACTION_CHECKPOINT_NAMESPACE.into(),
        key: "cp-1".into(),
        value: json!({"bad": true}),
    });
    assert!(p.commit_governed_mutation_plan(bad_cp).is_err());

    // 3. Control-plane revision + audit closure auto-builds ControlPlaneScopeManifest.
    let t_intent = sample_turn_intent(
        space,
        subject,
        "cli",
        "conv-ctrl",
        "turn-ctrl-1",
        1,
        "ctrl turn",
        now,
    );
    ConversationTranscriptStore::append_turn_intent(&p, &t_intent).unwrap();
    let mut lt_bindings = Vec::new();
    let (lt_entry, lt_mat) = seed_lt_fact_with_facet(
        &p,
        space,
        "ctrl-topic",
        "Control plane test fact.",
        &t_intent.record,
        now,
        &mut lt_bindings,
        1,
    );
    let pred_ref = GovernedOwnerRevisionRef::try_new(
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, lt_entry.id.clone()),
        1,
    )
    .unwrap();
    let rev = LongTermMemoryControlRevision::bind(
        LongTermMemoryControlRevisionIntent {
            revision_id: "ctrl-rev-1".into(),
            memory_space_id: space.into(),
            factual_owner_id: space.into(),
            operation: LongTermControlOperation::Invalidate,
            basis: LongTermTransitionBasis::ExplicitControl,
            invalidation_reason_code: Some(LongTermInvalidationReasonCode::FactuallyIncorrect),
            transition: GovernedOwnerTransition {
                predecessor: pred_ref,
                terminated_at: now + 5,
                termination: GovernedOwnerTermination::Invalidated,
                successor: None,
            },
            governed_evidence_refs: Vec::new(),
            reason: "cleanup".into(),
            actor_subject_id: Some(subject.into()),
            created_at: now + 5,
        },
        &lt_mat,
        None,
    )
    .unwrap();
    let rev_key = scoped_long_term_control_storage_key(
        space,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        &rev.revision_id,
    )
    .unwrap();
    // Negative: revision without audit event is rejected.
    let mut missing_audit =
        GovernedMutationPlan::new("tx-ctrl-no-audit", "test.ctrl", scope.clone());
    missing_audit.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_CONTROL_REVISION_NAMESPACE.into(),
        key: rev_key.clone(),
        value: serde_json::to_value(&rev).unwrap(),
    });
    assert!(p.commit_governed_mutation_plan(missing_audit).is_err());

    // Positive: revision + matching audit event succeeds and auto-creates ControlPlaneScopeManifest.
    let audit = LongTermMemoryControlAuditEvent::new(
        "ctrl-audit-1",
        "tx-ctrl-ok",
        LongTermControlOperation::Invalidate,
        vec![ControlEffectRef::Revision {
            revision_id: rev.revision_id.clone(),
            factual_owner_id: space.into(),
            transition: rev.transition.clone(),
        }],
        "cleanup",
        space.into(),
        Some(subject.into()),
        space,
        now + 5,
    );
    let audit_key = scoped_long_term_control_storage_key(
        space,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
        &audit.event_id,
    )
    .unwrap();
    let mut valid_ctrl = GovernedMutationPlan::new("tx-ctrl-ok", "test.ctrl", scope.clone());
    valid_ctrl.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_CONTROL_REVISION_NAMESPACE.into(),
        key: rev_key,
        value: serde_json::to_value(&rev).unwrap(),
    });
    valid_ctrl.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_CONTROL_AUDIT_NAMESPACE.into(),
        key: audit_key,
        value: serde_json::to_value(&audit).unwrap(),
    });
    let err_missing_auth = p
        .commit_governed_mutation_plan(valid_ctrl.clone())
        .unwrap_err();
    assert!(err_missing_auth
        .to_string()
        .contains("explicit_long_term_control_authority_required"));
    let err_wrong_actor =
        super::extended_validators::LongTermControlRevisionAuthorizer::from_mutations(
            space,
            "subject:human:other",
            &valid_ctrl.mutations,
        )
        .unwrap_err();
    assert!(err_wrong_actor
        .to_string()
        .contains("revision_owner_mismatch"));
    valid_ctrl.long_term_control_authority = Some(
        super::extended_validators::LongTermControlRevisionAuthorizer::from_mutations(
            space,
            subject,
            &valid_ctrl.mutations,
        )
        .unwrap(),
    );
    p.commit_governed_mutation_plan(valid_ctrl).unwrap();
    let ctrl_manifest_key = control_plane_scope_manifest_key(space, space).unwrap();
    let ctrl_manifest: ControlPlaneScopeManifest = serde_json::from_value(
        p.storage()
            .get_json(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE, &ctrl_manifest_key)
            .unwrap()
            .expect("auto-derived control-plane manifest"),
    )
    .unwrap();
    assert_eq!(ctrl_manifest.entries.len(), 2);

    // 4. Governed evidence upsert -> Soul citing evidence -> Governed evidence delete triggers
    //    atomic Soul source withdrawal!
    let doc = sample_evidence_doc(space, subject, "ev-doc-1", now + 6);
    let source_ref = governed_evidence_source_ref_from_document(&doc).unwrap();
    let claim_binding =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &source_ref).unwrap();
    let claim_manifest =
        GovernedEvidenceSourceClaimManifest::build(space, subject, [claim_binding], 16).unwrap();

    // Negative: missing source_ref fails address closure.
    let mut bad_ev = GovernedMutationPlan::new("tx-ev-bad", "evidence.upsert", scope.clone());
    bad_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    assert!(p.commit_governed_mutation_plan(bad_ev).is_err());

    // Negative: missing lifecycle AppendEvent fails lifecycle closure.
    let mut no_lc = GovernedMutationPlan::new("tx-ev-nolc", "evidence.upsert", scope.clone());
    no_lc.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    no_lc.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
        key: source_ref.physical_key.clone(),
        value: serde_json::to_value(&source_ref).unwrap(),
    });
    no_lc.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: claim_manifest.physical_key.clone(),
        value: serde_json::to_value(&claim_manifest).unwrap(),
    });
    assert!(p.commit_governed_mutation_plan(no_lc).is_err());

    // Positive upsert with facet + bound RuntimeLifecycle AppendEvent.
    let facet_doc =
        build_governed_evidence_document_facet_index_doc(&doc, vec![subject.into()], 1).unwrap();
    let mut f_changes = BTreeMap::new();
    f_changes.insert(
        GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            doc.document_id.clone(),
        ),
        Some(Box::new(facet_doc)),
    );
    let f_plan = p
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, space, f_changes, subject)
        })
        .unwrap();
    let mut ok_ev = GovernedMutationPlan::new("tx-ev-ok", "evidence.upsert", scope.clone());
    ok_ev.preconditions = f_plan.preconditions;
    ok_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    ok_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
        key: source_ref.physical_key.clone(),
        value: serde_json::to_value(&source_ref).unwrap(),
    });
    ok_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: claim_manifest.physical_key.clone(),
        value: serde_json::to_value(&claim_manifest).unwrap(),
    });
    ok_ev.mutations.extend(f_plan.mutations);
    append_evidence_graph_closure(&p, space, subject, Some(&doc), &mut ok_ev);
    ok_ev
        .mutations
        .push(Mutation::AppendEvent(make_maintain_lifecycle_event(
            "evidence.upsert",
            "tx-ev-ok",
            now + 6,
        )));
    p.commit_governed_mutation_plan(ok_ev).unwrap();

    // Seed a live Subject Soul citing this evidence document in its SelfModel layer.
    let owner = SubjectSoulOwnerV1 {
        memory_space_id: space.into(),
        subject_id: subject.into(),
        soul_id: soul_id.clone(),
    };
    let budget = p.storage().runtime_budget(now + 7);
    let pristine = p
        .soul_store()
        .read_verified_subject_soul(
            space,
            &soul_id,
            &SubjectSoulReadRequestV1 {
                target_subject_id: subject.into(),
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
    let scope_key = subject_soul_scope_key(space, subject, &soul_id).unwrap();
    let mat1_key = subject_soul_revision_material_key(space, subject, &soul_id, 1, 1).unwrap();
    let SubjectSoulProvisionPlanV1::Commit {
        head: f_head,
        manifest: f_manifest,
        material: f_mat,
        core: f_core,
        core_document: f_core_doc,
        revision_ledger: f_ledger,
        revision_ledger_document: f_ledger_doc,
        ..
    } = plan_subject_soul_provision_v1(
        &owner,
        &SubjectSoulProvisionIntentV1::Founding {
            operation_id: "seed-gov-soul".into(),
            human_actor_subject_id: "subject:human:owner".into(),
            charter: Box::new(
                SubjectSoulFoundingCharterSeedV1 {
                    identity_anchor: Some("curious and careful".into()),
                    non_negotiables: vec!["Respect explicit consent.".into()],
                    boundary_doctrine: Some("Do not widen boundaries.".into()),
                    ..Default::default()
                }
                .canonicalize()
                .unwrap(),
            ),
            source_asserted_at: Some(now + 7),
        },
        &SubjectSoulExpectedStateV1::PristineAbsent,
        Some(&SubjectSoulRevisionAddressBindingsV1 {
            material: SubjectSoulManifestAddressV1 {
                namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                physical_key: mat1_key.clone(),
            },
            core: SubjectSoulManifestAddressV1 {
                namespace: "self_authored_core".into(),
                physical_key: scope_key.clone(),
            },
            revision_ledger: SubjectSoulManifestAddressV1 {
                namespace: "core_revision_ledger".into(),
                physical_key: scope_key.clone(),
            },
        }),
        now + 7,
    )
    .unwrap()
    else {
        panic!("expected Founding commit");
    };
    let founded = SubjectSoulVerifiedSnapshotV1 {
        head: *f_head,
        manifest: *f_manifest,
        current_material: Some(*f_mat.clone()),
        current_core: Some(*f_core),
        current_core_document: Some(*f_core_doc.clone()),
        current_revision_ledger: Some(*f_ledger),
        current_revision_ledger_document: Some(*f_ledger_doc.clone()),
    };
    let sm_ns = SubjectSoulGenerationLayerKindV1::SelfModel.canonical_namespace();
    let sm_key = soul_layer_key(&owner, sm_ns, "current").unwrap();
    let sm_doc = SubjectSoulOwnedDocumentV1::new(
        &owner,
        1,
        Some(1),
        &SubjectSoulManifestAddressV1 {
            namespace: sm_ns.into(),
            physical_key: sm_key.clone(),
        },
        &json!({"note": "derived from governed evidence"}),
    )
    .unwrap()
    .with_source_lineage(vec![SubjectSoulSourceRefV1::Evidence(source_ref.clone())])
    .unwrap();
    let SubjectSoulGenerationLayerDeltaPlanV1::Commit {
        post_head,
        post_manifest,
        ..
    } = plan_subject_soul_generation_layer_delta_v1(
        &owner,
        &SubjectSoulGenerationLayerBasisV1::Verified {
            snapshot: Box::new(founded),
        },
        &SubjectSoulGenerationLayerIntentV1 {
            operation_id: "seed-gov-soul-ev".into(),
            authority: SubjectSoulGenerationLayerAuthorityV1::MountedAgentPersona {
                actor_subject_id: subject.into(),
            },
            mutations: vec![SubjectSoulGenerationLayerMutationV1::Upsert {
                layer: SubjectSoulGenerationLayerKindV1::SelfModel,
                expected_previous_digest: None,
                document: Box::new(sm_doc.clone()),
            }],
        },
        now + 8,
    )
    .unwrap()
    else {
        panic!("expected SelfModel layer Commit");
    };
    p.storage()
        .commit(
            WriteBatch::new("seed-soul-for-ev-withdrawal")
                .with_privilege(WritePrivilege::SoulGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                    key: scope_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&post_head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
                    key: scope_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&post_manifest).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                    key: mat1_key,
                    value: bm_core::compact_runtime::json::to_value(&f_mat).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "self_authored_core".into(),
                    key: scope_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&f_core_doc).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: "core_revision_ledger".into(),
                    key: scope_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&f_ledger_doc).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: sm_ns.into(),
                    key: sm_key,
                    value: bm_core::compact_runtime::json::to_value(&sm_doc).unwrap(),
                }),
        )
        .unwrap();
    let manifest_rev_before = post_manifest.manifest_revision;

    // Delete governed evidence document via GovernedCommitCoordinator -> MUST atomically trigger
    // Soul source withdrawal and advance Soul manifest_revision!
    let mut f_del_changes = BTreeMap::new();
    f_del_changes.insert(
        GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            doc.document_id.clone(),
        ),
        None,
    );
    let f_del_plan = p
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, space, f_del_changes, subject)
        })
        .unwrap();
    let empty_claim = GovernedEvidenceSourceClaimManifest::build(space, subject, [], 16).unwrap();
    let mut del_ev = GovernedMutationPlan::new("tx-ev-del", "evidence.delete", scope.clone());
    del_ev.timestamp_unix_secs = Some(now + 10);
    del_ev.preconditions = f_del_plan.preconditions;
    del_ev.preconditions.push(Precondition::JsonExact {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        expected: serde_json::to_value(&doc).unwrap(),
    });
    del_ev.mutations.push(Mutation::DeleteJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
    });
    del_ev.mutations.push(Mutation::DeleteJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
        key: source_ref.physical_key.clone(),
    });
    del_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: empty_claim.physical_key.clone(),
        value: serde_json::to_value(&empty_claim).unwrap(),
    });
    del_ev.mutations.extend(f_del_plan.mutations);
    append_evidence_graph_closure(&p, space, subject, None, &mut del_ev);
    del_ev
        .mutations
        .push(Mutation::AppendEvent(make_maintain_lifecycle_event(
            "evidence.delete",
            "tx-ev-del",
            now + 9,
        )));
    p.commit_governed_mutation_plan(del_ev).unwrap();

    let soul_manifest_after: SubjectSoulScopeManifestV1 = serde_json::from_value(
        p.storage()
            .get_json(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &scope_key)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        soul_manifest_after.manifest_revision,
        manifest_rev_before + 1
    );
    assert!(soul_manifest_after.source_review.pending.is_some());

    // 5. Tampered graph manifest mutation without revision/memberships rejected fail-closed.
    let mut bad_graph = GovernedMutationPlan::new("tx-bad-graph", "graph.tamper", scope.clone());
    bad_graph.mutations.push(Mutation::PutJson {
        namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.into(),
        key: memory_graph_scope_manifest_key(space, subject),
        value: json!({"corrupt": true}),
    });
    assert!(p.commit_governed_mutation_plan(bad_graph).is_err());

    // 6. Tampered facet post-image without matching manifest update rejected fail-closed.
    let mut bad_facet = GovernedMutationPlan::new("tx-bad-facet", "facet.tamper", scope);
    bad_facet.mutations.push(Mutation::PutJson {
        namespace: MEMORY_FACET_INDEX_NAMESPACE.into(),
        key: "bad-facet-key".into(),
        value: json!({"corrupt": true}),
    });
    assert!(p.commit_governed_mutation_plan(bad_facet).is_err());

    let recall_findings = p
        .storage()
        .with_snapshot(|s| RecallDomainVerifier.verify_domain(s))
        .unwrap();
    assert!(recall_findings.is_empty(), "{recall_findings:?}");
    assert_eq!(verify_all_domains(&p), Vec::<String>::new());
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_maintenance_hook_wal_and_delete_strict_verify_repair_compact_and_authoritative_faults() {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::runtime::perception_store::PERCEPTION_EPISODE_NAMESPACE;
    use crate::runtime::procedural_store::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE;
    use crate::storage::error::SqliteJournalMode;
    use crate::storage::schema::{
        MESSAGE_INDEX_NAMESPACE, SUBJECT_AUTHORITY_NAMESPACE, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    };

    static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    for mode in [SqliteJournalMode::Wal, SqliteJournalMode::DeleteStrict] {
        let unique = format!(
            "bm-s3a1b-maint-{}-{}-{}",
            std::process::id(),
            mode.as_str(),
            DIR_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());
        let db_path = dir.join(format!("maint-{}.sqlite3", mode.as_str()));
        let space = "space-maint";
        let subject = "subject:maint";
        let cfg = StoreBackendConfig::sqlite(&db_path, host_profile())
            .unwrap()
            .with_sqlite_journal_mode(mode)
            .with_event_scope(
                StoreEventScope::new("agent-m", "owner-m", "cli", "chat-m")
                    .with_memory_space(space)
                    .with_subject(subject),
            );
        let p = ScopedStoragePlatform::open(cfg.clone()).unwrap();
        let now = current_unix_secs().max(1_700_000_000);

        // Seed SubjectAuthorityRoot + settled Transcript turn + LT fact/facet.
        let mut reg = SubjectRegistry::empty(space);
        reg.upsert_subject(SubjectDescriptor::agent_persona(subject, "Alice"))
            .unwrap();
        let root = SubjectAuthorityStore::initial_subject_root(reg).unwrap();
        SubjectAuthorityStore::new(p.storage().clone())
            .bootstrap_authority(&root)
            .unwrap();
        let t_intent =
            sample_turn_intent(space, subject, "cli", "conv-m", "turn-m-1", 1, "hello", now);
        ConversationTranscriptStore::append_turn_intent(&p, &t_intent).unwrap();
        let mut bindings = Vec::new();
        seed_lt_fact_with_facet(
            &p,
            space,
            "maint",
            "Maintenance test fact.",
            &t_intent.record,
            now,
            &mut bindings,
            1,
        );

        // 1. Online & offline verify both clean.
        let online = p.verify_sqlite().unwrap();
        assert!(
            online.is_valid(),
            "mode={mode:?} findings={:?}",
            online.findings
        );
        let offline = ScopedStoragePlatform::verify_sqlite_offline(&cfg).unwrap();
        assert!(
            offline.is_valid(),
            "mode={mode:?} findings={:?}",
            offline.findings
        );

        // 2. Corrupt derived transcript index -> verify detects derived-only -> repair heals!
        let cat_keys: Vec<String> = p
            .storage()
            .with_snapshot(|s| {
                s.list_json_keys_prefix_window(TRANSCRIPT_CATALOG_HEAD_NAMESPACE, "", None, 10)
            })
            .unwrap();
        assert_eq!(cat_keys.len(), 1);
        p.storage()
            .commit(
                WriteBatch::new("corrupt-derived")
                    .with_mutation(Mutation::PutJson {
                        namespace: TRANSCRIPT_CATALOG_HEAD_NAMESPACE.into(),
                        key: cat_keys[0].clone(),
                        value: json!({"corrupt_derived": true}),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: MESSAGE_INDEX_NAMESPACE.into(),
                        key: "stray-msg-row".into(),
                        value: json!({"corrupt_msg": true}),
                    }),
            )
            .unwrap();
        let dirty = p.verify_sqlite().unwrap();
        assert!(!dirty.is_valid());
        assert!(dirty.findings.iter().all(|f| f.derived_index));

        let repaired = p.repair_sqlite().unwrap();
        assert!(repaired.repaired);
        assert!(
            repaired.verification.is_valid(),
            "findings after repair: {:?}",
            repaired.verification.findings
        );

        // 3. Compaction succeeds cleanly.
        let compact = p.compact_sqlite().unwrap();
        assert!(compact.after_bytes > 0);
        assert!(p.verify_sqlite().unwrap().is_valid());

        // 4. Authoritative faults across ALL 5 domain verifiers MUST be detected as non-derived
        //    and repair MUST refuse to mask them!
        let orphan_soul_key = subject_soul_scope_key(space, subject, "soul-orphan").unwrap();
        p.storage()
            .commit(
                WriteBatch::new("inject-auth-faults")
                    .with_privilege(WritePrivilege::Retirement)
                    .with_mutation(Mutation::PutJson {
                        namespace: SUBJECT_AUTHORITY_NAMESPACE.into(),
                        key: "stray-authority-root".into(),
                        value: json!("corrupt"),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
                        key: orphan_soul_key,
                        value: json!({"orphan_head_without_manifest": true}),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
                        key: "corrupt-ctrl-manifest".into(),
                        value: json!({"corrupt": true}),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
                        key: "corrupt-episode".into(),
                        value: json!({"corrupt": true}),
                    })
                    .with_mutation(Mutation::PutJson {
                        namespace: PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
                        key: "corrupt-validity".into(),
                        value: json!({"corrupt": true}),
                    }),
            )
            .unwrap();
        let broken = p.verify_sqlite().unwrap();
        assert!(!broken.is_valid());
        for expected_ns in [
            SUBJECT_AUTHORITY_NAMESPACE,
            SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
            PERCEPTION_EPISODE_NAMESPACE,
        ] {
            assert!(
                broken
                    .findings
                    .iter()
                    .any(|f| f.namespace.as_deref() == Some(expected_ns) && !f.derived_index),
                "expected non-derived finding for {expected_ns}, got {:?}",
                broken.findings
            );
        }
        assert!(
            broken
                .findings
                .iter()
                .any(|f| f.stage == "procedural_learning_authority" && !f.derived_index),
            "expected non-derived finding from ProceduralDomainVerifier, got {:?}",
            broken.findings
        );

        let repair_refused = p.repair_sqlite().unwrap();
        assert!(!repair_refused.repaired);
        assert!(!repair_refused.verification.is_valid());
    }
}

#[test]
fn red_team_round1_overlay_strict_delete_noop_if_present_torn_read_and_receipt_fences() {
    let p = open_in_memory_platform("space-rt1", "subject:rt1");
    let now = current_unix_secs().max(1_700_000_000);
    let gen0 = p.storage().with_snapshot(|s| s.generation()).unwrap();

    // 1. Strict DeleteJson / DeleteBlob on missing targets fail closed inside overlay.
    p.with_atomic_write("strict_delete_missing", |writer| {
        let j_err = writer
            .storage()
            .commit(
                WriteBatch::new("del-miss-j").with_mutation(Mutation::DeleteJson {
                    namespace: "execution_state".into(),
                    key: "missing-j".into(),
                }),
            )
            .unwrap_err();
        assert!(
            j_err.to_string().contains("delete_json_target_missing"),
            "got: {j_err}"
        );
        let b_err = writer
            .storage()
            .commit(
                WriteBatch::new("del-miss-b").with_mutation(Mutation::DeleteBlob {
                    namespace: "skills".into(),
                    key: "missing-b".into(),
                }),
            )
            .unwrap_err();
        assert!(
            b_err.to_string().contains("delete_blob_target_missing"),
            "got: {b_err}"
        );

        // 2. No-op DeleteJsonIfPresent / DeleteBlobIfPresent on absent keys apply 0 mutations
        //    and MUST NOT trigger an outer generation bump.
        let noop_rep = writer.storage().commit(
            WriteBatch::new("noop-if-present")
                .with_mutation(Mutation::DeleteJsonIfPresent {
                    namespace: "execution_state".into(),
                    key: "missing-j".into(),
                })
                .with_mutation(Mutation::DeleteBlobIfPresent {
                    namespace: "skills".into(),
                    key: "missing-b".into(),
                }),
        )?;
        assert_eq!(noop_rep.applied_mutations, 0);
        Ok(())
    })
    .unwrap();
    assert_eq!(p.storage().with_snapshot(|s| s.generation()).unwrap(), gen0);

    // 3. Concurrent outer generation bump fails immediately on overlay read (zero torn reads!)
    //    even when closure is read-only.
    let outer = p.storage().clone();
    let torn_err = p
        .with_atomic_write::<()>("torn_read_check", |writer| {
            outer.commit(
                WriteBatch::new("bump-outer").with_mutation(Mutation::PutJson {
                    namespace: "execution_state".into(),
                    key: "outer-k".into(),
                    value: json!({"v": 1}),
                }),
            )?;
            let _ = writer.storage().get_json("execution_state", "outer-k")?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(torn_err.class(), Some(ErrorClass::Conflict));

    // 4. Deleting a receipt key in overlay then attaching IdempotencySpec to it fails closed.
    let id = make_op_identity(
        "space-rt1",
        "subject:rt1",
        MemoryMutationOperationKind::Write,
        "op-rt1-del-reattach",
    );
    let (digest, receipt) = make_receipt(&id, "rt1-intent", "rt1-tx", now);
    p.storage()
        .commit(
            WriteBatch::new("seed-receipt").with_idempotency(IdempotencySpec {
                receipt_storage_key: id.storage_key(),
                intent_digest: digest.clone(),
                receipt: receipt.clone(),
                quota: None,
                max_receipts: Some(16),
            }),
        )
        .unwrap();
    let reattach_err = p
        .with_atomic_write::<()>("del_then_reattach_receipt", |writer| {
            writer.storage().commit(
                WriteBatch::new("del-receipt")
                    .with_privilege(WritePrivilege::NonproductionTamper)
                    .with_mutation(Mutation::DeleteJson {
                        namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                        key: id.storage_key(),
                    }),
            )?;
            writer
                .storage()
                .commit(
                    WriteBatch::new("reattach-receipt").with_idempotency(IdempotencySpec {
                        receipt_storage_key: id.storage_key(),
                        intent_digest: digest.clone(),
                        receipt: receipt.clone(),
                        quota: None,
                        max_receipts: Some(16),
                    }),
                )?;
            Ok(())
        })
        .unwrap_err();
    assert!(
        reattach_err
            .to_string()
            .contains("cannot attach idempotency receipt to key already mutated in overlay"),
        "got: {reattach_err}"
    );
}

#[test]
fn red_team_round1_evidence_overwrite_guard_blob_effect_digest_and_soul_maintenance_orphans() {
    use crate::runtime::soul_store::keys::{
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
        SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE, SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
    };

    let space = "space-rt1b";
    let subject = "subject:rt1b";
    let now = current_unix_secs().max(1_700_000_000);
    let p = open_in_memory_platform(space, subject);
    let scope = p.event_scope().clone();

    // 1. Blob PutBlob effect_plan_digest MUST differentiate distinct blob payloads at same key.
    let op_a = make_op_identity(
        space,
        subject,
        MemoryMutationOperationKind::Write,
        "blob-op-a",
    );
    let tx_a = sha256_prefixed("blob-tx-a");
    let mut plan_a = GovernedMutationPlan::new(tx_a.clone(), "blob.put", scope.clone());
    plan_a.mutations.push(Mutation::PutBlob {
        namespace: "skills".into(),
        key: "same-key".into(),
        bytes: b"payload-alpha".to_vec(),
    });
    plan_a.idempotency_operation = Some(GovernedOperationSpec {
        identity: op_a,
        intent_digest: sha256_prefixed("blob-intent-a"),
        effect_plan_digest: None,
        transaction_id: tx_a,
        effect: MemoryMutationEffect::Changed,
        committed_at_unix_secs: now,
        business_result: None,
        quota: None,
        max_receipts: Some(16),
        changed_count_override: None,
    });
    let r_a = match p.commit_governed_mutation_plan(plan_a).unwrap() {
        GovernedCommitOutcome::Committed { receipt, .. } => receipt.unwrap(),
        _ => panic!("expected committed"),
    };

    let op_b = make_op_identity(
        space,
        subject,
        MemoryMutationOperationKind::Write,
        "blob-op-b",
    );
    let tx_b = sha256_prefixed("blob-tx-b");
    let mut plan_b = GovernedMutationPlan::new(tx_b.clone(), "blob.put", scope.clone());
    plan_b.mutations.push(Mutation::PutBlob {
        namespace: "skills".into(),
        key: "same-key".into(),
        bytes: b"payload-beta".to_vec(),
    });
    plan_b.idempotency_operation = Some(GovernedOperationSpec {
        identity: op_b,
        intent_digest: sha256_prefixed("blob-intent-b"),
        effect_plan_digest: None,
        transaction_id: tx_b,
        effect: MemoryMutationEffect::Changed,
        committed_at_unix_secs: now + 1,
        business_result: None,
        quota: None,
        max_receipts: Some(16),
        changed_count_override: None,
    });
    let r_b = match p.commit_governed_mutation_plan(plan_b).unwrap() {
        GovernedCommitOutcome::Committed { receipt, .. } => receipt.unwrap(),
        _ => panic!("expected committed"),
    };
    assert_ne!(r_a.effect_plan_digest, r_b.effect_plan_digest);

    // 2. Unconditional PutJson overwriting an existing GovernedEvidenceDocument without JsonExact
    //    MUST fail closed.
    let doc = sample_evidence_doc(space, subject, "ev-rt1", now + 2);
    let source_ref = governed_evidence_source_ref_from_document(&doc).unwrap();
    let claim_binding =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &source_ref).unwrap();
    let claim_manifest =
        GovernedEvidenceSourceClaimManifest::build(space, subject, [claim_binding], 16).unwrap();
    let facet_doc =
        build_governed_evidence_document_facet_index_doc(&doc, vec![subject.into()], 1).unwrap();
    let mut f_changes = BTreeMap::new();
    f_changes.insert(
        GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            doc.document_id.clone(),
        ),
        Some(Box::new(facet_doc)),
    );
    let f_plan = p
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, space, f_changes, subject)
        })
        .unwrap();
    let mut create_ev =
        GovernedMutationPlan::new("tx-ev-rt1-create", "evidence.upsert", scope.clone());
    create_ev.preconditions = f_plan.preconditions;
    create_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    create_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
        key: source_ref.physical_key.clone(),
        value: serde_json::to_value(&source_ref).unwrap(),
    });
    create_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: claim_manifest.physical_key.clone(),
        value: serde_json::to_value(&claim_manifest).unwrap(),
    });
    create_ev.mutations.extend(f_plan.mutations);
    append_evidence_graph_closure(&p, space, subject, Some(&doc), &mut create_ev);
    create_ev
        .mutations
        .push(Mutation::AppendEvent(make_maintain_lifecycle_event(
            "evidence.upsert",
            "tx-ev-rt1-create",
            now + 2,
        )));
    p.commit_governed_mutation_plan(create_ev).unwrap();

    // Attempt unconditional overwrite (missing JsonExact precondition on existing evidence doc).
    let mut unguarded = GovernedMutationPlan::new("tx-ev-rt1-overwrite", "evidence.upsert", scope);
    unguarded.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    unguarded.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
        key: source_ref.physical_key.clone(),
        value: serde_json::to_value(&source_ref).unwrap(),
    });
    unguarded.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: claim_manifest.physical_key.clone(),
        value: serde_json::to_value(&claim_manifest).unwrap(),
    });
    unguarded
        .mutations
        .push(Mutation::AppendEvent(make_maintain_lifecycle_event(
            "evidence.upsert",
            "tx-ev-rt1-overwrite",
            now + 3,
        )));
    let overwrite_err = p.commit_governed_mutation_plan(unguarded).unwrap_err();
    assert!(
        overwrite_err.to_string().contains(
            "existing evidence owner mutation requires a matching JsonExact precondition"
        ),
        "got: {overwrite_err}"
    );

    // 3. SdkDomainMaintenanceHook detects orphan revision material, orphan tombstone,
    //    corrupt Soul/Relationship operation results, and orphan relationship constitution.
    p.storage()
        .commit(
            WriteBatch::new("inject-soul-orphans")
                .with_privilege(WritePrivilege::Retirement)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                    key: "orphan-mat".into(),
                    value: json!({"orphan": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE.into(),
                    key: "orphan-tomb".into(),
                    value: json!({"orphan": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE.into(),
                    key: "corrupt-soul-op".into(),
                    value: json!({"corrupt": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE.into(),
                    key: "corrupt-rel-op".into(),
                    value: json!({"corrupt": true}),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE.into(),
                    key: "orphan-rel-const".into(),
                    value: json!({"corrupt": true}),
                }),
        )
        .unwrap();
    let hook = p.domain_maintenance_hook();
    let findings = p
        .storage()
        .with_snapshot(|s| hook.verify_domain(s))
        .unwrap();
    for expected_ns in [
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
        SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
        RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
    ] {
        assert!(
            findings
                .iter()
                .any(|f| f.namespace.as_deref() == Some(expected_ns) && !f.derived_index),
            "expected non-derived finding for {expected_ns}, got: {findings:?}"
        );
    }
}

#[test]
fn red_team_round2_overlay_concurrent_r1_race_secondary_receipt_guard_export_and_authority_fence() {
    use crate::runtime::subject_authority_store::subject_authority_key;
    use crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE;

    let space = "space-rt2";
    let subject = "subject:rt2";
    let p = open_in_memory_platform(space, subject);
    let now = current_unix_secs().max(1_700_000_000);

    // 1. Multi-commit overlay (R1 + key_b) where an interleaved outer commit writes R1 with
    //    matching intent_digest right before flush MUST fail closed with ErrorClass::Conflict
    //    (never short-circuit replay and silently drop key_b!).
    let id1 = make_op_identity(
        space,
        subject,
        MemoryMutationOperationKind::Write,
        "rt2-op-1",
    );
    let id2 = make_op_identity(
        space,
        subject,
        MemoryMutationOperationKind::Write,
        "rt2-op-2",
    );
    let (d1, r1) = make_receipt(&id1, "rt2-intent-1", "rt2-tx-1", now);
    let (d2, r2) = make_receipt(&id2, "rt2-intent-2", "rt2-tx-2", now);
    let outer = p.storage().clone();
    let race_err = p
        .with_atomic_write::<()>("concurrent_r1_race", |writer| {
            writer.storage().commit(
                WriteBatch::new("inner-r1")
                    .with_mutation(Mutation::PutJson {
                        namespace: "execution_state".into(),
                        key: "key_a".into(),
                        value: json!({"a": 1}),
                    })
                    .with_idempotency(IdempotencySpec {
                        receipt_storage_key: id1.storage_key(),
                        intent_digest: d1.clone(),
                        receipt: r1.clone(),
                        quota: None,
                        max_receipts: Some(16),
                    }),
            )?;
            writer.storage().commit(
                WriteBatch::new("inner-r2")
                    .with_mutation(Mutation::PutJson {
                        namespace: "execution_state".into(),
                        key: "key_b".into(),
                        value: json!({"b": 2}),
                    })
                    .with_idempotency(IdempotencySpec {
                        receipt_storage_key: id2.storage_key(),
                        intent_digest: d2.clone(),
                        receipt: r2.clone(),
                        quota: None,
                        max_receipts: Some(16),
                    }),
            )?;
            // Secondary staged receipt R2 MUST also be protected from overwrite/delete in overlay.
            let sec_err = writer
                .storage()
                .commit(
                    WriteBatch::new("tamper-r2")
                        .with_privilege(WritePrivilege::NonproductionTamper)
                        .with_mutation(Mutation::DeleteJson {
                            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.into(),
                            key: id2.storage_key(),
                        }),
                )
                .unwrap_err();
            assert!(
                sec_err
                    .to_string()
                    .contains("cannot overwrite or delete staged idempotency receipt"),
                "got: {sec_err}"
            );

            // Interleaved outer writer commits ONLY R1 with matching intent_digest before flush.
            outer.commit(
                WriteBatch::new("outer-r1").with_idempotency(IdempotencySpec {
                    receipt_storage_key: id1.storage_key(),
                    intent_digest: d1.clone(),
                    receipt: r1.clone(),
                    quota: None,
                    max_receipts: Some(16),
                }),
            )?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(race_err.class(), Some(ErrorClass::Conflict));
    assert!(p
        .storage()
        .get_json("execution_state", "key_b")
        .unwrap()
        .is_none());
    assert!(p
        .storage()
        .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &id2.storage_key())
        .unwrap()
        .is_none());

    // 2. OverlaySnapshot::export_snapshot omits emptied namespaces matching post-flush base.
    p.json_put("execution_state", "only-key", &json!({"x": 1}))
        .unwrap();
    p.blob_put("skills", "only-blob", b"bytes").unwrap();
    let overlay_exported = p
        .with_atomic_write("export_empty_ns", |writer| {
            writer.storage().commit(
                WriteBatch::new("del-last")
                    .with_mutation(Mutation::DeleteJson {
                        namespace: "execution_state".into(),
                        key: "only-key".into(),
                    })
                    .with_mutation(Mutation::DeleteBlob {
                        namespace: "skills".into(),
                        key: "only-blob".into(),
                    }),
            )?;
            writer.storage().with_snapshot(|s| s.export_snapshot())
        })
        .unwrap();
    let base_exported = p.storage().with_snapshot(|s| s.export_snapshot()).unwrap();
    assert!(!overlay_exported.json.contains_key("execution_state"));
    assert!(!overlay_exported.blobs.contains_key("skills"));
    assert_eq!(overlay_exported, base_exported);

    // 3. Evidence withdrawal pins SubjectAuthorityRoot CAS precondition even when subject has
    //    no soul_binding (conflicting JsonAbsent precondition on SUBJECT_AUTHORITY_NAMESPACE
    //    MUST fail closed!).
    let human_subject = "subject:human:rt2";
    let p_auth = open_in_memory_platform(space, human_subject);
    let mut reg = SubjectRegistry::empty(space);
    reg.upsert_subject(SubjectDescriptor::new(
        human_subject,
        bm_core::memory::SubjectKind::HumanUser,
        "Human",
        bm_core::memory::SubjectVisibility::Visible,
    ))
    .unwrap();
    let root = SubjectAuthorityStore::initial_subject_root(reg).unwrap();
    SubjectAuthorityStore::new(p_auth.storage().clone())
        .bootstrap_authority(&root)
        .unwrap();
    let human_scope = p_auth.event_scope().clone();
    let doc = sample_evidence_doc(space, human_subject, "ev-rt2-human", now + 2);
    let source_ref = governed_evidence_source_ref_from_document(&doc).unwrap();
    let claim_binding =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &source_ref).unwrap();
    let claim_manifest =
        GovernedEvidenceSourceClaimManifest::build(space, human_subject, [claim_binding], 16)
            .unwrap();
    let facet_doc =
        build_governed_evidence_document_facet_index_doc(&doc, vec![human_subject.into()], 1)
            .unwrap();
    let mut f_changes = BTreeMap::new();
    f_changes.insert(
        GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            doc.document_id.clone(),
        ),
        Some(Box::new(facet_doc)),
    );
    let f_plan = p_auth
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(
                snap,
                space,
                f_changes,
                human_subject,
            )
        })
        .unwrap();
    let mut create_ev =
        GovernedMutationPlan::new("tx-ev-rt2-create", "evidence.upsert", human_scope.clone());
    create_ev.preconditions = f_plan.preconditions;
    create_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        value: serde_json::to_value(&doc).unwrap(),
    });
    create_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
        key: source_ref.physical_key.clone(),
        value: serde_json::to_value(&source_ref).unwrap(),
    });
    create_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: claim_manifest.physical_key.clone(),
        value: serde_json::to_value(&claim_manifest).unwrap(),
    });
    create_ev.mutations.extend(f_plan.mutations);
    append_evidence_graph_closure(&p_auth, space, human_subject, Some(&doc), &mut create_ev);
    create_ev
        .mutations
        .push(Mutation::AppendEvent(make_maintain_lifecycle_event(
            "evidence.upsert",
            "tx-ev-rt2-create",
            now + 2,
        )));
    p_auth.commit_governed_mutation_plan(create_ev).unwrap();

    // Deleting cognitive evidence on human_subject (soul_binding == None) MUST merge JsonExact
    // on SUBJECT_AUTHORITY_NAMESPACE, so a conflicting JsonAbsent precondition MUST reject!
    let mut f_del = BTreeMap::new();
    f_del.insert(
        GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            doc.document_id.clone(),
        ),
        None,
    );
    let f_del_plan = p_auth
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, space, f_del, human_subject)
        })
        .unwrap();
    let empty_claim =
        GovernedEvidenceSourceClaimManifest::build(space, human_subject, [], 16).unwrap();
    let mut del_ev =
        GovernedMutationPlan::new("tx-ev-rt2-del-conflict", "evidence.delete", human_scope);
    del_ev.preconditions = f_del_plan.preconditions;
    del_ev.preconditions.push(Precondition::JsonExact {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
        expected: serde_json::to_value(&doc).unwrap(),
    });
    del_ev.preconditions.push(Precondition::JsonAbsent {
        namespace: SUBJECT_AUTHORITY_NAMESPACE.into(),
        key: subject_authority_key(space).unwrap(),
    });
    del_ev.mutations.push(Mutation::DeleteJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
        key: doc.physical_key.clone(),
    });
    del_ev.mutations.push(Mutation::DeleteJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
        key: source_ref.physical_key.clone(),
    });
    del_ev.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: empty_claim.physical_key.clone(),
        value: serde_json::to_value(&empty_claim).unwrap(),
    });
    del_ev.mutations.extend(f_del_plan.mutations);
    append_evidence_graph_closure(&p_auth, space, human_subject, None, &mut del_ev);
    del_ev
        .mutations
        .push(Mutation::AppendEvent(make_maintain_lifecycle_event(
            "evidence.delete",
            "tx-ev-rt2-del-conflict",
            now + 3,
        )));
    let fence_err = p_auth.commit_governed_mutation_plan(del_ev).unwrap_err();
    assert!(
        fence_err.to_string().contains("precondition")
            || fence_err.stage() == "subject_soul_source_withdrawal",
        "expected SubjectAuthorityRoot precondition conflict, got: {fence_err}"
    );
    assert!(p_auth
        .storage()
        .get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &doc.physical_key)
        .unwrap()
        .is_some());
}
