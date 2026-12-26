use std::collections::{BTreeMap, BTreeSet};

use super::digests::{
    memory_graph_backlink_membership_digest, memory_graph_edge_membership_digest,
    memory_graph_manifest_digest, memory_graph_node_membership_digest,
    memory_graph_recall_index_digest, memory_graph_revision_digest, memory_graph_scope_digest,
    memory_graph_serialized_digest,
};
use super::{
    governed_memory_recall_candidate_id, memory_graph_backlink_key, memory_graph_recall_index_key,
    EvidenceBacklink, MemoryGraphBacklinkMembership, MemoryGraphDependencyRef, MemoryGraphEdge,
    MemoryGraphEdgeMembership, MemoryGraphNode, MemoryGraphNodeMembership, MemoryGraphOwnerBinding,
    MemoryGraphReadChainValidation, MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc,
    MemoryGraphScopeManifest, MEMORY_GRAPH_SCHEMA_VERSION,
};
use crate::compact_runtime::{CompactBTreeExt, CompactSortExt};

pub(super) fn validate_backlink_reverse_dependencies(
    actual: &[String],
    expected_loaded: Option<&BTreeSet<String>>,
    manifest: &BTreeMap<&str, &MemoryGraphDependencyRef>,
    full_closure: bool,
    failure: &str,
    failures: &mut Vec<String>,
) {
    let actual_set = actual.iter().cloned().collect_btree_set();
    let expected_loaded = expected_loaded.cloned().unwrap_or_default();
    let canonical = actual_set.iter().cloned().collect::<Vec<_>>();
    if canonical != actual
        || actual_set
            .iter()
            .any(|storage_key| !manifest.contains_key(storage_key.as_str()))
        || !expected_loaded.is_subset(&actual_set)
        || (full_closure && actual_set != expected_loaded)
    {
        failures.push(failure.to_string());
    }
}

pub fn validate_memory_graph_scope_manifest(
    manifest: &MemoryGraphScopeManifest,
) -> MemoryGraphReadChainValidation {
    let mut failures = Vec::new();
    if manifest.schema_version != MEMORY_GRAPH_SCHEMA_VERSION {
        failures.push("memory_graph_schema_version_unsupported".to_string());
    }
    if manifest.memory_space_id.trim().is_empty() || manifest.mounted_subject_id.trim().is_empty() {
        failures.push("memory_graph_manifest_scope_missing".to_string());
    }
    if manifest.scope_digest
        != memory_graph_scope_digest(&manifest.memory_space_id, &manifest.mounted_subject_id)
    {
        failures.push("memory_graph_manifest_scope_digest_drift".to_string());
    }
    if manifest.manifest_generation == 0 || manifest.graph_revision.trim().is_empty() {
        failures.push("memory_graph_manifest_revision_missing".to_string());
    }
    if manifest.node_count != manifest.node_memberships.len()
        || manifest.edge_count != manifest.edge_memberships.len()
        || manifest.backlink_count != manifest.backlink_memberships.len()
        || manifest.index_count != manifest.recall_indexes.len()
    {
        failures.push("memory_graph_manifest_count_drift".to_string());
    }
    for refs in [
        manifest.node_memberships.as_slice(),
        manifest.edge_memberships.as_slice(),
        manifest.backlink_memberships.as_slice(),
        manifest.recall_indexes.as_slice(),
    ] {
        if refs.iter().any(|item| {
            item.storage_key.trim().is_empty() || item.dependency_digest.trim().is_empty()
        }) {
            failures.push("memory_graph_manifest_dependency_missing".to_string());
        }
        let unique = refs
            .iter()
            .map(|item| item.storage_key.as_str())
            .collect_btree_set();
        if unique.len() != refs.len() {
            failures.push("memory_graph_manifest_dependency_duplicate".to_string());
        }
    }
    if manifest.revision.storage_key.trim().is_empty()
        || manifest.revision.dependency_digest.trim().is_empty()
    {
        failures.push("memory_graph_manifest_revision_dependency_missing".to_string());
    }
    if manifest.dependency_digest != memory_graph_manifest_digest(manifest) {
        failures.push("memory_graph_manifest_dependency_digest_drift".to_string());
    }
    failures.compact_sort();
    failures.dedup();
    MemoryGraphReadChainValidation {
        verified: failures.is_empty(),
        failures,
    }
}

pub fn validate_memory_graph_revision_doc(
    manifest: &MemoryGraphScopeManifest,
    revision: &MemoryGraphRevisionDoc,
) -> MemoryGraphReadChainValidation {
    let mut failures = Vec::new();
    append_graph_scope_binding_failures(revision, manifest, "memory_graph_revision", &mut failures);
    if revision.node_count != manifest.node_count
        || revision.edge_count != manifest.edge_count
        || revision.backlink_count != manifest.backlink_count
        || revision.index_count != manifest.index_count
    {
        failures.push("memory_graph_revision_count_drift".to_string());
    }
    if revision.revision_key != manifest.revision.storage_key {
        failures.push("memory_graph_revision_key_drift".to_string());
    }
    if revision.dependency_digest != memory_graph_revision_digest(revision)
        || revision.dependency_digest != manifest.revision.dependency_digest
    {
        failures.push("memory_graph_revision_dependency_digest_drift".to_string());
    }
    failures.compact_sort();
    failures.dedup();
    MemoryGraphReadChainValidation {
        verified: failures.is_empty(),
        failures,
    }
}

pub(super) fn append_duplicate_graph_id_failures<I, S>(
    values: I,
    failure: &str,
    failures: &mut Vec<String>,
) where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = BTreeSet::new();
    for value in values {
        if !seen.insert(value.as_ref().to_string()) {
            failures.push(failure.to_string());
        }
    }
}

pub(super) fn graph_recall_dependency_ids(
    source_node_id: &str,
    nodes_by_id: &BTreeMap<&str, &MemoryGraphNode>,
    recall_adjacency: &BTreeMap<&str, Vec<(&str, &str)>>,
) -> (Vec<String>, Vec<String>) {
    let mut node_ids = BTreeSet::new();
    node_ids.insert(source_node_id.to_string());
    let mut edge_ids = BTreeSet::new();
    let direct_neighbors = recall_adjacency
        .get(source_node_id)
        .into_iter()
        .flatten()
        .map(|(neighbor_id, edge_id)| {
            node_ids.insert((*neighbor_id).to_string());
            edge_ids.insert((*edge_id).to_string());
            *neighbor_id
        })
        .collect_btree_set();
    for neighbor in direct_neighbors {
        if let Some(second_hop) = recall_adjacency.get(neighbor) {
            for (second_hop_id, edge_id) in second_hop {
                node_ids.insert((*second_hop_id).to_string());
                edge_ids.insert((*edge_id).to_string());
            }
        }
    }
    node_ids.retain(|node_id| nodes_by_id.contains_key(node_id.as_str()));
    (
        node_ids.into_iter().collect(),
        edge_ids.into_iter().collect(),
    )
}

pub(super) fn dependency_ref_map(
    refs: &[MemoryGraphDependencyRef],
) -> BTreeMap<&str, &MemoryGraphDependencyRef> {
    refs.iter()
        .map(|item| (item.storage_key.as_str(), item))
        .collect()
}

pub(super) fn dependency_ref_matches(
    refs: &BTreeMap<&str, &MemoryGraphDependencyRef>,
    storage_key: &str,
    dependency_digest: &str,
) -> bool {
    refs.get(storage_key)
        .is_some_and(|item| item.dependency_digest == dependency_digest)
}

pub(super) trait MemoryGraphScopeBinding {
    fn schema_version(&self) -> u32;
    fn memory_space_id(&self) -> &str;
    fn mounted_subject_id(&self) -> &str;
    fn scope_digest(&self) -> &str;
    fn manifest_generation(&self) -> u64;
    fn graph_revision(&self) -> &str;
}

macro_rules! impl_memory_graph_scope_binding {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl MemoryGraphScopeBinding for $ty {
                fn schema_version(&self) -> u32 { self.schema_version }
                fn memory_space_id(&self) -> &str { &self.memory_space_id }
                fn mounted_subject_id(&self) -> &str { &self.mounted_subject_id }
                fn scope_digest(&self) -> &str { &self.scope_digest }
                fn manifest_generation(&self) -> u64 { self.manifest_generation }
                fn graph_revision(&self) -> &str { &self.graph_revision }
            }
        )+
    };
}

impl_memory_graph_scope_binding!(
    MemoryGraphRecallIndexDoc,
    MemoryGraphNodeMembership,
    MemoryGraphEdgeMembership,
    MemoryGraphBacklinkMembership,
    MemoryGraphRevisionDoc,
);

pub(super) fn append_graph_scope_binding_failures(
    binding: &impl MemoryGraphScopeBinding,
    manifest: &MemoryGraphScopeManifest,
    prefix: &str,
    failures: &mut Vec<String>,
) {
    if binding.schema_version() != MEMORY_GRAPH_SCHEMA_VERSION {
        failures.push(format!("{prefix}_schema_version_unsupported"));
    }
    if binding.memory_space_id() != manifest.memory_space_id
        || binding.mounted_subject_id() != manifest.mounted_subject_id
        || binding.scope_digest() != manifest.scope_digest
    {
        failures.push(format!("{prefix}_scope_drift"));
    }
    if binding.manifest_generation() != manifest.manifest_generation {
        failures.push(format!("{prefix}_manifest_generation_drift"));
    }
    if binding.graph_revision() != manifest.graph_revision {
        failures.push(format!("{prefix}_graph_revision_drift"));
    }
}

pub(super) fn validate_index_membership_refs<'a, T>(
    refs: &[MemoryGraphDependencyRef],
    manifest_refs: &BTreeMap<&str, &MemoryGraphDependencyRef>,
    loaded: &BTreeMap<&'a str, &'a T>,
    missing_failure: &str,
    failures: &mut Vec<String>,
) {
    for dependency in refs {
        if !dependency_ref_matches(
            manifest_refs,
            &dependency.storage_key,
            &dependency.dependency_digest,
        ) {
            failures.push("memory_graph_index_membership_dependency_drift".to_string());
        }
        if !loaded.contains_key(dependency.storage_key.as_str()) {
            failures.push(missing_failure.to_string());
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn validate_memory_graph_read_chain(
    manifest: &MemoryGraphScopeManifest,
    indexes: &[MemoryGraphRecallIndexDoc],
    node_memberships: &[MemoryGraphNodeMembership],
    edge_memberships: &[MemoryGraphEdgeMembership],
    backlink_memberships: &[MemoryGraphBacklinkMembership],
    nodes: &[MemoryGraphNode],
    edges: &[MemoryGraphEdge],
    backlinks: &[EvidenceBacklink],
    owner_bindings: &[MemoryGraphOwnerBinding],
) -> MemoryGraphReadChainValidation {
    let mut validation = validate_memory_graph_physical_chain(
        manifest,
        indexes,
        node_memberships,
        edge_memberships,
        backlink_memberships,
        nodes,
        edges,
        backlinks,
        owner_bindings,
    );
    if owner_bindings.iter().any(|binding| !binding.visible) {
        validation
            .failures
            .push("memory_graph_owner_privacy_scope_restricted".into());
        validation.failures.compact_sort();
        validation.verified = false;
    }
    validation
}

/// Checks every physical dependency and exact owner revision. Visibility is
/// enforced separately by inspection, and by validate_memory_graph_read_chain
/// for recall, where a restricted owner must invalidate the selection.
#[allow(clippy::too_many_arguments)]
pub fn validate_memory_graph_physical_chain(
    manifest: &MemoryGraphScopeManifest,
    indexes: &[MemoryGraphRecallIndexDoc],
    node_memberships: &[MemoryGraphNodeMembership],
    edge_memberships: &[MemoryGraphEdgeMembership],
    backlink_memberships: &[MemoryGraphBacklinkMembership],
    nodes: &[MemoryGraphNode],
    edges: &[MemoryGraphEdge],
    backlinks: &[EvidenceBacklink],
    owner_bindings: &[MemoryGraphOwnerBinding],
) -> MemoryGraphReadChainValidation {
    let mut failures = validate_memory_graph_scope_manifest(manifest).failures;
    let manifest_node_refs = dependency_ref_map(&manifest.node_memberships);
    let manifest_edge_refs = dependency_ref_map(&manifest.edge_memberships);
    let manifest_backlink_refs = dependency_ref_map(&manifest.backlink_memberships);
    let manifest_index_refs = dependency_ref_map(&manifest.recall_indexes);
    let node_membership_map = node_memberships
        .iter()
        .map(|membership| (membership.membership_key.as_str(), membership))
        .collect_btree_map();
    let node_memberships_by_id = node_memberships
        .iter()
        .map(|membership| (membership.node_id.as_str(), membership))
        .collect_btree_map();
    let edge_membership_map = edge_memberships
        .iter()
        .map(|membership| (membership.membership_key.as_str(), membership))
        .collect_btree_map();
    let backlink_membership_map = backlink_memberships
        .iter()
        .map(|membership| (membership.membership_key.as_str(), membership))
        .collect_btree_map();
    let nodes = nodes
        .iter()
        .map(|node| (node.node_id.as_str(), node))
        .collect_btree_map();
    let edges = edges
        .iter()
        .map(|edge| (edge.edge_id.as_str(), edge))
        .collect_btree_map();
    let backlinks = backlinks
        .iter()
        .map(|backlink| {
            (
                memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id),
                backlink,
            )
        })
        .collect_btree_map();
    let owners = owner_bindings
        .iter()
        .map(|owner| ((&owner.owner_ref, owner.node_id.as_str()), owner))
        .collect_btree_map();
    let expected_backlink_nodes = node_memberships.iter().fold(
        BTreeMap::<&str, BTreeSet<String>>::new(),
        |mut expected, membership| {
            for backlink_key in &membership.backlink_membership_keys {
                expected
                    .entry(backlink_key.as_str())
                    .or_default()
                    .insert(membership.membership_key.clone());
            }
            expected
        },
    );
    let expected_backlink_edges = edge_memberships.iter().fold(
        BTreeMap::<&str, BTreeSet<String>>::new(),
        |mut expected, membership| {
            for backlink_key in &membership.backlink_membership_keys {
                expected
                    .entry(backlink_key.as_str())
                    .or_default()
                    .insert(membership.membership_key.clone());
            }
            expected
        },
    );
    let expected_backlink_indexes = indexes.iter().fold(
        BTreeMap::<&str, BTreeSet<String>>::new(),
        |mut expected, index| {
            for backlink in &index.backlink_memberships {
                expected
                    .entry(backlink.storage_key.as_str())
                    .or_default()
                    .insert(index.index_key.clone());
            }
            expected
        },
    );
    let full_node_closure = node_membership_map.len() == manifest.node_memberships.len();
    let full_edge_closure = edge_membership_map.len() == manifest.edge_memberships.len();
    let full_index_closure = indexes.len() == manifest.recall_indexes.len();
    for index in indexes {
        append_graph_scope_binding_failures(index, manifest, "memory_graph_index", &mut failures);
        if index.node_count != index.node_memberships.len()
            || index.edge_count != index.edge_memberships.len()
            || index.backlink_count != index.backlink_memberships.len()
        {
            failures.push("memory_graph_index_count_drift".to_string());
        }
        if !index.owner_ref.is_valid() || index.owner_revision == 0 {
            failures.push("memory_graph_index_owner_binding_invalid".to_string());
        }
        let expected_owner_candidate_id = governed_memory_recall_candidate_id(&index.owner_ref);
        if index.owner_candidate_id != expected_owner_candidate_id {
            failures.push("memory_graph_index_owner_candidate_id_drift".to_string());
        }
        if index.index_key
            != memory_graph_recall_index_key(
                &index.memory_space_id,
                &index.mounted_subject_id,
                &expected_owner_candidate_id,
            )
        {
            failures.push("memory_graph_index_key_drift".to_string());
        }
        let mut canonical_anchor_nodes = index.source_anchor_node_ids.clone();
        canonical_anchor_nodes.compact_sort();
        canonical_anchor_nodes.dedup();
        if canonical_anchor_nodes.is_empty()
            || canonical_anchor_nodes != index.source_anchor_node_ids
        {
            failures.push("memory_graph_index_source_anchor_nodes_invalid".to_string());
        }
        let index_digest = memory_graph_recall_index_digest(index);
        if index.dependency_digest != index_digest {
            failures.push("memory_graph_index_dependency_digest_drift".to_string());
        }
        if !dependency_ref_matches(
            &manifest_index_refs,
            &index.index_key,
            &index.dependency_digest,
        ) {
            failures.push("memory_graph_index_manifest_dependency_drift".to_string());
        }
        for source_anchor_node_id in &index.source_anchor_node_ids {
            match owners.get(&(&index.owner_ref, source_anchor_node_id.as_str())) {
                None => failures.push("memory_graph_owner_missing".to_string()),
                Some(owner) if owner.owner_revision != index.owner_revision => {
                    failures.push("memory_graph_owner_revision_drift".to_string())
                }
                Some(_) => {}
            }
            if node_memberships_by_id
                .get(source_anchor_node_id.as_str())
                .is_none_or(|membership| {
                    index
                        .node_memberships
                        .iter()
                        .all(|dependency| dependency.storage_key != membership.membership_key)
                })
            {
                failures.push("memory_graph_index_source_anchor_membership_missing".to_string());
            }
        }
        validate_index_membership_refs(
            &index.node_memberships,
            &manifest_node_refs,
            &node_membership_map,
            "memory_graph_node_membership_missing",
            &mut failures,
        );
        validate_index_membership_refs(
            &index.edge_memberships,
            &manifest_edge_refs,
            &edge_membership_map,
            "memory_graph_edge_membership_missing",
            &mut failures,
        );
        validate_index_membership_refs(
            &index.backlink_memberships,
            &manifest_backlink_refs,
            &backlink_membership_map,
            "memory_graph_backlink_membership_missing",
            &mut failures,
        );
    }

    for membership in node_memberships {
        append_graph_scope_binding_failures(
            membership,
            manifest,
            "memory_graph_node_membership",
            &mut failures,
        );
        if !membership.owner_ref.is_valid() || membership.owner_revision == 0 {
            failures.push("memory_graph_node_membership_owner_binding_invalid".to_string());
        }
        let expected_index_key = memory_graph_recall_index_key(
            &membership.memory_space_id,
            &membership.mounted_subject_id,
            &governed_memory_recall_candidate_id(&membership.owner_ref),
        );
        if membership.index_key != expected_index_key
            || !manifest_index_refs.contains_key(expected_index_key.as_str())
        {
            failures.push("memory_graph_node_membership_index_binding_drift".to_string());
        }
        if membership.dependency_digest != memory_graph_node_membership_digest(membership) {
            failures.push("memory_graph_node_membership_dependency_digest_drift".to_string());
        }
        if !dependency_ref_matches(
            &manifest_node_refs,
            &membership.membership_key,
            &membership.dependency_digest,
        ) {
            failures.push("memory_graph_node_membership_manifest_dependency_drift".to_string());
        }
        match nodes.get(membership.node_id.as_str()) {
            None => failures.push("memory_graph_node_document_missing".to_string()),
            Some(node) if memory_graph_serialized_digest(*node) != membership.document_digest => {
                failures.push("memory_graph_node_document_dependency_digest_drift".to_string())
            }
            Some(_) => {}
        }
        match owners.get(&(&membership.owner_ref, membership.node_id.as_str())) {
            None => failures.push("memory_graph_owner_missing".to_string()),
            Some(owner) if owner.owner_revision != membership.owner_revision => {
                failures.push("memory_graph_owner_revision_drift".to_string())
            }
            Some(_) => {}
        }
    }

    for membership in edge_memberships {
        append_graph_scope_binding_failures(
            membership,
            manifest,
            "memory_graph_edge_membership",
            &mut failures,
        );
        if membership.dependency_digest != memory_graph_edge_membership_digest(membership) {
            failures.push("memory_graph_edge_membership_dependency_digest_drift".to_string());
        }
        if !dependency_ref_matches(
            &manifest_edge_refs,
            &membership.membership_key,
            &membership.dependency_digest,
        ) {
            failures.push("memory_graph_edge_membership_manifest_dependency_drift".to_string());
        }
        if !node_membership_map.contains_key(membership.from_node_membership_key.as_str())
            || !node_membership_map.contains_key(membership.to_node_membership_key.as_str())
        {
            failures.push("memory_graph_edge_node_membership_missing".to_string());
        }
        match edges.get(membership.edge_id.as_str()) {
            None => failures.push("memory_graph_edge_document_missing".to_string()),
            Some(edge) if memory_graph_serialized_digest(*edge) != membership.document_digest => {
                failures.push("memory_graph_edge_document_dependency_digest_drift".to_string())
            }
            Some(_) => {}
        }
    }

    for membership in backlink_memberships {
        append_graph_scope_binding_failures(
            membership,
            manifest,
            "memory_graph_backlink_membership",
            &mut failures,
        );
        if membership.dependency_digest != memory_graph_backlink_membership_digest(membership) {
            failures.push("memory_graph_backlink_membership_dependency_digest_drift".to_string());
        }
        if !dependency_ref_matches(
            &manifest_backlink_refs,
            &membership.membership_key,
            &membership.dependency_digest,
        ) {
            failures.push("memory_graph_backlink_membership_manifest_dependency_drift".to_string());
        }
        match backlinks.get(&membership.backlink_key) {
            None => failures.push("memory_graph_backlink_document_missing".to_string()),
            Some(backlink)
                if memory_graph_serialized_digest(*backlink) != membership.document_digest =>
            {
                failures.push("memory_graph_backlink_document_dependency_digest_drift".to_string())
            }
            Some(_) => {}
        }
        validate_backlink_reverse_dependencies(
            &membership.node_membership_keys,
            expected_backlink_nodes.get(membership.membership_key.as_str()),
            &manifest_node_refs,
            full_node_closure,
            "memory_graph_backlink_reverse_node_closure_drift",
            &mut failures,
        );
        validate_backlink_reverse_dependencies(
            &membership.edge_membership_keys,
            expected_backlink_edges.get(membership.membership_key.as_str()),
            &manifest_edge_refs,
            full_edge_closure,
            "memory_graph_backlink_reverse_edge_closure_drift",
            &mut failures,
        );
        validate_backlink_reverse_dependencies(
            &membership.index_keys,
            expected_backlink_indexes.get(membership.membership_key.as_str()),
            &manifest_index_refs,
            full_index_closure,
            "memory_graph_backlink_reverse_index_closure_drift",
            &mut failures,
        );
    }

    failures.compact_sort();
    failures.dedup();
    MemoryGraphReadChainValidation {
        verified: failures.is_empty(),
        failures,
    }
}

#[cfg(test)]
mod graph_read_chain_tests {
    use super::super::persistence_plan::build_memory_graph_persistence_plan;
    use super::super::{MemoryGraphEdgeKind, MemoryGraphNodeKind, TemporalValidity};
    use super::*;
    use crate::memory::{GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef};

    #[test]
    fn read_chain_rebuilds_backlink_reverse_node_closure_instead_of_trusting_digests() {
        let evidence_ref = "evidence:reverse-closure";
        let nodes = vec![
            MemoryGraphNode {
                node_id: "node:reverse-a".to_string(),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: "Reverse A".to_string(),
                evidence_refs: vec![evidence_ref.to_string()],
            },
            MemoryGraphNode {
                node_id: "node:reverse-b".to_string(),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: "Reverse B".to_string(),
                evidence_refs: vec![evidence_ref.to_string()],
            },
        ];
        let edges = vec![MemoryGraphEdge {
            edge_id: "edge:reverse-a-b".to_string(),
            kind: MemoryGraphEdgeKind::Supports,
            from_node_id: nodes[0].node_id.clone(),
            to_node_id: nodes[1].node_id.clone(),
            validity: TemporalValidity {
                valid_from: 10,
                valid_until: None,
                observed_at: 10,
                superseded_by: None,
            },
            evidence_refs: vec![evidence_ref.to_string()],
        }];
        let backlinks = vec![EvidenceBacklink {
            source_kind: "conversation_transcript".to_string(),
            source_id: evidence_ref.to_string(),
            fingerprint: "fp:reverse-closure".to_string(),
        }];
        let owners = nodes
            .iter()
            .map(|node| MemoryGraphOwnerBinding {
                node_id: node.node_id.clone(),
                owner_ref: GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::LongTerm,
                    format!("owner:{}", node.node_id),
                ),
                owner_revision: 1,
                visible: true,
            })
            .collect::<Vec<_>>();
        let mut plan = build_memory_graph_persistence_plan(
            "space:reverse",
            "subject:reverse",
            1,
            nodes.clone(),
            edges.clone(),
            backlinks.clone(),
            owners.clone(),
        );
        assert!(plan.accepted, "{:?}", plan.failures);

        let backlink_membership = plan
            .backlink_memberships
            .first_mut()
            .expect("backlink membership");
        backlink_membership.node_membership_keys.clear();
        backlink_membership.dependency_digest =
            memory_graph_backlink_membership_digest(backlink_membership);
        let backlink_key = backlink_membership.membership_key.clone();
        let backlink_digest = backlink_membership.dependency_digest.clone();
        for index in &mut plan.recall_indexes {
            for dependency in &mut index.backlink_memberships {
                if dependency.storage_key == backlink_key {
                    dependency.dependency_digest = backlink_digest.clone();
                }
            }
            index.dependency_digest = memory_graph_recall_index_digest(index);
        }
        let index_digests = plan
            .recall_indexes
            .iter()
            .map(|index| (index.index_key.clone(), index.dependency_digest.clone()))
            .collect_btree_map();
        let manifest = plan.scope_manifest.as_mut().expect("scope manifest");
        manifest
            .backlink_memberships
            .iter_mut()
            .find(|dependency| dependency.storage_key == backlink_key)
            .expect("manifest backlink dependency")
            .dependency_digest = backlink_digest;
        for dependency in &mut manifest.recall_indexes {
            dependency.dependency_digest = index_digests
                .get(&dependency.storage_key)
                .expect("index dependency")
                .clone();
        }
        manifest.dependency_digest = memory_graph_manifest_digest(manifest);

        let validation = validate_memory_graph_read_chain(
            manifest,
            &plan.recall_indexes,
            &plan.node_memberships,
            &plan.edge_memberships,
            &plan.backlink_memberships,
            &nodes,
            &edges,
            &backlinks,
            &owners,
        );
        assert!(!validation.verified);
        assert!(validation
            .failures
            .contains(&"memory_graph_backlink_reverse_node_closure_drift".to_string()));
    }
}
