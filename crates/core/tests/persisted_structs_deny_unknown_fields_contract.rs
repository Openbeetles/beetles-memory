use bm_core::memory::{
    EvidenceBacklink, EvidenceDocumentScope, GovernedEvidenceDocument,
    GovernedEvidenceDocumentSourceKind, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    LongTermControlOperation, LongTermMemoryControlAuditEvent, MemoryEvidenceAuthority,
    MemoryFacetIndexDoc, MemoryFacetIndexManifest, MemoryFacetPostingDoc, MemoryFacetStatus,
    MemoryGovernanceSelector, MemoryGraphBacklinkMembership, MemoryGraphDependencyRef,
    MemoryGraphEdge, MemoryGraphEdgeKind, MemoryGraphEdgeMembership, MemoryGraphNode,
    MemoryGraphNodeKind, MemoryGraphNodeMembership, MemoryGraphRecallIndexDoc,
    MemoryGraphRevisionDoc, MemoryGraphScopeManifest, MemoryLongTermGovernancePolicy,
    MemoryPrivacyClass, TemporalValidity,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

fn assert_rejects_unknown_field<T: Serialize + DeserializeOwned + std::fmt::Debug>(
    label: &str,
    value: &T,
) {
    let mut json = serde_json::to_value(value).expect("serialize valid struct");
    assert!(
        serde_json::from_value::<T>(json.clone()).is_ok(),
        "{label}: valid json must deserialize with serde_json"
    );
    assert!(
        bm_core::compact_runtime::json::from_value_ref::<T>(&json).is_ok(),
        "{label}: valid json must deserialize with compact_runtime"
    );

    json.as_object_mut()
        .expect("serialized struct must be a JSON object")
        .insert("__unknown_field".to_string(), serde_json::json!(true));

    let serde_err = serde_json::from_value::<T>(json.clone())
        .expect_err(&format!("{label}: serde_json must reject unknown field"));
    assert!(
        serde_err.to_string().contains("unknown field"),
        "{label}: serde_json error must mention unknown field, got: {serde_err}"
    );
    let compact_err = bm_core::compact_runtime::json::from_value_ref::<T>(&json).expect_err(
        &format!("{label}: compact_runtime must reject unknown field"),
    );
    assert!(
        compact_err.to_string().contains("unknown field"),
        "{label}: compact_runtime error must mention unknown field, got: {compact_err}"
    );
}

#[test]
fn all_fifteen_f18_persisted_structs_reject_unknown_fields() {
    let owner_ref = GovernedMemoryOwnerRef {
        owner_plane: GovernedMemoryOwnerPlane::LongTerm,
        owner_id: "owner-1".to_string(),
    };
    let dep = MemoryGraphDependencyRef {
        storage_key: "dep-1".to_string(),
        dependency_digest: "sha256:00".to_string(),
    };

    assert_rejects_unknown_field(
        "MemoryFacetIndexDoc",
        &MemoryFacetIndexDoc {
            owner_ref: owner_ref.clone(),
            schema_version: 1,
            owner_revision: 1,
            facet_index_revision: 1,
            memory_space_id: "space:1".to_string(),
            subject_ids: vec!["subject:1".to_string()],
            privacy: MemoryPrivacyClass::SharedWithSubject,
            status: MemoryFacetStatus::Active,
            exact_facets: Vec::new(),
            expanded_facets: Vec::new(),
            canonical_evidence_refs: Vec::new(),
            updated_at: 1,
        },
    );
    assert_rejects_unknown_field(
        "MemoryFacetPostingDoc",
        &MemoryFacetPostingDoc {
            schema_version: 1,
            memory_space_id: "space:1".to_string(),
            subject_id: "subject:1".to_string(),
            posting_key: "posting-1".to_string(),
            revision: 1,
            owner_versions: Vec::new(),
        },
    );
    assert_rejects_unknown_field(
        "MemoryFacetIndexManifest",
        &MemoryFacetIndexManifest {
            schema_version: 1,
            memory_space_id: "space:1".to_string(),
            subject_id: "subject:1".to_string(),
            owner_doc_count: 0,
            posting_doc_count: 0,
            revision: 1,
            owner_versions: Vec::new(),
            posting_revisions: Vec::new(),
        },
    );
    assert_rejects_unknown_field(
        "MemoryGraphNode",
        &MemoryGraphNode {
            node_id: "node-1".to_string(),
            kind: MemoryGraphNodeKind::Concept,
            label: "alpha".to_string(),
            evidence_refs: vec!["ref-1".to_string()],
        },
    );
    assert_rejects_unknown_field(
        "MemoryGraphEdge",
        &MemoryGraphEdge {
            edge_id: "edge-1".to_string(),
            kind: MemoryGraphEdgeKind::Supports,
            from_node_id: "node-1".to_string(),
            to_node_id: "node-2".to_string(),
            validity: TemporalValidity::default(),
            evidence_refs: vec!["ref-1".to_string()],
        },
    );
    assert_rejects_unknown_field("EvidenceBacklink", &EvidenceBacklink::default());
    assert_rejects_unknown_field(
        "MemoryGraphScopeManifest",
        &MemoryGraphScopeManifest {
            schema_version: 4,
            memory_space_id: "space:1".to_string(),
            mounted_subject_id: "subject:1".to_string(),
            scope_digest: "sha256:00".to_string(),
            manifest_generation: 1,
            graph_revision: "rev-1".to_string(),
            node_count: 0,
            edge_count: 0,
            backlink_count: 0,
            index_count: 0,
            node_memberships: Vec::new(),
            edge_memberships: Vec::new(),
            backlink_memberships: Vec::new(),
            recall_indexes: Vec::new(),
            revision: dep,
            dependency_digest: "sha256:00".to_string(),
        },
    );
    assert_rejects_unknown_field(
        "MemoryGraphNodeMembership",
        &MemoryGraphNodeMembership {
            schema_version: 4,
            memory_space_id: "space:1".to_string(),
            mounted_subject_id: "subject:1".to_string(),
            scope_digest: "sha256:00".to_string(),
            manifest_generation: 1,
            graph_revision: "rev-1".to_string(),
            membership_key: "m-1".to_string(),
            node_id: "node-1".to_string(),
            document_key: "d-1".to_string(),
            document_digest: "sha256:00".to_string(),
            owner_ref,
            owner_revision: 1,
            index_key: "idx-1".to_string(),
            backlink_membership_keys: Vec::new(),
            dependency_digest: "sha256:00".to_string(),
        },
    );
    assert_rejects_unknown_field(
        "MemoryGraphEdgeMembership",
        &MemoryGraphEdgeMembership {
            schema_version: 4,
            memory_space_id: "space:1".to_string(),
            mounted_subject_id: "subject:1".to_string(),
            scope_digest: "sha256:00".to_string(),
            manifest_generation: 1,
            graph_revision: "rev-1".to_string(),
            membership_key: "m-2".to_string(),
            edge_id: "edge-1".to_string(),
            document_key: "d-2".to_string(),
            document_digest: "sha256:00".to_string(),
            from_node_membership_key: "m-1".to_string(),
            to_node_membership_key: "m-1".to_string(),
            backlink_membership_keys: Vec::new(),
            dependency_digest: "sha256:00".to_string(),
        },
    );
    assert_rejects_unknown_field(
        "MemoryGraphBacklinkMembership",
        &MemoryGraphBacklinkMembership {
            schema_version: 4,
            memory_space_id: "space:1".to_string(),
            mounted_subject_id: "subject:1".to_string(),
            scope_digest: "sha256:00".to_string(),
            manifest_generation: 1,
            graph_revision: "rev-1".to_string(),
            membership_key: "m-3".to_string(),
            backlink_key: "b-1".to_string(),
            document_key: "d-3".to_string(),
            document_digest: "sha256:00".to_string(),
            node_membership_keys: Vec::new(),
            edge_membership_keys: Vec::new(),
            index_keys: Vec::new(),
            dependency_digest: "sha256:00".to_string(),
        },
    );
    assert_rejects_unknown_field(
        "MemoryGraphRevisionDoc",
        &MemoryGraphRevisionDoc {
            schema_version: 4,
            memory_space_id: "space:1".to_string(),
            mounted_subject_id: "subject:1".to_string(),
            scope_digest: "sha256:00".to_string(),
            manifest_generation: 1,
            graph_revision: "rev-1".to_string(),
            revision_key: "r-1".to_string(),
            node_count: 0,
            edge_count: 0,
            backlink_count: 0,
            index_count: 0,
            dependency_digest: "sha256:00".to_string(),
        },
    );
    assert_rejects_unknown_field(
        "MemoryGraphRecallIndexDoc",
        &MemoryGraphRecallIndexDoc::default(),
    );
    assert_rejects_unknown_field(
        "GovernedEvidenceDocument",
        &GovernedEvidenceDocument {
            schema_version: 1,
            physical_key: "ev-1".to_string(),
            memory_space_id: "space:1".to_string(),
            mounted_subject_id: "subject:1".to_string(),
            owner_incarnation: 1,
            document_id: "doc-1".to_string(),
            scope: EvidenceDocumentScope::SpaceShared,
            collection_id: None,
            logical_document_id: None,
            part_index: None,
            part_count: None,
            valid_from: None,
            valid_until: None,
            source_kind: GovernedEvidenceDocumentSourceKind::File,
            source_locator: "doc://1".to_string(),
            canonical_evidence_group: "grp-1".to_string(),
            evidence_family_group: None,
            source_revision: 1,
            owner_revision: 1,
            body: "body".to_string(),
            chunks: Vec::new(),
            content_digest: "sha256:00".to_string(),
            authority: MemoryEvidenceAuthority::UserAsserted,
            privacy: MemoryPrivacyClass::SharedWithSubject,
            observed_at: 1,
            created_at: 1,
            updated_at: 1,
        },
    );
    assert_rejects_unknown_field(
        "MemoryLongTermGovernancePolicy",
        &MemoryLongTermGovernancePolicy {
            schema_version: 1,
            policy_revision: 1,
            memory_space_id: "space:1".to_string(),
            policy_id: "pol-1".to_string(),
            kind: "suppress".to_string(),
            selector: MemoryGovernanceSelector {
                memory_space_id: Some("space:1".to_string()),
                subject_id: None,
                kind: None,
                topic_pattern: Some("t".to_string()),
                source_chat_id: None,
                source_scope: None,
            },
            duration: None,
            expires_at: None,
            reason: "reason".to_string(),
            created_at: 1,
            updated_at: 1,
        },
    );
    assert_rejects_unknown_field(
        "LongTermMemoryControlAuditEvent",
        &LongTermMemoryControlAuditEvent::new(
            "ev-1",
            "tx-1",
            LongTermControlOperation::Correct,
            Vec::new(),
            "reason",
            "space:1".to_string(),
            None,
            "space:1",
            1,
        ),
    );
}
