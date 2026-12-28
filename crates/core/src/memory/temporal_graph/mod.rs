use serde::{Deserialize, Serialize};

use crate::compact_runtime::CompactSortExt;
use crate::memory::recall_anchor::canonical_recall_evidence_group;
use crate::memory::{governed_memory_recall_candidate_id, GovernedMemoryOwnerRef};

mod builder;
mod digests;
mod list;
mod persistence_plan;
mod post_image;
mod post_image_closure;
mod read_chain;
mod rerank;
mod rerank_scoring;

pub use self::builder::{
    build_temporal_memory_graph_from_evidence, build_temporal_memory_graph_from_parts,
    build_temporal_memory_graph_gate_report, memory_graph_backlink_key,
    memory_graph_recall_index_key, plan_temporal_memory_graph_write, MemoryGraphEvidence,
    MemoryGraphRecallIndexDoc, MemoryGraphWritePlan, TemporalMemoryGraphBuildReport,
    TemporalMemoryGraphGateReport,
};
pub use self::digests::{memory_graph_recall_index_digest, memory_graph_scope_digest};
pub use self::list::*;
pub use self::persistence_plan::build_memory_graph_persistence_plan;
pub use self::post_image::{
    validate_memory_graph_post_image, validate_memory_graph_snapshot_with_owners,
    MemoryGraphOwnerObservations, MemoryGraphPostImageClosure, MemoryGraphUntouchedEvidenceOwner,
};
pub use self::read_chain::{
    validate_memory_graph_physical_chain, validate_memory_graph_read_chain,
    validate_memory_graph_revision_doc, validate_memory_graph_scope_manifest,
};
pub use self::rerank::{
    rerank_recall_with_temporal_graph, rerank_recall_with_temporal_graph_and_facets,
    CompactMemoryGraph, GraphFacetPropagationContext, GraphRecallCandidateScore,
    GraphRecallExpansionBudget, GraphRecallExpansionBudgetReport, GraphRecallRerankReport,
};

use self::digests::memory_graph_sha256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NextGenContractValidation {
    pub accepted: bool,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryGraphNodeKind {
    Subject,
    Person,
    Organization,
    Project,
    Device,
    Task,
    Place,
    Concept,
    MemoryRecord,
    Procedure,
    SoulArtifact,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphNode {
    pub node_id: String,
    pub kind: MemoryGraphNodeKind,
    pub label: String,
    pub evidence_refs: Vec<String>,
}

impl MemoryGraphNode {
    pub fn validate_contract(&self) -> NextGenContractValidation {
        if let Some(rejection) = validate_nonempty(&self.node_id, "memory_graph_node_id_empty") {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(&self.label, "memory_graph_label_empty") {
            return rejection;
        }
        if let Some(rejection) = validate_vec(&self.evidence_refs, "memory_graph_evidence_empty") {
            return rejection;
        }
        if contains_raw_soul_private_marker(&self.label) {
            return rejected("memory_graph_raw_soul_private_label");
        }
        if self
            .evidence_refs
            .iter()
            .any(|item| contains_raw_soul_private_marker(item))
        {
            return rejected("memory_graph_raw_soul_private_evidence_ref");
        }
        accepted()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryGraphEdgeKind {
    Supports,
    Conflicts,
    Supersedes,
    DerivedFrom,
    RelatesTo,
    UsedByProcedure,
    RelationshipBoundary,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphEdge {
    pub edge_id: String,
    pub kind: MemoryGraphEdgeKind,
    pub from_node_id: String,
    pub to_node_id: String,
    pub validity: TemporalValidity,
    pub evidence_refs: Vec<String>,
}

impl MemoryGraphEdge {
    pub fn validate_contract(&self) -> NextGenContractValidation {
        if let Some(rejection) = validate_nonempty(&self.edge_id, "memory_graph_edge_id_empty") {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(&self.from_node_id, "memory_graph_from_empty") {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(&self.to_node_id, "memory_graph_to_empty") {
            return rejection;
        }
        if let Some(rejection) =
            validate_vec(&self.evidence_refs, "memory_graph_edge_evidence_empty")
        {
            return rejection;
        }
        accepted()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TemporalValidity {
    pub valid_from: u64,
    pub valid_until: Option<u64>,
    pub observed_at: u64,
    pub superseded_by: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceBacklink {
    pub source_kind: String,
    pub source_id: String,
    pub fingerprint: String,
}

pub const MEMORY_GRAPH_SCHEMA_VERSION: u32 = 4;
pub const MEMORY_GRAPH_NODE_NAMESPACE: &str = "memory_graph_nodes";
pub const MEMORY_GRAPH_EDGE_NAMESPACE: &str = "memory_graph_edges";
pub const MEMORY_GRAPH_BACKLINK_NAMESPACE: &str = "memory_graph_backlinks";
pub const MEMORY_GRAPH_INDEX_NAMESPACE: &str = "memory_graph_indexes";
pub const MEMORY_GRAPH_REVISION_NAMESPACE: &str = "memory_graph_revisions";
pub const MEMORY_GRAPH_MANIFEST_NAMESPACE: &str = "memory_graph_manifests";
pub const MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE: &str = "memory_graph_node_memberships";
pub const MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE: &str = "memory_graph_edge_memberships";
pub const MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE: &str = "memory_graph_backlink_memberships";

const MEMORY_GRAPH_SCOPE_MANIFEST_LOGICAL_KEY: &str = "graph_scope_manifest";
const MEMORY_GRAPH_REVISION_LOGICAL_KEY: &str = "graph_revision";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemoryGraphDependencyRef {
    pub storage_key: String,
    pub dependency_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphScopeManifest {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope_digest: String,
    pub manifest_generation: u64,
    pub graph_revision: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub backlink_count: usize,
    pub index_count: usize,
    pub node_memberships: Vec<MemoryGraphDependencyRef>,
    pub edge_memberships: Vec<MemoryGraphDependencyRef>,
    pub backlink_memberships: Vec<MemoryGraphDependencyRef>,
    pub recall_indexes: Vec<MemoryGraphDependencyRef>,
    pub revision: MemoryGraphDependencyRef,
    pub dependency_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphNodeMembership {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope_digest: String,
    pub manifest_generation: u64,
    pub graph_revision: String,
    pub membership_key: String,
    pub node_id: String,
    pub document_key: String,
    pub document_digest: String,
    pub owner_ref: GovernedMemoryOwnerRef,
    pub owner_revision: u64,
    pub index_key: String,
    pub backlink_membership_keys: Vec<String>,
    pub dependency_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphEdgeMembership {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope_digest: String,
    pub manifest_generation: u64,
    pub graph_revision: String,
    pub membership_key: String,
    pub edge_id: String,
    pub document_key: String,
    pub document_digest: String,
    pub from_node_membership_key: String,
    pub to_node_membership_key: String,
    pub backlink_membership_keys: Vec<String>,
    pub dependency_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphBacklinkMembership {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope_digest: String,
    pub manifest_generation: u64,
    pub graph_revision: String,
    pub membership_key: String,
    pub backlink_key: String,
    pub document_key: String,
    pub document_digest: String,
    pub node_membership_keys: Vec<String>,
    pub edge_membership_keys: Vec<String>,
    pub index_keys: Vec<String>,
    pub dependency_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryGraphRevisionDoc {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope_digest: String,
    pub manifest_generation: u64,
    pub graph_revision: String,
    pub revision_key: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub backlink_count: usize,
    pub index_count: usize,
    pub dependency_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryGraphOwnerBinding {
    pub node_id: String,
    pub owner_ref: GovernedMemoryOwnerRef,
    pub owner_revision: u64,
    pub visible: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryGraphPersistencePlan {
    pub accepted: bool,
    pub failures: Vec<String>,
    pub scope_manifest: Option<MemoryGraphScopeManifest>,
    pub revision: Option<MemoryGraphRevisionDoc>,
    pub node_memberships: Vec<MemoryGraphNodeMembership>,
    pub edge_memberships: Vec<MemoryGraphEdgeMembership>,
    pub backlink_memberships: Vec<MemoryGraphBacklinkMembership>,
    pub recall_indexes: Vec<MemoryGraphRecallIndexDoc>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryGraphReadChainValidation {
    pub verified: bool,
    pub failures: Vec<String>,
}

pub fn memory_graph_scope_prefix(space: &str, subject: &str) -> String {
    format!("scope:{}:doc:", memory_graph_scope_digest(space, subject))
}

pub fn scoped_memory_graph_storage_key(
    memory_space_id: &str,
    mounted_subject_id: &str,
    logical_key: &str,
) -> String {
    let prefix = memory_graph_scope_prefix(memory_space_id, mounted_subject_id);
    let document = memory_graph_sha256(
        "memory_graph_storage_key_v4",
        &[logical_key.trim().as_bytes()],
    );
    format!("{prefix}{document}")
}

pub fn memory_graph_scope_revision_key(space: &str, subject: &str) -> String {
    scoped_memory_graph_storage_key(space, subject, MEMORY_GRAPH_REVISION_LOGICAL_KEY)
}

pub fn memory_graph_scope_manifest_key(memory_space_id: &str, mounted_subject_id: &str) -> String {
    scoped_memory_graph_storage_key(
        memory_space_id,
        mounted_subject_id,
        MEMORY_GRAPH_SCOPE_MANIFEST_LOGICAL_KEY,
    )
}

pub fn memory_graph_integrity_incident_token(
    scope_digest: &str,
    manifest_generation: Option<u64>,
    graph_revision: Option<&str>,
    failures: &[String],
) -> String {
    let mut failures = failures.to_vec();
    failures.compact_sort();
    failures.dedup();
    let generation = manifest_generation
        .map(|value| value.to_string())
        .unwrap_or_default();
    let failure_set =
        crate::compact_runtime::json::to_string(&failures).unwrap_or_else(|_| "[]".to_string());
    format!(
        "graph_incident:{}",
        memory_graph_sha256(
            "memory_graph_integrity_incident_v4",
            &[
                scope_digest.as_bytes(),
                generation.as_bytes(),
                graph_revision.unwrap_or_default().as_bytes(),
                failure_set.as_bytes(),
            ],
        )
    )
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrivateMaterialRedactionReport {
    pub surface: String,
    pub checked_refs: Vec<String>,
    pub redacted_refs: Vec<String>,
    pub raw_private_leak_count: u32,
}

pub fn redact_private_soul_graph_material(
    surface: &str,
    refs: &[&str],
) -> PrivateMaterialRedactionReport {
    let mut checked_refs = Vec::new();
    let mut redacted_refs = Vec::new();
    let surface_is_private = contains_raw_soul_private_marker(surface);
    for (index, item) in refs.iter().map(|item| item.trim()).enumerate() {
        if item.is_empty() {
            continue;
        }
        if surface_is_private || contains_raw_soul_private_marker(item) {
            let redacted_ref = format!("redacted_ref:{index}:private_material");
            checked_refs.push(redacted_ref.clone());
            redacted_refs.push(redacted_ref);
        } else {
            checked_refs.push(item.to_string());
        }
    }
    PrivateMaterialRedactionReport {
        surface: if surface_is_private {
            "redacted_surface:private_material".to_string()
        } else {
            surface.trim().to_string()
        },
        checked_refs,
        raw_private_leak_count: redacted_refs.len() as u32,
        redacted_refs,
    }
}

pub(crate) fn validate_nonempty(
    value: &str,
    reason: &'static str,
) -> Option<NextGenContractValidation> {
    value.trim().is_empty().then(|| rejected(reason))
}

pub(crate) fn validate_vec<T>(
    value: &[T],
    reason: &'static str,
) -> Option<NextGenContractValidation> {
    value.is_empty().then(|| rejected(reason))
}

pub(super) fn contains_raw_soul_private_marker(value: &str) -> bool {
    let normalized = normalize_private_marker(value);
    normalized.contains("inner_life")
        || normalized.contains("private_garden")
        || normalized.contains("soul_private")
        || normalized.contains("self_authored_core")
        || normalized.contains("self_continuity")
        || normalized.contains("growth_revision_ledger")
}

pub(super) fn normalize_private_marker(value: &str) -> String {
    let mut normalized = String::with_capacity(value.len());
    let mut previous_was_separator = false;
    for ch in value.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            normalized.push(ch);
            previous_was_separator = false;
        } else if !previous_was_separator {
            normalized.push('_');
            previous_was_separator = true;
        }
    }
    normalized.trim_matches('_').to_string()
}

pub(crate) fn accepted() -> NextGenContractValidation {
    NextGenContractValidation {
        accepted: true,
        reason: "accepted".to_string(),
    }
}

pub(crate) fn rejected(reason: &'static str) -> NextGenContractValidation {
    NextGenContractValidation {
        accepted: false,
        reason: reason.to_string(),
    }
}
