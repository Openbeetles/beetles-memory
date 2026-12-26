use std::collections::{BTreeMap, BTreeSet};

use super::builder::{memory_graph_backlink_key, memory_graph_recall_index_key};
use super::digests::memory_graph_scope_digest;
use super::persistence_plan::build_memory_graph_persistence_plan;
use super::post_image_closure::{
    append_graph_owner_bindings, collect_graph_post_image_docs, graph_before_images,
    graph_document_effect_keys, graph_missing_before_owner_ids, memory_graph_before_image,
    validate_graph_document_keys, validate_graph_effect_closure, validate_graph_typed_images,
    validate_memory_graph_deleted_post_image,
};
use super::read_chain::validate_memory_graph_read_chain;
use super::{
    governed_memory_recall_candidate_id, memory_graph_scope_manifest_key,
    memory_graph_scope_revision_key, scoped_memory_graph_storage_key, EvidenceBacklink,
    MemoryGraphBacklinkMembership, MemoryGraphEdge, MemoryGraphEdgeMembership, MemoryGraphNode,
    MemoryGraphNodeMembership, MemoryGraphOwnerBinding, MemoryGraphRecallIndexDoc,
    MemoryGraphRevisionDoc, MemoryGraphScopeManifest, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
};
use crate::compact_runtime::{CompactBTreeExt, CompactSortExt};
use crate::memory::governed_evidence_document::{
    scoped_governed_evidence_document_key, validate_governed_evidence_document,
    GovernedEvidenceDocument,
};
use crate::memory::governed_post_image::{
    revision_is_exact_successor, GovernedDocumentImage, GovernedPostImageValidation,
};
use crate::memory::long_term_version::LongTermMemoryVersionMaterialImage;
use crate::memory::{CoreRevisionConflictClass, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGraphUntouchedEvidenceOwner {
    pub owner_ref: GovernedMemoryOwnerRef,
    pub owner_revision: u64,
    pub projection_visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGraphPostImageClosure {
    pub memory_space_id: String,
    pub long_term_owner_id: String,
    pub mounted_subject_id: String,
    pub allow_missing_before_owners: bool,
    pub validate_transition_successors: bool,
    pub long_term_owners: Vec<LongTermMemoryVersionMaterialImage>,
    pub evidence_document_owners: Vec<GovernedDocumentImage<GovernedEvidenceDocument>>,
    pub untouched_evidence_owners: Vec<MemoryGraphUntouchedEvidenceOwner>,
    pub manifest: GovernedDocumentImage<MemoryGraphScopeManifest>,
    pub revision: GovernedDocumentImage<MemoryGraphRevisionDoc>,
    pub node_memberships: Vec<GovernedDocumentImage<MemoryGraphNodeMembership>>,
    pub edge_memberships: Vec<GovernedDocumentImage<MemoryGraphEdgeMembership>>,
    pub backlink_memberships: Vec<GovernedDocumentImage<MemoryGraphBacklinkMembership>>,
    pub indexes: Vec<GovernedDocumentImage<MemoryGraphRecallIndexDoc>>,
    pub nodes: Vec<GovernedDocumentImage<MemoryGraphNode>>,
    pub edges: Vec<GovernedDocumentImage<MemoryGraphEdge>>,
    pub backlinks: Vec<GovernedDocumentImage<EvidenceBacklink>>,
}

#[derive(Default)]
pub struct MemoryGraphOwnerObservations {
    owners: Vec<(GovernedMemoryOwnerRef, u64, bool, bool)>,
    failures: Vec<String>,
}
impl MemoryGraphOwnerObservations {
    pub fn observe_long_term(
        &mut self,
        image: &LongTermMemoryVersionMaterialImage,
        memory_space_id: &str,
        long_term_owner_id: &str,
        mounted_subject_id: &str,
        validate_successors: bool,
    ) {
        let failures = &mut self.failures;
        if image.after.is_none() && image.before.is_none() {
            return;
        }
        if !image.has_exact_physical_closure(memory_space_id, long_term_owner_id) {
            failures.push("memory_graph_owner_physical_key_drift".to_string());
        }
        if validate_successors
            && image.before != image.after
            && !revision_is_exact_successor(
                image.before.as_ref().map(|owner| owner.owner_revision),
                image.after.as_ref().map(|owner| owner.owner_revision),
            )
        {
            failures.push("memory_graph_owner_revision_successor_drift".to_string());
        }
        if let Some(owner) = image.after.as_ref() {
            let subject_visible = match owner
                .subject_visibility
                .permits_graph_placement(memory_space_id, mounted_subject_id)
            {
                Ok(allowed) => allowed,
                Err(_) => {
                    failures.push("memory_graph_owner_subject_visibility_invalid".to_string());
                    false
                }
            };
            self.owners.push((
                owner.owner_ref.clone(),
                owner.owner_revision,
                owner.privacy_class.projection_content_allowed() && subject_visible,
                false,
            ));
        }
    }
    pub fn observe_evidence(
        &mut self,
        image: &GovernedDocumentImage<GovernedEvidenceDocument>,
        memory_space_id: &str,
        mounted_subject_id: &str,
        validate_successors: bool,
    ) {
        let failures = &mut self.failures;
        let Some(observed_owner) = image.after.as_ref().or(image.before.as_ref()) else {
            return;
        };
        let logical_id = observed_owner.document_id.as_str();
        if scoped_governed_evidence_document_key(memory_space_id, logical_id)
            .map(|expected| {
                image.physical_key != expected || observed_owner.physical_key != expected
            })
            .unwrap_or(true)
        {
            failures.push("memory_graph_owner_physical_key_drift".to_string());
        }
        if validate_successors
            && image.before != image.after
            && !revision_is_exact_successor(
                image.before.as_ref().map(|owner| owner.owner_revision),
                image.after.as_ref().map(|owner| owner.owner_revision),
            )
        {
            failures.push("memory_graph_owner_revision_successor_drift".to_string());
        }
        let Some(owner) = image.after.as_ref() else {
            return;
        };
        if validate_governed_evidence_document(owner).is_err()
            || owner.memory_space_id != memory_space_id
            || owner.mounted_subject_id != mounted_subject_id
        {
            failures.push("memory_graph_owner_scope_or_schema_drift".to_string());
        }
        let owner_ref = GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            owner.document_id.clone(),
        );
        self.owners.push((
            owner_ref,
            owner.owner_revision,
            owner.privacy.projection_content_allowed(),
            true,
        ));
    }
}

pub fn validate_memory_graph_post_image(
    closure: &MemoryGraphPostImageClosure,
) -> GovernedPostImageValidation {
    validate_graph_with_observations(closure, None)
}

/// The caller obtained every owner from one immutable post-image. Its owners
/// are therefore identical on the before and after side of this check.
pub fn validate_memory_graph_snapshot_with_owners(
    closure: &MemoryGraphPostImageClosure,
    observed: &MemoryGraphOwnerObservations,
) -> GovernedPostImageValidation {
    validate_graph_with_observations(closure, Some(observed))
}
fn validate_graph_with_observations(
    closure: &MemoryGraphPostImageClosure,
    snapshot: Option<&MemoryGraphOwnerObservations>,
) -> GovernedPostImageValidation {
    let memory_space_id = closure.memory_space_id.trim();
    let long_term_owner_id = closure.long_term_owner_id.trim();
    let mounted_subject_id = closure.mounted_subject_id.trim();
    let mut failures = Vec::new();
    if memory_space_id.is_empty() || long_term_owner_id.is_empty() || mounted_subject_id.is_empty()
    {
        failures.push("memory_graph_post_image_scope_invalid".to_string());
        return GovernedPostImageValidation::from_failures(failures);
    }

    if closure.manifest.before.is_some() {
        let before_validation =
            validate_graph_with_observations(&memory_graph_before_image(closure), snapshot);
        let missing_before_owner_ids = graph_missing_before_owner_ids(closure);
        for failure in before_validation.failures {
            if closure.allow_missing_before_owners
                && !missing_before_owner_ids.is_empty()
                && failure == "memory_graph_persistent_node_owner_missing"
            {
                continue;
            }
            failures.push(format!("memory_graph_before_image_invalid:{failure}"));
        }
    }

    let mut owner_bindings = Vec::new();
    let mut owner_refs = BTreeSet::new();
    let mut memberships_by_owner =
        BTreeMap::<GovernedMemoryOwnerRef, Vec<&MemoryGraphNodeMembership>>::new();
    for membership in closure
        .node_memberships
        .iter()
        .filter_map(|image| image.after.as_ref())
    {
        memberships_by_owner
            .entry(membership.owner_ref.clone())
            .or_default()
            .push(membership);
    }
    let mut observed = MemoryGraphOwnerObservations::default();
    let observations = if let Some(proven) = snapshot {
        proven
    } else {
        for owner in &closure.long_term_owners {
            observed.observe_long_term(
                owner,
                memory_space_id,
                long_term_owner_id,
                mounted_subject_id,
                closure.validate_transition_successors,
            );
        }
        for owner in &closure.evidence_document_owners {
            observed.observe_evidence(
                owner,
                memory_space_id,
                mounted_subject_id,
                closure.validate_transition_successors,
            );
        }
        for owner in &closure.untouched_evidence_owners {
            if owner.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
                || owner.owner_revision == 0
            {
                observed
                    .failures
                    .push("memory_graph_owner_scope_or_schema_drift".to_string());
            } else {
                observed.owners.push((
                    owner.owner_ref.clone(),
                    owner.owner_revision,
                    owner.projection_visible,
                    true,
                ));
            }
        }
        &observed
    };
    failures.extend(observations.failures.iter().cloned());
    for (owner, revision, visible, evidence) in &observations.owners {
        if *evidence && !memberships_by_owner.contains_key(owner) {
            failures.push("memory_graph_evidence_owner_membership_missing".into());
        }
        append_graph_owner_bindings(
            owner.clone(),
            *revision,
            *visible,
            &memberships_by_owner,
            &mut owner_refs,
            &mut owner_bindings,
            &mut failures,
        );
    }
    for owner_ref in memberships_by_owner.keys() {
        if !owner_refs.contains(owner_ref) {
            failures.push("memory_graph_persistent_node_owner_missing".to_string());
        }
    }

    let Some(manifest) = closure.manifest.after.as_ref() else {
        validate_memory_graph_deleted_post_image(closure, &mut failures);
        return GovernedPostImageValidation::from_failures(failures);
    };
    if closure.manifest.physical_key
        != memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id)
    {
        failures.push("memory_graph_manifest_physical_key_drift".to_string());
    }
    if closure.validate_transition_successors
        && closure.manifest.before != closure.manifest.after
        && !revision_is_exact_successor(
            closure
                .manifest
                .before
                .as_ref()
                .map(|before| before.manifest_generation),
            Some(manifest.manifest_generation),
        )
    {
        failures.push("memory_graph_manifest_generation_successor_drift".to_string());
    }
    validate_graph_effect_closure(closure, manifest, &mut failures);

    let nodes = collect_graph_post_image_docs(
        &closure.nodes,
        |node| node.node_id.as_str(),
        "memory_graph_node_duplicate",
        &mut failures,
    );
    let edges = collect_graph_post_image_docs(
        &closure.edges,
        |edge| edge.edge_id.as_str(),
        "memory_graph_edge_duplicate",
        &mut failures,
    );
    let mut backlink_ids = BTreeSet::new();
    let mut backlinks = Vec::new();
    for image in &closure.backlinks {
        let Some(backlink) = image.after.as_ref() else {
            continue;
        };
        if !backlink_ids.insert(memory_graph_backlink_key(
            &backlink.source_kind,
            &backlink.source_id,
        )) {
            failures.push("memory_graph_backlink_duplicate".to_string());
        }
        backlinks.push(backlink.clone());
    }
    let expected = build_memory_graph_persistence_plan(
        memory_space_id,
        mounted_subject_id,
        manifest.manifest_generation,
        nodes,
        edges,
        backlinks,
        owner_bindings,
    );
    if !expected.accepted {
        failures.extend(expected.failures.clone());
        return GovernedPostImageValidation::from_failures(failures);
    }

    if expected.scope_manifest.as_ref() != Some(manifest) {
        failures.push("memory_graph_manifest_exact_dependency_closure_drift".to_string());
    }
    match closure.revision.after.as_ref() {
        Some(revision) if expected.revision.as_ref() == Some(revision) => {
            if closure.revision.physical_key != revision.revision_key {
                failures.push("memory_graph_revision_physical_key_drift".to_string());
            }
        }
        _ => failures.push("memory_graph_revision_exact_closure_drift".to_string()),
    }

    validate_graph_typed_images(
        &closure.node_memberships,
        &expected.node_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_node_membership_physical_key_drift",
        "memory_graph_node_membership_exact_closure_drift",
        &mut failures,
    );
    validate_graph_typed_images(
        &closure.edge_memberships,
        &expected.edge_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_edge_membership_physical_key_drift",
        "memory_graph_edge_membership_exact_closure_drift",
        &mut failures,
    );
    validate_graph_typed_images(
        &closure.backlink_memberships,
        &expected.backlink_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_backlink_membership_physical_key_drift",
        "memory_graph_backlink_membership_exact_closure_drift",
        &mut failures,
    );
    validate_graph_typed_images(
        &closure.indexes,
        &expected.recall_indexes,
        |value| value.index_key.as_str(),
        "memory_graph_index_physical_key_drift",
        "memory_graph_index_exact_closure_drift",
        &mut failures,
    );

    let expected_node_keys = expected
        .node_memberships
        .iter()
        .map(|membership| {
            (
                membership.node_id.as_str(),
                membership.document_key.as_str(),
            )
        })
        .collect_btree_map();
    validate_graph_document_keys(
        &closure.nodes,
        |node| node.node_id.as_str(),
        &expected_node_keys,
        |node| {
            scoped_memory_graph_storage_key(
                memory_space_id,
                mounted_subject_id,
                &format!("node:{}", node.node_id),
            )
        },
        "memory_graph_node_document_physical_key_drift",
        &mut failures,
    );
    let expected_edge_keys = expected
        .edge_memberships
        .iter()
        .map(|membership| {
            (
                membership.edge_id.as_str(),
                membership.document_key.as_str(),
            )
        })
        .collect_btree_map();
    validate_graph_document_keys(
        &closure.edges,
        |edge| edge.edge_id.as_str(),
        &expected_edge_keys,
        |edge| {
            scoped_memory_graph_storage_key(
                memory_space_id,
                mounted_subject_id,
                &format!("edge:{}", edge.edge_id),
            )
        },
        "memory_graph_edge_document_physical_key_drift",
        &mut failures,
    );
    let expected_backlink_keys = expected
        .backlink_memberships
        .iter()
        .map(|membership| {
            (
                membership.backlink_key.as_str(),
                membership.document_key.as_str(),
            )
        })
        .collect_btree_map();
    for image in &closure.backlinks {
        let Some(backlink) = image.after.as_ref().or(image.before.as_ref()) else {
            failures.push("memory_graph_backlink_document_physical_key_drift".to_string());
            continue;
        };
        let logical_key = memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
        let canonical_key = scoped_memory_graph_storage_key(
            memory_space_id,
            mounted_subject_id,
            &format!("backlink:{logical_key}"),
        );
        let after_membership_drift = image.after.as_ref().is_some()
            && expected_backlink_keys.get(logical_key.as_str()).copied()
                != Some(image.physical_key.as_str());
        if image.physical_key != canonical_key || after_membership_drift {
            failures.push("memory_graph_backlink_document_physical_key_drift".to_string());
        }
    }

    GovernedPostImageValidation::from_failures(failures)
}
