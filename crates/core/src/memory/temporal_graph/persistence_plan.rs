use std::collections::{BTreeMap, BTreeSet};

use super::builder::{
    memory_graph_backlink_key, memory_graph_recall_index_key, temporal_memory_graph_write_gate,
};
use super::digests::{
    memory_graph_backlink_membership_digest, memory_graph_edge_membership_digest,
    memory_graph_manifest_digest, memory_graph_node_membership_digest,
    memory_graph_recall_index_digest, memory_graph_revision_digest, memory_graph_scope_digest,
    memory_graph_serialized_digest,
};
use super::read_chain::{append_duplicate_graph_id_failures, graph_recall_dependency_ids};
use super::rerank::graph_edge_allows_recall_expansion;
use super::{
    governed_memory_recall_candidate_id, memory_graph_scope_manifest_key,
    memory_graph_scope_revision_key, scoped_memory_graph_storage_key, EvidenceBacklink,
    MemoryGraphBacklinkMembership, MemoryGraphDependencyRef, MemoryGraphEdge,
    MemoryGraphEdgeMembership, MemoryGraphNode, MemoryGraphNodeMembership, MemoryGraphOwnerBinding,
    MemoryGraphPersistencePlan, MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc,
    MemoryGraphScopeManifest, MEMORY_GRAPH_BACKLINK_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_NODE_NAMESPACE, MEMORY_GRAPH_SCHEMA_VERSION,
};
use crate::compact_runtime::{CompactBTreeExt, CompactSortExt};
use crate::memory::GovernedMemoryOwnerRef;

pub fn build_memory_graph_persistence_plan(
    memory_space_id: impl Into<String>,
    mounted_subject_id: impl Into<String>,
    manifest_generation: u64,
    nodes: Vec<MemoryGraphNode>,
    edges: Vec<MemoryGraphEdge>,
    backlinks: Vec<EvidenceBacklink>,
    owner_bindings: Vec<MemoryGraphOwnerBinding>,
) -> MemoryGraphPersistencePlan {
    let memory_space_id = memory_space_id.into().trim().to_string();
    let mounted_subject_id = mounted_subject_id.into().trim().to_string();
    let mut failures = temporal_memory_graph_write_gate(&nodes, &edges, &backlinks).failures;
    if memory_space_id.is_empty() {
        failures.push("memory_graph_memory_space_id_empty".to_string());
    }
    if mounted_subject_id.is_empty() {
        failures.push("memory_graph_mounted_subject_id_empty".to_string());
    }
    if manifest_generation == 0 {
        failures.push("memory_graph_manifest_generation_invalid".to_string());
    }
    append_duplicate_graph_id_failures(
        nodes.iter().map(|node| node.node_id.as_str()),
        "memory_graph_node_id_duplicate",
        &mut failures,
    );
    append_duplicate_graph_id_failures(
        edges.iter().map(|edge| edge.edge_id.as_str()),
        "memory_graph_edge_id_duplicate",
        &mut failures,
    );
    append_duplicate_graph_id_failures(
        backlinks
            .iter()
            .map(|backlink| memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id)),
        "memory_graph_backlink_id_duplicate",
        &mut failures,
    );

    append_duplicate_graph_id_failures(
        owner_bindings.iter().map(|owner| owner.node_id.as_str()),
        "memory_graph_owner_node_id_duplicate",
        &mut failures,
    );
    let owners_by_node = owner_bindings
        .iter()
        .map(|owner| (owner.node_id.as_str(), owner))
        .collect_btree_map();
    let mut owner_revisions = BTreeMap::<&GovernedMemoryOwnerRef, u64>::new();
    for owner in &owner_bindings {
        if owner_revisions
            .insert(&owner.owner_ref, owner.owner_revision)
            .is_some_and(|revision| revision != owner.owner_revision)
        {
            failures.push("memory_graph_owner_revision_inconsistent".to_string());
        }
    }
    for node in &nodes {
        match owners_by_node.get(node.node_id.as_str()) {
            None => failures.push("memory_graph_persistent_node_owner_missing".to_string()),
            Some(owner) if !owner.owner_ref.is_valid() || owner.node_id.trim().is_empty() => {
                failures.push("memory_graph_persistent_node_owner_identity_invalid".to_string())
            }
            Some(owner) if !owner.visible => {
                failures.push("memory_graph_persistent_node_owner_not_visible".to_string())
            }
            Some(owner) if owner.owner_revision == 0 => {
                failures.push("memory_graph_persistent_node_owner_revision_invalid".to_string())
            }
            Some(_) => {}
        }
    }
    failures.compact_sort();
    failures.dedup();
    if !failures.is_empty() {
        return MemoryGraphPersistencePlan {
            failures,
            ..MemoryGraphPersistencePlan::default()
        };
    }

    let scope_digest = memory_graph_scope_digest(&memory_space_id, &mounted_subject_id);
    let mut revision_nodes = nodes.clone();
    revision_nodes.compact_sort_by(|left, right| left.node_id.cmp(&right.node_id));
    let mut revision_edges = edges.clone();
    revision_edges.compact_sort_by(|left, right| left.edge_id.cmp(&right.edge_id));
    let mut revision_backlinks = backlinks.clone();
    revision_backlinks.compact_sort_by(|left, right| {
        memory_graph_backlink_key(&left.source_kind, &left.source_id).cmp(
            &memory_graph_backlink_key(&right.source_kind, &right.source_id),
        )
    });
    let mut revision_owners = owner_bindings.clone();
    revision_owners.compact_sort_by(|left, right| {
        left.owner_ref
            .cmp(&right.owner_ref)
            .then_with(|| left.node_id.cmp(&right.node_id))
    });
    let graph_revision = format!(
        "graph_revision:{}",
        memory_graph_serialized_digest(&(
            MEMORY_GRAPH_SCHEMA_VERSION,
            &scope_digest,
            manifest_generation,
            &revision_nodes,
            &revision_edges,
            &revision_backlinks,
            &revision_owners,
        ))
    );

    let node_membership_keys = nodes
        .iter()
        .map(|node| {
            (
                node.node_id.clone(),
                scoped_memory_graph_storage_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &format!("node_membership:{}", node.node_id),
                ),
            )
        })
        .collect_btree_map();
    let edge_membership_keys = edges
        .iter()
        .map(|edge| {
            (
                edge.edge_id.clone(),
                scoped_memory_graph_storage_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &format!("edge_membership:{}", edge.edge_id),
                ),
            )
        })
        .collect_btree_map();
    let backlink_membership_keys = backlinks
        .iter()
        .map(|backlink| {
            let backlink_key =
                memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
            (
                backlink_key.clone(),
                scoped_memory_graph_storage_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &format!("backlink_membership:{backlink_key}"),
                ),
            )
        })
        .collect_btree_map();
    let nodes_by_id = nodes
        .iter()
        .map(|node| (node.node_id.as_str(), node))
        .collect_btree_map();
    let edges_by_id = edges
        .iter()
        .map(|edge| (edge.edge_id.as_str(), edge))
        .collect_btree_map();
    let mut recall_adjacency = BTreeMap::<&str, Vec<(&str, &str)>>::new();
    for edge in &edges {
        if !graph_edge_allows_recall_expansion(edge.kind) {
            continue;
        }
        recall_adjacency
            .entry(edge.from_node_id.as_str())
            .or_default()
            .push((edge.to_node_id.as_str(), edge.edge_id.as_str()));
        recall_adjacency
            .entry(edge.to_node_id.as_str())
            .or_default()
            .push((edge.from_node_id.as_str(), edge.edge_id.as_str()));
    }
    for neighbors in recall_adjacency.values_mut() {
        neighbors.compact_sort();
        neighbors.dedup();
    }
    let mut backlink_keys_by_evidence = BTreeMap::<&str, Vec<String>>::new();
    for backlink in &backlinks {
        let backlink_key = memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
        backlink_keys_by_evidence
            .entry(backlink.source_id.as_str())
            .or_default()
            .push(
                backlink_membership_keys
                    .get(&backlink_key)
                    .expect("validated backlink membership key")
                    .clone(),
            );
    }
    for keys in backlink_keys_by_evidence.values_mut() {
        keys.compact_sort();
        keys.dedup();
    }
    let backlink_keys_for_evidence = |evidence_refs: &[String]| {
        let mut keys = evidence_refs
            .iter()
            .flat_map(|evidence_ref| {
                backlink_keys_by_evidence
                    .get(evidence_ref.as_str())
                    .into_iter()
                    .flatten()
                    .cloned()
            })
            .collect::<Vec<_>>();
        keys.compact_sort();
        keys.dedup();
        keys
    };

    #[derive(Clone)]
    struct RawIndexDependencies {
        index_id: String,
        index_key: String,
        owner_ref: GovernedMemoryOwnerRef,
        owner_candidate_id: String,
        owner_revision: u64,
        source_anchor_node_ids: Vec<String>,
        node_membership_keys: Vec<String>,
        edge_membership_keys: Vec<String>,
        backlink_membership_keys: Vec<String>,
    }

    let mut raw_indexes_by_owner = BTreeMap::<GovernedMemoryOwnerRef, RawIndexDependencies>::new();
    for node in &nodes {
        let owner = owners_by_node
            .get(node.node_id.as_str())
            .expect("validated graph owner");
        let owner_candidate_id = governed_memory_recall_candidate_id(&owner.owner_ref);
        let (node_ids, edge_ids) =
            graph_recall_dependency_ids(&node.node_id, &nodes_by_id, &recall_adjacency);
        let mut evidence_refs = node_ids
            .iter()
            .filter_map(|node_id| nodes_by_id.get(node_id.as_str()).copied())
            .flat_map(|node| node.evidence_refs.iter().cloned())
            .collect::<Vec<_>>();
        evidence_refs.extend(
            edge_ids
                .iter()
                .filter_map(|edge_id| edges_by_id.get(edge_id.as_str()).copied())
                .flat_map(|edge| edge.evidence_refs.iter().cloned()),
        );
        evidence_refs.compact_sort();
        evidence_refs.dedup();
        let dependency_backlinks = backlink_keys_for_evidence(&evidence_refs);
        let raw = raw_indexes_by_owner
            .entry(owner.owner_ref.clone())
            .or_insert_with(|| RawIndexDependencies {
                index_key: memory_graph_recall_index_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &owner_candidate_id,
                ),
                index_id: format!("graph_index:{owner_candidate_id}"),
                owner_ref: owner.owner_ref.clone(),
                owner_candidate_id: owner_candidate_id.clone(),
                owner_revision: owner.owner_revision,
                source_anchor_node_ids: Vec::new(),
                node_membership_keys: Vec::new(),
                edge_membership_keys: Vec::new(),
                backlink_membership_keys: Vec::new(),
            });
        raw.source_anchor_node_ids.push(node.node_id.clone());
        raw.node_membership_keys.extend(
            node_ids
                .iter()
                .filter_map(|node_id| node_membership_keys.get(node_id).cloned()),
        );
        raw.edge_membership_keys.extend(
            edge_ids
                .iter()
                .filter_map(|edge_id| edge_membership_keys.get(edge_id).cloned()),
        );
        raw.backlink_membership_keys.extend(dependency_backlinks);
    }
    let mut raw_indexes = raw_indexes_by_owner.into_values().collect::<Vec<_>>();
    for raw in &mut raw_indexes {
        raw.source_anchor_node_ids.compact_sort();
        raw.source_anchor_node_ids.dedup();
        raw.node_membership_keys.compact_sort();
        raw.node_membership_keys.dedup();
        raw.edge_membership_keys.compact_sort();
        raw.edge_membership_keys.dedup();
        raw.backlink_membership_keys.compact_sort();
        raw.backlink_membership_keys.dedup();
    }

    let mut node_memberships = nodes
        .iter()
        .map(|node| {
            let backlink_keys = backlink_keys_for_evidence(&node.evidence_refs);
            let mut membership = MemoryGraphNodeMembership {
                schema_version: MEMORY_GRAPH_SCHEMA_VERSION,
                memory_space_id: memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.clone(),
                scope_digest: scope_digest.clone(),
                manifest_generation,
                graph_revision: graph_revision.clone(),
                membership_key: node_membership_keys
                    .get(&node.node_id)
                    .expect("validated node membership key")
                    .clone(),
                node_id: node.node_id.clone(),
                document_key: scoped_memory_graph_storage_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &format!("node:{}", node.node_id),
                ),
                document_digest: memory_graph_serialized_digest(node),
                owner_ref: owners_by_node
                    .get(node.node_id.as_str())
                    .expect("validated graph owner")
                    .owner_ref
                    .clone(),
                owner_revision: owners_by_node
                    .get(node.node_id.as_str())
                    .expect("validated graph owner")
                    .owner_revision,
                index_key: memory_graph_recall_index_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &governed_memory_recall_candidate_id(
                        &owners_by_node
                            .get(node.node_id.as_str())
                            .expect("validated graph owner")
                            .owner_ref,
                    ),
                ),
                backlink_membership_keys: backlink_keys,
                dependency_digest: String::new(),
            };
            membership.dependency_digest = memory_graph_node_membership_digest(&membership);
            membership
        })
        .collect::<Vec<_>>();
    node_memberships.compact_sort_by(|left, right| left.membership_key.cmp(&right.membership_key));

    let mut edge_memberships = edges
        .iter()
        .map(|edge| {
            let backlink_keys = backlink_keys_for_evidence(&edge.evidence_refs);
            let mut membership = MemoryGraphEdgeMembership {
                schema_version: MEMORY_GRAPH_SCHEMA_VERSION,
                memory_space_id: memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.clone(),
                scope_digest: scope_digest.clone(),
                manifest_generation,
                graph_revision: graph_revision.clone(),
                membership_key: edge_membership_keys
                    .get(&edge.edge_id)
                    .expect("validated edge membership key")
                    .clone(),
                edge_id: edge.edge_id.clone(),
                document_key: scoped_memory_graph_storage_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &format!("edge:{}", edge.edge_id),
                ),
                document_digest: memory_graph_serialized_digest(edge),
                from_node_membership_key: node_membership_keys
                    .get(&edge.from_node_id)
                    .expect("validated edge source membership")
                    .clone(),
                to_node_membership_key: node_membership_keys
                    .get(&edge.to_node_id)
                    .expect("validated edge target membership")
                    .clone(),
                backlink_membership_keys: backlink_keys,
                dependency_digest: String::new(),
            };
            membership.dependency_digest = memory_graph_edge_membership_digest(&membership);
            membership
        })
        .collect::<Vec<_>>();
    edge_memberships.compact_sort_by(|left, right| left.membership_key.cmp(&right.membership_key));

    let mut backlink_node_keys = BTreeMap::<&str, Vec<String>>::new();
    for membership in &node_memberships {
        for backlink_key in &membership.backlink_membership_keys {
            backlink_node_keys
                .entry(backlink_key.as_str())
                .or_default()
                .push(membership.membership_key.clone());
        }
    }
    let mut backlink_edge_keys = BTreeMap::<&str, Vec<String>>::new();
    for membership in &edge_memberships {
        for backlink_key in &membership.backlink_membership_keys {
            backlink_edge_keys
                .entry(backlink_key.as_str())
                .or_default()
                .push(membership.membership_key.clone());
        }
    }
    let mut backlink_index_keys = BTreeMap::<&str, Vec<String>>::new();
    for index in &raw_indexes {
        for backlink_key in &index.backlink_membership_keys {
            backlink_index_keys
                .entry(backlink_key.as_str())
                .or_default()
                .push(index.index_key.clone());
        }
    }
    for keys in backlink_node_keys.values_mut() {
        keys.compact_sort();
        keys.dedup();
    }
    for keys in backlink_edge_keys.values_mut() {
        keys.compact_sort();
        keys.dedup();
    }
    for keys in backlink_index_keys.values_mut() {
        keys.compact_sort();
        keys.dedup();
    }

    let mut backlink_memberships = backlinks
        .iter()
        .map(|backlink| {
            let backlink_key =
                memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
            let membership_key = backlink_membership_keys
                .get(&backlink_key)
                .expect("validated backlink membership")
                .clone();
            let node_keys = backlink_node_keys
                .get(membership_key.as_str())
                .cloned()
                .unwrap_or_default();
            let edge_keys = backlink_edge_keys
                .get(membership_key.as_str())
                .cloned()
                .unwrap_or_default();
            let index_keys = backlink_index_keys
                .get(membership_key.as_str())
                .cloned()
                .unwrap_or_default();
            let mut membership = MemoryGraphBacklinkMembership {
                schema_version: MEMORY_GRAPH_SCHEMA_VERSION,
                memory_space_id: memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.clone(),
                scope_digest: scope_digest.clone(),
                manifest_generation,
                graph_revision: graph_revision.clone(),
                membership_key,
                backlink_key: backlink_key.clone(),
                document_key: scoped_memory_graph_storage_key(
                    &memory_space_id,
                    &mounted_subject_id,
                    &format!("backlink:{backlink_key}"),
                ),
                document_digest: memory_graph_serialized_digest(backlink),
                node_membership_keys: node_keys,
                edge_membership_keys: edge_keys,
                index_keys,
                dependency_digest: String::new(),
            };
            membership.dependency_digest = memory_graph_backlink_membership_digest(&membership);
            membership
        })
        .collect::<Vec<_>>();
    backlink_memberships
        .compact_sort_by(|left, right| left.membership_key.cmp(&right.membership_key));

    let node_refs = node_memberships
        .iter()
        .map(|membership| {
            (
                membership.membership_key.clone(),
                MemoryGraphDependencyRef {
                    storage_key: membership.membership_key.clone(),
                    dependency_digest: membership.dependency_digest.clone(),
                },
            )
        })
        .collect_btree_map();
    let edge_refs = edge_memberships
        .iter()
        .map(|membership| {
            (
                membership.membership_key.clone(),
                MemoryGraphDependencyRef {
                    storage_key: membership.membership_key.clone(),
                    dependency_digest: membership.dependency_digest.clone(),
                },
            )
        })
        .collect_btree_map();
    let backlink_refs = backlink_memberships
        .iter()
        .map(|membership| {
            (
                membership.membership_key.clone(),
                MemoryGraphDependencyRef {
                    storage_key: membership.membership_key.clone(),
                    dependency_digest: membership.dependency_digest.clone(),
                },
            )
        })
        .collect_btree_map();

    let mut recall_indexes = raw_indexes
        .into_iter()
        .map(|raw| {
            let mut index = MemoryGraphRecallIndexDoc {
                schema_version: MEMORY_GRAPH_SCHEMA_VERSION,
                owner: "bm-sdk::MemoryRuntime".to_string(),
                index_id: raw.index_id,
                index_key: raw.index_key,
                memory_space_id: memory_space_id.clone(),
                mounted_subject_id: mounted_subject_id.clone(),
                scope_digest: scope_digest.clone(),
                owner_ref: raw.owner_ref,
                owner_candidate_id: raw.owner_candidate_id,
                owner_revision: raw.owner_revision,
                source_anchor_node_ids: raw.source_anchor_node_ids,
                manifest_generation,
                graph_revision: graph_revision.clone(),
                node_memberships: raw
                    .node_membership_keys
                    .iter()
                    .filter_map(|key| node_refs.get(key).cloned())
                    .collect(),
                edge_memberships: raw
                    .edge_membership_keys
                    .iter()
                    .filter_map(|key| edge_refs.get(key).cloned())
                    .collect(),
                backlink_memberships: raw
                    .backlink_membership_keys
                    .iter()
                    .filter_map(|key| backlink_refs.get(key).cloned())
                    .collect(),
                node_count: raw.node_membership_keys.len(),
                edge_count: raw.edge_membership_keys.len(),
                backlink_count: raw.backlink_membership_keys.len(),
                dependency_digest: String::new(),
            };
            index.node_memberships.compact_sort();
            index.edge_memberships.compact_sort();
            index.backlink_memberships.compact_sort();
            index.dependency_digest = memory_graph_recall_index_digest(&index);
            index
        })
        .collect::<Vec<_>>();
    recall_indexes.compact_sort_by(|left, right| left.index_key.cmp(&right.index_key));

    let revision_key = memory_graph_scope_revision_key(&memory_space_id, &mounted_subject_id);
    let mut revision = MemoryGraphRevisionDoc {
        schema_version: MEMORY_GRAPH_SCHEMA_VERSION,
        memory_space_id: memory_space_id.clone(),
        mounted_subject_id: mounted_subject_id.clone(),
        scope_digest: scope_digest.clone(),
        manifest_generation,
        graph_revision: graph_revision.clone(),
        revision_key: revision_key.clone(),
        node_count: nodes.len(),
        edge_count: edges.len(),
        backlink_count: backlinks.len(),
        index_count: recall_indexes.len(),
        dependency_digest: String::new(),
    };
    revision.dependency_digest = memory_graph_revision_digest(&revision);
    let revision_ref = MemoryGraphDependencyRef {
        storage_key: revision_key,
        dependency_digest: revision.dependency_digest.clone(),
    };

    let mut manifest = MemoryGraphScopeManifest {
        schema_version: MEMORY_GRAPH_SCHEMA_VERSION,
        memory_space_id,
        mounted_subject_id,
        scope_digest,
        manifest_generation,
        graph_revision,
        node_count: nodes.len(),
        edge_count: edges.len(),
        backlink_count: backlinks.len(),
        index_count: recall_indexes.len(),
        node_memberships: node_refs.into_values().collect(),
        edge_memberships: edge_refs.into_values().collect(),
        backlink_memberships: backlink_refs.into_values().collect(),
        recall_indexes: recall_indexes
            .iter()
            .map(|index| MemoryGraphDependencyRef {
                storage_key: index.index_key.clone(),
                dependency_digest: index.dependency_digest.clone(),
            })
            .collect(),
        revision: revision_ref,
        dependency_digest: String::new(),
    };
    manifest.node_memberships.compact_sort();
    manifest.edge_memberships.compact_sort();
    manifest.backlink_memberships.compact_sort();
    manifest.recall_indexes.compact_sort();
    manifest.dependency_digest = memory_graph_manifest_digest(&manifest);

    MemoryGraphPersistencePlan {
        accepted: true,
        failures: Vec::new(),
        scope_manifest: Some(manifest),
        revision: Some(revision),
        node_memberships,
        edge_memberships,
        backlink_memberships,
        recall_indexes,
    }
}
