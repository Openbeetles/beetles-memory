//! Regression tests for `PerceptionDomainVerifier` cross-domain namespace loading.

use bm_core::memory::{
    canonical_turn_to_v33_records, long_term_version_head_key, long_term_version_material_key,
    CanonicalTurnCommitmentV1, CanonicalTurnDelta, ConversationKey, ConversationScope,
    ExternalContentCompletenessV1, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, IngressKind,
    LongTermMemoryConfidence, LongTermMemoryEntry, LongTermMemoryFreshness,
    LongTermMemoryHeadManifest, LongTermMemoryKind, LongTermMemoryProvenance,
    LongTermMemoryRetainedRevisionDigest, LongTermMemorySourceScope, LongTermMemorySourceType,
    LongTermMemoryStaleHint, LongTermMemoryVersionMaterial, MemoryEvidenceAuthority,
    MemoryPrivacyClass, MemorySubjectVisibilityPolicy, MemoryTurnDeliveryStatus,
    MemoryTurnProtocol, MemoryTurnSource, PerceptionReplayOwnerV1, PerceptionReplyEvidenceV1,
    PerceptionRetentionCeiling, PerceptionSourceDependentEdgeV1, PerceptionSourceDependentKindV1,
    PerceptionSourceDependentsRootV1, PerceptionSourceKind, TranscriptAssistantMessage,
    TranscriptExternalContentManifestV1, TranscriptExternalContentUseV1, TranscriptInputMessage,
    TranscriptPerceptionSourceUseV1, TranscriptTurnHeader, TranscriptTurnRecord,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
};

use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::storage::backend::DomainMaintenanceHook;
use crate::storage::config::StoreBackendConfig;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, Precondition, WriteBatch};
use crate::storage::MemoryStorage;
use crate::ProfileId;

use super::archive_and_verify::PerceptionDomainVerifier;
use super::tests::{sample_episode, sample_event_scope, sample_scope, sample_source};
use super::{PerceptionStore, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE};

#[test]
fn perception_verifier_accepts_healthy_long_term_replayed_visual_turn() {
    let storage = MemoryStorage::open(
        StoreBackendConfig::in_memory(ProfileId::DesktopMacosEmbeddedSdk).unwrap(),
    )
    .unwrap();
    let store = PerceptionStore::new(storage.clone());
    let source = sample_source();
    let scope = sample_scope(Some("turn-1"));
    let event_scope = sample_event_scope();

    store
        .register_source_authorization(
            &scope,
            &source,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            event_scope.clone(),
            "tx-rv-auth".into(),
            100,
        )
        .unwrap();
    let ep = sample_episode(&scope, &source, "ep-rv-1", None);
    let ep_key = ep.key().unwrap();
    let (_, source_ref) = store
        .persist_perception_episode(ep, None, event_scope, "tx-rv-ep".into(), 110)
        .unwrap();

    // Build a valid LongTermMemoryVersionMaterial and LongTermMemoryHeadManifest referencing ep-rv-1.
    let owner_id = "ltm-rv-1";
    let owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id.to_string());
    let entry = LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: vec![source_ref.clone()],
        control_barrier_scope_revision: None,
        id: owner_id.into(),
        kind: LongTermMemoryKind::Fact,
        topic: "desk".into(),
        content: "There is a red mug on the desk.".into(),
        keywords: vec!["mug".into(), "desk".into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("conv-rv".into()),
        source_type: LongTermMemorySourceType::ExternalObservation,
        source_scope: LongTermMemorySourceScope::User,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::WorldObservation),
        confidence: LongTermMemoryConfidence::High,
        freshness: LongTermMemoryFreshness::Stable,
        stale_hint: LongTermMemoryStaleHint::None,
        supporting_citations: Vec::new(),
        canonical_entities: Vec::new(),
        evidence_count: 1,
        created_at: 120,
        updated_at: 120,
        observed_at: 120,
        last_confirmed_at: None,
        source_revision: Some(1),
        owner_revision: 1,
        last_used_at: 120,
    };
    let material = LongTermMemoryVersionMaterial::from_current_projection(
        "space-p",
        "space-p",
        &entry,
        120,
        None,
        Vec::new(),
    )
    .unwrap();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        factual_owner_id: "space-p".into(),
        owner_ref: owner_ref.clone(),
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: material.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let head_key = long_term_version_head_key("space-p", "space-p", &owner_ref).unwrap();
    let mat_key = long_term_version_material_key("space-p", "space-p", &owner_ref, 1).unwrap();

    // Build a settled transcript turn that replays the long-term visual owner.
    let delta = CanonicalTurnDelta {
        turn_id: "turn-rv-1".into(),
        conversation: ConversationScope {
            channel: "llm.gateway".into(),
            chat_id: "conv-rv".into(),
            conversation_id: Some("conv-rv".into()),
        },
        subject: "subj-p".into(),
        delivery_status: MemoryTurnDeliveryStatus::Delivered,
        source: MemoryTurnSource {
            ingress: IngressKind::User,
            channel: "llm.gateway".into(),
            provider: None,
            protocol: MemoryTurnProtocol::Native,
            endpoint: None,
            model_alias: None,
            model_resolved: None,
            request_id: None,
            client_conversation_hint: None,
        },
        actor: None,
        input_messages: vec![TranscriptInputMessage::user("what is on my desk?")],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("A red mug."),
        )],
        tool_observations: Vec::new(),
        external_content_used: true,
        candidate_ids: Vec::new(),
    };
    let conv_key = ConversationKey::from_delta("space-p", &delta).unwrap();
    let req_sha = format!("sha256:{}", "d".repeat(64));
    let replay_owner = PerceptionReplayOwnerV1::LongTermMemory {
        owner_id: owner_id.into(),
        owner_revision: 1,
    };
    let mut record = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &conv_key,
        1,
        &delta,
        Vec::new(),
        None,
        130,
    )
    .unwrap();
    let asst_seq = record.assistant_messages[0].message.sequence;
    record.perception_source_uses = vec![TranscriptPerceptionSourceUseV1 {
        source: source_ref.clone(),
        first_affected_assistant_sequence: asst_seq,
        delivery: PerceptionReplyEvidenceV1::ReplayedOwner {
            owner: replay_owner.clone(),
        },
    }];
    record.external_content_manifest = Some(TranscriptExternalContentManifestV1 {
        completeness: ExternalContentCompletenessV1::HostAttestedComplete,
        request_sha256: vec![req_sha.clone()],
        uses: vec![TranscriptExternalContentUseV1::ReplayedVisual {
            source: source_ref.clone(),
            owner: replay_owner,
            request_sha256: req_sha,
        }],
    });
    let tx_budget = storage.runtime_budget(130).transcript_governance_budget;
    let (header, _, _) = canonical_turn_to_v33_records(&record, 1, 1, &tx_budget).unwrap();
    let turn_key = TranscriptTurnHeader::storage_key_for(&conv_key, "subj-p", "turn-rv-1");
    let turn_digest = CanonicalTurnCommitmentV1::from_turn_header(&header)
        .unwrap()
        .perception_dependent_digest(header.lifecycle_state)
        .unwrap();

    // Update the perception source dependents root with exact LTM + Transcript edges.
    let before_root = storage
        .get_json(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &ep_key)
        .unwrap()
        .unwrap();
    let next_root = PerceptionSourceDependentsRootV1::new(
        source_ref.clone(),
        vec![
            PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
                memory_space_id: "space-p".into(),
                subject_id: "subj-p".into(),
                relationship_id: None,
                owner_key: mat_key.clone(),
                owner_revision: Some(1),
                content_digest: format!("sha256:{}", material.content_digest),
            },
            PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::TranscriptTurn,
                memory_space_id: "space-p".into(),
                subject_id: "subj-p".into(),
                relationship_id: None,
                owner_key: turn_key.clone(),
                owner_revision: Some(header.turn_seq),
                content_digest: turn_digest,
            },
        ],
    )
    .unwrap();

    let mut batch = WriteBatch::new("tx-seed-replayed-visual");
    batch.preconditions.push(Precondition::JsonExact {
        namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
        key: ep_key.clone(),
        expected: before_root,
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
        key: head_key.clone(),
        value: bm_core::compact_runtime::json::to_value(&head).unwrap(),
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
        key: mat_key,
        value: bm_core::compact_runtime::json::to_value(&material).unwrap(),
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
        key: turn_key,
        value: bm_core::compact_runtime::json::to_value(&header).unwrap(),
    });
    batch.mutations.push(Mutation::PutJson {
        namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
        key: ep_key,
        value: bm_core::compact_runtime::json::to_value(&next_root).unwrap(),
    });
    storage.commit(batch).unwrap();

    // Healthy store with LongTermMemory ReplayedVisual turn MUST produce zero findings.
    let findings = storage
        .with_snapshot(|snap| PerceptionDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(
        findings.is_empty(),
        "expected zero findings for healthy LongTermMemory ReplayedVisual turn, got: {findings:?}"
    );

    // Negative control: removing the head manifest causes PerceptionDomainVerifier to report a finding.
    let mut del_head = WriteBatch::new("tx-drop-head");
    del_head.mutations.push(Mutation::DeleteJson {
        namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
        key: head_key,
    });
    storage.commit(del_head).unwrap();
    let bad_findings = storage
        .with_snapshot(|snap| PerceptionDomainVerifier.verify_domain(snap))
        .unwrap();
    assert!(
        !bad_findings.is_empty(),
        "expected finding when LONG_TERM_HEAD_MANIFEST_NAMESPACE owner is missing"
    );
}
