mod support;

use bm_core::budget::StoreRuntimeBudget;
use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    bind_long_term_version_creation, build_governed_evidence_document_facet_index_doc,
    build_long_term_memory_facet_index_doc, build_memory_graph_persistence_plan,
    canonical_recall_evidence_group, governed_evidence_document_content_digest,
    governed_evidence_source_ref_from_document, long_term_version_head_key,
    long_term_version_material_key, memory_facet_manifest_key, memory_graph_scope_manifest_key,
    scoped_governed_evidence_document_key, scoped_long_term_control_storage_key,
    scoped_memory_facet_owner_storage_key, scoped_memory_graph_storage_key, ControlEffectRef,
    EvidenceBacklink, GovernedEvidenceDocument, GovernedEvidenceDocumentChunk,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    GovernedOwnerRevisionRef, GovernedOwnerTermination, GovernedOwnerTransition,
    LongTermControlOperation, LongTermMemoryConfidence, LongTermMemoryControlAuditEvent,
    LongTermMemoryControlRevision, LongTermMemoryCorrectionEvidence,
    LongTermMemoryCorrectionLifecycle, LongTermMemoryEntry, LongTermMemoryFreshness,
    LongTermMemoryGovernedContent, LongTermMemoryHumanConfirmationEvidence, LongTermMemoryKind,
    LongTermMemoryProvenance, LongTermMemorySourceScope, LongTermMemorySourceType,
    LongTermMemoryTombstone, LongTermMemoryVersionCreateIntent, LongTermMemoryVersionMaterial,
    LongTermMemoryVersionOrigin, LongTermMemoryVersionScopeManifest, LongTermVersionRetentionLease,
    MemoryEvidenceAuthority, MemoryFacetIndexDoc, MemoryFacetIndexManifest,
    MemoryFacetOwnerVersion, MemoryFacetPostingDoc, MemoryFacetPostingRevision,
    MemoryGovernanceSelector, MemoryGovernanceSuppressionDuration, MemoryGraphNode,
    MemoryGraphNodeKind, MemoryGraphOwnerBinding, MemoryLongTermGovernancePolicy,
    MemoryPrivacyClass, MemorySubjectVisibilityPolicy, LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    LONG_TERM_CONTROL_REVISION_NAMESPACE, LONG_TERM_CONTROL_SCHEMA_VERSION,
    LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
    LONG_TERM_GOVERNANCE_POLICY_NAMESPACE, LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
    MEMORY_FACET_INDEX_NAMESPACE, MEMORY_FACET_POSTING_NAMESPACE, MEMORY_FACET_SCHEMA_VERSION,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_INDEX_NAMESPACE,
    MEMORY_GRAPH_MANIFEST_NAMESPACE, MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
    MEMORY_GRAPH_NODE_NAMESPACE, MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::platform::Platform as _;
use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};
use std::thread;

use bm_sdk::nonproduction_replay_harness::{
    GovernedEvidenceOwnerClaimBinding, GovernedEvidenceSourceClaimManifest, MemoryStoreEvent,
    MemoryStoreEventKind, ReplayGovernedBatch, ReplayGovernedMutation, ReplayJsonPrecondition,
    StoreBackendConfig, StoreEventScope, StorePlatform, StoreSnapshot,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, LONG_TERM_HEAD_MANIFEST_NAMESPACE,
    LONG_TERM_VERSION_MATERIAL_NAMESPACE, LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct DocEntry {
    namespace: String,
    key: String,
    value: serde_json::Value,
}

fn snap_docs(snapshot: &StoreSnapshot) -> Vec<DocEntry> {
    let mut out = Vec::new();
    for (namespace, rows) in &snapshot.json {
        for (key, value) in rows {
            out.push(DocEntry {
                namespace: namespace.clone(),
                key: key.clone(),
                value: value.clone(),
            });
        }
    }
    out
}

fn extend_snap_docs(snapshot: &mut StoreSnapshot, docs: impl IntoIterator<Item = DocEntry>) {
    for doc in docs {
        snapshot
            .json
            .entry(doc.namespace)
            .or_default()
            .insert(doc.key, doc.value);
    }
}
use serde_json::json;

fn transaction_budget(event_log_max_items: usize) -> StoreRuntimeBudget {
    StoreRuntimeBudget {
        metric_source_max_items: 1,
        event_log_max_items,
        kv_max_entries: 256,
        blob_max_bytes: 1024,
        snapshot_max_bytes: 16_384,
        logical_namespace_max_bytes: 64,
        logical_key_max_bytes: 64,
        event_record_key_max_bytes: 64,
        export_max_bytes: 16_384,
        import_max_bytes: 16_384,
    }
}

fn typed_control_revision(
    revision_id: &str,
    record_id: &str,
    factual_owner_id: &str,
) -> LongTermMemoryControlRevision {
    let owner_ref =
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, record_id.to_string());
    let transition = GovernedOwnerTransition {
        predecessor: GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1)
            .expect("predecessor revision"),
        terminated_at: 2,
        termination: GovernedOwnerTermination::Corrected,
        successor: Some(
            GovernedOwnerRevisionRef::try_new(owner_ref, 2).expect("successor revision"),
        ),
    };
    let mut revision = LongTermMemoryControlRevision {
        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
        revision_id: revision_id.to_string(),
        memory_space_id: "system".to_string(),
        factual_owner_id: factual_owner_id.to_string(),
        operation: LongTermControlOperation::Correct,
        basis: bm_core::memory::LongTermTransitionBasis::ExplicitControl,
        invalidation_reason_code: None,
        transition,
        predecessor_material_digest: "a".repeat(64),
        successor_material_digest: Some("b".repeat(64)),
        governed_evidence_refs: Vec::new(),
        reason: "test".to_string(),
        actor_subject_id: None,
        created_at: 1,
        content_digest: String::new(),
    };
    revision.content_digest = revision
        .canonical_content_digest()
        .expect("control revision digest");
    revision
}

fn put_blob(key: &str, value: &[u8]) -> ReplayGovernedMutation {
    ReplayGovernedMutation::PutBlob {
        namespace: "state_fs".to_string(),
        key: key.to_string(),
        value: value.to_vec(),
    }
}

fn put_graph_json(namespace: &str, key: &str) -> ReplayGovernedMutation {
    ReplayGovernedMutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: json!({
            "id": key,
            "namespace": namespace,
            "evidence_refs": ["turn:1"]
        }),
    }
}

fn graph_owner_for(owner_id: &str) -> LongTermMemoryEntry {
    LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,

        id: owner_id.to_string(),
        kind: LongTermMemoryKind::Project,
        topic: "graph exact closure".to_string(),
        content: "Graph exact closure owner.".to_string(),
        keywords: vec!["graph".to_string()],
        privacy: MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some("chat:graph".to_string()),
        source_type: LongTermMemorySourceType::Conversation,
        source_scope: LongTermMemorySourceScope::User,
        subject_visibility: bm_core::memory::MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::ProgramMemoryCanonical),
        confidence: LongTermMemoryConfidence::High,
        freshness: LongTermMemoryFreshness::Dynamic,
        stale_hint: Default::default(),
        supporting_citations: vec!["evidence:graph".to_string()],
        canonical_entities: Vec::new(),
        evidence_count: 1,
        created_at: 1,
        updated_at: 1,
        observed_at: 1,
        last_confirmed_at: None,
        source_revision: Some(1),
        owner_revision: 1,
        last_used_at: 0,
    }
}

fn graph_owner() -> LongTermMemoryEntry {
    graph_owner_for("owner:graph")
}

fn typed_long_term_scope_docs(
    memory_space_id: &str,
    factual_owner_id: &str,
    owners: Vec<LongTermMemoryEntry>,
) -> Vec<DocEntry> {
    let lease = LongTermVersionRetentionLease::try_new(1).expect("retention lease");
    let mut materials = Vec::with_capacity(owners.len());
    let mut heads = Vec::with_capacity(owners.len());
    let mut facets = Vec::with_capacity(owners.len());
    let mut posting_owners = BTreeMap::<String, Vec<MemoryFacetOwnerVersion>>::new();
    for owner in owners {
        let facet = build_long_term_memory_facet_index_doc(
            &owner,
            memory_space_id,
            vec![factual_owner_id.to_string()],
            owner.owner_revision,
        )
        .expect("build typed long-term facet owner");
        let owner_version = MemoryFacetOwnerVersion {
            owner_ref: facet.owner_ref.clone(),
            owner_revision: facet.owner_revision,
            facet_index_revision: facet.facet_index_revision,
        };
        for posting_key in facet
            .posting_keys_for_subject(factual_owner_id)
            .expect("build typed long-term facet postings")
        {
            posting_owners
                .entry(posting_key)
                .or_default()
                .push(owner_version.clone());
        }
        facets.push(facet);
        let requested_at = owner.updated_at;
        let creation = bind_long_term_version_creation(
            LongTermMemoryVersionCreateIntent {
                memory_space_id: memory_space_id.to_string(),
                factual_owner_id: factual_owner_id.to_string(),
                projection: owner,
                governed_evidence_refs: Vec::new(),
                requested_at,
            },
            lease,
        )
        .expect("bind typed long-term owner");
        materials.push(creation.material);
        heads.push(creation.head);
    }
    let root = LongTermMemoryVersionScopeManifest::build(
        memory_space_id,
        factual_owner_id,
        1,
        &heads,
        &materials,
        &[],
        &[],
        lease.max_retained_revisions_per_owner(),
        &[],
    )
    .expect("build typed long-term scope root");
    let postings = posting_owners
        .into_iter()
        .map(|(posting_key, mut owner_versions)| {
            owner_versions.sort();
            MemoryFacetPostingDoc {
                schema_version: MEMORY_FACET_SCHEMA_VERSION,
                memory_space_id: memory_space_id.to_string(),
                subject_id: factual_owner_id.to_string(),
                posting_key,
                revision: 1,
                owner_versions,
            }
        })
        .collect::<Vec<_>>();
    let mut owner_versions = facets
        .iter()
        .map(|facet| MemoryFacetOwnerVersion {
            owner_ref: facet.owner_ref.clone(),
            owner_revision: facet.owner_revision,
            facet_index_revision: facet.facet_index_revision,
        })
        .collect::<Vec<_>>();
    owner_versions.sort();
    let facet_manifest = MemoryFacetIndexManifest {
        schema_version: MEMORY_FACET_SCHEMA_VERSION,
        memory_space_id: memory_space_id.to_string(),
        subject_id: factual_owner_id.to_string(),
        owner_doc_count: facets.len(),
        posting_doc_count: postings.len(),
        revision: 1,
        owner_versions,
        posting_revisions: postings
            .iter()
            .map(|posting| MemoryFacetPostingRevision {
                posting_key: posting.posting_key.clone(),
                revision: posting.revision,
            })
            .collect(),
    };

    let mut docs =
        Vec::with_capacity(materials.len() + heads.len() + facets.len() + postings.len() + 2);
    // Imported synthetic owners need the same source closure as owners created
    // by a governed transaction. A bare head/material pair is not a complete
    // Store v14 source and must not earn a read proof from an Exact condition.
    for material in &materials {
        let source = bm_core::memory::ProceduralSourceDependentsRootV1::create(
            memory_space_id.to_string(),
            material.owner_ref.clone(),
            bm_core::memory::ProceduralSourcePostImageV1::Present {
                revision: bm_core::memory::GovernedOwnerRevisionRef::try_new(
                    material.owner_ref.clone(),
                    material.owner_revision,
                )
                .expect("fixture source revision"),
                content_digest: format!("sha256:{}", material.content_digest),
            },
            "synthetic-graph-owner-creation".to_string(),
            None,
        )
        .expect("fixture source root");
        docs.push(DocEntry {
            namespace: "procedural_source_dependents".to_string(),
            key: source.physical_key.clone(),
            value: serde_json::to_value(source).expect("serialize fixture source root"),
        });
    }
    docs.extend(materials.iter().map(|material| {
        DocEntry {
            namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.to_string(),
            key: long_term_version_material_key(
                memory_space_id,
                factual_owner_id,
                &material.owner_ref,
                material.owner_revision,
            )
            .expect("material key"),
            value: serde_json::to_value(material).expect("serialize material"),
        }
    }));
    docs.extend(heads.iter().map(|head| {
        DocEntry {
            namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.to_string(),
            key: long_term_version_head_key(memory_space_id, factual_owner_id, &head.owner_ref)
                .expect("head key"),
            value: serde_json::to_value(head).expect("serialize head"),
        }
    }));
    docs.push(DocEntry {
        namespace: LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
        key: root.physical_key.clone(),
        value: serde_json::to_value(root).expect("serialize scope root"),
    });
    docs.extend(facets.iter().map(|facet| {
        DocEntry {
            namespace: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
            key: scoped_memory_facet_owner_storage_key(
                memory_space_id,
                factual_owner_id,
                &facet.owner_ref,
            )
            .expect("facet owner key"),
            value: serde_json::to_value(facet).expect("serialize facet owner"),
        }
    }));
    docs.extend(postings.iter().map(|posting| DocEntry {
        namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
        key: posting.posting_key.clone(),
        value: serde_json::to_value(posting).expect("serialize facet posting"),
    }));
    docs.push(DocEntry {
        namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
        key: memory_facet_manifest_key(memory_space_id, factual_owner_id)
            .expect("facet manifest key"),
        value: serde_json::to_value(facet_manifest).expect("serialize facet manifest"),
    });
    docs
}

fn typed_long_term_scope_docs_without_facets(
    memory_space_id: &str,
    factual_owner_id: &str,
    owners: Vec<LongTermMemoryEntry>,
) -> Vec<DocEntry> {
    typed_long_term_scope_docs(memory_space_id, factual_owner_id, owners)
        .into_iter()
        .filter(|doc| {
            doc.namespace != MEMORY_FACET_INDEX_NAMESPACE
                && doc.namespace != MEMORY_FACET_POSTING_NAMESPACE
                // This helper builds a mutation, not an imported snapshot;
                // the Store alone derives source roots for live writes.
                && doc.namespace != "procedural_source_dependents"
        })
        .collect()
}

#[test]
fn snapshot_import_rejects_previous_schema_or_missing_provenance_material_without_partial_state() {
    for case in ["previous-schema", "missing-provenance"] {
        let source = support::open_store_in_memory(
            StoreBackendConfig::in_memory(
                ProfileId::native_dev_full().expect("native dev-full profile"),
            )
            .expect("source config"),
        )
        .expect("source store");
        let mut incoming = source.export_store_snapshot().expect("source snapshot");
        extend_snap_docs(
            &mut incoming,
            typed_long_term_scope_docs(
                "system",
                "system",
                vec![graph_owner_for(&format!("owner:material-{case}"))],
            ),
        );
        let material = incoming
            .json
            .get_mut(LONG_TERM_VERSION_MATERIAL_NAMESPACE)
            .and_then(|rows| rows.values_mut().next())
            .expect("typed material");
        match case {
            "previous-schema" => material["schema_version"] = json!(7),
            "missing-provenance" => {
                material["governed_content"]
                    .as_object_mut()
                    .expect("governed content")
                    .remove("provenance");
            }
            _ => unreachable!(),
        }

        let target = support::open_store_in_memory(
            StoreBackendConfig::in_memory(
                ProfileId::native_dev_full().expect("native dev-full profile"),
            )
            .expect("target config"),
        )
        .expect("target store");
        target
            .state_fs()
            .write("existing/state", case.as_bytes())
            .expect("seed existing target bytes");
        let before = target.export_store_snapshot().expect("target before");
        let before_events = target.read_events().expect("target events before");

        let error = target
            .import_store_snapshot(&incoming)
            .expect_err("invalid long-term material must fail closed");

        assert_eq!(error.stage(), "store_snapshot_import", "case={case}");
        assert_eq!(
            target.export_store_snapshot().unwrap(),
            before,
            "case={case}"
        );
        assert_eq!(target.read_events().unwrap(), before_events, "case={case}");
    }
}

fn raw_graph_docs(platform: &StorePlatform) -> Vec<DocEntry> {
    let mut docs = [
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        MEMORY_GRAPH_NODE_NAMESPACE,
        bm_core::memory::MEMORY_GRAPH_EDGE_NAMESPACE,
        bm_core::memory::MEMORY_GRAPH_BACKLINK_NAMESPACE,
    ]
    .into_iter()
    .flat_map(|namespace| {
        platform
            .read_json_namespace_unchecked_for_nonproduction_harness(namespace)
            .unwrap_or_else(|error| panic!("read raw graph namespace {namespace}: {error}"))
            .into_iter()
            .map(move |(key, value)| DocEntry {
                namespace: namespace.to_string(),
                key,
                value,
            })
    })
    .collect::<Vec<_>>();
    docs.sort_by(|left, right| {
        left.namespace
            .cmp(&right.namespace)
            .then_with(|| left.key.cmp(&right.key))
    });
    docs
}

fn typed_graph_closure_for(
    memory_space_id: &str,
    subject_id: &str,
    owner_id: &str,
) -> Vec<ReplayGovernedMutation> {
    typed_graph_closure_for_owner(
        memory_space_id,
        subject_id,
        owner_id,
        GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id),
        1,
    )
}

fn typed_graph_closure_for_owner(
    memory_space_id: &str,
    subject_id: &str,
    node_id: &str,
    owner_ref: GovernedMemoryOwnerRef,
    owner_revision: u64,
) -> Vec<ReplayGovernedMutation> {
    let node = MemoryGraphNode {
        node_id: node_id.to_string(),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "Graph exact closure owner".to_string(),
        evidence_refs: vec!["evidence:graph".to_string()],
    };
    let backlink = EvidenceBacklink {
        source_kind: "long_term_memory".to_string(),
        source_id: "evidence:graph".to_string(),
        fingerprint: "fingerprint:graph".to_string(),
    };
    let plan = build_memory_graph_persistence_plan(
        memory_space_id,
        subject_id,
        1,
        vec![node.clone()],
        Vec::new(),
        vec![backlink.clone()],
        vec![MemoryGraphOwnerBinding {
            node_id: node_id.to_string(),
            owner_ref,
            owner_revision,
            visible: true,
        }],
    );
    assert!(plan.accepted, "{:?}", plan.failures);
    let manifest = plan.scope_manifest.expect("scope manifest");
    let revision = plan.revision.expect("revision");
    let node_membership = plan
        .node_memberships
        .into_iter()
        .next()
        .expect("node membership");
    let backlink_membership = plan
        .backlink_memberships
        .into_iter()
        .next()
        .expect("backlink membership");
    let index = plan
        .recall_indexes
        .into_iter()
        .next()
        .expect("recall index");

    vec![
        put_json(
            MEMORY_GRAPH_NODE_NAMESPACE,
            &node_membership.document_key,
            serde_json::to_value(node).expect("serialize node"),
        ),
        put_json(
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
            &backlink_membership.document_key,
            serde_json::to_value(backlink).expect("serialize backlink"),
        ),
        put_json(
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &node_membership.membership_key,
            serde_json::to_value(&node_membership).expect("serialize node membership"),
        ),
        put_json(
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &backlink_membership.membership_key,
            serde_json::to_value(&backlink_membership).expect("serialize backlink membership"),
        ),
        put_json(
            MEMORY_GRAPH_INDEX_NAMESPACE,
            &index.index_key,
            serde_json::to_value(&index).expect("serialize recall index"),
        ),
        put_json(
            MEMORY_GRAPH_REVISION_NAMESPACE,
            &revision.revision_key,
            serde_json::to_value(&revision).expect("serialize revision"),
        ),
        put_json(
            MEMORY_GRAPH_MANIFEST_NAMESPACE,
            &memory_graph_scope_manifest_key(memory_space_id, subject_id),
            serde_json::to_value(manifest).expect("serialize manifest"),
        ),
    ]
}

const GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE: &str = "governed_evidence_documents";
const GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE: &str = "governed_evidence_source_refs";

fn governed_evidence_document(document_id: &str, owner_revision: u64) -> GovernedEvidenceDocument {
    let memory_space_id = "system";
    let source_locator = "opaque://store-contract/evidence-owner".to_string();
    let canonical_evidence_group = canonical_recall_evidence_group("evidence:store-contract:owner");
    let body = "Evidence owners require facet and graph projection cascades.".to_string();
    let chunks = vec![GovernedEvidenceDocumentChunk {
        identity: "section:owner-cascade".to_string(),
        ordinal: 0,
        body: "typed owner closure".to_string(),
    }];
    GovernedEvidenceDocument {
        schema_version: bm_core::memory::GOVERNED_EVIDENCE_DOCUMENT_SCHEMA_VERSION,
        physical_key: scoped_governed_evidence_document_key(memory_space_id, document_id)
            .expect("evidence owner key"),
        memory_space_id: memory_space_id.to_string(),
        mounted_subject_id: "system".to_string(),
        owner_incarnation: 1,
        document_id: document_id.to_string(),
        scope: bm_core::memory::EvidenceDocumentScope::SubjectPrivate,
        collection_id: None,
        logical_document_id: None,
        part_index: None,
        part_count: None,
        valid_from: None,
        valid_until: None,
        source_kind: GovernedEvidenceDocumentSourceKind::StructuredMaterial,
        source_locator: source_locator.clone(),
        canonical_evidence_group: canonical_evidence_group.clone(),
        evidence_family_group: None,
        source_revision: owner_revision,
        owner_revision,
        content_digest: governed_evidence_document_content_digest(
            &source_locator,
            &canonical_evidence_group,
            None,
            &body,
            &chunks,
        ),
        body,
        chunks,
        authority: MemoryEvidenceAuthority::UserAsserted,
        privacy: MemoryPrivacyClass::SharedWithSubject,
        observed_at: 10,
        created_at: 10,
        updated_at: 10 + owner_revision - 1,
    }
}

fn evidence_facet_state(
    document: &GovernedEvidenceDocument,
) -> (
    MemoryFacetIndexDoc,
    Vec<MemoryFacetPostingDoc>,
    MemoryFacetIndexManifest,
) {
    let facet = build_governed_evidence_document_facet_index_doc(
        document,
        vec![document.mounted_subject_id.clone()],
        document.owner_revision,
    )
    .expect("valid evidence facet owner");
    let owner_version = MemoryFacetOwnerVersion {
        owner_ref: facet.owner_ref.clone(),
        owner_revision: facet.owner_revision,
        facet_index_revision: facet.facet_index_revision,
    };
    let postings = facet
        .posting_keys_for_subject(&document.mounted_subject_id)
        .expect("evidence facet posting keys")
        .into_iter()
        .map(|posting_key| MemoryFacetPostingDoc {
            schema_version: MEMORY_FACET_SCHEMA_VERSION,
            memory_space_id: document.memory_space_id.clone(),
            subject_id: document.mounted_subject_id.clone(),
            posting_key,
            revision: document.owner_revision,
            owner_versions: vec![owner_version.clone()],
        })
        .collect::<Vec<_>>();
    let manifest = MemoryFacetIndexManifest {
        schema_version: MEMORY_FACET_SCHEMA_VERSION,
        memory_space_id: document.memory_space_id.clone(),
        subject_id: document.mounted_subject_id.clone(),
        owner_doc_count: 1,
        posting_doc_count: postings.len(),
        revision: document.owner_revision,
        owner_versions: vec![owner_version],
        posting_revisions: postings
            .iter()
            .map(|posting| MemoryFacetPostingRevision {
                posting_key: posting.posting_key.clone(),
                revision: posting.revision,
            })
            .collect(),
    };
    (facet, postings, manifest)
}

fn evidence_facet_cascade(
    before: Option<&GovernedEvidenceDocument>,
    after: &GovernedEvidenceDocument,
) -> (Vec<ReplayGovernedMutation>, Vec<ReplayJsonPrecondition>) {
    let (after_facet, after_postings, after_manifest) = evidence_facet_state(after);
    let before_state = before.map(evidence_facet_state);
    if let Some((_, before_postings, _)) = before_state.as_ref() {
        assert_eq!(
            before_postings
                .iter()
                .map(|posting| &posting.posting_key)
                .collect::<Vec<_>>(),
            after_postings
                .iter()
                .map(|posting| &posting.posting_key)
                .collect::<Vec<_>>(),
            "revision-only evidence update must preserve posting identities"
        );
    }

    let facet_key = scoped_memory_facet_owner_storage_key(
        &after.memory_space_id,
        &after.mounted_subject_id,
        &after_facet.owner_ref,
    )
    .expect("evidence facet owner key");
    let manifest_key = memory_facet_manifest_key(&after.memory_space_id, &after.mounted_subject_id)
        .expect("evidence facet manifest key");
    let after_source_ref =
        governed_evidence_source_ref_from_document(after).expect("valid evidence source ref");
    let before_source_ref = before.map(|document| {
        governed_evidence_source_ref_from_document(document)
            .expect("valid prior evidence source ref")
    });
    let after_source_claim_manifest = GovernedEvidenceSourceClaimManifest::build(
        &after.memory_space_id,
        &after.mounted_subject_id,
        [
            GovernedEvidenceOwnerClaimBinding::from_document_claim(after, &after_source_ref)
                .expect("valid evidence owner-claim binding"),
        ],
        256,
    )
    .expect("valid evidence source claim manifest");
    let before_source_claim_manifest =
        before
            .zip(before_source_ref.as_ref())
            .map(|(document, source_ref)| {
                GovernedEvidenceSourceClaimManifest::build(
                    &document.memory_space_id,
                    &document.mounted_subject_id,
                    [
                        GovernedEvidenceOwnerClaimBinding::from_document_claim(
                            document, source_ref,
                        )
                        .expect("valid prior evidence owner-claim binding"),
                    ],
                    256,
                )
                .expect("valid prior evidence source claim manifest")
            });
    let mut mutations = vec![ReplayGovernedMutation::PutJson {
        namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
        key: after.physical_key.clone(),
        value: serde_json::to_value(after).expect("serialize evidence owner"),
    }];
    if let Some(before_source_ref) = before_source_ref.as_ref() {
        if before_source_ref.physical_key != after_source_ref.physical_key {
            mutations.push(ReplayGovernedMutation::DeleteJson {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: before_source_ref.physical_key.clone(),
            });
        }
    }
    mutations.extend([
        ReplayGovernedMutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
            key: after_source_ref.physical_key.clone(),
            value: serde_json::to_value(&after_source_ref).expect("serialize evidence source ref"),
        },
        ReplayGovernedMutation::PutJson {
            namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            key: after_source_claim_manifest.physical_key.clone(),
            value: serde_json::to_value(&after_source_claim_manifest)
                .expect("serialize evidence source claim manifest"),
        },
        put_json(
            MEMORY_FACET_INDEX_NAMESPACE,
            &facet_key,
            serde_json::to_value(&after_facet).expect("serialize evidence facet owner"),
        ),
    ]);
    mutations.extend(after_postings.iter().map(|posting| {
        put_json(
            MEMORY_FACET_POSTING_NAMESPACE,
            &posting.posting_key,
            serde_json::to_value(posting).expect("serialize evidence facet posting"),
        )
    }));
    mutations.push(put_json(
        MEMORY_FACET_POSTING_NAMESPACE,
        &manifest_key,
        serde_json::to_value(&after_manifest).expect("serialize evidence facet manifest"),
    ));

    let mut preconditions = Vec::new();
    match before {
        Some(before) => {
            preconditions.push(ReplayJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: before.physical_key.clone(),
                value: serde_json::to_value(before).expect("serialize prior evidence owner"),
            });
            let before_source_ref = before_source_ref
                .as_ref()
                .expect("prior evidence source ref");
            preconditions.push(ReplayJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: before_source_ref.physical_key.clone(),
                value: serde_json::to_value(before_source_ref)
                    .expect("serialize prior evidence source ref"),
            });
            let before_source_claim_manifest = before_source_claim_manifest
                .as_ref()
                .expect("prior evidence source claim manifest");
            preconditions.push(ReplayJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                key: before_source_claim_manifest.physical_key.clone(),
                value: serde_json::to_value(before_source_claim_manifest)
                    .expect("serialize prior evidence source claim manifest"),
            });
            if before_source_ref.physical_key != after_source_ref.physical_key {
                preconditions.push(ReplayJsonPrecondition::Absent {
                    namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    key: after_source_ref.physical_key.clone(),
                });
            }
        }
        None => {
            preconditions.push(ReplayJsonPrecondition::Absent {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: after.physical_key.clone(),
            });
            preconditions.push(ReplayJsonPrecondition::Absent {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: after_source_ref.physical_key.clone(),
            });
            preconditions.push(ReplayJsonPrecondition::Absent {
                namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                key: after_source_claim_manifest.physical_key.clone(),
            });
        }
    }
    match before_state {
        Some((before_facet, before_postings, before_manifest)) => {
            preconditions.push(ReplayJsonPrecondition::Exact {
                namespace: MEMORY_FACET_INDEX_NAMESPACE.to_string(),
                key: facet_key,
                value: serde_json::to_value(before_facet)
                    .expect("serialize prior evidence facet owner"),
            });
            preconditions.extend(before_postings.into_iter().map(|posting| {
                let key = posting.posting_key.clone();
                ReplayJsonPrecondition::Exact {
                    namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                    key,
                    value: serde_json::to_value(posting)
                        .expect("serialize prior evidence facet posting"),
                }
            }));
            preconditions.push(ReplayJsonPrecondition::Exact {
                namespace: MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                key: manifest_key,
                value: serde_json::to_value(before_manifest)
                    .expect("serialize prior evidence facet manifest"),
            });
        }
        None => preconditions.extend(absent_json_preconditions(&ReplayGovernedBatch {
            transaction_id: "evidence-facet-preconditions".to_string(),
            operation: "test.evidence_facet_preconditions".to_string(),
            scope: StoreEventScope::system("test.evidence_facet_preconditions"),
            mutations: mutations
                .iter()
                .filter(|mutation| {
                    !matches!(
                        mutation,
                        ReplayGovernedMutation::PutJson { namespace, .. }
                            if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE
                                || namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
                                || namespace
                                    == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE
                    )
                })
                .cloned()
                .collect(),
        })),
    }
    (mutations, preconditions)
}

fn evidence_lifecycle_mutation(
    event_id: &str,
    transaction_id: &str,
    operation: &str,
) -> ReplayGovernedMutation {
    ReplayGovernedMutation::AppendEvent(
        MemoryStoreEvent::new(
            event_id,
            MemoryStoreEventKind::RuntimeLifecycle,
            StoreEventScope::system("maintain"),
            1,
        )
        .with_plane("runtime_lifecycle")
        .with_record_key("maintain")
        .with_content_hash("test-runtime-lifecycle-content-hash")
        .with_payload("runtime_operation", "maintain")
        .with_payload("operation", operation)
        .with_payload("trigger", "sdk_call")
        .with_payload("disposition", "execute_now")
        .with_payload("effect", "run_maintenance")
        .with_payload("transaction_id", transaction_id),
    )
}

fn complete_evidence_graph_closure(
    owner: &GovernedEvidenceDocument,
) -> (Vec<ReplayGovernedMutation>, Vec<ReplayJsonPrecondition>) {
    let owner_ref = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::EvidenceDocument,
        owner.document_id.clone(),
    );
    let (mut mutations, mut preconditions) = evidence_facet_cascade(None, owner);
    let graph_mutations = typed_graph_closure_for_owner(
        &owner.memory_space_id,
        &owner.mounted_subject_id,
        "node:evidence-owner",
        owner_ref,
        owner.owner_revision,
    );
    preconditions.extend(absent_json_preconditions(&ReplayGovernedBatch {
        transaction_id: "txn-seed-evidence-graph-preconditions".to_string(),
        operation: "test.seed_evidence_graph_preconditions".to_string(),
        scope: StoreEventScope::system("test.seed_evidence_graph_preconditions"),
        mutations: graph_mutations.clone(),
    }));
    mutations.extend(graph_mutations);
    (mutations, preconditions)
}

fn commit_complete_evidence_graph_closure(
    platform: &StorePlatform,
    owner: &GovernedEvidenceDocument,
) {
    let transaction_id = "txn-seed-evidence-owner-graph";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = complete_evidence_graph_closure(owner);
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-seed-evidence-owner-graph",
        transaction_id,
        operation,
    ));
    platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect("commit evidence owner with complete facet and graph cascades");
}

fn typed_graph_closure() -> Vec<ReplayGovernedMutation> {
    typed_graph_closure_for("system", "system", "owner:graph")
}

fn assert_graph_batch_rejected_without_partial_state(
    transaction_id: &str,
    mutations: Vec<ReplayGovernedMutation>,
) {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let owner = graph_owner();
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut snapshot,
        typed_long_term_scope_docs("system", "system", vec![owner]),
    );
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed graph owner");
    let batch = ReplayGovernedBatch {
        transaction_id: transaction_id.to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations,
    };
    let preconditions = absent_json_preconditions(&batch);

    platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect_err("non-exact graph closure must reject the whole batch");

    let snapshot = platform.export_store_snapshot().expect("snapshot");
    assert!(!snap_docs(&snapshot)
        .into_iter()
        .any(|doc| doc.namespace.starts_with("memory_graph_")));
}

fn put_json(namespace: &str, key: &str, value: serde_json::Value) -> ReplayGovernedMutation {
    ReplayGovernedMutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value,
    }
}

fn mutation_batch(transaction_id: &str, mutation: ReplayGovernedMutation) -> ReplayGovernedBatch {
    ReplayGovernedBatch {
        transaction_id: transaction_id.to_string(),
        operation: "test.json_cas".to_string(),
        scope: StoreEventScope::system("test.json_cas"),
        mutations: vec![mutation],
    }
}

fn absent_json_preconditions(batch: &ReplayGovernedBatch) -> Vec<ReplayJsonPrecondition> {
    batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            ReplayGovernedMutation::PutJson { namespace, key, .. }
            | ReplayGovernedMutation::DeleteJson { namespace, key, .. } => {
                Some(ReplayJsonPrecondition::Absent {
                    namespace: namespace.clone(),
                    key: key.clone(),
                })
            }
            _ => None,
        })
        .collect()
}

fn forged_confirmation_material() -> LongTermMemoryVersionMaterial {
    let owner_ref = GovernedMemoryOwnerRef::new(
        GovernedMemoryOwnerPlane::LongTerm,
        "owner:forged-confirmation",
    );
    let predecessor =
        GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 1).expect("forged predecessor ref");
    let successor =
        GovernedOwnerRevisionRef::try_new(owner_ref.clone(), 2).expect("forged successor ref");
    let correction_evidence = LongTermMemoryCorrectionEvidence::try_new(
        "system",
        "subject:forger",
        predecessor.clone(),
        successor,
        LongTermMemoryCorrectionLifecycle::Correct,
        2,
        "control:missing-from-batch",
    )
    .expect("structurally valid forged correction evidence");
    let confirmation_evidence =
        LongTermMemoryHumanConfirmationEvidence::try_new(correction_evidence.clone())
            .expect("structurally valid forged human confirmation evidence");
    let mut material = LongTermMemoryVersionMaterial {
        schema_version: LONG_TERM_MEMORY_VERSION_SCHEMA_VERSION,
        memory_space_id: "system".to_string(),
        factual_owner_id: "system".to_string(),
        owner_ref,
        owner_revision: 2,
        governed_content: LongTermMemoryGovernedContent {
            transcript_sources: Vec::new(),
            perception_sources: Vec::new(),
            control_barrier_scope_revision: None,
            kind: LongTermMemoryKind::Fact,
            topic: "forged confirmation".to_string(),
            content: "An ordinary Store batch must not mint confirmation.".to_string(),
            keywords: vec!["confirmation".to_string()],
            source_chat_id: None,
            source_type: LongTermMemorySourceType::SystemRuntime,
            source_scope: LongTermMemorySourceScope::World,
            provenance: LongTermMemoryProvenance::new(
                MemoryEvidenceAuthority::ProgramMemoryCanonical,
            ),
            confidence: LongTermMemoryConfidence::High,
            freshness: LongTermMemoryFreshness::Dynamic,
            stale_hint: Default::default(),
            supporting_citations: vec!["display-only:citation".to_string()],
            canonical_entities: Vec::new(),
            evidence_count: 1,
            created_at: 1,
            updated_at: 2,
            observed_at: 2,
            correction_evidence: Some(correction_evidence),
            confirmation_evidence: Some(confirmation_evidence),
            source_revision: Some(2),
            last_used_at: 0,
        },
        governed_evidence_refs: Vec::new(),
        origin: LongTermMemoryVersionOrigin {
            valid_from: 2,
            observed_at: 2,
            predecessor: Some(predecessor),
        },
        privacy_class: MemoryPrivacyClass::PublicRuntime,
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        content_digest: String::new(),
    };
    material.content_digest = material
        .canonical_content_digest()
        .expect("forged material digest");
    material
}

#[test]
fn ordinary_store_batch_cannot_forge_confirmation_and_is_zero_mutation() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let before = platform.export_store_snapshot().expect("snapshot before");
    let material = forged_confirmation_material();
    let projection = material
        .to_current_projection()
        .expect("forged current projection");
    let facet = build_long_term_memory_facet_index_doc(
        &projection,
        &material.memory_space_id,
        vec![material.factual_owner_id.clone()],
        material.owner_revision,
    )
    .expect("forged facet closure");
    let key = long_term_version_material_key(
        &material.memory_space_id,
        &material.factual_owner_id,
        &material.owner_ref,
        material.owner_revision,
    )
    .expect("forged material key");
    let facet_key = scoped_memory_facet_owner_storage_key(
        &material.memory_space_id,
        &material.factual_owner_id,
        &material.owner_ref,
    )
    .expect("forged facet key");
    let batch = ReplayGovernedBatch {
        transaction_id: "txn-forged-confirmation".to_string(),
        operation: "test.forged_confirmation".to_string(),
        scope: StoreEventScope::system("test.forged_confirmation"),
        mutations: vec![
            put_json(
                LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                &key,
                serde_json::to_value(material).expect("forged material value"),
            ),
            put_json(
                MEMORY_FACET_INDEX_NAMESPACE,
                &facet_key,
                serde_json::to_value(facet).expect("forged facet value"),
            ),
        ],
    };
    let preconditions = absent_json_preconditions(&batch);

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect_err("ordinary Store batch must not forge typed confirmation evidence");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_confirmation_evidence_invalid",
        "{error}"
    );
    assert_eq!(
        platform.export_store_snapshot().expect("snapshot after"),
        before
    );
}

fn exact_json_preconditions(
    json_docs: &[DocEntry],
    batch: &ReplayGovernedBatch,
) -> Vec<ReplayJsonPrecondition> {
    batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            ReplayGovernedMutation::PutJson { namespace, key, .. }
            | ReplayGovernedMutation::DeleteJson { namespace, key, .. } => {
                let value = json_docs
                    .iter()
                    .find(|doc| doc.namespace == *namespace && doc.key == *key)
                    .unwrap_or_else(|| {
                        panic!("missing exact precondition source for {namespace}/{key}")
                    })
                    .value
                    .clone();
                Some(ReplayJsonPrecondition::Exact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    value,
                })
            }
            _ => None,
        })
        .collect()
}

fn put_facet_index_json(key: &str) -> ReplayGovernedMutation {
    ReplayGovernedMutation::PutJson {
        namespace: "memory_facet_indexes".to_string(),
        key: key.to_string(),
        value: json!({
            "owner_record_id": key,
            "owner_plane": "long_term",
            "schema_version": 1,
            "facet_index_revision": 1,
            "memory_space_id": "space:main",
            "subject_ids": ["subject:user"],
            "status": "active",
            "exact_facets": [],
            "expanded_facets": [],
            "canonical_evidence_refs": [],
            "source_revision": 1,
            "updated_at": 1
        }),
    }
}

#[test]
fn in_memory_batch_rejects_event_overflow_without_partial_state() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(transaction_budget(1))
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");
    let before_events = platform.read_events().expect("events before");
    assert_eq!(
        before_events.len(),
        0,
        "store v37 open emits no synthetic lifecycle event"
    );

    let err = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-overflow".to_string(),
                operation: "test.batch".to_string(),
                scope: StoreEventScope::system("test.batch"),
                mutations: vec![put_blob("first", b"1"), put_blob("second", b"2")],
            },
            &[],
        )
        .expect_err("event budget must reject the whole batch before mutation");

    assert_eq!(err.stage(), "store_budget_exceeded");
    assert_eq!(platform.state_fs().read("first").unwrap(), None);
    assert_eq!(platform.state_fs().read("second").unwrap(), None);
    assert_eq!(platform.read_events().unwrap(), before_events);
}

#[test]
fn in_memory_batch_commits_all_mutations_with_transaction_lineage() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(transaction_budget(8))
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");

    let report = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-success".to_string(),
                operation: "test.batch".to_string(),
                scope: StoreEventScope::system("test.batch"),
                mutations: vec![put_blob("first", b"1"), put_blob("second", b"2")],
            },
            &[],
        )
        .expect("batch commit");

    assert!(report.admitted);
    assert!(report.committed);
    assert_eq!(report.transaction_id, "txn-success");
    assert_eq!(report.mutations, 4);
    assert_eq!(report.events, 2);
    assert_eq!(report.event_ids.len(), 2);
    assert_eq!(
        platform.state_fs().read("first").unwrap(),
        Some(b"1".to_vec())
    );
    assert_eq!(
        platform.state_fs().read("second").unwrap(),
        Some(b"2".to_vec())
    );

    let events = platform.read_events().unwrap();
    let transaction_events = events
        .iter()
        .filter(|event| {
            event.payload.get("transaction_id").map(String::as_str) == Some("txn-success")
        })
        .collect::<Vec<_>>();
    assert_eq!(transaction_events.len(), 2);
    assert!(transaction_events.iter().all(|event| event
        .payload
        .get("operation")
        .map(String::as_str)
        == Some("test.batch")));
}

#[test]
fn in_memory_batch_rejects_untyped_temporal_memory_graph_closure_atomically() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(transaction_budget(16))
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");

    let batch = ReplayGovernedBatch {
        transaction_id: "txn-graph".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: vec![
            put_graph_json("memory_graph_nodes", "node:release"),
            put_graph_json("memory_graph_edges", "edge:release"),
            put_graph_json("memory_graph_backlinks", "backlink:release"),
            put_graph_json("memory_graph_indexes", "index:release"),
            put_graph_json("memory_graph_revisions", "revision:release"),
            put_graph_json("memory_graph_manifests", "manifest:release"),
            put_graph_json("memory_graph_node_memberships", "node-membership:release"),
            put_graph_json("memory_graph_edge_memberships", "edge-membership:release"),
            put_graph_json(
                "memory_graph_backlink_memberships",
                "backlink-membership:release",
            ),
        ],
    };
    let preconditions = absent_json_preconditions(&batch);
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect_err("untyped graph closure must fail closed");
    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );

    let snapshot = platform.export_store_snapshot().expect("snapshot");
    for namespace in [
        "memory_graph_nodes",
        "memory_graph_edges",
        "memory_graph_backlinks",
        "memory_graph_indexes",
        "memory_graph_revisions",
        "memory_graph_manifests",
        "memory_graph_node_memberships",
        "memory_graph_edge_memberships",
        "memory_graph_backlink_memberships",
    ] {
        assert!(!snap_docs(&snapshot)
            .into_iter()
            .any(|doc| doc.namespace == namespace));
    }
}

#[test]
fn typed_graph_closure_rejects_an_extra_scope_manifest_atomically() {
    let mut mutations = typed_graph_closure();
    let extra_manifest = mutations
        .iter()
        .find_map(|mutation| match mutation {
            ReplayGovernedMutation::PutJson {
                namespace, value, ..
            } if namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE => Some(value.clone()),
            _ => None,
        })
        .expect("typed manifest");
    mutations.push(put_json(
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        "zz-extra-graph-manifest",
        extra_manifest,
    ));

    assert_graph_batch_rejected_without_partial_state("txn-extra-graph-manifest", mutations);
}

#[test]
fn typed_graph_closure_rejects_an_extra_revision_atomically() {
    let mut mutations = typed_graph_closure();
    let extra_revision = mutations
        .iter()
        .find_map(|mutation| match mutation {
            ReplayGovernedMutation::PutJson {
                namespace, value, ..
            } if namespace == MEMORY_GRAPH_REVISION_NAMESPACE => Some(value.clone()),
            _ => None,
        })
        .expect("typed revision");
    mutations.push(put_json(
        MEMORY_GRAPH_REVISION_NAMESPACE,
        "zz-extra-graph-revision",
        extra_revision,
    ));

    assert_graph_batch_rejected_without_partial_state("txn-extra-graph-revision", mutations);
}

#[test]
fn typed_graph_transaction_commits_two_subject_closures_in_one_memory_space_atomically() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let memory_space_id = "space:multi-subject-graph";
    let owner_id = "owner:shared-graph";
    let owner_docs = typed_long_term_scope_docs(
        memory_space_id,
        memory_space_id,
        vec![graph_owner_for(owner_id)],
    );
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(&mut snapshot, owner_docs.clone());
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed shared graph owner");

    let mut mutations = typed_graph_closure_for(memory_space_id, "agent:a", owner_id);
    mutations.extend(typed_graph_closure_for(
        memory_space_id,
        "agent:b",
        owner_id,
    ));
    let batch = ReplayGovernedBatch {
        transaction_id: "txn-two-subject-graph-closures".to_string(),
        operation: "memory_graph.maintain".to_string(),
        scope: StoreEventScope::system("memory_graph.maintain")
            .with_memory_space(memory_space_id)
            .with_subject("agent:a"),
        mutations,
    };
    let mut preconditions = absent_json_preconditions(&batch);
    preconditions.extend(owner_docs.iter().map(|doc| ReplayJsonPrecondition::Exact {
        namespace: doc.namespace.clone(),
        key: doc.key.clone(),
        value: doc.value.clone(),
    }));
    platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect("one transaction commits both typed graph closures");

    let snapshot = platform.export_store_snapshot().expect("post-image");
    for subject_id in ["agent:a", "agent:b"] {
        assert!(snap_docs(&snapshot).into_iter().any(|doc| {
            doc.namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE
                && doc.key
                    == bm_core::memory::memory_graph_scope_manifest_key(memory_space_id, subject_id)
        }));
    }
    let graph_events = snapshot
        .events
        .iter()
        .filter(|event| {
            event.payload.get("transaction_id").map(String::as_str)
                == Some("txn-two-subject-graph-closures")
        })
        .collect::<Vec<_>>();
    assert!(!graph_events.is_empty());
    let event_subjects = graph_events
        .iter()
        .map(|event| event.scope.subject_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        event_subjects,
        std::collections::BTreeSet::from(["agent:a".to_string(), "agent:b".to_string()])
    );
}

#[test]
fn graph_manifest_absent_guard_rejects_concurrent_scope_creation_atomically() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let memory_space_id = "space:graph-guard";
    let subject_id = "agent:b";
    let owner_id = "owner:guarded-graph";
    let owner_docs = typed_long_term_scope_docs(
        memory_space_id,
        memory_space_id,
        vec![graph_owner_for(owner_id)],
    );
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(&mut snapshot, owner_docs.clone());
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed guarded graph owner");
    let seed_batch = ReplayGovernedBatch {
        transaction_id: "txn-create-guarded-graph".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write")
            .with_memory_space(memory_space_id)
            .with_subject(subject_id),
        mutations: typed_graph_closure_for(memory_space_id, subject_id, owner_id),
    };
    let mut seed_preconditions = absent_json_preconditions(&seed_batch);
    seed_preconditions.extend(owner_docs.iter().map(|doc| ReplayJsonPrecondition::Exact {
        namespace: doc.namespace.clone(),
        key: doc.key.clone(),
        value: doc.value.clone(),
    }));
    platform
        .commit_governed_batch_for_nonproduction_harness(seed_batch, &seed_preconditions)
        .expect("concurrent graph scope creation");
    let before = platform
        .export_store_snapshot()
        .expect("before guarded batch");

    let guard_batch = ReplayGovernedBatch {
        transaction_id: "txn-stale-absent-graph-guard".to_string(),
        operation: "test.graph_guard".to_string(),
        scope: StoreEventScope::system("test.graph_guard")
            .with_memory_space(memory_space_id)
            .with_subject("agent:a"),
        mutations: vec![put_blob("graph-guard-should-not-commit", b"blocked")],
    };
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            guard_batch,
            &[ReplayJsonPrecondition::Absent {
                namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
                key: bm_core::memory::memory_graph_scope_manifest_key(memory_space_id, subject_id),
            }],
        )
        .expect_err("stale absent graph manifest guard must reject the whole transaction");
    assert_eq!(
        error.stage(),
        "memory_write_transaction_precondition_failed"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
    assert_eq!(
        platform
            .state_fs()
            .read("graph-guard-should-not-commit")
            .unwrap(),
        None
    );
}

#[test]
fn typed_graph_transaction_rejects_a_cross_scope_document_delete_atomically() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut snapshot,
        typed_long_term_scope_docs("system", "system", vec![graph_owner_for("owner:graph")]),
    );
    let scope_b_owner_docs =
        typed_long_term_scope_docs("space:b", "space:b", vec![graph_owner_for("owner:graph:b")]);
    extend_snap_docs(&mut snapshot, scope_b_owner_docs.clone());
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed graph owners");

    let scope_a_mutations = typed_graph_closure();
    let scope_a_batch = ReplayGovernedBatch {
        transaction_id: "txn-seed-scope-a".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: scope_a_mutations.clone(),
    };
    platform
        .commit_governed_batch_for_nonproduction_harness(
            scope_a_batch.clone(),
            &absent_json_preconditions(&scope_a_batch),
        )
        .expect("seed scope A graph");

    let scope_b_mutations = typed_graph_closure_for("space:b", "subject:b", "owner:graph:b");
    let scope_b_batch = ReplayGovernedBatch {
        transaction_id: "txn-seed-scope-b".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write")
            .with_memory_space("space:b")
            .with_subject("subject:b"),
        mutations: scope_b_mutations.clone(),
    };
    let mut scope_b_preconditions = absent_json_preconditions(&scope_b_batch);
    scope_b_preconditions.extend(scope_b_owner_docs.iter().map(|doc| {
        ReplayJsonPrecondition::Exact {
            namespace: doc.namespace.clone(),
            key: doc.key.clone(),
            value: doc.value.clone(),
        }
    }));
    platform
        .commit_governed_batch_for_nonproduction_harness(
            scope_b_batch.clone(),
            &scope_b_preconditions,
        )
        .expect("seed scope B graph");

    let cross_scope_delete = scope_b_mutations
        .iter()
        .find_map(|mutation| match mutation {
            ReplayGovernedMutation::PutJson { namespace, key, .. }
                if namespace == MEMORY_GRAPH_NODE_NAMESPACE =>
            {
                Some(ReplayGovernedMutation::DeleteJson {
                    namespace: namespace.clone(),
                    key: key.clone(),
                })
            }
            _ => None,
        })
        .expect("scope B node delete");
    let mut replacement_mutations = scope_a_mutations;
    replacement_mutations.push(cross_scope_delete);
    let replacement_batch = ReplayGovernedBatch {
        transaction_id: "txn-scope-a-with-scope-b-delete".to_string(),
        operation: "memory_graph.maintain".to_string(),
        scope: StoreEventScope::system("memory_graph.maintain"),
        mutations: replacement_mutations,
    };
    let before = platform
        .export_store_snapshot()
        .expect("before replacement");
    let preconditions = exact_json_preconditions(&snap_docs(&before), &replacement_batch);
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(replacement_batch, &preconditions)
        .expect_err("scope A graph transaction must not delete a scope B document");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn typed_graph_transaction_rejects_a_same_scope_noop_document_delete_atomically() {
    let mut mutations = typed_graph_closure();
    let key = scoped_memory_graph_storage_key("system", "system", "node:unrelated-noop");
    mutations.push(ReplayGovernedMutation::DeleteJson {
        namespace: MEMORY_GRAPH_NODE_NAMESPACE.to_string(),
        key: key.clone(),
    });

    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let owner = graph_owner();
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut snapshot,
        typed_long_term_scope_docs("system", "system", vec![owner]),
    );
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed graph owner");
    let batch = ReplayGovernedBatch {
        transaction_id: "txn-same-scope-noop-delete".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations,
    };
    let before = platform.export_store_snapshot().expect("before write");
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            batch.clone(),
            &absent_json_preconditions(&batch),
        )
        .expect_err("same-scope no-op delete is not part of the exact graph effects");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn typed_graph_transaction_rejects_deleting_a_preexisting_orphan_as_an_extra_effect() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let owner = graph_owner();
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut snapshot,
        typed_long_term_scope_docs("system", "system", vec![owner]),
    );
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed graph owner");

    let seed_mutations = typed_graph_closure();
    let seed_batch = ReplayGovernedBatch {
        transaction_id: "txn-seed-before-orphan-delete".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: seed_mutations.clone(),
    };
    platform
        .commit_governed_batch_for_nonproduction_harness(
            seed_batch.clone(),
            &absent_json_preconditions(&seed_batch),
        )
        .expect("seed exact graph closure");

    let orphan = MemoryGraphNode {
        node_id: "owner:orphan-delete".to_string(),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "Orphan graph node selected for deletion".to_string(),
        evidence_refs: vec!["evidence:orphan-delete".to_string()],
    };
    let orphan_key =
        scoped_memory_graph_storage_key("system", "system", &format!("node:{}", orphan.node_id));
    platform
        .tamper_json_document_for_nonproduction_harness(
            MEMORY_GRAPH_NODE_NAMESPACE,
            &orphan_key,
            serde_json::to_value(orphan).expect("serialize orphan"),
        )
        .expect("inject scoped orphan");
    let before = raw_graph_docs(&platform);

    let mut replacement_mutations = seed_mutations;
    replacement_mutations.push(ReplayGovernedMutation::DeleteJson {
        namespace: MEMORY_GRAPH_NODE_NAMESPACE.to_string(),
        key: orphan_key.clone(),
    });
    let replacement_batch = ReplayGovernedBatch {
        transaction_id: "txn-replacement-with-orphan-delete".to_string(),
        operation: "memory_graph.maintain".to_string(),
        scope: StoreEventScope::system("memory_graph.maintain"),
        mutations: replacement_mutations,
    };
    let preconditions = exact_json_preconditions(&before, &replacement_batch);
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(replacement_batch, &preconditions)
        .expect_err("orphan delete is not part of the manifest exact effects");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    assert_eq!(raw_graph_docs(&platform), before);
}

#[test]
fn typed_graph_delete_rejects_a_noncanonical_before_dependency_closure() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let owner = graph_owner();
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut snapshot,
        typed_long_term_scope_docs("system", "system", vec![owner]),
    );
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed graph owner");

    let seed_mutations = typed_graph_closure();
    let seed_batch = ReplayGovernedBatch {
        transaction_id: "txn-seed-before-forged-dependency".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: seed_mutations,
    };
    platform
        .commit_governed_batch_for_nonproduction_harness(
            seed_batch.clone(),
            &absent_json_preconditions(&seed_batch),
        )
        .expect("seed exact graph closure");

    let forged_key = scoped_memory_graph_storage_key("system", "system", "node_membership:forged");
    let mut corrupted = raw_graph_docs(&platform);
    let membership = corrupted
        .iter_mut()
        .find(|doc| doc.namespace == MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE)
        .expect("node membership");
    let old_membership_key = membership.key.clone();
    membership.key = forged_key.clone();
    membership.value["membership_key"] = json!(forged_key.clone());
    let manifest = corrupted
        .iter_mut()
        .find(|doc| doc.namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE)
        .expect("manifest");
    manifest.value["node_memberships"][0]["storage_key"] = json!(forged_key);
    let forged_membership = corrupted
        .iter()
        .find(|doc| {
            doc.namespace == MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE && doc.key != old_membership_key
        })
        .expect("forged membership")
        .clone();
    let forged_manifest = corrupted
        .iter()
        .find(|doc| doc.namespace == MEMORY_GRAPH_MANIFEST_NAMESPACE)
        .expect("forged manifest")
        .clone();
    platform
        .delete_json_document_for_nonproduction_harness(
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &old_membership_key,
        )
        .expect("remove canonical membership");
    platform
        .tamper_json_document_for_nonproduction_harness(
            &forged_membership.namespace,
            &forged_membership.key,
            forged_membership.value,
        )
        .expect("inject forged membership");
    platform
        .tamper_json_document_for_nonproduction_harness(
            &forged_manifest.namespace,
            &forged_manifest.key,
            forged_manifest.value,
        )
        .expect("inject forged manifest");
    let before = raw_graph_docs(&platform);

    let delete_mutations = before
        .iter()
        .filter(|doc| doc.namespace.starts_with("memory_graph_"))
        .map(|doc| ReplayGovernedMutation::DeleteJson {
            namespace: doc.namespace.clone(),
            key: doc.key.clone(),
        })
        .collect::<Vec<_>>();
    let delete_batch = ReplayGovernedBatch {
        transaction_id: "txn-delete-forged-before-dependency".to_string(),
        operation: "memory_graph.maintain".to_string(),
        scope: StoreEventScope::system("memory_graph.maintain"),
        mutations: delete_mutations,
    };
    let preconditions = exact_json_preconditions(&before, &delete_batch);
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(delete_batch, &preconditions)
        .expect_err("noncanonical before dependency closure must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    assert_eq!(raw_graph_docs(&platform), before);
}

#[test]
fn raw_graph_batch_cannot_forge_integrity_repair_authority_with_operation_text() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    let platform = support::open_store(config).expect("platform");
    let owner = graph_owner();
    let owner_docs = typed_long_term_scope_docs("system", "system", vec![owner]);
    let owner_addresses = owner_docs
        .iter()
        .map(|doc| (doc.namespace.clone(), doc.key.clone()))
        .collect::<Vec<_>>();
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(&mut snapshot, owner_docs);
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed graph owner");

    let seed_mutations = typed_graph_closure();
    let seed_batch = ReplayGovernedBatch {
        transaction_id: "txn-seed-before-forged-repair".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: seed_mutations,
    };
    platform
        .commit_governed_batch_for_nonproduction_harness(
            seed_batch.clone(),
            &absent_json_preconditions(&seed_batch),
        )
        .expect("seed exact graph closure");

    for (namespace, key) in &owner_addresses {
        platform
            .delete_json_document_for_nonproduction_harness(namespace, key)
            .expect("remove governed owner closure");
    }
    let empty_root = LongTermMemoryVersionScopeManifest::build(
        "system",
        "system",
        2,
        &[],
        &[],
        &[],
        &[],
        1,
        &[],
    )
    .expect("build empty typed long-term scope root");
    platform
        .tamper_json_document_for_nonproduction_harness(
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &empty_root.physical_key,
            serde_json::to_value(&empty_root).expect("serialize empty scope root"),
        )
        .expect("inject empty typed long-term scope root");
    let before = raw_graph_docs(&platform);
    let delete_mutations = before
        .iter()
        .map(|doc| ReplayGovernedMutation::DeleteJson {
            namespace: doc.namespace.clone(),
            key: doc.key.clone(),
        })
        .collect::<Vec<_>>();
    let forged_repair_batch = ReplayGovernedBatch {
        transaction_id: "txn-forged-repair-operation".to_string(),
        operation: "memory_graph.integrity_maintenance".to_string(),
        scope: StoreEventScope::system("memory_graph.integrity_maintenance"),
        mutations: delete_mutations,
    };
    let preconditions = exact_json_preconditions(&before, &forged_repair_batch);
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(forged_repair_batch, &preconditions)
        .expect_err("operation text cannot grant graph repair authority");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    assert!(
        error
            .to_string()
            .contains("memory_graph_before_image_invalid"),
        "{error}"
    );
    assert_eq!(raw_graph_docs(&platform), before);
}

#[test]
fn typed_graph_closure_rejects_a_preexisting_scoped_orphan_atomically() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    assert_scoped_graph_orphan_rejected(config, "in-memory");
}

#[test]
fn embedded_graph_closure_rejects_a_preexisting_scoped_orphan_atomically() {
    let config = StoreBackendConfig::embedded(ProfileId::EspEmbeddedSdk).expect("config");
    assert_scoped_graph_orphan_rejected(config, "embedded");
}

#[cfg(feature = "sqlite-store")]
#[test]
fn sqlite_graph_closure_rejects_a_preexisting_scoped_orphan_atomically() {
    let root = evidence_source_claim_race_root("sqlite-graph-orphan");
    let config = StoreBackendConfig::sqlite(
        root.join("memory.sqlite3"),
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config");
    assert_scoped_graph_orphan_rejected(config, "sqlite");
    std::fs::remove_dir_all(root).expect("remove sqlite graph orphan store");
}

fn assert_scoped_graph_orphan_rejected(config: StoreBackendConfig, backend: &str) {
    let platform = support::open_store(config).expect("platform");
    let owner = graph_owner();
    let mut snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut snapshot,
        typed_long_term_scope_docs("system", "system", vec![owner]),
    );
    platform
        .import_store_snapshot(&snapshot)
        .expect("seed graph owner");

    let seed_mutations = typed_graph_closure();
    let seed_batch = ReplayGovernedBatch {
        transaction_id: "txn-seed-exact-graph".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: seed_mutations.clone(),
    };
    let seed_preconditions = absent_json_preconditions(&seed_batch);
    platform
        .commit_governed_batch_for_nonproduction_harness(seed_batch, &seed_preconditions)
        .expect("seed exact graph closure");

    let orphan = MemoryGraphNode {
        node_id: "owner:orphan".to_string(),
        kind: MemoryGraphNodeKind::MemoryRecord,
        label: "Orphan graph node".to_string(),
        evidence_refs: vec!["evidence:orphan".to_string()],
    };
    let orphan_key =
        scoped_memory_graph_storage_key("system", "system", &format!("node:{}", orphan.node_id));
    platform
        .tamper_json_document_for_nonproduction_harness(
            MEMORY_GRAPH_NODE_NAMESPACE,
            &orphan_key,
            serde_json::to_value(orphan).expect("serialize orphan"),
        )
        .expect("inject scoped orphan");
    let before = raw_graph_docs(&platform);

    let delete_mutations = seed_mutations
        .into_iter()
        .map(|mutation| match mutation {
            ReplayGovernedMutation::PutJson { namespace, key, .. } => {
                ReplayGovernedMutation::DeleteJson { namespace, key }
            }
            _ => panic!("typed graph closure contains only JSON mutations"),
        })
        .collect::<Vec<_>>();
    let delete_batch = ReplayGovernedBatch {
        transaction_id: "txn-delete-with-orphan".to_string(),
        operation: "memory_graph.maintain".to_string(),
        scope: StoreEventScope::system("memory_graph.maintain"),
        mutations: delete_mutations,
    };
    let preconditions = exact_json_preconditions(&before, &delete_batch);
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(delete_batch, &preconditions)
        .expect_err("scoped orphan must reject graph deletion");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid",
        "backend={backend}"
    );
    assert_eq!(raw_graph_docs(&platform), before, "backend={backend}");
    assert!(
        before
            .iter()
            .any(|doc| doc.namespace == MEMORY_GRAPH_NODE_NAMESPACE && doc.key == orphan_key),
        "backend={backend}"
    );
}

#[test]
fn graph_v2_namespace_admission_rejects_the_entire_closure_atomically() {
    let mut budget = transaction_budget(5);
    budget.logical_key_max_bytes = 256;
    budget.event_record_key_max_bytes = 256;
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(budget)
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");
    let owner = graph_owner();
    let mut seed_snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut seed_snapshot,
        typed_long_term_scope_docs("system", "system", vec![owner]),
    );
    platform
        .import_store_snapshot(&seed_snapshot)
        .expect("seed graph owner");
    let before_events = platform.read_events().expect("events before");

    let batch = ReplayGovernedBatch {
        transaction_id: "txn-graph-v2-overflow".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: typed_graph_closure(),
    };
    let preconditions = absent_json_preconditions(&batch);
    let err = platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect_err("event admission must reject the complete graph closure");

    assert_eq!(err.stage(), "store_budget_exceeded");
    assert_eq!(platform.read_events().unwrap(), before_events);
    let snapshot = platform.export_store_snapshot().expect("snapshot");
    assert!(!snap_docs(&snapshot)
        .into_iter()
        .any(|doc| doc.namespace.starts_with("memory_graph_")));
}

#[test]
fn json_namespace_read_exposes_admitted_docs_without_store_graph_semantics() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(transaction_budget(8))
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");

    let batch = ReplayGovernedBatch {
        transaction_id: "txn-read-namespace".to_string(),
        operation: "skill_meta.write".to_string(),
        scope: StoreEventScope::system("skill_meta.write"),
        mutations: vec![put_json(
            "skill_meta",
            "order",
            json!({"order": ["release"]}),
        )],
    };
    let preconditions = absent_json_preconditions(&batch);
    platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect("summary batch commit");

    let docs = platform
        .read_json_namespace("skill_meta")
        .expect("read summary namespace");
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].0, "order");
    assert_eq!(docs[0].1, json!({"order": ["release"]}));

    let err = platform
        .read_json_namespace("memory_graph_unowned_semantics")
        .expect_err("unsupported namespace must fail closed");
    assert_eq!(err.stage(), "store_json_namespace_read");
}

#[test]
fn memory_facet_index_rejects_untyped_owner_without_full_closure() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(transaction_budget(8))
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-facet-index".to_string(),
                operation: "memory_facet_index.write".to_string(),
                scope: StoreEventScope::system("memory_facet_index.write"),
                mutations: vec![put_facet_index_json("facet-index:ltm:project")],
            },
            &[ReplayJsonPrecondition::Absent {
                namespace: "memory_facet_indexes".to_string(),
                key: "facet-index:ltm:project".to_string(),
            }],
        )
        .expect_err("facet owner without governed owner/posting/manifest must fail closed");
    assert_eq!(
        error.stage(),
        "memory_write_transaction_owner_facet_post_image_invalid"
    );

    let docs = platform
        .read_json_namespace("memory_facet_indexes")
        .expect("read facet index namespace");
    assert!(docs.is_empty());
}

#[test]
fn governed_transaction_rejects_owner_mutation_without_facet_closure() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner_docs = typed_long_term_scope_docs_without_facets(
        "system",
        "system",
        vec![graph_owner_for("owner-1")],
    );
    let mut mutations = owner_docs
        .into_iter()
        .map(|doc| put_json(&doc.namespace, &doc.key, doc.value))
        .collect::<Vec<_>>();
    mutations.extend(typed_graph_closure_for("system", "system", "owner-1"));
    let batch = ReplayGovernedBatch {
        transaction_id: "txn-owner-without-facet".to_string(),
        operation: "long_term.write".to_string(),
        scope: StoreEventScope::system("long_term.write"),
        mutations,
    };
    let preconditions = absent_json_preconditions(&batch);
    let before = platform.export_store_snapshot().expect("snapshot before");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect_err("owner mutation without facet closure must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_owner_facet_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_evidence_owner_mutation_without_facet_cascade() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:missing-facet", 1);
    let source_ref =
        governed_evidence_source_ref_from_document(&owner).expect("valid evidence source ref");
    let source_claim_manifest = GovernedEvidenceSourceClaimManifest::build(
        &owner.memory_space_id,
        &owner.mounted_subject_id,
        [
            GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner, &source_ref)
                .expect("valid evidence owner-claim binding"),
        ],
        256,
    )
    .expect("valid evidence source claim manifest");
    let batch = ReplayGovernedBatch {
        transaction_id: "txn-evidence-owner-without-facet".to_string(),
        operation: "governed_evidence_document.write".to_string(),
        scope: StoreEventScope::system("governed_evidence_document.write"),
        mutations: vec![
            ReplayGovernedMutation::PutJson {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: owner.physical_key.clone(),
                value: serde_json::to_value(&owner).expect("serialize evidence owner"),
            },
            ReplayGovernedMutation::PutJson {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: source_ref.physical_key.clone(),
                value: serde_json::to_value(&source_ref).expect("serialize evidence source ref"),
            },
            ReplayGovernedMutation::PutJson {
                namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                key: source_claim_manifest.physical_key.clone(),
                value: serde_json::to_value(&source_claim_manifest)
                    .expect("serialize evidence source claim manifest"),
            },
        ],
    };

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(batch.clone(), &[])
        .expect_err("evidence owner without lifecycle event must fail closed");
    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_lifecycle_closure_invalid"
    );

    let mut batch_with_lifecycle = batch;
    batch_with_lifecycle
        .mutations
        .push(evidence_lifecycle_mutation(
            "lifecycle-evidence-owner-without-facet",
            "txn-evidence-owner-without-facet",
            "governed_evidence_document.write",
        ));
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            batch_with_lifecycle,
            &[
                ReplayJsonPrecondition::Absent {
                    namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                    key: owner.physical_key,
                },
                ReplayJsonPrecondition::Absent {
                    namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                    key: source_ref.physical_key,
                },
                ReplayJsonPrecondition::Absent {
                    namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                    key: source_claim_manifest.physical_key,
                },
            ],
        )
        .expect_err("evidence owner mutation without facet cascade must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_owner_facet_post_image_invalid"
    );
    assert!(platform
        .read_json_namespace(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .expect("evidence owner namespace")
        .is_empty());

    // Existing evidence owner updates must carry a matching JsonExact precondition.
    let seeded = governed_evidence_document("evidence-owner:precondition-check", 1);
    commit_complete_evidence_graph_closure(&platform, &seeded);
    let updated = governed_evidence_document("evidence-owner:precondition-check", 2);
    let (mut update_mutations, _) = evidence_facet_cascade(Some(&seeded), &updated);
    update_mutations.push(evidence_lifecycle_mutation(
        "lifecycle-evidence-owner-no-exact-precondition",
        "txn-evidence-owner-no-exact-precondition",
        "write.governed_evidence_documents",
    ));
    let missing_exact = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-evidence-owner-no-exact-precondition".to_string(),
                operation: "write.governed_evidence_documents".to_string(),
                scope: StoreEventScope::system("write.governed_evidence_documents"),
                mutations: update_mutations,
            },
            &[],
        )
        .expect_err("updating an existing evidence owner without JsonExact must fail closed");
    assert_eq!(
        missing_exact.stage(),
        "memory_write_transaction_evidence_source_ref_closure_invalid"
    );
    let persisted = platform
        .read_json_namespace(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .expect("evidence owner namespace after rejected update");
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].1["owner_revision"], json!(1));
}

#[test]
fn governed_transaction_rejects_evidence_owner_without_typed_source_ref_atomically() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:missing-source-ref", 1);
    let (mut mutations, mut preconditions) = evidence_facet_cascade(None, &owner);
    mutations.retain(|mutation| {
        !matches!(
            mutation,
            ReplayGovernedMutation::PutJson { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
        )
    });
    preconditions.retain(|precondition| {
        !matches!(
            precondition,
            ReplayJsonPrecondition::Absent { namespace, .. }
                if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE
        )
    });
    let graph_mutations = typed_graph_closure_for_owner(
        &owner.memory_space_id,
        &owner.mounted_subject_id,
        "node:evidence-owner-missing-source-ref",
        GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            owner.document_id.clone(),
        ),
        owner.owner_revision,
    );
    preconditions.extend(absent_json_preconditions(&ReplayGovernedBatch {
        transaction_id: "txn-missing-source-ref-graph-preconditions".to_string(),
        operation: "test.missing_source_ref_graph_preconditions".to_string(),
        scope: StoreEventScope::system("test.missing_source_ref_graph_preconditions"),
        mutations: graph_mutations.clone(),
    }));
    mutations.extend(graph_mutations);
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-evidence-owner-without-source-ref",
        "txn-evidence-owner-without-source-ref",
        "write.governed_evidence_documents",
    ));

    let before = platform.export_store_snapshot().expect("snapshot before");
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-evidence-owner-without-source-ref".to_string(),
                operation: "write.governed_evidence_documents".to_string(),
                scope: StoreEventScope::system("write.governed_evidence_documents"),
                mutations,
            },
            &preconditions,
        )
        .expect_err("evidence owner without typed source ref must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_source_ref_closure_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_forged_evidence_source_claim_atomically() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:forged-source-claim", 1);
    let transaction_id = "txn-forged-evidence-source-claim";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = complete_evidence_graph_closure(&owner);
    for mutation in &mut mutations {
        if let ReplayGovernedMutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE {
                value["owner_ref"]["owner_id"] =
                    serde_json::json!("evidence-owner:forged-source-claim:other");
            }
        }
    }
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-forged-evidence-source-claim",
        transaction_id,
        operation,
    ));
    let before = platform.export_store_snapshot().expect("snapshot before");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("forged source claim owner must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_source_ref_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_unknown_evidence_source_claim_fields_atomically() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:unknown-source-claim-field", 1);
    let transaction_id = "txn-unknown-evidence-source-claim-field";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = complete_evidence_graph_closure(&owner);
    for mutation in &mut mutations {
        if let ReplayGovernedMutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE {
                value["legacy_owner_key"] = serde_json::json!(owner.physical_key);
            }
        }
    }
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-unknown-evidence-source-claim-field",
        transaction_id,
        operation,
    ));
    let before = platform.export_store_snapshot().expect("snapshot before");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("unknown source claim fields must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_source_ref_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

fn assert_extra_evidence_effect_address_rejected(namespace: &str) {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document(&format!("evidence-owner:extra-address:{namespace}"), 1);
    let transaction_id = format!("txn-extra-evidence-address-{namespace}");
    let operation = "write.governed_evidence_documents";
    let (mut mutations, mut preconditions) = complete_evidence_graph_closure(&owner);
    let mut forged = mutations
        .iter()
        .find(|mutation| {
            matches!(mutation, ReplayGovernedMutation::PutJson { namespace: actual, .. } if actual == namespace)
        })
        .cloned()
        .expect("typed evidence mutation");
    let forged_key = format!("forged:{namespace}");
    match &mut forged {
        ReplayGovernedMutation::PutJson { key, .. } => *key = forged_key.clone(),
        _ => unreachable!("evidence fixture only creates JSON puts"),
    }
    mutations.push(forged);
    mutations.push(evidence_lifecycle_mutation(
        &format!("lifecycle-extra-evidence-address-{namespace}"),
        &transaction_id,
        operation,
    ));
    preconditions.push(ReplayJsonPrecondition::Absent {
        namespace: namespace.to_string(),
        key: forged_key,
    });

    let before = platform.export_store_snapshot().expect("snapshot before");
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id,
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("extra noncanonical evidence effect address must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_source_ref_closure_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_extra_noncanonical_evidence_owner_address_atomically() {
    assert_extra_evidence_effect_address_rejected(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE);
}

#[test]
fn governed_transaction_rejects_extra_noncanonical_evidence_source_ref_address_atomically() {
    assert_extra_evidence_effect_address_rejected(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE);
}

#[test]
fn evidence_source_claim_json_excludes_raw_locator_and_uses_digest_metadata() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:claim-json-redaction", 1);
    commit_complete_evidence_graph_closure(&platform, &owner);

    let claims = platform
        .read_json_namespace(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)
        .expect("evidence source claims");
    assert_eq!(claims.len(), 1);
    let claim = &claims[0].1;
    assert!(claim.get("source_locator").is_none());
    let locator_digest = claim["source_locator_digest"]
        .as_str()
        .expect("source locator digest");
    assert_eq!(locator_digest.len(), 64);
    assert!(locator_digest.chars().all(|ch| ch.is_ascii_hexdigit()));
    assert!(!claim.to_string().contains(&owner.source_locator));
}

#[test]
fn governed_transaction_rejects_removed_manifest_binding_leaving_orphan_owner_atomically() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner1 = governed_evidence_document("evidence-owner:orphan-check-1", 1);
    commit_complete_evidence_graph_closure(&platform, &owner1);

    let prior_manifest_doc = platform
        .read_json_namespace(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE)
        .expect("read manifest")
        .into_iter()
        .next()
        .expect("seeded manifest");
    let owner2 = governed_evidence_document("evidence-owner:orphan-check-2", 1);
    let source_ref2 = governed_evidence_source_ref_from_document(&owner2).expect("source ref 2");
    let binding2 = GovernedEvidenceOwnerClaimBinding::from_document_claim(&owner2, &source_ref2)
        .expect("binding 2");
    let manifest_only_2 = GovernedEvidenceSourceClaimManifest::build(
        &owner2.memory_space_id,
        &owner2.mounted_subject_id,
        [binding2],
        256,
    )
    .expect("manifest dropping owner1");

    let transaction_id = "txn-remove-manifest-binding-orphan";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, mut preconditions) = complete_evidence_graph_closure(&owner2);
    for mutation in &mut mutations {
        if let ReplayGovernedMutation::PutJson {
            namespace, value, ..
        } = mutation
        {
            if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE {
                *value = serde_json::to_value(&manifest_only_2).expect("manifest json");
            }
        }
    }
    for precondition in &mut preconditions {
        if let ReplayJsonPrecondition::Absent { namespace, key } = precondition {
            if namespace == GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE {
                *precondition = ReplayJsonPrecondition::Exact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    value: prior_manifest_doc.1.clone(),
                };
            } else if let Some(existing) = platform
                .read_json_namespace(namespace)
                .expect("read existing namespace")
                .into_iter()
                .find(|doc| doc.0 == *key)
            {
                *precondition = ReplayJsonPrecondition::Exact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    value: existing.1,
                };
            }
        }
    }
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-remove-manifest-binding-orphan",
        transaction_id,
        operation,
    ));

    let before = platform.export_store_snapshot().expect("snapshot before");
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("dropping manifest binding without deleting owner/claim must fail");
    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_source_ref_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn snapshot_import_rejects_legacy_evidence_source_ref_shape() {
    let source = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("source store");
    let target = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("target store");
    let owner = governed_evidence_document("evidence-owner:legacy-source-ref-import", 1);
    commit_complete_evidence_graph_closure(&source, &owner);
    let mut snapshot = source.export_store_snapshot().expect("snapshot");
    let source_ref = snapshot
        .json
        .get_mut(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)
        .and_then(|rows| rows.values_mut().next())
        .expect("source ref doc");
    (*source_ref)["schema_version"] = serde_json::json!(1);
    source_ref
        .as_object_mut()
        .expect("source ref object")
        .remove("source_locator_digest");
    let before = target.export_store_snapshot().expect("target before");

    let error = target
        .import_store_snapshot(&snapshot)
        .expect_err("legacy source ref shape must be rejected");

    assert_eq!(error.stage(), "store_snapshot_import");
    assert_eq!(target.export_store_snapshot().unwrap(), before);
}

#[test]
fn snapshot_import_rejects_unknown_evidence_source_ref_fields() {
    let source = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("source store");
    let target = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("target store");
    let owner = governed_evidence_document("evidence-owner:unknown-source-ref-import", 1);
    commit_complete_evidence_graph_closure(&source, &owner);
    let mut snapshot = source.export_store_snapshot().expect("snapshot");
    let source_ref = snapshot
        .json
        .get_mut(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE)
        .and_then(|rows| rows.values_mut().next())
        .expect("source ref doc");
    (*source_ref)["legacy_owner_key"] = serde_json::json!(owner.physical_key);
    let before = target.export_store_snapshot().expect("target before");

    let error = target
        .import_store_snapshot(&snapshot)
        .expect_err("unknown source ref fields must be rejected");

    assert_eq!(error.stage(), "store_snapshot_import");
    assert_eq!(target.export_store_snapshot().unwrap(), before);
}

#[test]
fn backend_cas_rejects_second_document_claiming_existing_source_identity() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let first = governed_evidence_document("evidence-owner:source-cas:first", 1);
    let second = governed_evidence_document("evidence-owner:source-cas:second", 1);
    commit_complete_evidence_graph_closure(&platform, &first);
    let before = platform.export_store_snapshot().expect("snapshot before");
    let transaction_id = "txn-source-claim-cas-second-owner";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = complete_evidence_graph_closure(&second);
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-source-claim-cas-second-owner",
        transaction_id,
        operation,
    ));

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("backend CAS must reject occupied source identity claim");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_precondition_failed"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_evidence_owner_without_lifecycle_event_atomically() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:missing-lifecycle", 1);
    let (mutations, preconditions) = complete_evidence_graph_closure(&owner);
    let before = platform.export_store_snapshot().expect("snapshot before");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-evidence-owner-without-lifecycle".to_string(),
                operation: "write.governed_evidence_documents".to_string(),
                scope: StoreEventScope::system("write.governed_evidence_documents"),
                mutations,
            },
            &preconditions,
        )
        .expect_err("evidence owner without lifecycle event must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_lifecycle_closure_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_wrongly_bound_evidence_lifecycle_event_atomically() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:wrong-lifecycle-binding", 1);
    let (mut mutations, preconditions) = complete_evidence_graph_closure(&owner);
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-wrong-evidence-owner-binding",
        "txn-forged-owner-binding",
        "write.governed_evidence_documents",
    ));
    let before = platform.export_store_snapshot().expect("snapshot before");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-evidence-owner-wrong-lifecycle-binding".to_string(),
                operation: "write.governed_evidence_documents".to_string(),
                scope: StoreEventScope::system("write.governed_evidence_documents"),
                mutations,
            },
            &preconditions,
        )
        .expect_err("wrongly bound evidence lifecycle event must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_lifecycle_closure_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_extra_forged_evidence_lifecycle_event_atomically() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:extra-lifecycle", 1);
    let transaction_id = "txn-evidence-owner-extra-lifecycle";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = complete_evidence_graph_closure(&owner);
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-evidence-owner-exact",
        transaction_id,
        operation,
    ));
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-evidence-owner-forged-extra",
        "txn-forged-extra-lifecycle",
        operation,
    ));
    let before = platform.export_store_snapshot().expect("snapshot before");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("extra forged evidence lifecycle event must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_evidence_lifecycle_closure_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_accepts_complete_evidence_graph_closure() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:complete-graph", 1);

    commit_complete_evidence_graph_closure(&platform, &owner);

    let persisted = platform
        .read_json_namespace(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .expect("evidence owner namespace");
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].1["document_id"], json!(owner.document_id));
    assert_eq!(
        platform
            .read_json_namespace(MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE)
            .expect("graph node memberships")
            .len(),
        1
    );
}

#[test]
fn governed_transaction_rejects_evidence_owner_creation_without_graph_closure() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:create-without-graph", 1);
    let transaction_id = "txn-evidence-owner-create-without-graph";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = evidence_facet_cascade(None, &owner);
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-evidence-owner-create-without-graph",
        transaction_id,
        operation,
    ));
    let before = platform.export_store_snapshot().expect("snapshot before");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("evidence owner creation without graph closure must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_unbound_evidence_owner_in_existing_graph() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let graph_owner = graph_owner();
    let mut seed_snapshot = platform.export_store_snapshot().expect("seed snapshot");
    extend_snap_docs(
        &mut seed_snapshot,
        typed_long_term_scope_docs("system", "system", vec![graph_owner]),
    );
    platform
        .import_store_snapshot(&seed_snapshot)
        .expect("seed graph owner");
    let graph_batch = ReplayGovernedBatch {
        transaction_id: "txn-seed-existing-graph".to_string(),
        operation: "memory_graph.write".to_string(),
        scope: StoreEventScope::system("memory_graph.write"),
        mutations: typed_graph_closure(),
    };
    platform
        .commit_governed_batch_for_nonproduction_harness(
            graph_batch.clone(),
            &absent_json_preconditions(&graph_batch),
        )
        .expect("seed existing graph closure");

    let owner = governed_evidence_document("evidence-owner:unbound-existing-graph", 1);
    let transaction_id = "txn-unbound-evidence-owner-existing-graph";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, mut preconditions) = evidence_facet_cascade(None, &owner);
    let before = platform.export_store_snapshot().expect("snapshot before");
    let before_docs = snap_docs(&before);
    let manifest_key = memory_facet_manifest_key("system", "system").expect("facet manifest key");
    let mut merged_postings: BTreeMap<String, MemoryFacetPostingDoc> = before_docs
        .iter()
        .filter(|doc| doc.namespace == MEMORY_FACET_POSTING_NAMESPACE && doc.key != manifest_key)
        .map(|doc| {
            let p: MemoryFacetPostingDoc =
                serde_json::from_value(doc.value.clone()).expect("existing posting");
            (doc.key.clone(), p)
        })
        .collect();
    let existing_manifest: MemoryFacetIndexManifest = serde_json::from_value(
        before_docs
            .iter()
            .find(|doc| doc.namespace == MEMORY_FACET_POSTING_NAMESPACE && doc.key == manifest_key)
            .expect("existing facet manifest")
            .value
            .clone(),
    )
    .expect("decode existing manifest");
    for mutation in &mut mutations {
        if let ReplayGovernedMutation::PutJson {
            namespace,
            key,
            value,
        } = mutation
        {
            if namespace == MEMORY_FACET_POSTING_NAMESPACE && key != &manifest_key {
                let mut post: MemoryFacetPostingDoc =
                    serde_json::from_value(value.clone()).expect("evidence posting");
                if let Some(prev) = merged_postings.get(key) {
                    let mut owners = prev.owner_versions.clone();
                    owners.extend(post.owner_versions);
                    owners.sort();
                    owners.dedup();
                    post.owner_versions = owners;
                    post.revision = prev.revision + 1;
                    *value = serde_json::to_value(&post).expect("merged posting");
                }
                merged_postings.insert(key.clone(), post);
            }
        }
    }
    for mutation in &mut mutations {
        if let ReplayGovernedMutation::PutJson {
            namespace,
            key,
            value,
        } = mutation
        {
            if namespace == MEMORY_FACET_POSTING_NAMESPACE && key == &manifest_key {
                let mut manifest: MemoryFacetIndexManifest =
                    serde_json::from_value(value.clone()).expect("evidence manifest");
                let mut owners = existing_manifest.owner_versions.clone();
                owners.extend(manifest.owner_versions);
                owners.sort();
                owners.dedup();
                let posting_revisions: Vec<MemoryFacetPostingRevision> = merged_postings
                    .values()
                    .map(|p| MemoryFacetPostingRevision {
                        posting_key: p.posting_key.clone(),
                        revision: p.revision,
                    })
                    .collect();
                manifest.owner_doc_count = owners.len();
                manifest.posting_doc_count = posting_revisions.len();
                manifest.revision = existing_manifest.revision + 1;
                manifest.owner_versions = owners;
                manifest.posting_revisions = posting_revisions;
                *value = serde_json::to_value(&manifest).expect("merged manifest");
            }
        }
    }
    for pre in &mut preconditions {
        if let ReplayJsonPrecondition::Absent { namespace, key } = pre {
            if let Some(existing) = before_docs
                .iter()
                .find(|doc| doc.namespace == *namespace && doc.key == *key)
            {
                *pre = ReplayJsonPrecondition::Exact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    value: existing.value.clone(),
                };
            }
        }
    }
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-unbound-evidence-owner-existing-graph",
        transaction_id,
        operation,
    ));

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("an evidence owner without graph membership must fail closed");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}

#[test]
fn governed_transaction_rejects_evidence_owner_revision_without_graph_cascade() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let before = governed_evidence_document("evidence-owner:missing-graph", 1);
    commit_complete_evidence_graph_closure(&platform, &before);

    let after = governed_evidence_document("evidence-owner:missing-graph", 2);
    let transaction_id = "txn-evidence-owner-without-graph-cascade";
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = evidence_facet_cascade(Some(&before), &after);
    mutations.push(evidence_lifecycle_mutation(
        "lifecycle-evidence-owner-without-graph-cascade",
        transaction_id,
        operation,
    ));
    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: transaction_id.to_string(),
                operation: operation.to_string(),
                scope: StoreEventScope::system(operation),
                mutations,
            },
            &preconditions,
        )
        .expect_err("evidence owner revision without graph cascade must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_graph_post_image_invalid"
    );
    let persisted = platform
        .read_json_namespace(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE)
        .expect("evidence owner namespace");
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].1["owner_revision"], json!(1));
}

#[test]
fn long_term_control_namespaces_require_read_set_preconditions() {
    let mut budget = transaction_budget(16);
    budget.logical_key_max_bytes = 256;
    budget.event_record_key_max_bytes = 256;
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(budget)
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");

    for (index, namespace) in [
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
        LONG_TERM_GOVERNANCE_POLICY_NAMESPACE,
        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
    ]
    .into_iter()
    .enumerate()
    {
        let logical_key = format!("control-{index}");
        let value =
            match namespace {
                LONG_TERM_CONTROL_REVISION_NAMESPACE => serde_json::to_value(
                    typed_control_revision(&logical_key, "owner-precondition", "system"),
                )
                .expect("revision value"),
                LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
                    serde_json::to_value(LongTermMemoryTombstone {
                        source_scope: bm_core::memory::LongTermTombstoneScope::User,
                        schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
                        tombstone_id: "tombstone-precondition".to_string(),
                        record_id: logical_key.clone(),
                        operation: LongTermControlOperation::Delete,
                        last_owner_revision: 1,
                        last_source_revision: Some(1),
                        previous_digest: "a".repeat(64),
                        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
                        privacy_class: bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
                        has_perception_sources: false,
                        purged_control_revision_ids: Vec::new(),
                        reason: "precondition contract".to_string(),
                        factual_owner_id: "system".to_string(),
                        actor_subject_id: None,
                        memory_space_id: "system".to_string(),
                        created_at: 1,
                    })
                    .expect("tombstone value")
                }
                LONG_TERM_GOVERNANCE_POLICY_NAMESPACE => {
                    serde_json::to_value(MemoryLongTermGovernancePolicy {
                        schema_version: LONG_TERM_CONTROL_SCHEMA_VERSION,
                        policy_revision: 1,
                        memory_space_id: "system".to_string(),
                        policy_id: logical_key.clone(),
                        kind: "suppress".to_string(),
                        selector: MemoryGovernanceSelector {
                            memory_space_id: Some("system".to_string()),
                            subject_id: Some("system".to_string()),
                            kind: None,
                            topic_pattern: None,
                            source_chat_id: None,
                            source_scope: None,
                        },
                        duration: Some(MemoryGovernanceSuppressionDuration::UntilManualResume),
                        expires_at: None,
                        reason: "precondition contract".to_string(),
                        created_at: 1,
                        updated_at: 1,
                    })
                    .expect("policy value")
                }
                LONG_TERM_CONTROL_AUDIT_NAMESPACE => {
                    serde_json::to_value(LongTermMemoryControlAuditEvent::new(
                        logical_key.clone(),
                        "txn-audit-precondition",
                        LongTermControlOperation::Correct,
                        Vec::new(),
                        "precondition contract",
                        "system".to_string(),
                        None,
                        "system",
                        1,
                    ))
                    .expect("audit value")
                }
                _ => unreachable!(),
            };
        let key = scoped_long_term_control_storage_key("system", namespace, &logical_key)
            .expect("canonical control key");
        let mutation = ReplayGovernedMutation::PutJson {
            namespace: namespace.to_string(),
            key: key.clone(),
            value,
        };
        let error = platform
            .commit_governed_batch_for_nonproduction_harness(
                mutation_batch(&format!("txn-control-{index}"), mutation),
                &[],
            )
            .expect_err("unconditional control mutation must fail closed");
        assert_eq!(
            error.stage(),
            "memory_write_transaction_control_audit_closure_missing",
            "{error}"
        );
    }

    // Paired control revision + audit event with a stale precondition must fail CAS atomically.
    let rev_id = "control-stale-precondition-rev";
    let audit_id = "control-stale-precondition-audit";
    let rev_key = scoped_long_term_control_storage_key(
        "system",
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        rev_id,
    )
    .expect("revision key");
    let audit_key =
        scoped_long_term_control_storage_key("system", LONG_TERM_CONTROL_AUDIT_NAMESPACE, audit_id)
            .expect("audit key");
    let rev = typed_control_revision(rev_id, "owner-stale-pre", "system");
    let audit = LongTermMemoryControlAuditEvent::new(
        audit_id,
        "txn-control-stale-pre",
        LongTermControlOperation::Correct,
        vec![ControlEffectRef::Revision {
            revision_id: rev_id.to_string(),
            transition: rev.transition.clone(),
            factual_owner_id: "system".to_string(),
        }],
        "stale precondition contract",
        "system".to_string(),
        None,
        "system",
        1,
    );
    let stale_err = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-control-stale-pre".to_string(),
                operation: "test.control_stale_precondition".to_string(),
                scope: StoreEventScope::system("test.control_stale_precondition"),
                mutations: vec![
                    put_json(
                        LONG_TERM_CONTROL_REVISION_NAMESPACE,
                        &rev_key,
                        serde_json::to_value(rev).expect("revision json"),
                    ),
                    put_json(
                        LONG_TERM_CONTROL_AUDIT_NAMESPACE,
                        &audit_key,
                        serde_json::to_value(audit).expect("audit json"),
                    ),
                ],
            },
            &[ReplayJsonPrecondition::Exact {
                namespace: LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                key: rev_key,
                value: json!({"stale": true}),
            }],
        )
        .expect_err("stale control precondition must fail closed");
    assert_eq!(
        stale_err.stage(),
        "memory_write_transaction_precondition_failed"
    );
    assert!(platform
        .read_json_namespace(LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .unwrap()
        .is_empty());
    assert!(platform
        .read_json_namespace(LONG_TERM_CONTROL_AUDIT_NAMESPACE)
        .unwrap()
        .is_empty());
}

#[test]
fn invalid_terminal_visibility_tombstones_fail_preflight_without_partial_state() {
    let valid = serde_json::to_value(LongTermMemoryTombstone {
        source_scope: bm_core::memory::LongTermTombstoneScope::User,
        schema_version: LONG_TERM_CONTROL_TOMBSTONE_SCHEMA_VERSION,
        tombstone_id: "tombstone-invalid-preflight".to_string(),
        record_id: "owner-invalid-preflight".to_string(),
        operation: LongTermControlOperation::Delete,
        last_owner_revision: 2,
        last_source_revision: Some(1),
        previous_digest: "a".repeat(64),
        subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(
            vec!["agent-a".to_string()],
        ),
        privacy_class: bm_core::memory::MemoryPrivacyClass::SharedWithSubject,
        has_perception_sources: false,
        purged_control_revision_ids: Vec::new(),
        reason: "invalid tombstone preflight contract".to_string(),
        factual_owner_id: "system".to_string(),
        actor_subject_id: Some("agent-a".to_string()),
        memory_space_id: "system".to_string(),
        created_at: 2,
    })
    .expect("tombstone value");
    let mut missing_policy = valid.clone();
    missing_policy
        .as_object_mut()
        .expect("tombstone object")
        .remove("subject_visibility");
    let mut old_schema = valid.clone();
    old_schema["schema_version"] = json!(4);
    let mut noncanonical = valid;
    noncanonical["subject_visibility"] =
        serde_json::to_value(MemorySubjectVisibilityPolicy::OnlySubjects(Vec::new()))
            .expect("invalid policy shape");

    for (case, value) in [
        ("missing-policy", missing_policy),
        ("old-schema", old_schema),
        ("noncanonical-policy", noncanonical),
    ] {
        let platform = support::open_store_in_memory(
            StoreBackendConfig::in_memory(
                ProfileId::native_dev_full().expect("native dev-full profile"),
            )
            .expect("config"),
        )
        .expect("store");
        let events_before = platform.read_events().expect("events before").len();
        let key = scoped_long_term_control_storage_key(
            "system",
            LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE,
            "owner-invalid-preflight",
        )
        .expect("tombstone key");
        let batch = ReplayGovernedBatch {
            transaction_id: format!("txn-invalid-tombstone-{case}"),
            operation: "test.invalid_terminal_visibility_tombstone".to_string(),
            scope: StoreEventScope::system("test.invalid_terminal_visibility_tombstone"),
            mutations: vec![ReplayGovernedMutation::PutJson {
                namespace: LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE.to_string(),
                key: key.clone(),
                value,
            }],
        };
        let error = platform
            .commit_governed_batch_for_nonproduction_harness(
                batch,
                &[ReplayJsonPrecondition::Absent {
                    namespace: LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE.to_string(),
                    key,
                }],
            )
            .expect_err("invalid tombstone must fail before any write");
        assert_eq!(
            error.stage(),
            "control_plane_scope_manifest",
            "{case}: {error}"
        );
        assert!(platform
            .read_json_namespace(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)
            .expect("tombstone namespace")
            .is_empty());
        assert_eq!(
            platform.read_events().expect("events after").len(),
            events_before
        );
    }
}

#[test]
fn governed_transaction_rejects_control_mutation_without_audit_closure() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let revision_id = "control-revision-without-audit";
    let key = scoped_long_term_control_storage_key(
        "system",
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        revision_id,
    )
    .expect("canonical revision key");
    let revision = typed_control_revision(revision_id, "owner-1", "system");
    let batch = ReplayGovernedBatch {
        transaction_id: "txn-control-without-audit".to_string(),
        operation: "test.control_audit_closure".to_string(),
        scope: StoreEventScope::system("test.control_audit_closure"),
        mutations: vec![ReplayGovernedMutation::PutJson {
            namespace: LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
            key: key.clone(),
            value: serde_json::to_value(revision).expect("revision value"),
        }],
    };

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            batch,
            &[ReplayJsonPrecondition::Absent {
                namespace: LONG_TERM_CONTROL_REVISION_NAMESPACE.to_string(),
                key: key.clone(),
            }],
        )
        .expect_err("control mutation without audit closure must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_control_audit_closure_missing"
    );
    assert!(platform
        .read_json_namespace(LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .expect("control revision namespace")
        .is_empty());
}

#[test]
fn governed_transaction_rejects_mismatched_control_audit_binding() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let revision_id = "control-revision-bound-to-owner-1";
    let audit_id = "control-audit-bound-to-owner-2";
    let revision_key = scoped_long_term_control_storage_key(
        "system",
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        revision_id,
    )
    .expect("canonical revision key");
    let audit_key =
        scoped_long_term_control_storage_key("system", LONG_TERM_CONTROL_AUDIT_NAMESPACE, audit_id)
            .expect("canonical audit key");
    let revision = typed_control_revision(revision_id, "owner-1", "system");
    let other_revision = typed_control_revision("other-revision", "owner-2", "system");
    let audit = LongTermMemoryControlAuditEvent::new(
        audit_id,
        "txn-control-mismatched-audit",
        LongTermControlOperation::Correct,
        vec![ControlEffectRef::Revision {
            revision_id: "other-revision".to_string(),
            transition: other_revision.transition,
            factual_owner_id: "system".to_string(),
        }],
        "test",
        "system".to_string(),
        None,
        "system",
        1,
    );
    let batch = ReplayGovernedBatch {
        transaction_id: "txn-control-mismatched-audit".to_string(),
        operation: "test.control_audit_binding".to_string(),
        scope: StoreEventScope::system("test.control_audit_binding"),
        mutations: vec![
            put_json(
                LONG_TERM_CONTROL_REVISION_NAMESPACE,
                &revision_key,
                serde_json::to_value(revision).expect("revision value"),
            ),
            put_json(
                LONG_TERM_CONTROL_AUDIT_NAMESPACE,
                &audit_key,
                serde_json::to_value(audit).expect("audit value"),
            ),
        ],
    };
    let preconditions = absent_json_preconditions(&batch);

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(batch, &preconditions)
        .expect_err("mismatched control audit binding must fail");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_control_audit_binding_invalid"
    );
    assert!(platform
        .read_json_namespace(LONG_TERM_CONTROL_REVISION_NAMESPACE)
        .expect("control revision namespace")
        .is_empty());
    assert!(platform
        .read_json_namespace(LONG_TERM_CONTROL_AUDIT_NAMESPACE)
        .expect("control audit namespace")
        .is_empty());
}

#[test]
fn conditional_batch_exact_precondition_serializes_competing_writers_without_lost_update() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(transaction_budget(8))
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");
    let namespace = "skill_meta";
    let key = "order";
    let v1 = json!({"order": ["alpha"]});
    let first_v2 = json!({"order": ["beta-first"]});
    let second_v2 = json!({"order": ["beta-second"]});

    let seed = mutation_batch("txn-manifest-v1", put_json(namespace, key, v1.clone()));
    platform
        .commit_governed_batch_for_nonproduction_harness(
            seed,
            &[ReplayJsonPrecondition::Absent {
                namespace: namespace.to_string(),
                key: key.to_string(),
            }],
        )
        .expect("seed manifest v1");
    let events_before_race = platform.read_events().expect("events before race");
    let barrier = Arc::new(Barrier::new(2));
    let preconditions = vec![ReplayJsonPrecondition::Exact {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: v1,
    }];

    let first_platform = platform.clone();
    let first_barrier = barrier.clone();
    let first_preconditions = preconditions.clone();
    let first = thread::spawn(move || {
        first_barrier.wait();
        first_platform.commit_governed_batch_for_nonproduction_harness(
            mutation_batch("txn-manifest-v2-first", put_json(namespace, key, first_v2)),
            &first_preconditions,
        )
    });

    let second_platform = platform.clone();
    let second_barrier = barrier.clone();
    let second = thread::spawn(move || {
        second_barrier.wait();
        second_platform.commit_governed_batch_for_nonproduction_harness(
            mutation_batch(
                "txn-manifest-v2-second",
                put_json(namespace, key, second_v2),
            ),
            &preconditions,
        )
    });

    let outcomes = [
        first.join().expect("first writer"),
        second.join().expect("second writer"),
    ];
    assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| {
                outcome.as_ref().is_err_and(|error| {
                    error.stage() == "memory_write_transaction_precondition_failed"
                })
            })
            .count(),
        1
    );

    let manifests = platform
        .read_json_docs_by_keys(namespace, &[key.to_string()])
        .expect("read final manifest");
    assert_eq!(manifests.len(), 1);
    assert!(
        manifests[0].1 == json!({"order": ["beta-first"]})
            || manifests[0].1 == json!({"order": ["beta-second"]})
    );
    assert_eq!(
        platform.read_events().unwrap().len(),
        events_before_race.len() + 1
    );
}

#[test]
fn conditional_batch_absent_precondition_rejects_existing_json_without_changes() {
    let config = StoreBackendConfig::in_memory(
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("config")
    .try_with_nonproduction_store_budget_limit(transaction_budget(8))
    .expect("transaction budget must be a valid semantic contraction");
    let platform = support::open_store(config).expect("platform");
    let namespace = "skill_meta";
    let key = "order";
    let preconditions = vec![ReplayJsonPrecondition::Absent {
        namespace: namespace.to_string(),
        key: key.to_string(),
    }];

    platform
        .commit_governed_batch_for_nonproduction_harness(
            mutation_batch(
                "txn-absent-create",
                put_json(namespace, key, json!({"order": ["alpha"]})),
            ),
            &preconditions,
        )
        .expect("absent precondition creates manifest");
    let events_before_failure = platform.read_events().expect("events before failure");
    let json_before_failure = platform
        .read_json_docs_by_keys(namespace, &[key.to_string()])
        .expect("manifest before failure");

    let error = platform
        .commit_governed_batch_for_nonproduction_harness(
            mutation_batch(
                "txn-absent-replace",
                put_json(namespace, key, json!({"order": ["beta"]})),
            ),
            &preconditions,
        )
        .expect_err("existing manifest violates absent precondition");

    assert_eq!(
        error.stage(),
        "memory_write_transaction_precondition_failed"
    );
    assert_eq!(platform.read_events().unwrap(), events_before_failure);
    assert_eq!(
        platform
            .read_json_docs_by_keys(namespace, &[key.to_string()])
            .unwrap(),
        json_before_failure
    );
}

#[cfg(feature = "sqlite-store")]
fn json_contains_owner_ref(value: &serde_json::Value, expected: &GovernedMemoryOwnerRef) -> bool {
    match value {
        serde_json::Value::Object(fields) => {
            let matches = fields
                .get("owner_plane")
                .and_then(serde_json::Value::as_str)
                == Some(expected.owner_plane.as_str())
                && fields.get("owner_id").and_then(serde_json::Value::as_str)
                    == Some(expected.owner_id.as_str());
            matches
                || fields
                    .values()
                    .any(|value| json_contains_owner_ref(value, expected))
        }
        serde_json::Value::Array(values) => values
            .iter()
            .any(|value| json_contains_owner_ref(value, expected)),
        _ => false,
    }
}

#[cfg(feature = "sqlite-store")]
fn evidence_source_claim_race_plan(
    owner: &GovernedEvidenceDocument,
    transaction_id: &str,
) -> (ReplayGovernedBatch, Vec<ReplayJsonPrecondition>) {
    let operation = "write.governed_evidence_documents";
    let (mut mutations, preconditions) = complete_evidence_graph_closure(owner);
    mutations.push(evidence_lifecycle_mutation(
        &format!("lifecycle-{transaction_id}"),
        transaction_id,
        operation,
    ));
    (
        ReplayGovernedBatch {
            transaction_id: transaction_id.to_string(),
            operation: operation.to_string(),
            scope: StoreEventScope::system(operation),
            mutations,
        },
        preconditions,
    )
}

#[cfg(feature = "sqlite-store")]
fn assert_independent_store_platform_evidence_source_claim_race(
    config: StoreBackendConfig,
    cleanup_root: &std::path::Path,
    backend: &str,
) {
    let first_platform = support::open_store(config.clone()).expect("first independent platform");
    let second_platform = support::open_store(config.clone()).expect("second independent platform");
    let observer = support::open_store(config).expect("independent observer platform");
    let owners = [
        governed_evidence_document(&format!("evidence-owner:{backend}-source-race:first"), 1),
        governed_evidence_document(&format!("evidence-owner:{backend}-source-race:second"), 1),
    ];
    let owner_refs = owners
        .iter()
        .map(|owner| {
            GovernedMemoryOwnerRef::new(
                GovernedMemoryOwnerPlane::EvidenceDocument,
                owner.document_id.clone(),
            )
        })
        .collect::<Vec<_>>();
    let source_claim_keys = owners
        .iter()
        .map(|owner| {
            governed_evidence_source_ref_from_document(owner)
                .expect("valid source claim")
                .physical_key
        })
        .collect::<Vec<_>>();
    assert_eq!(
        source_claim_keys[0], source_claim_keys[1],
        "writers must compete for the same governed source claim"
    );
    let transaction_ids = [
        format!("txn-{backend}-evidence-source-race-first"),
        format!("txn-{backend}-evidence-source-race-second"),
    ];
    let first_plan = evidence_source_claim_race_plan(&owners[0], &transaction_ids[0]);
    let second_plan = evidence_source_claim_race_plan(&owners[1], &transaction_ids[1]);
    let barrier = Arc::new(Barrier::new(2));

    let first_barrier = Arc::clone(&barrier);
    let first = thread::spawn(move || {
        first_barrier.wait();
        first_platform.commit_governed_batch_for_nonproduction_harness(first_plan.0, &first_plan.1)
    });
    let second_barrier = Arc::clone(&barrier);
    let second = thread::spawn(move || {
        second_barrier.wait();
        second_platform
            .commit_governed_batch_for_nonproduction_harness(second_plan.0, &second_plan.1)
    });
    let outcomes = [
        first.join().expect("first evidence writer"),
        second.join().expect("second evidence writer"),
    ];

    let winner_index = outcomes
        .iter()
        .position(Result::is_ok)
        .expect("one evidence writer succeeds");
    assert_eq!(
        outcomes.iter().filter(|outcome| outcome.is_ok()).count(),
        1,
        "backend={backend}"
    );
    let loser = outcomes[1 - winner_index]
        .as_ref()
        .expect_err("the competing writer must lose CAS");
    assert_eq!(
        loser.stage(),
        "memory_write_transaction_precondition_failed",
        "backend={backend}: {loser}"
    );
    assert!(
        loser.to_string().contains("precondition_json_not_absent"),
        "source-claim CAS must be the failing precondition, backend={backend}: {loser}"
    );

    let winner = &owners[winner_index];
    let winner_ref = &owner_refs[winner_index];
    let loser_ref = &owner_refs[1 - winner_index];
    let snapshot = observer
        .export_store_snapshot()
        .expect("final store snapshot");
    let docs_in = |namespace: &str| {
        snap_docs(&snapshot)
            .into_iter()
            .filter(|doc| doc.namespace == namespace)
            .collect::<Vec<_>>()
    };
    let owner_docs = docs_in(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE);
    let source_claims = docs_in(GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE);
    let facet_owners = docs_in(MEMORY_FACET_INDEX_NAMESPACE);
    let facet_postings = docs_in(MEMORY_FACET_POSTING_NAMESPACE);
    assert_eq!(owner_docs.len(), 1, "backend={backend}");
    assert_eq!(owner_docs[0].key, winner.physical_key, "backend={backend}");
    assert_eq!(
        owner_docs[0].value,
        serde_json::to_value(winner).expect("serialize expected winner"),
        "backend={backend}"
    );

    let expected_source_claim =
        governed_evidence_source_ref_from_document(winner).expect("expected source claim");
    assert_eq!(source_claims.len(), 1, "backend={backend}");
    assert_eq!(
        source_claims[0].key, expected_source_claim.physical_key,
        "backend={backend}"
    );
    assert_eq!(
        source_claims[0].value,
        serde_json::to_value(expected_source_claim).expect("serialize expected source claim"),
        "backend={backend}"
    );

    let (expected_facet_owner, expected_facet_postings, expected_facet_manifest) =
        evidence_facet_state(winner);
    let expected_facet_owner_key = scoped_memory_facet_owner_storage_key(
        &winner.memory_space_id,
        &winner.mounted_subject_id,
        &expected_facet_owner.owner_ref,
    )
    .expect("expected facet owner key");
    assert_eq!(facet_owners.len(), 1, "backend={backend}");
    assert_eq!(
        facet_owners[0].key, expected_facet_owner_key,
        "backend={backend}"
    );
    assert_eq!(
        facet_owners[0].value,
        serde_json::to_value(expected_facet_owner).expect("serialize expected facet owner"),
        "backend={backend}"
    );
    let expected_facet_manifest_key =
        memory_facet_manifest_key(&winner.memory_space_id, &winner.mounted_subject_id)
            .expect("expected facet manifest key");
    assert_eq!(
        facet_postings.len(),
        expected_facet_postings.len() + 1,
        "backend={backend}"
    );
    for expected_posting in &expected_facet_postings {
        let actual = facet_postings
            .iter()
            .find(|doc| doc.key == expected_posting.posting_key)
            .expect("expected facet posting");
        assert_eq!(
            actual.value,
            serde_json::to_value(expected_posting).expect("serialize expected facet posting"),
            "backend={backend}"
        );
    }
    let actual_manifest = facet_postings
        .iter()
        .find(|doc| doc.key == expected_facet_manifest_key)
        .expect("expected facet manifest");
    assert_eq!(
        actual_manifest.value,
        serde_json::to_value(expected_facet_manifest).expect("serialize expected facet manifest"),
        "backend={backend}"
    );

    let expected_graph = typed_graph_closure_for_owner(
        &winner.memory_space_id,
        &winner.mounted_subject_id,
        "node:evidence-owner",
        winner_ref.clone(),
        winner.owner_revision,
    );
    let graph_docs = snap_docs(&snapshot)
        .into_iter()
        .filter(|doc| doc.namespace.starts_with("memory_graph_"))
        .collect::<Vec<_>>();
    assert_eq!(graph_docs.len(), expected_graph.len(), "backend={backend}");
    for mutation in expected_graph {
        let ReplayGovernedMutation::PutJson {
            namespace,
            key,
            value,
            ..
        } = mutation
        else {
            panic!("expected graph JSON mutation")
        };
        let actual = graph_docs
            .iter()
            .find(|doc| doc.namespace == namespace && doc.key == key)
            .unwrap_or_else(|| panic!("missing graph closure {namespace}/{key}"));
        assert_eq!(actual.value, value, "backend={backend}");
    }
    assert!(
        snap_docs(&snapshot)
            .into_iter()
            .all(|doc| !json_contains_owner_ref(&doc.value, loser_ref)),
        "loser left partial JSON state, backend={backend}"
    );

    let race_events = snapshot
        .events
        .iter()
        .filter(|event| {
            event
                .payload
                .get("transaction_id")
                .is_some_and(|id| transaction_ids.contains(id))
        })
        .collect::<Vec<_>>();
    assert!(!race_events.is_empty(), "backend={backend}");
    assert!(
        race_events.iter().all(|event| {
            event.payload.get("transaction_id") == Some(&transaction_ids[winner_index])
        }),
        "loser left transaction events, backend={backend}"
    );
    let lifecycle_events = race_events
        .iter()
        .filter(|event| {
            event.kind == MemoryStoreEventKind::RuntimeLifecycle
                && event.plane == "runtime_lifecycle"
        })
        .collect::<Vec<_>>();
    assert_eq!(
        lifecycle_events.len(),
        1,
        "winner must have one lifecycle closure, backend={backend}"
    );

    drop(observer);
    std::fs::remove_dir_all(cleanup_root).expect("remove evidence race store");
}

#[cfg(feature = "sqlite-store")]
fn evidence_source_claim_race_root(backend: &str) -> std::path::PathBuf {
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "beetle-memory-{backend}-evidence-source-race-{}-{suffix}",
        std::process::id()
    ))
}

#[cfg(feature = "sqlite-store")]
#[test]
fn independent_sqlite_store_platforms_allow_one_complete_evidence_source_claim_closure() {
    let root = evidence_source_claim_race_root("sqlite");
    let config = StoreBackendConfig::sqlite(
        root.join("memory.sqlite3"),
        ProfileId::native_dev_full().expect("native dev-full profile"),
    )
    .expect("sqlite backend config");

    assert_independent_store_platform_evidence_source_claim_race(config, &root, "sqlite");
}

#[test]
fn governed_transaction_rejects_foreign_scope_source_claim_smuggling_on_delete_and_update() {
    let platform = support::open_store_in_memory(
        StoreBackendConfig::in_memory(
            ProfileId::native_dev_full().expect("native dev-full profile"),
        )
        .expect("config"),
    )
    .expect("store");
    let owner = governed_evidence_document("evidence-owner:smuggle-target", 1);
    commit_complete_evidence_graph_closure(&platform, &owner);
    let old_claim = governed_evidence_source_ref_from_document(&owner).expect("old source claim");
    let before = platform.export_store_snapshot().expect("snapshot before");

    let mut foreign_doc = governed_evidence_document("evidence-owner:foreign", 1);
    foreign_doc.memory_space_id = "space:foreign".to_string();
    foreign_doc.mounted_subject_id = "subject:foreign".to_string();
    foreign_doc.physical_key =
        scoped_governed_evidence_document_key("space:foreign", "evidence-owner:foreign")
            .expect("foreign key");
    let foreign_claim =
        governed_evidence_source_ref_from_document(&foreign_doc).expect("foreign source claim");
    let foreign_claim_json = serde_json::to_value(&foreign_claim).expect("serialize foreign claim");

    // (a) Delete path: substitute PutJson(foreign_claim) at K_old instead of DeleteJson(K_old).
    let empty_manifest = GovernedEvidenceSourceClaimManifest::build(
        &owner.memory_space_id,
        &owner.mounted_subject_id,
        [],
        256,
    )
    .expect("empty manifest");
    let delete_batch = ReplayGovernedBatch {
        transaction_id: "txn-smuggle-on-delete".to_string(),
        operation: "write.governed_evidence_documents".to_string(),
        scope: StoreEventScope::system("write.governed_evidence_documents"),
        mutations: vec![
            ReplayGovernedMutation::DeleteJson {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: owner.physical_key.clone(),
            },
            ReplayGovernedMutation::PutJson {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: old_claim.physical_key.clone(),
                value: foreign_claim_json.clone(),
            },
            ReplayGovernedMutation::PutJson {
                namespace: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
                key: empty_manifest.physical_key.clone(),
                value: serde_json::to_value(&empty_manifest).expect("serialize empty manifest"),
            },
            evidence_lifecycle_mutation(
                "lifecycle-smuggle-on-delete",
                "txn-smuggle-on-delete",
                "write.governed_evidence_documents",
            ),
        ],
    };
    let delete_err = platform
        .commit_governed_batch_for_nonproduction_harness(
            delete_batch,
            &[ReplayJsonPrecondition::Exact {
                namespace: GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
                key: owner.physical_key.clone(),
                value: serde_json::to_value(&owner).expect("owner json"),
            }],
        )
        .expect_err("foreign-scope source claim smuggling on delete must fail closed");
    assert_eq!(
        delete_err.stage(),
        "memory_write_transaction_evidence_source_ref_post_image_invalid",
        "{delete_err}"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);

    // (b) Update path: rotate source_locator so K_old is retired, then smuggle PutJson(foreign_claim) at K_old.
    let mut updated = governed_evidence_document("evidence-owner:smuggle-target", 2);
    updated.source_locator = "opaque://store-contract/evidence-owner-v2".to_string();
    updated.content_digest = governed_evidence_document_content_digest(
        &updated.source_locator,
        &updated.canonical_evidence_group,
        None,
        &updated.body,
        &updated.chunks,
    );
    let new_claim = governed_evidence_source_ref_from_document(&updated).expect("new source claim");
    assert_ne!(
        old_claim.physical_key, new_claim.physical_key,
        "locator change must rotate source claim key"
    );
    let (mut update_mutations, update_preconditions) =
        evidence_facet_cascade(Some(&owner), &updated);
    let mut replaced = false;
    for mutation in &mut update_mutations {
        if matches!(
            mutation,
            ReplayGovernedMutation::DeleteJson { namespace, key }
                if namespace == GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE && key == &old_claim.physical_key
        ) {
            *mutation = ReplayGovernedMutation::PutJson {
                namespace: GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE.to_string(),
                key: old_claim.physical_key.clone(),
                value: foreign_claim_json.clone(),
            };
            replaced = true;
        }
    }
    assert!(replaced, "must substitute retired K_old delete mutation");
    update_mutations.push(evidence_lifecycle_mutation(
        "lifecycle-smuggle-on-update",
        "txn-smuggle-on-update",
        "write.governed_evidence_documents",
    ));
    let update_err = platform
        .commit_governed_batch_for_nonproduction_harness(
            ReplayGovernedBatch {
                transaction_id: "txn-smuggle-on-update".to_string(),
                operation: "write.governed_evidence_documents".to_string(),
                scope: StoreEventScope::system("write.governed_evidence_documents"),
                mutations: update_mutations,
            },
            &update_preconditions,
        )
        .expect_err("foreign-scope source claim smuggling on update must fail closed");
    assert_eq!(
        update_err.stage(),
        "memory_write_transaction_evidence_source_ref_post_image_invalid",
        "{update_err}"
    );
    assert_eq!(platform.export_store_snapshot().unwrap(), before);
}
