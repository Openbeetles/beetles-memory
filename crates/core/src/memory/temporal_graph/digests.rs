use std::collections::BTreeMap;

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{
    MemoryGraphBacklinkMembership, MemoryGraphDependencyRef, MemoryGraphEdgeMembership,
    MemoryGraphNodeMembership, MemoryGraphRecallIndexDoc, MemoryGraphRevisionDoc,
    MemoryGraphScopeManifest, MEMORY_GRAPH_SCHEMA_VERSION,
};

pub fn memory_graph_scope_digest(memory_space_id: &str, mounted_subject_id: &str) -> String {
    memory_graph_sha256(
        "memory_graph_scope_v4",
        &[
            MEMORY_GRAPH_SCHEMA_VERSION.to_string().as_bytes(),
            memory_space_id.trim().as_bytes(),
            mounted_subject_id.trim().as_bytes(),
        ],
    )
}

pub(super) fn memory_graph_serialized_digest<T: Serialize>(value: &T) -> String {
    let serialized =
        crate::compact_runtime::json::to_string(value).unwrap_or_else(|_| "null".to_string());
    memory_graph_sha256(
        "memory_graph_serialized_dependency_v4",
        &[serialized.as_bytes()],
    )
}

pub(super) fn memory_graph_node_membership_digest(
    membership: &MemoryGraphNodeMembership,
) -> String {
    let mut value = membership.clone();
    value.dependency_digest.clear();
    memory_graph_serialized_digest(&value)
}

pub(super) fn memory_graph_edge_membership_digest(
    membership: &MemoryGraphEdgeMembership,
) -> String {
    let mut value = membership.clone();
    value.dependency_digest.clear();
    memory_graph_serialized_digest(&value)
}

pub(super) fn memory_graph_backlink_membership_digest(
    membership: &MemoryGraphBacklinkMembership,
) -> String {
    let mut value = membership.clone();
    value.dependency_digest.clear();
    memory_graph_serialized_digest(&value)
}

pub fn memory_graph_recall_index_digest(index: &MemoryGraphRecallIndexDoc) -> String {
    let mut value = index.clone();
    value.dependency_digest.clear();
    memory_graph_serialized_digest(&value)
}

pub(super) fn memory_graph_revision_digest(revision: &MemoryGraphRevisionDoc) -> String {
    let mut value = revision.clone();
    value.dependency_digest.clear();
    memory_graph_serialized_digest(&value)
}

pub(super) fn memory_graph_manifest_digest(manifest: &MemoryGraphScopeManifest) -> String {
    let mut value = manifest.clone();
    value.dependency_digest.clear();
    memory_graph_serialized_digest(&value)
}

pub(super) fn memory_graph_sha256(domain: &str, parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hasher.update((domain.len() as u64).to_be_bytes());
    hasher.update(domain.as_bytes());
    hasher.update((parts.len() as u64).to_be_bytes());
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    format!("sha256:{:x}", hasher.finalize())
}
