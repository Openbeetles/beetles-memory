//! Regression tests for Round 1 Red-Team findings in `tx_lineage_and_episodes.rs` & `tx_validator.rs`.

use bm_core::memory::{
    canonical_turn_to_v33_records, long_term_version_head_key, long_term_version_material_key,
    plan_long_term_memory_upsert, CanonicalTurnCommitmentV1, CanonicalTurnDelta, ConversationKey,
    ConversationScope, ExternalContentCompletenessV1, IngressKind, LongTermMemoryDraft,
    LongTermMemoryEntryPlan, LongTermMemoryHeadManifest, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemoryRetainedRevisionDigest, LongTermMemoryVersionMaterial,
    MemoryEvidenceAuthority, MemoryPrivacyClass, MemorySubjectVisibilityPolicy,
    MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource, PerceptionReplayOwnerV1,
    PerceptionReplyEvidenceV1, PerceptionRetentionCeiling, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, PerceptionSourceKind,
    TranscriptAssistantMessage, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, TranscriptInputMessage, TranscriptLifecycleState,
    TranscriptPerceptionSourceUseV1, TranscriptTurnHeader, TranscriptTurnRecord,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
};
use serde_json::json;

use crate::runtime::perception_store::tx_validator::validate_perception_post_image_in_snapshot;
use crate::runtime::perception_store::{
    perception_source_fence_key, PerceptionSourceAuthorizationV1, PerceptionSourceRetentionBanV1,
    PerceptionStore, PERCEPTION_EPISODE_SCHEMA_VERSION, PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE,
    PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::runtime::soul_store::keys::{
    subject_soul_revision_material_key, subject_soul_scope_key,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, Precondition, WriteBatch, WritePrivilege};

use super::open_counting_storage;

fn make_visual_lt_mat(
    space: &str,
    topic: &str,
    content: &str,
    source: bm_core::memory::PerceptionEpisodeSourceRef,
    ts: u64,
) -> LongTermMemoryVersionMaterial {
    let draft = LongTermMemoryDraft {
        kind: LongTermMemoryKind::Fact,
        topic: topic.into(),
        content: content.into(),
        keywords: vec![topic.into()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("c1".into()),
        source_type: None,
        source_scope: None,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: None,
        freshness: None,
        stale_hint: None,
        supporting_citations: vec![],
        canonical_entities: vec![],
        evidence_count: Some(1),
        observed_at: Some(ts),
        source_revision: None,
        governed_evidence_refs: vec![],
    };
    let mut entry = match plan_long_term_memory_upsert(None, &draft, ts, None) {
        LongTermMemoryEntryPlan::Created(e) | LongTermMemoryEntryPlan::Updated(e) => e,
        other => panic!("unexpected plan: {other:?}"),
    };
    entry.perception_sources = vec![source];
    LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &entry,
        ts,
        None,
        Vec::new(),
    )
    .unwrap()
}

#[test]
fn nv11_redteam_ltm_transcript_edge_drift_and_cross_space_rejected() {
    let profile = crate::runtime::test_host_profile();
    let (storage, _) = open_counting_storage(profile, None);
    let store = PerceptionStore::new(storage.clone());
    let scope = super::super::tests::sample_scope(Some("turn-rt-1"));
    let src = super::super::tests::sample_source();
    let ev = super::super::tests::sample_event_scope();
    let max_entries = storage.capacity().kv_max_entries;

    store
        .register_source_authorization(
            &scope,
            &src,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            ev.clone(),
            "tx-rt-auth".into(),
            90,
        )
        .unwrap();
    let ep = super::super::tests::sample_episode(&scope, &src, "ep-rt-1", None);
    let ep_key = ep.key().unwrap();
    let (_, source_ref) = store
        .persist_perception_episode(ep, None, ev.clone(), "tx-rt-ep".into(), 100)
        .unwrap();

    let mat = make_visual_lt_mat("space-p", "mug", "A red mug", source_ref.clone(), 110);
    let owner_ref = mat.owner_ref.clone();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        factual_owner_id: "space-p".into(),
        owner_ref: owner_ref.clone(),
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: mat.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let head_key = long_term_version_head_key("space-p", "space-p", &owner_ref).unwrap();
    let mat_key = long_term_version_material_key("space-p", "space-p", &owner_ref, 1).unwrap();

    let delta = CanonicalTurnDelta {
        turn_id: "turn-rt-vis".into(),
        conversation: ConversationScope {
            channel: "llm.gateway".into(),
            chat_id: "conv-rt".into(),
            conversation_id: Some("conv-rt".into()),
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
        input_messages: vec![TranscriptInputMessage::user("desk?")],
        assistant_messages: vec![TranscriptAssistantMessage::complete(
            TranscriptInputMessage::assistant("Red mug."),
        )],
        tool_observations: Vec::new(),
        external_content_used: true,
        candidate_ids: Vec::new(),
    };
    let conv_key = ConversationKey::from_delta("space-p", &delta).unwrap();
    let req_sha = format!("sha256:{}", "d".repeat(64));
    let replay_owner = PerceptionReplayOwnerV1::LongTermMemory {
        owner_id: owner_ref.owner_id.clone(),
        owner_revision: 1,
    };
    let mut record = TranscriptTurnRecord::from_delta_with_learning_evidence(
        &conv_key,
        1,
        &delta,
        Vec::new(),
        None,
        120,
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
    let tx_budget = storage.runtime_budget(120).transcript_governance_budget;
    let (header, _, _) = canonical_turn_to_v33_records(&record, 1, 1, &tx_budget).unwrap();
    let turn_key = TranscriptTurnHeader::storage_key_for(&conv_key, "subj-p", "turn-rt-vis");
    let turn_digest = CanonicalTurnCommitmentV1::from_turn_header(&header)
        .unwrap()
        .perception_dependent_digest(header.lifecycle_state)
        .unwrap();

    let root = PerceptionSourceDependentsRootV1::new(
        source_ref.clone(),
        vec![
            PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
                memory_space_id: "space-p".into(),
                subject_id: "subj-p".into(),
                relationship_id: None,
                owner_key: mat_key.clone(),
                owner_revision: Some(1),
                content_digest: format!("sha256:{}", mat.content_digest),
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
    storage
        .commit(
            WriteBatch::new("seed-rt-lineage")
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: head_key,
                    value: bm_core::compact_runtime::json::to_value(&head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: mat_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&mat).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: turn_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&header).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
                    key: ep_key,
                    value: bm_core::compact_runtime::json::to_value(&root).unwrap(),
                }),
        )
        .unwrap();

    // Case 1A: LTM content_digest changes while perception_sources stays identical without root update -> reject.
    let mut drifted_mat = mat;
    drifted_mat.content_digest = "f".repeat(64);
    let mut lt_drift = WriteBatch::new("lt-digest-drift").with_mutation(Mutation::PutJson {
        namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
        key: mat_key,
        value: bm_core::compact_runtime::json::to_value(&drifted_mat).unwrap(),
    });
    let lt_err = storage
        .with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(snap, &ev, &mut lt_drift, max_entries)
        })
        .unwrap_err();
    assert!(
        format!("{lt_err:?}")
            .contains("long-term visual lineage changed without its dependents root"),
        "unexpected error: {lt_err:?}"
    );

    // Case 1B: Settled Transcript lifecycle_state transitions Active -> Masked with identical source list -> reject.
    let mut masked_header = header;
    masked_header.lifecycle_state = TranscriptLifecycleState::Masked;
    let mut turn_drift = WriteBatch::new("turn-lifecycle-drift").with_mutation(Mutation::PutJson {
        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
        key: turn_key,
        value: bm_core::compact_runtime::json::to_value(&masked_header).unwrap(),
    });
    let turn_err = storage
        .with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(snap, &ev, &mut turn_drift, max_entries)
        })
        .unwrap_err();
    assert!(
        format!("{turn_err:?}")
            .contains("Transcript visual lineage changed without its dependents root"),
        "unexpected error: {turn_err:?}"
    );

    // Case 2: Cross-MemorySpace LTM referencing space-p visual episode -> reject.
    let mut foreign_mat = make_visual_lt_mat("space-p", "mug-foreign", "Stolen", source_ref, 130);
    foreign_mat.memory_space_id = "space-foreign".into();
    foreign_mat.factual_owner_id = "space-foreign".into();
    let foreign_key =
        long_term_version_material_key("space-foreign", "space-foreign", &foreign_mat.owner_ref, 1)
            .unwrap();
    let mut cross_space = WriteBatch::new("cross-space-lt").with_mutation(Mutation::PutJson {
        namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
        key: foreign_key,
        value: bm_core::compact_runtime::json::to_value(&foreign_mat).unwrap(),
    });
    let cross_err = storage
        .with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(snap, &ev, &mut cross_space, max_entries)
        })
        .unwrap_err();
    assert!(
        format!("{cross_err:?}").contains("snapshot visual long-term owner crosses source scope"),
        "unexpected error: {cross_err:?}"
    );
}

#[test]
fn nv11_redteam_non_visual_soul_write_uses_68b_owner_prefix_and_leaves_preconditions_clean() {
    let profile = crate::runtime::test_host_profile();
    let (storage, counters) = open_counting_storage(profile, None);
    let ev = super::super::tests::sample_event_scope();
    let max_entries = storage.capacity().kv_max_entries;

    let scope_a = subject_soul_scope_key("space-p", "subj-p", "soul-a").unwrap();
    let scope_b = subject_soul_scope_key("space-p", "subj-p", "soul-b").unwrap();
    let prefix_a = &scope_a[..68];
    let prefix_b = &scope_b[..68];
    assert_eq!(&scope_a[..35], &scope_b[..35]);
    assert_ne!(prefix_a, prefix_b);

    let mat_b_key =
        subject_soul_revision_material_key("space-p", "subj-p", "soul-b", 1, 1).unwrap();
    assert!(mat_b_key.starts_with(prefix_b));
    storage
        .commit(
            WriteBatch::new("seed-sibling-soul-b")
                .with_privilege(WritePrivilege::SoulGovernance)
                .with_mutation(Mutation::PutJson {
                    namespace: SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE.into(),
                    key: mat_b_key.clone(),
                    value: json!({ "soul": "soul-b", "invalid_if_decoded": true }),
                }),
        )
        .unwrap();
    {
        let mut c = counters.lock().unwrap();
        c.json_reads.clear();
        c.json_prefix_scans.clear();
    }

    let mut plain_soul_a = WriteBatch::new("plain-soul-a")
        .with_mutation(Mutation::PutJson {
            namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.into(),
            key: scope_a.clone(),
            value: json!({ "soul": "soul-a" }),
        })
        .with_mutation(Mutation::PutJson {
            namespace: SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE.into(),
            key: scope_a.clone(),
            value: json!({ "entries": [] }),
        });
    assert!(plain_soul_a.preconditions.is_empty());

    storage
        .with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(snap, &ev, &mut plain_soul_a, max_entries)
        })
        .unwrap();

    assert!(
        plain_soul_a.preconditions.is_empty(),
        "non-visual Soul batch must receive 0 extraneous preconditions: {:?}",
        plain_soul_a.preconditions
    );
    let log = counters.lock().unwrap();
    assert!(
        log.json_prefix_scans
            .iter()
            .all(|(ns, p)| ns == SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE && p == prefix_a),
        "Soul material scan must use 68-byte owner prefix, got: {:?}",
        log.json_prefix_scans
    );
    assert!(
        !log.json_reads.iter().any(|(_, k)| k == &mat_b_key),
        "sibling soul-b material must not be read"
    );
    assert!(!plain_soul_a.preconditions.iter().any(|p| matches!(
        p,
        Precondition::JsonExact { key, .. } if key == &mat_b_key
    )));
}

#[test]
fn nv11_redteam_ban_put_rejects_live_broader_authorization_and_allows_same_batch_downgrade() {
    let profile = crate::runtime::test_host_profile();
    let (storage, _) = open_counting_storage(profile, None);
    let store = PerceptionStore::new(storage.clone());
    let scope = super::super::tests::sample_scope(Some("turn-ban-1"));
    let src = super::super::tests::sample_source();
    let ev = super::super::tests::sample_event_scope();
    let max_entries = storage.capacity().kv_max_entries;

    store
        .register_source_authorization(
            &scope,
            &src,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            ev.clone(),
            "tx-ban-auth".into(),
            100,
        )
        .unwrap();

    let id_key = perception_source_fence_key("space-p", "subj-p", None, &src).unwrap();
    let auth_raw = storage
        .get_json(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &id_key)
        .unwrap()
        .unwrap();
    let auth: PerceptionSourceAuthorizationV1 =
        bm_core::compact_runtime::json::from_value(auth_raw).unwrap();

    let ban = PerceptionSourceRetentionBanV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: "space-p".into(),
        subject_id: "subj-p".into(),
        relationship_id: None,
        subject_incarnation: src.subject_incarnation,
        host_id: src.host_id,
        device_id: src.device_id,
        source_id: src.source_id,
        retention_ceiling: PerceptionRetentionCeiling::CurrentTurn,
        policy_revision: 1,
        updated_at_unix_secs: 110,
    };

    // Ban-only batch without downgrading existing DurableSemantic authorization must fail closed.
    let mut ban_only = WriteBatch::new("tx-ban-only").with_mutation(Mutation::PutJson {
        namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
        key: id_key.clone(),
        value: bm_core::compact_runtime::json::to_value(&ban).unwrap(),
    });
    let err = storage
        .with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(snap, &ev, &mut ban_only, max_entries)
        })
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("snapshot live authorization exceeds source ban"),
        "unexpected error: {err:?}"
    );

    // Same-batch ban + authorization downgrade to CurrentTurn must succeed.
    let mut downgraded_auth = auth;
    downgraded_auth.retention_ceiling = PerceptionRetentionCeiling::CurrentTurn;
    downgraded_auth.authorization_generation += 1;
    downgraded_auth.updated_at_unix_secs = 110;
    let mut ban_and_downgrade = WriteBatch::new("tx-ban-and-downgrade")
        .with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
            key: id_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&ban).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
            key: id_key,
            value: bm_core::compact_runtime::json::to_value(&downgraded_auth).unwrap(),
        });
    storage
        .with_snapshot(|snap| {
            validate_perception_post_image_in_snapshot(
                snap,
                &ev,
                &mut ban_and_downgrade,
                max_entries,
            )
        })
        .expect("same-batch ban + authorization downgrade must pass");
}
