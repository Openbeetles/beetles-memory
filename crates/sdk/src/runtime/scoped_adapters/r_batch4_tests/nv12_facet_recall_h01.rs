//! `NV-12` tests for `F-13` (delta visual withdrawal), `F-14` (`RecallReadView` digest/epoch check),
//! and `H-01` (`list_memory_graph` visual materialization & withdrawal).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bm_core::memory::{
    build_long_term_memory_facet_index_doc, long_term_version_head_key,
    long_term_version_material_key, long_term_version_scope_manifest_key,
    scoped_memory_facet_owner_storage_key, AttributionConfidence, EvidenceBacklink,
    GovernedOwnerRevisionRef, LongTermMemoryHeadManifest, LongTermMemoryRetainedRevisionDigest,
    LongTermMemoryVersionHeadBinding, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionScopeManifest, MemoryGraphListFilter, MemoryGraphListRequest,
    MemoryGraphNode, MemoryGraphNodeKind, PerceptionEpisodeSourceRef, PerceptionModality,
    PerceptionRetentionCeiling, PerceptionScope, PerceptionSourceDependentEdgeV1,
    PerceptionSourceDependentKindV1, PerceptionSourceDependentsRootV1, PerceptionSourceKey,
    PerceptionSourceKind, PerceptionSourceRef, PerceptionTime, ProceduralSourceDependentsRootV1,
    ProceduralSourcePostImageV1, SubjectAttribution, VisualClassification, VisualEvidenceOrigin,
    VisualObservation, VisualObservationUncertainty, VisualSensitivity,
    LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION, MEMORY_FACET_INDEX_NAMESPACE,
};

use crate::runtime::perception_store::types::PerceptionEpisodeTombstoneV1;
use crate::runtime::perception_store::{
    perception_episode_storage_key, PerceptionDeliveryEvidenceV1, PerceptionEpisodeEvidenceV1,
    PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_SCHEMA_VERSION,
    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
};
use crate::runtime::procedural_store::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE;
use crate::runtime::recall_store::facet_post_image::validate_governed_owner_facet_closure_in_batch;
use crate::runtime::recall_store::view::RecallReadView;
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
    LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::scoped_adapters::facet_planner::plan_governed_owner_facet_index_changes_in_snapshot;
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, StoreEventScope, WriteBatch};
use crate::{
    MemoryGraphInspectView, MemoryGraphReadState, MemoryIdentity, MemoryRuntime, MemoryScope,
    MemoryStoreHandle, TemporalMemoryGraphNodeOwnerRef, TemporalMemoryGraphWriteRequest,
};

use super::{make_lt_entry, open_mem_storage, CountingSnapshot, SnapshotReads};

#[test]
fn nv12_f13_pure_visual_withdrawal_uses_transaction_delta_not_full_snapshot() {
    let storage = open_mem_storage();
    let space = "space-f13";
    let subject = "subject-f13";

    let unrelated_entry = make_lt_entry("lt-unrelated", "Unrelated long term fact", "chat-u", 1000);
    let unrelated_mat = LongTermMemoryVersionMaterial::from_current_projection(
        space,
        space,
        &unrelated_entry,
        1000,
        None,
        Vec::new(),
    )
    .unwrap();
    let unrelated_owner = unrelated_mat.owner_ref.clone();
    let unrelated_head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.into(),
        factual_owner_id: space.into(),
        owner_ref: unrelated_owner.clone(),
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: unrelated_mat.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let unrelated_head_key = long_term_version_head_key(space, space, &unrelated_owner).unwrap();
    let unrelated_mat_key =
        long_term_version_material_key(space, space, &unrelated_owner, 1).unwrap();
    let unrelated_facet =
        build_long_term_memory_facet_index_doc(&unrelated_entry, space, vec![space.into()], 1)
            .unwrap();
    let unrelated_facet_key =
        scoped_memory_facet_owner_storage_key(space, space, &unrelated_owner).unwrap();

    let mut facet_changes = BTreeMap::new();
    facet_changes.insert(unrelated_owner.clone(), Some(Box::new(unrelated_facet)));
    let facet_plan = storage
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, space, facet_changes, space)
        })
        .unwrap();

    let mut seed = WriteBatch::new("seed-f13")
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
            key: unrelated_head_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&unrelated_head).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
            key: unrelated_mat_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&unrelated_mat).unwrap(),
        });
    seed.mutations.extend(facet_plan.mutations);
    storage.commit(seed).unwrap();

    let src = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "cam-0".into(),
        source_generation: 1,
    };
    let tomb = PerceptionEpisodeTombstoneV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        subject_id: subject.into(),
        source: src.clone(),
        revoke_epoch: 0,
        episode_id: "ep-pure".into(),
        withdrawn_content_digest: format!("sha256:{}", "d".repeat(64)),
        deleted_at_unix_secs: 2000,
    };
    let tomb_key = perception_episode_storage_key(space, subject, &src, "ep-pure").unwrap();
    let pure_visual_batch =
        WriteBatch::new("pure-visual-withdraw").with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
            key: tomb_key,
            value: bm_core::compact_runtime::json::to_value(&tomb).unwrap(),
        });
    let reads = Arc::new(Mutex::new(SnapshotReads::default()));
    storage
        .with_snapshot(|snap| {
            let counting = CountingSnapshot {
                inner: snap,
                reads: Arc::clone(&reads),
            };
            validate_governed_owner_facet_closure_in_batch(
                &counting,
                space,
                subject,
                &pure_visual_batch,
            )
        })
        .expect("pure visual withdrawal must pass in delta mode");
    let log = reads.lock().unwrap();
    assert!(
        !log.json_reads.iter().any(|(_, k)| {
            k == &unrelated_head_key || k == &unrelated_mat_key || k == &unrelated_facet_key
        }),
        "pure visual withdrawal must not scan unrelated space owners/facets: {:?}",
        log.json_reads
    );
    let _ = MEMORY_FACET_INDEX_NAMESPACE;
}

#[test]
fn nv12_f14_recall_read_view_redacts_tampered_episode_digest_epoch_and_incarnation() {
    let space = "space-f14";
    let subject = "subject-f14";
    let src = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-1".into(),
        device_id: Some("cam-0".into()),
        source_id: "cam-0".into(),
        source_generation: 1,
    };
    let ep = PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.into(),
        subject_id: subject.into(),
        relationship_id: None,
        source: src.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: "ep-f14".into(),
        input_id: "in-f14".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-0".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        audio_free_video_sha256: None,
        observation: Some(VisualObservation {
            scope: PerceptionScope {
                memory_space_id: space.into(),
                subject_id: subject.into(),
                relationship_id: None,
                session_id: "sess-1".into(),
                turn_id: Some("turn-1".into()),
                step_id: None,
            },
            source_key: src,
            revoke_epoch: 0,
            input_id: "in-f14".into(),
            observed_at_unix_ms: Some(1_000),
            text: "A green notebook on the desk.".into(),
            search_terms: vec!["green notebook".into()],
            uncertainty: VisualObservationUncertainty::Low,
            evidence_origin: VisualEvidenceOrigin::BeetleInference {
                provider_id: "vision-1".into(),
                request_receipt_digest: format!("sha256:{}", "d".repeat(64)),
                inference_digest: format!("sha256:{}", "e".repeat(64)),
            },
            classification: VisualClassification {
                subject_attribution: SubjectAttribution::VerifiedCurrentUser,
                attribution_confidence: AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: VisualSensitivity::Ordinary,
                minor_present: false,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["ev-1".into()],
                conflicting_evidence: false,
            },
        }),
        delivery: Some(PerceptionDeliveryEvidenceV1 {
            input_id: "in-f14".into(),
            packet_id: "pkt-f14".into(),
            turn_id: "turn-1".into(),
            final_request_sha256: format!("sha256:{}", "a".repeat(64)),
            sent_media_sha256: format!("sha256:{}", "b".repeat(64)),
            receipt_sha256: format!("sha256:{}", "c".repeat(64)),
        }),
        media: None,
    };
    let ep_key = ep.key().unwrap();
    let source_ref: PerceptionEpisodeSourceRef = ep.source_ref().unwrap();
    let mut entry = make_lt_entry(
        "visual-f14",
        "Visual fact: green notebook on desk",
        "chat-1",
        1000,
    );
    entry.perception_sources = vec![source_ref];

    let valid_val = bm_core::compact_runtime::json::to_value(&ep).unwrap();
    let mut json_map = BTreeMap::new();
    json_map.insert(
        (PERCEPTION_EPISODE_NAMESPACE.into(), ep_key.clone()),
        Some(valid_val),
    );
    let view = RecallReadView::from_test_json(json_map);
    let projected = view
        .project_long_term_evidence_from_view(&entry, &[])
        .unwrap();
    assert_eq!(projected.content, "Visual fact: green notebook on desk");

    let mut tampered_digest = ep.clone();
    tampered_digest.observation.as_mut().unwrap().text = "Tampered text".into();
    let mut tampered_epoch = ep.clone();
    tampered_epoch.revoke_epoch = 7;
    let mut tampered_incarnation = ep.clone();
    tampered_incarnation.source.subject_incarnation = 9;

    for (label, bad_val) in [
        (
            "digest-mismatch",
            bm_core::compact_runtime::json::to_value(&tampered_digest).unwrap(),
        ),
        (
            "revoke-epoch-mismatch",
            bm_core::compact_runtime::json::to_value(&tampered_epoch).unwrap(),
        ),
        (
            "subject-incarnation-mismatch",
            bm_core::compact_runtime::json::to_value(&tampered_incarnation).unwrap(),
        ),
        (
            "corrupt-json-contract",
            serde_json::json!({"memory_space_id": space, "subject_id": subject, "episode_id": "ep-f14"}),
        ),
    ] {
        let mut m = BTreeMap::new();
        m.insert(
            (PERCEPTION_EPISODE_NAMESPACE.into(), ep_key.clone()),
            Some(bad_val),
        );
        let bad_view = RecallReadView::from_test_json(m);
        let res = bad_view
            .project_long_term_evidence_from_view(&entry, &[])
            .unwrap_or_else(|e| panic!("{label} must safely redact instead of crashing: {e}"));
        assert_eq!(
            res,
            entry.clone().redact_perception_derived(),
            "{label} must trigger redact_perception_derived()"
        );
    }
}

#[test]
fn nv12_h01_list_memory_graph_materializes_visual_long_term_nodes_and_hides_after_withdrawal() {
    let profile = crate::runtime::test_host_profile();
    let platform =
        ScopedStoragePlatform::open_in_memory(StoreBackendConfig::in_memory(profile).unwrap())
            .unwrap();
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new("agent-default", "owner-default").unwrap())
        .scope(MemoryScope::new("cli", "sess-h01").unwrap())
        .store(MemoryStoreHandle::from_platform(platform))
        .build()
        .unwrap();
    let space = runtime.memory_space_id().to_string();
    let mounted_subject = runtime.config().scoped_runtime.mounted_subject_id.clone();
    let requester = bm_core::memory::primary_human_subject_id("owner-default");

    let src = PerceptionSourceKey {
        subject_incarnation: 1,
        host_id: "host-h01".into(),
        device_id: Some("cam-h01".into()),
        source_id: "cam-h01".into(),
        source_generation: 1,
    };
    let p_scope = PerceptionScope {
        memory_space_id: space.clone(),
        subject_id: mounted_subject.clone(),
        relationship_id: None,
        session_id: "sess-h01".into(),
        turn_id: Some("turn-h01".into()),
        step_id: None,
    };
    let ev_scope = StoreEventScope::new("agent-default", &mounted_subject, "cli", "sess-h01")
        .with_memory_space(&space)
        .with_subject(&mounted_subject);
    let pstore = runtime.config().store_platform.perception_store();
    pstore
        .register_source_authorization(
            &p_scope,
            &src,
            PerceptionSourceKind::HostVisualObservation,
            0,
            1,
            PerceptionRetentionCeiling::DurableSemantic,
            true,
            ev_scope.clone(),
            "tx-h01-auth".into(),
            1000,
        )
        .unwrap();
    let ep = PerceptionEpisodeEvidenceV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        memory_space_id: space.clone(),
        subject_id: mounted_subject.clone(),
        relationship_id: None,
        source: src.clone(),
        revoke_epoch: 0,
        authorization_generation: 1,
        episode_id: "ep-h01".into(),
        input_id: "in-h01".into(),
        modality: PerceptionModality::Visual,
        source_kind: PerceptionSourceKind::HostVisualObservation,
        origin_ref: PerceptionSourceRef::Sensor {
            sensor_id: "cam-h01".into(),
        },
        time: PerceptionTime {
            observed_at_unix_ms: Some(1_000),
            presented_at_unix_ms: 1_050,
        },
        retention_ceiling: PerceptionRetentionCeiling::DurableSemantic,
        audio_free_video_sha256: None,
        observation: Some(VisualObservation {
            scope: p_scope,
            source_key: src,
            revoke_epoch: 0,
            input_id: "in-h01".into(),
            observed_at_unix_ms: Some(1_000),
            text: "A blue ceramic mug on the desk.".into(),
            search_terms: vec!["blue ceramic mug".into()],
            uncertainty: VisualObservationUncertainty::Low,
            evidence_origin: VisualEvidenceOrigin::BeetleInference {
                provider_id: "vision-1".into(),
                request_receipt_digest: format!("sha256:{}", "d".repeat(64)),
                inference_digest: format!("sha256:{}", "e".repeat(64)),
            },
            classification: VisualClassification {
                subject_attribution: SubjectAttribution::VerifiedCurrentUser,
                attribution_confidence: AttributionConfidence::High,
                visible_person_count: Some(1),
                third_party_present: false,
                sensitivity: VisualSensitivity::Ordinary,
                minor_present: false,
                sensitive_document_present: false,
                attribution_evidence_refs: vec!["ev-1".into()],
                conflicting_evidence: false,
            },
        }),
        delivery: None,
        media: None,
    };
    let (_, source_ref) = pstore
        .persist_perception_episode(ep, None, ev_scope, "tx-h01-ep".into(), 1010)
        .unwrap();

    let mut entry = make_lt_entry(
        "blue-mug",
        "Blue ceramic mug sits on the desk",
        "sess-h01",
        1020,
    );
    entry.perception_sources = vec![source_ref.clone()];
    let mat = LongTermMemoryVersionMaterial::from_current_projection(
        &space,
        &space,
        &entry,
        1020,
        None,
        Vec::new(),
    )
    .unwrap();
    let owner_ref = mat.owner_ref.clone();
    let head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.clone(),
        factual_owner_id: space.clone(),
        owner_ref: owner_ref.clone(),
        current_revision: 1,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: 1,
            content_digest: mat.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let scope_manifest = LongTermMemoryVersionScopeManifest::build_from_bindings(
        &space,
        &space,
        1,
        vec![LongTermMemoryVersionHeadBinding::from_head(&head).unwrap()],
        Vec::new(),
    )
    .unwrap();
    let facet =
        build_long_term_memory_facet_index_doc(&entry, space.clone(), vec![space.clone()], 1)
            .unwrap();
    let mut facet_changes = BTreeMap::new();
    facet_changes.insert(owner_ref.clone(), Some(Box::new(facet)));
    let facet_plan = runtime
        .config()
        .store_platform
        .storage()
        .with_snapshot(|snap| {
            plan_governed_owner_facet_index_changes_in_snapshot(snap, &space, facet_changes, &space)
        })
        .unwrap();
    let ep_key = perception_episode_storage_key(
        &source_ref.memory_space_id,
        &source_ref.subject_id,
        &source_ref.source,
        &source_ref.episode_id,
    )
    .unwrap();
    let root = PerceptionSourceDependentsRootV1::new(
        source_ref.clone(),
        vec![PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
            memory_space_id: source_ref.memory_space_id.clone(),
            subject_id: source_ref.subject_id.clone(),
            relationship_id: None,
            owner_key: long_term_version_material_key(&space, &space, &owner_ref, 1).unwrap(),
            owner_revision: Some(1),
            content_digest: format!("sha256:{}", mat.content_digest),
        }],
    )
    .unwrap();
    let proc_root = ProceduralSourceDependentsRootV1::create(
        space.clone(),
        owner_ref.clone(),
        ProceduralSourcePostImageV1::Present {
            revision: GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1).unwrap(),
            content_digest: format!("sha256:{}", mat.content_digest),
        },
        "seed-h01-lt".into(),
        None,
    )
    .unwrap();
    let mut lt_seed = WriteBatch::new("seed-h01-lt")
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
            key: long_term_version_head_key(&space, &space, &owner_ref).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&head).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
            key: long_term_version_material_key(&space, &space, &owner_ref, 1).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&mat).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.into(),
            key: long_term_version_scope_manifest_key(&space, &space).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&scope_manifest).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: ProceduralSourceDependentsRootV1::key(&space, &owner_ref).unwrap(),
            value: bm_core::compact_runtime::json::to_value(&proc_root).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: ep_key,
            value: bm_core::compact_runtime::json::to_value(&root).unwrap(),
        });
    lt_seed.mutations.extend(facet_plan.mutations);
    runtime
        .config()
        .store_platform
        .storage()
        .commit(lt_seed)
        .unwrap();

    let graph_write = runtime
        .write_temporal_memory_graph(TemporalMemoryGraphWriteRequest {
            operation: "memory_graph.write".into(),
            nodes: vec![MemoryGraphNode {
                node_id: "node-visual-mug".into(),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: "Blue Ceramic Mug".into(),
                evidence_refs: vec![entry.id.clone()],
            }],
            edges: vec![],
            backlinks: vec![EvidenceBacklink {
                source_kind: "long_term".into(),
                source_id: entry.id.clone(),
                fingerprint: "fp:blue-mug".into(),
            }],
            node_owners: vec![TemporalMemoryGraphNodeOwnerRef {
                node_id: "node-visual-mug".into(),
                owner_ref,
            }],
        })
        .unwrap();
    assert!(graph_write.accepted, "{:?}", graph_write.gate_failures);

    let before_graph = runtime
        .list_memory_graph(MemoryGraphListRequest {
            filter: MemoryGraphListFilter::default(),
            view: MemoryGraphInspectView::HostUi,
            limit: 16,
            cursor: None,
        })
        .unwrap();
    assert!(matches!(
        before_graph.graph_state,
        MemoryGraphReadState::Ready { .. }
    ));
    assert_eq!(before_graph.nodes.len(), 1);
    assert_eq!(
        before_graph.nodes[0].display_label.as_deref(),
        Some("blue_mug")
    );
    assert_eq!(before_graph.nodes[0].evidence_refs.len(), 1);
    assert!(before_graph.nodes[0].evidence_refs[0].starts_with("opaque:recall-group:sha256:"));

    let mut public_src = source_ref;
    public_src.subject_id = runtime.subject_id().to_string();
    let del = runtime
        .forget_visual_memory(&requester, public_src, "op-h01-forget")
        .unwrap();
    assert!(del.deleted);
    let after_graph = runtime
        .list_memory_graph(MemoryGraphListRequest {
            filter: MemoryGraphListFilter::default(),
            view: MemoryGraphInspectView::HostUi,
            limit: 16,
            cursor: None,
        })
        .unwrap();
    assert!(
        after_graph.nodes.is_empty(),
        "withdrawn visual node must disappear from list_memory_graph: {:?}",
        after_graph.nodes
    );
}
