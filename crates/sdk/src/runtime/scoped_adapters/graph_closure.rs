//! Clean `StorageSnapshot`-backed Memory Graph closure loader and mutation planner.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    memory_graph_backlink_key, memory_graph_scope_manifest_key, validate_memory_graph_revision_doc,
    validate_memory_graph_scope_manifest, EvidenceBacklink, MemoryGraphBacklinkMembership,
    MemoryGraphDependencyRef, MemoryGraphEdge, MemoryGraphEdgeMembership, MemoryGraphNode,
    MemoryGraphNodeMembership, MemoryGraphPersistencePlan, MemoryGraphRecallIndexDoc,
    MemoryGraphRevisionDoc, MemoryGraphScopeManifest, MemoryGraphWritePlan,
    MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_BACKLINK_NAMESPACE,
    MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_EDGE_NAMESPACE,
    MEMORY_GRAPH_INDEX_NAMESPACE, MEMORY_GRAPH_MANIFEST_NAMESPACE,
    MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE, MEMORY_GRAPH_NODE_NAMESPACE,
    MEMORY_GRAPH_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;

use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GraphClosureLoadLimits {
    pub(crate) max_nodes: usize,
    pub(crate) max_edges: usize,
    pub(crate) max_backlinks: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct LoadedMemoryGraphClosure {
    pub(crate) manifest: MemoryGraphScopeManifest,
    pub(crate) revision: MemoryGraphRevisionDoc,
    pub(crate) indexes: Vec<MemoryGraphRecallIndexDoc>,
    pub(crate) node_memberships: Vec<MemoryGraphNodeMembership>,
    pub(crate) edge_memberships: Vec<MemoryGraphEdgeMembership>,
    pub(crate) backlink_memberships: Vec<MemoryGraphBacklinkMembership>,
    pub(crate) nodes: Vec<MemoryGraphNode>,
    pub(crate) edges: Vec<MemoryGraphEdge>,
    pub(crate) backlinks: Vec<EvidenceBacklink>,
    #[allow(dead_code)]
    pub(crate) full_scope_closure: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TemporalMemoryGraphPlannedMutations {
    pub(crate) mutations: Vec<Mutation>,
    #[allow(dead_code)]
    pub(crate) index_count: usize,
    #[allow(dead_code)]
    pub(crate) manifest_generation: u64,
    #[allow(dead_code)]
    pub(crate) graph_revision: String,
    #[allow(dead_code)]
    pub(crate) scope_digest: String,
}

fn read_required_graph_docs<T: DeserializeOwned>(
    snap: &dyn StorageSnapshot,
    namespace: &str,
    keys: &[String],
    failure_prefix: &str,
    failures: &mut Vec<String>,
) -> Vec<T> {
    let unique_keys: BTreeSet<String> = keys.iter().cloned().collect();
    let docs = match snap.get_json_batch(namespace, keys) {
        Ok(docs) => docs,
        Err(_) => {
            failures.push(format!("{failure_prefix}_read_failed"));
            return Vec::new();
        }
    };
    if docs.len() != unique_keys.len() {
        failures.push(format!("{failure_prefix}_missing"));
    }
    docs.into_values()
        .filter_map(
            |value| match bm_core::compact_runtime::json::from_value::<T>(value) {
                Ok(decoded) => Some(decoded),
                Err(_) => {
                    failures.push(format!("{failure_prefix}_decode_failed"));
                    None
                }
            },
        )
        .collect()
}

fn validate_selected_graph_dependencies(
    selected: &[MemoryGraphDependencyRef],
    manifest: &[MemoryGraphDependencyRef],
    failure: &str,
    failures: &mut Vec<String>,
) {
    let manifest_map: BTreeMap<&str, &str> = manifest
        .iter()
        .map(|dep| (dep.storage_key.as_str(), dep.dependency_digest.as_str()))
        .collect();
    if selected.iter().any(|dep| {
        manifest_map.get(dep.storage_key.as_str()).copied() != Some(dep.dependency_digest.as_str())
    }) {
        failures.push(failure.to_string());
    }
}

pub(crate) fn load_memory_graph_closure_in_snapshot(
    snap: &dyn StorageSnapshot,
    manifest: &MemoryGraphScopeManifest,
    selected_index_refs: &[MemoryGraphDependencyRef],
    limits: Option<GraphClosureLoadLimits>,
) -> std::result::Result<LoadedMemoryGraphClosure, Vec<String>> {
    let mut failures = validate_memory_graph_scope_manifest(manifest).failures;
    let manifest_index_refs: BTreeMap<&str, &MemoryGraphDependencyRef> = manifest
        .recall_indexes
        .iter()
        .map(|dep| (dep.storage_key.as_str(), dep))
        .collect();
    for dep in selected_index_refs {
        if manifest_index_refs
            .get(dep.storage_key.as_str())
            .is_none_or(|expected| expected.dependency_digest != dep.dependency_digest)
        {
            failures.push("memory_graph_index_manifest_dependency_drift".to_string());
        }
    }
    let index_keys: Vec<String> = selected_index_refs
        .iter()
        .map(|dep| dep.storage_key.clone())
        .collect();
    let indexes = read_required_graph_docs::<MemoryGraphRecallIndexDoc>(
        snap,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        &index_keys,
        "memory_graph_index",
        &mut failures,
    );

    let unique_selected_keys: BTreeSet<&str> = selected_index_refs
        .iter()
        .map(|dep| dep.storage_key.as_str())
        .collect();
    let full_closure = unique_selected_keys.len() == manifest_index_refs.len()
        && unique_selected_keys
            .iter()
            .all(|key| manifest_index_refs.contains_key(key));
    let (mut node_refs, mut edge_refs, mut backlink_refs) = if full_closure {
        (
            manifest.node_memberships.clone(),
            manifest.edge_memberships.clone(),
            manifest.backlink_memberships.clone(),
        )
    } else {
        (
            indexes
                .iter()
                .flat_map(|idx| idx.node_memberships.iter().cloned())
                .collect(),
            indexes
                .iter()
                .flat_map(|idx| idx.edge_memberships.iter().cloned())
                .collect(),
            indexes
                .iter()
                .flat_map(|idx| idx.backlink_memberships.iter().cloned())
                .collect(),
        )
    };
    node_refs.sort();
    node_refs.dedup();
    edge_refs.sort();
    edge_refs.dedup();
    backlink_refs.sort();
    backlink_refs.dedup();
    validate_selected_graph_dependencies(
        &node_refs,
        &manifest.node_memberships,
        "memory_graph_node_membership_manifest_dependency_drift",
        &mut failures,
    );
    validate_selected_graph_dependencies(
        &edge_refs,
        &manifest.edge_memberships,
        "memory_graph_edge_membership_manifest_dependency_drift",
        &mut failures,
    );
    validate_selected_graph_dependencies(
        &backlink_refs,
        &manifest.backlink_memberships,
        "memory_graph_backlink_membership_manifest_dependency_drift",
        &mut failures,
    );
    if let Some(limits) = limits {
        if node_refs.len() > limits.max_nodes {
            failures.push("memory_graph_nodes_loaded_budget_exceeded".to_string());
        }
        if edge_refs.len() > limits.max_edges {
            failures.push("memory_graph_edges_loaded_budget_exceeded".to_string());
        }
        if backlink_refs.len() > limits.max_backlinks {
            failures.push("memory_graph_backlinks_loaded_budget_exceeded".to_string());
        }
    }
    if !failures.is_empty() {
        failures.sort();
        failures.dedup();
        return Err(failures);
    }

    let node_membership_keys: Vec<String> =
        node_refs.iter().map(|d| d.storage_key.clone()).collect();
    let edge_membership_keys: Vec<String> =
        edge_refs.iter().map(|d| d.storage_key.clone()).collect();
    let backlink_membership_keys: Vec<String> = backlink_refs
        .iter()
        .map(|d| d.storage_key.clone())
        .collect();

    let node_memberships = read_required_graph_docs::<MemoryGraphNodeMembership>(
        snap,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        &node_membership_keys,
        "memory_graph_node_membership",
        &mut failures,
    );
    let edge_memberships = read_required_graph_docs::<MemoryGraphEdgeMembership>(
        snap,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        &edge_membership_keys,
        "memory_graph_edge_membership",
        &mut failures,
    );
    let backlink_memberships = read_required_graph_docs::<MemoryGraphBacklinkMembership>(
        snap,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        &backlink_membership_keys,
        "memory_graph_backlink_membership",
        &mut failures,
    );

    let node_keys: Vec<String> = node_memberships
        .iter()
        .map(|m| m.document_key.clone())
        .collect();
    let edge_keys: Vec<String> = edge_memberships
        .iter()
        .map(|m| m.document_key.clone())
        .collect();
    let backlink_keys: Vec<String> = backlink_memberships
        .iter()
        .map(|m| m.document_key.clone())
        .collect();

    let nodes = read_required_graph_docs::<MemoryGraphNode>(
        snap,
        MEMORY_GRAPH_NODE_NAMESPACE,
        &node_keys,
        "memory_graph_node",
        &mut failures,
    );
    let edges = read_required_graph_docs::<MemoryGraphEdge>(
        snap,
        MEMORY_GRAPH_EDGE_NAMESPACE,
        &edge_keys,
        "memory_graph_edge",
        &mut failures,
    );
    let backlinks = read_required_graph_docs::<EvidenceBacklink>(
        snap,
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
        &backlink_keys,
        "memory_graph_backlink",
        &mut failures,
    );
    let revisions = read_required_graph_docs::<MemoryGraphRevisionDoc>(
        snap,
        MEMORY_GRAPH_REVISION_NAMESPACE,
        std::slice::from_ref(&manifest.revision.storage_key),
        "memory_graph_revision",
        &mut failures,
    );
    let Some(revision) = revisions.into_iter().next() else {
        failures.push("memory_graph_revision_missing".to_string());
        failures.sort();
        failures.dedup();
        return Err(failures);
    };
    failures.extend(validate_memory_graph_revision_doc(manifest, &revision).failures);
    if !failures.is_empty() {
        failures.sort();
        failures.dedup();
        return Err(failures);
    }
    Ok(LoadedMemoryGraphClosure {
        manifest: manifest.clone(),
        revision,
        indexes,
        node_memberships,
        edge_memberships,
        backlink_memberships,
        nodes,
        edges,
        backlinks,
        full_scope_closure: full_closure,
    })
}

pub(crate) fn memory_graph_closure_preconditions(
    closure: Option<&LoadedMemoryGraphClosure>,
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> Result<Vec<Precondition>> {
    let key = memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id);
    let manifest_pre = match closure {
        Some(c) => Precondition::JsonExact {
            namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
            key,
            expected: bm_core::compact_runtime::json::to_value(&c.manifest)
                .map_err(|e| Error::config("memory_graph_manifest_precondition", e.to_string()))?,
        },
        None => Precondition::JsonAbsent {
            namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
            key,
        },
    };
    let mut preconditions = vec![manifest_pre];
    if let Some(c) = closure {
        for membership in &c.node_memberships {
            preconditions.push(Precondition::JsonExact {
                namespace: MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string(),
                key: membership.membership_key.clone(),
                expected: bm_core::compact_runtime::json::to_value(membership).map_err(|e| {
                    Error::config("memory_graph_membership_precondition", e.to_string())
                })?,
            });
        }
    }
    Ok(preconditions)
}

pub(crate) fn memory_graph_closure_delete_mutations(
    closure: &LoadedMemoryGraphClosure,
) -> Vec<Mutation> {
    let mut mutations = Vec::new();
    for m in &closure.node_memberships {
        mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_NODE_NAMESPACE.to_string(),
            key: m.document_key.clone(),
        });
    }
    for m in &closure.edge_memberships {
        mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_EDGE_NAMESPACE.to_string(),
            key: m.document_key.clone(),
        });
    }
    for m in &closure.backlink_memberships {
        mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_BACKLINK_NAMESPACE.to_string(),
            key: m.document_key.clone(),
        });
    }
    for idx in &closure.indexes {
        mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_INDEX_NAMESPACE.to_string(),
            key: idx.index_key.clone(),
        });
    }
    for m in &closure.node_memberships {
        mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE.to_string(),
            key: m.membership_key.clone(),
        });
    }
    for m in &closure.edge_memberships {
        mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE.to_string(),
            key: m.membership_key.clone(),
        });
    }
    for m in &closure.backlink_memberships {
        mutations.push(Mutation::DeleteJson {
            namespace: MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE.to_string(),
            key: m.membership_key.clone(),
        });
    }
    mutations.push(Mutation::DeleteJson {
        namespace: MEMORY_GRAPH_REVISION_NAMESPACE.to_string(),
        key: closure.revision.revision_key.clone(),
    });
    mutations.push(Mutation::DeleteJson {
        namespace: MEMORY_GRAPH_MANIFEST_NAMESPACE.to_string(),
        key: memory_graph_scope_manifest_key(
            &closure.manifest.memory_space_id,
            &closure.manifest.mounted_subject_id,
        ),
    });
    mutations
}

fn graph_put_json<T: serde::Serialize>(namespace: &str, key: &str, value: &T) -> Result<Mutation> {
    Ok(Mutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value: bm_core::compact_runtime::json::to_value(value)
            .map_err(|e| Error::config("memory_graph_serialize", e.to_string()))?,
    })
}

pub(crate) fn temporal_memory_graph_plan_mutations(
    graph_plan: &MemoryGraphWritePlan,
    persistence: &MemoryGraphPersistencePlan,
    previous: Option<&LoadedMemoryGraphClosure>,
) -> Result<TemporalMemoryGraphPlannedMutations> {
    let manifest = persistence
        .scope_manifest
        .as_ref()
        .ok_or_else(|| Error::config("memory_graph_persistence_plan", "scope manifest missing"))?;
    let revision = persistence.revision.as_ref().ok_or_else(|| {
        Error::config("memory_graph_persistence_plan", "revision document missing")
    })?;
    let mut mutations = Vec::new();
    let node_memberships: BTreeMap<&str, &MemoryGraphNodeMembership> = persistence
        .node_memberships
        .iter()
        .map(|m| (m.node_id.as_str(), m))
        .collect();
    let edge_memberships: BTreeMap<&str, &MemoryGraphEdgeMembership> = persistence
        .edge_memberships
        .iter()
        .map(|m| (m.edge_id.as_str(), m))
        .collect();
    let backlink_memberships: BTreeMap<&str, &MemoryGraphBacklinkMembership> = persistence
        .backlink_memberships
        .iter()
        .map(|m| (m.backlink_key.as_str(), m))
        .collect();

    for node in &graph_plan.nodes {
        let membership = node_memberships.get(node.node_id.as_str()).ok_or_else(|| {
            Error::config("memory_graph_persistence_plan", "node membership missing")
        })?;
        mutations.push(graph_put_json(
            MEMORY_GRAPH_NODE_NAMESPACE,
            &membership.document_key,
            node,
        )?);
    }
    for edge in &graph_plan.edges {
        let membership = edge_memberships.get(edge.edge_id.as_str()).ok_or_else(|| {
            Error::config("memory_graph_persistence_plan", "edge membership missing")
        })?;
        mutations.push(graph_put_json(
            MEMORY_GRAPH_EDGE_NAMESPACE,
            &membership.document_key,
            edge,
        )?);
    }
    for backlink in &graph_plan.backlinks {
        let bk = memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
        let membership = backlink_memberships.get(bk.as_str()).ok_or_else(|| {
            Error::config(
                "memory_graph_persistence_plan",
                "backlink membership missing",
            )
        })?;
        mutations.push(graph_put_json(
            MEMORY_GRAPH_BACKLINK_NAMESPACE,
            &membership.document_key,
            backlink,
        )?);
    }
    for membership in &persistence.node_memberships {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            membership,
        )?);
    }
    for membership in &persistence.edge_memberships {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            membership,
        )?);
    }
    for membership in &persistence.backlink_memberships {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
            &membership.membership_key,
            membership,
        )?);
    }
    for index in &persistence.recall_indexes {
        mutations.push(graph_put_json(
            MEMORY_GRAPH_INDEX_NAMESPACE,
            &index.index_key,
            index,
        )?);
    }
    mutations.push(graph_put_json(
        MEMORY_GRAPH_REVISION_NAMESPACE,
        &revision.revision_key,
        revision,
    )?);
    mutations.push(graph_put_json(
        MEMORY_GRAPH_MANIFEST_NAMESPACE,
        &memory_graph_scope_manifest_key(&manifest.memory_space_id, &manifest.mounted_subject_id),
        manifest,
    )?);

    if let Some(previous) = previous {
        let replacement_addresses: BTreeSet<(String, String)> = mutations
            .iter()
            .filter_map(|m| match m {
                Mutation::PutJson { namespace, key, .. } => Some((namespace.clone(), key.clone())),
                _ => None,
            })
            .collect();
        let mut stale_deletes = memory_graph_closure_delete_mutations(previous);
        stale_deletes.retain(|m| match m {
            Mutation::DeleteJson { namespace, key } => {
                !replacement_addresses.contains(&(namespace.clone(), key.clone()))
            }
            _ => true,
        });
        stale_deletes.extend(mutations);
        mutations = stale_deletes;
    }

    Ok(TemporalMemoryGraphPlannedMutations {
        mutations,
        index_count: persistence.recall_indexes.len(),
        manifest_generation: manifest.manifest_generation,
        graph_revision: manifest.graph_revision.clone(),
        scope_digest: manifest.scope_digest.clone(),
    })
}
