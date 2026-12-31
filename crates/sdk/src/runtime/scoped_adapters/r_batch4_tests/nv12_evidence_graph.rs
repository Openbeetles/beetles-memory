//! `NV-12` tests for `F-09` (incremental evidence post-image) and `F-12` (`UntouchedEvidenceOwner`).

use std::sync::{Arc, Mutex};

use bm_core::memory::{
    build_memory_graph_persistence_plan, governed_evidence_source_ref_from_document,
    long_term_version_head_key, long_term_version_material_key, plan_temporal_memory_graph_write,
    EvidenceBacklink, GovernedEvidenceDocument, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    LongTermMemoryHeadManifest, LongTermMemoryRetainedRevisionDigest,
    LongTermMemoryVersionMaterial, MemoryGraphEdge, MemoryGraphNode, MemoryGraphNodeKind,
    MemoryGraphOwnerBinding, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
};

use crate::runtime::recall_store::graph_facet::validate_graph_manifest_closure_with_repair_in_batch;
use crate::runtime::recall_store::manifests::{
    governed_evidence_source_claim_manifest_key, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};
use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::runtime::scoped_adapters::evidence_validators::validate_evidence_effect_address_closure_in_batch;
use crate::runtime::scoped_adapters::graph_closure::temporal_memory_graph_plan_mutations;
use crate::runtime::scoped_adapters::ScopedStoragePlatform;
use crate::storage::config::StoreBackendConfig;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};

use super::{make_evidence_doc, make_lt_entry, open_mem_storage, CountingSnapshot, SnapshotReads};

#[test]
fn nv12_f09_incremental_evidence_post_image_reads_zero_untouched_siblings_and_rejects_tamper() {
    let storage = open_mem_storage();
    let space = "space-f09";
    let subject = "subject-f09";
    let scope = StoreEventScope::new("agent-1", subject, "cli", "chat-1")
        .with_memory_space(space)
        .with_subject(subject);
    let max_entries = storage.capacity().kv_max_entries;

    let mut seed = WriteBatch::new("seed-32-ev");
    let mut bindings = Vec::new();
    let mut sibling_keys = Vec::new();
    let payload = "A".repeat(16 * 1024);
    for i in 0..32u64 {
        let doc = make_evidence_doc(
            space,
            subject,
            &format!("doc-{i:02}"),
            payload.clone(),
            1,
            1000 + i,
        );
        let claim = governed_evidence_source_ref_from_document(&doc).unwrap();
        bindings
            .push(GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc, &claim).unwrap());
        sibling_keys.push(doc.physical_key.clone());
        seed.mutations.push(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: doc.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&doc).unwrap(),
        });
        seed.mutations.push(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
            key: claim.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&claim).unwrap(),
        });
    }
    let manifest_key = governed_evidence_source_claim_manifest_key(space, subject).unwrap();
    let manifest_before =
        GovernedEvidenceSourceClaimManifest::build(space, subject, bindings.clone(), max_entries)
            .unwrap();
    seed.mutations.push(Mutation::PutJson {
        namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
        key: manifest_key.clone(),
        value: bm_core::compact_runtime::json::to_value(&manifest_before).unwrap(),
    });
    storage.commit(seed).unwrap();

    // Insert 33rd document: verify 0 untouched sibling reads & 0 prefix scans.
    let doc33 = make_evidence_doc(
        space,
        subject,
        "doc-32",
        "new document body".into(),
        1,
        2000,
    );
    let claim33 = governed_evidence_source_ref_from_document(&doc33).unwrap();
    let mut next_bindings = bindings.clone();
    next_bindings
        .push(GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc33, &claim33).unwrap());
    let manifest_after =
        GovernedEvidenceSourceClaimManifest::build(space, subject, next_bindings, max_entries)
            .unwrap();
    let mut add33 = WriteBatch::new("add-doc-33")
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: doc33.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&doc33).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
            key: claim33.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&claim33).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
            key: manifest_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&manifest_after).unwrap(),
        });

    let reads = Arc::new(Mutex::new(SnapshotReads::default()));
    storage
        .with_snapshot(|snap| {
            let counting = CountingSnapshot {
                inner: snap,
                reads: Arc::clone(&reads),
            };
            validate_evidence_effect_address_closure_in_batch(
                &counting,
                &scope,
                &mut add33,
                max_entries,
            )
        })
        .expect("33rd evidence document closure must pass");

    let log = reads.lock().unwrap();
    assert!(
        log.prefix_scans.is_empty(),
        "evidence post-image must perform 0 prefix scans: {:?}",
        log.prefix_scans
    );
    for sib in &sibling_keys {
        assert!(
            !log.json_reads
                .iter()
                .any(|(ns, k)| ns == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE && k == sib),
            "untouched sibling document {sib} must not be read"
        );
    }
    drop(log);

    // Negative 1: tampered claim digest must be rejected.
    let mut bad_claim = claim33.clone();
    bad_claim.content_digest =
        "sha256:0000000000000000000000000000000000000000000000000000000000000000".into();
    let mut bad_digest_batch = WriteBatch::new("bad-claim-digest")
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: doc33.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&doc33).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
            key: bad_claim.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&bad_claim).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
            key: manifest_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&manifest_after).unwrap(),
        });
    assert!(storage
        .with_snapshot(|snap| {
            validate_evidence_effect_address_closure_in_batch(
                snap,
                &scope,
                &mut bad_digest_batch,
                max_entries,
            )
        })
        .is_err());

    // Negative 2: SubjectPrivate incarnation transfer must be rejected.
    let doc0_before_raw = storage
        .get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, &sibling_keys[0])
        .unwrap()
        .unwrap();
    let mut doc0_xfer: GovernedEvidenceDocument =
        bm_core::compact_runtime::json::from_value(doc0_before_raw.clone()).unwrap();
    doc0_xfer.owner_incarnation = 2;
    let mut xfer_batch = WriteBatch::new("xfer-incarnation")
        .with_precondition(Precondition::JsonExact {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: doc0_xfer.physical_key.clone(),
            expected: doc0_before_raw,
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: doc0_xfer.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&doc0_xfer).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
            key: manifest_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&manifest_before).unwrap(),
        });
    let post_xfer_err = storage
        .with_snapshot(|snap| {
            crate::runtime::scoped_adapters::evidence_post_image::validate_evidence_post_image_closure(
                snap,
                &scope,
                &mut xfer_batch,
                max_entries,
            )
        })
        .unwrap_err();
    assert!(
        format!("{post_xfer_err:?}")
            .contains("private evidence cannot transfer to another subject incarnation"),
        "unexpected post-image error: {post_xfer_err:?}"
    );
    let xfer_err = storage
        .with_snapshot(|snap| {
            validate_evidence_effect_address_closure_in_batch(
                snap,
                &scope,
                &mut xfer_batch,
                max_entries,
            )
        })
        .unwrap_err();
    assert!(
        format!("{xfer_err:?}").contains("invalid evidence owner mutation: IdentityMismatch"),
        "unexpected entry error: {xfer_err:?}"
    );

    // Negative 3: dropping a prior manifest binding without deleting owner/claim must fail.
    let mut dropped_bindings = bindings[1..].to_vec();
    dropped_bindings
        .push(GovernedEvidenceOwnerClaimBinding::from_document_claim(&doc33, &claim33).unwrap());
    let dropped_manifest =
        GovernedEvidenceSourceClaimManifest::build(space, subject, dropped_bindings, max_entries)
            .unwrap();
    let mut drop_batch = WriteBatch::new("drop-prior-binding")
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
            key: doc33.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&doc33).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
            key: claim33.physical_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&claim33).unwrap(),
        })
        .with_mutation(Mutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
            key: manifest_key,
            value: bm_core::compact_runtime::json::to_value(&dropped_manifest).unwrap(),
        });
    assert!(storage
        .with_snapshot(|snap| {
            validate_evidence_effect_address_closure_in_batch(
                snap,
                &scope,
                &mut drop_batch,
                max_entries,
            )
        })
        .is_err());
}

#[test]
fn nv12_f12_graph_post_image_untouched_evidence_skips_doc_read_and_json_exact() {
    let profile = crate::runtime::test_host_profile();
    let platform =
        ScopedStoragePlatform::open_in_memory(StoreBackendConfig::in_memory(profile).unwrap())
            .unwrap();
    let space = platform.event_scope().memory_space_id.clone();
    let subject = platform.event_scope().subject_id.clone();
    let max_entries = platform.storage().capacity().kv_max_entries;

    let ev_doc = make_evidence_doc(&space, &subject, "ev-untouched", "X".repeat(8192), 1, 1000);
    let ev_claim = governed_evidence_source_ref_from_document(&ev_doc).unwrap();
    let ev_binding =
        GovernedEvidenceOwnerClaimBinding::from_document_claim(&ev_doc, &ev_claim).unwrap();
    let ev_manifest_key = governed_evidence_source_claim_manifest_key(&space, &subject).unwrap();
    let ev_manifest =
        GovernedEvidenceSourceClaimManifest::build(&space, &subject, vec![ev_binding], max_entries)
            .unwrap();

    let lt_entry = make_lt_entry("lt-g1", "Graph fact one", "chat-1", 1000);
    let lt_mat = LongTermMemoryVersionMaterial::from_current_projection(
        &space,
        &space,
        &lt_entry,
        1000,
        None,
        Vec::new(),
    )
    .unwrap();
    let lt_owner = lt_mat.owner_ref.clone();
    let lt_head = LongTermMemoryHeadManifest {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: space.clone(),
        factual_owner_id: space.clone(),
        owner_ref: lt_owner.clone(),
        current_revision: lt_mat.owner_revision,
        retained_revision_digests: vec![LongTermMemoryRetainedRevisionDigest {
            owner_revision: lt_mat.owner_revision,
            content_digest: lt_mat.content_digest.clone(),
        }],
        terminal_transition_ref: None,
        manifest_revision: 1,
    };
    let lt_head_key = long_term_version_head_key(&space, &space, &lt_owner).unwrap();
    let lt_mat_key = long_term_version_material_key(&space, &space, &lt_owner, 1).unwrap();

    platform
        .storage()
        .commit(
            WriteBatch::new("seed-f12-owners")
                .with_mutation(Mutation::PutJson {
                    namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.into(),
                    key: ev_doc.physical_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&ev_doc).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.into(),
                    key: ev_claim.physical_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&ev_claim).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.into(),
                    key: ev_manifest_key,
                    value: bm_core::compact_runtime::json::to_value(&ev_manifest).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: lt_head_key,
                    value: bm_core::compact_runtime::json::to_value(&lt_head).unwrap(),
                })
                .with_mutation(Mutation::PutJson {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: lt_mat_key,
                    value: bm_core::compact_runtime::json::to_value(&lt_mat).unwrap(),
                }),
        )
        .unwrap();

    let ev_owner = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::EvidenceDocument,
        ev_doc.document_id.clone(),
    );
    let nodes = vec![
        MemoryGraphNode {
            node_id: "node-ev".into(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: "Evidence Node".into(),
            evidence_refs: vec![ev_doc.document_id.clone()],
        },
        MemoryGraphNode {
            node_id: "node-lt".into(),
            kind: MemoryGraphNodeKind::MemoryRecord,
            label: "LongTerm Node".into(),
            evidence_refs: vec![lt_entry.id.clone()],
        },
    ];
    let backlinks = vec![
        EvidenceBacklink {
            source_kind: "evidence_document".into(),
            source_id: ev_doc.document_id.clone(),
            fingerprint: "fp:ev-untouched".into(),
        },
        EvidenceBacklink {
            source_kind: "long_term".into(),
            source_id: lt_entry.id.clone(),
            fingerprint: "fp:lt-g1".into(),
        },
    ];
    let graph_plan = plan_temporal_memory_graph_write(
        "memory_graph.write",
        nodes,
        Vec::<MemoryGraphEdge>::new(),
        backlinks,
    );
    assert!(graph_plan.accepted, "{:?}", graph_plan.gate_failures);
    let persistence = build_memory_graph_persistence_plan(
        space.clone(),
        subject.clone(),
        1,
        graph_plan.nodes.clone(),
        graph_plan.edges.clone(),
        graph_plan.backlinks.clone(),
        vec![
            MemoryGraphOwnerBinding {
                node_id: "node-ev".into(),
                owner_ref: ev_owner,
                owner_revision: ev_doc.owner_revision,
                visible: true,
            },
            MemoryGraphOwnerBinding {
                node_id: "node-lt".into(),
                owner_ref: lt_owner,
                owner_revision: 1,
                visible: true,
            },
        ],
    );
    assert!(persistence.accepted);
    let planned = temporal_memory_graph_plan_mutations(&graph_plan, &persistence, None).unwrap();
    let mut plan_batch = WriteBatch::new("graph-f12");
    plan_batch.mutations.extend(planned.mutations);

    let reads = Arc::new(Mutex::new(SnapshotReads::default()));
    platform
        .storage()
        .with_snapshot(|snap| {
            let counting = CountingSnapshot {
                inner: snap,
                reads: Arc::clone(&reads),
            };
            validate_graph_manifest_closure_with_repair_in_batch(
                &counting,
                &space,
                &mut plan_batch,
                false,
            )
        })
        .expect("graph post-image closure must accept untouched evidence via manifest fast path");

    let log = reads.lock().unwrap();
    assert!(
        !log.json_reads
            .iter()
            .any(|(ns, k)| ns == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE && k == &ev_doc.physical_key),
        "UntouchedEvidenceOwner fast path must skip reading untouched evidence doc"
    );
    assert!(
        log.prefix_scans.is_empty(),
        "graph_facet scoped_graph_after_keys must not use list_json_prefix: {:?}",
        log.prefix_scans
    );
    assert!(
        !plan_batch.preconditions.iter().any(|p| matches!(
            p,
            Precondition::JsonExact { namespace, key, .. }
                if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE && key == &ev_doc.physical_key
        )),
        "untouched evidence doc must not be cloned into Precondition::JsonExact"
    );
}
