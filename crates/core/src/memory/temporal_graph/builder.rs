use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::digests::memory_graph_sha256;
use super::read_chain::append_duplicate_graph_id_failures;
use super::rerank::CompactMemoryGraph;
use super::rerank_scoring::estimate_compact_graph_budget_bytes;
use super::scoped_memory_graph_storage_key;
use super::{
    contains_raw_soul_private_marker, EvidenceBacklink, MemoryGraphDependencyRef, MemoryGraphEdge,
    MemoryGraphEdgeKind, MemoryGraphNode, MemoryGraphNodeKind, TemporalValidity,
    MEMORY_GRAPH_SCHEMA_VERSION,
};
use crate::compact_runtime::{CompactBTreeExt, CompactSortExt};
use crate::memory::GovernedMemoryOwnerRef;
use crate::skills::RuntimeSkillCreationRef;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TemporalMemoryGraphGateReport {
    pub nodes: usize,
    pub edges: usize,
    pub evidence_backlinks: usize,
    pub high_confidence_projection_allowed: bool,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryGraphEvidence {
    pub node_id: String,
    pub kind: MemoryGraphNodeKind,
    pub label: String,
    pub source_kind: String,
    pub source_id: String,
    pub fingerprint: String,
    pub observed_at: u64,
    pub supports: Vec<String>,
    pub supersedes: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TemporalMemoryGraphBuildReport {
    pub nodes: Vec<MemoryGraphNode>,
    pub edges: Vec<MemoryGraphEdge>,
    pub backlinks: Vec<EvidenceBacklink>,
    pub compact_graph: CompactMemoryGraph,
    pub gate: TemporalMemoryGraphGateReport,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryGraphWritePlan {
    pub operation: String,
    pub accepted: bool,
    pub node_count: usize,
    pub edge_count: usize,
    pub backlink_count: usize,
    pub revision_count: usize,
    pub nodes: Vec<MemoryGraphNode>,
    pub edges: Vec<MemoryGraphEdge>,
    pub backlinks: Vec<EvidenceBacklink>,
    pub gate_failures: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryGraphRecallIndexDoc {
    pub schema_version: u32,
    pub owner: String,
    pub index_id: String,
    pub index_key: String,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub scope_digest: String,
    pub owner_ref: GovernedMemoryOwnerRef,
    pub owner_candidate_id: String,
    pub owner_revision: u64,
    pub source_anchor_node_ids: Vec<String>,
    pub manifest_generation: u64,
    pub graph_revision: String,
    pub node_memberships: Vec<MemoryGraphDependencyRef>,
    pub edge_memberships: Vec<MemoryGraphDependencyRef>,
    pub backlink_memberships: Vec<MemoryGraphDependencyRef>,
    pub node_count: usize,
    pub edge_count: usize,
    pub backlink_count: usize,
    pub dependency_digest: String,
}

pub fn memory_graph_backlink_key(source_kind: &str, source_id: &str) -> String {
    memory_graph_sha256(
        "memory_graph_backlink_key_v4",
        &[source_kind.trim().as_bytes(), source_id.trim().as_bytes()],
    )
}

pub fn build_temporal_memory_graph_from_evidence(
    evidence: Vec<MemoryGraphEvidence>,
) -> TemporalMemoryGraphBuildReport {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut backlinks = Vec::new();

    for item in evidence {
        nodes.push(MemoryGraphNode {
            node_id: item.node_id.clone(),
            kind: item.kind,
            label: item.label,
            evidence_refs: vec![item.source_id.clone()],
        });
        backlinks.push(EvidenceBacklink {
            source_kind: item.source_kind,
            source_id: item.source_id.clone(),
            fingerprint: item.fingerprint,
        });
        for supported in item.supports {
            edges.push(MemoryGraphEdge {
                edge_id: format!("edge:supports:{}:{supported}", item.node_id),
                kind: MemoryGraphEdgeKind::Supports,
                from_node_id: item.node_id.clone(),
                to_node_id: supported,
                validity: TemporalValidity {
                    valid_from: item.observed_at,
                    valid_until: None,
                    observed_at: item.observed_at,
                    superseded_by: None,
                },
                evidence_refs: vec![item.source_id.clone()],
            });
        }
        if let Some(superseded) = item.supersedes {
            edges.push(MemoryGraphEdge {
                edge_id: format!("edge:supersedes:{}:{superseded}", item.node_id),
                kind: MemoryGraphEdgeKind::Supersedes,
                from_node_id: item.node_id.clone(),
                to_node_id: superseded,
                validity: TemporalValidity {
                    valid_from: item.observed_at,
                    valid_until: None,
                    observed_at: item.observed_at,
                    superseded_by: None,
                },
                evidence_refs: vec![item.source_id],
            });
        }
    }

    build_temporal_memory_graph_from_parts(nodes, edges, backlinks)
}

pub fn build_temporal_memory_graph_from_parts(
    nodes: Vec<MemoryGraphNode>,
    edges: Vec<MemoryGraphEdge>,
    backlinks: Vec<EvidenceBacklink>,
) -> TemporalMemoryGraphBuildReport {
    let gate =
        build_temporal_memory_graph_gate_report(nodes.clone(), edges.clone(), backlinks.clone());
    let compact_graph = CompactMemoryGraph {
        memory_budget_bytes: estimate_compact_graph_budget_bytes(&nodes, &edges, &backlinks),
        nodes: nodes.iter().take(16).cloned().collect(),
        edges: edges.iter().take(16).cloned().collect(),
    };

    TemporalMemoryGraphBuildReport {
        nodes,
        edges,
        backlinks,
        compact_graph,
        gate,
    }
}

pub fn build_temporal_memory_graph_gate_report(
    nodes: Vec<MemoryGraphNode>,
    edges: Vec<MemoryGraphEdge>,
    evidence_backlinks: Vec<EvidenceBacklink>,
) -> TemporalMemoryGraphGateReport {
    temporal_memory_graph_gate_report(&nodes, &edges, &evidence_backlinks)
}

pub(super) fn temporal_memory_graph_gate_report(
    nodes: &[MemoryGraphNode],
    edges: &[MemoryGraphEdge],
    evidence_backlinks: &[EvidenceBacklink],
) -> TemporalMemoryGraphGateReport {
    let mut failures = Vec::new();
    if nodes.is_empty() {
        failures.push("memory_graph_nodes_empty".to_string());
    }
    for node in nodes {
        let validation = node.validate_contract();
        if !validation.accepted {
            failures.push(format!("node:{}:{}", node.node_id, validation.reason));
        }
    }
    for edge in edges {
        let validation = edge.validate_contract();
        if !validation.accepted {
            failures.push(format!("edge:{}:{}", edge.edge_id, validation.reason));
        }
    }
    let valid_backlink_sources = evidence_backlinks
        .iter()
        .filter(|backlink| !backlink.fingerprint.is_empty())
        .map(|backlink| backlink.source_id.as_str())
        .collect_btree_set();
    for evidence_ref in nodes
        .iter()
        .flat_map(|node| node.evidence_refs.iter())
        .chain(edges.iter().flat_map(|edge| edge.evidence_refs.iter()))
    {
        if !valid_backlink_sources.contains(evidence_ref.as_str()) {
            failures.push(format!("missing_evidence_backlink:{evidence_ref}"));
        }
    }
    for backlink in evidence_backlinks {
        if contains_raw_soul_private_marker(&backlink.source_kind)
            || contains_raw_soul_private_marker(&backlink.source_id)
        {
            failures.push(format!(
                "evidence_backlink_raw_soul_private:{}",
                backlink.source_id
            ));
        }
    }

    failures.compact_sort();
    failures.dedup();

    TemporalMemoryGraphGateReport {
        nodes: nodes.len(),
        edges: edges.len(),
        evidence_backlinks: evidence_backlinks.len(),
        high_confidence_projection_allowed: failures.is_empty(),
        failures,
    }
}

pub fn plan_temporal_memory_graph_write(
    operation: impl Into<String>,
    nodes: Vec<MemoryGraphNode>,
    edges: Vec<MemoryGraphEdge>,
    backlinks: Vec<EvidenceBacklink>,
) -> MemoryGraphWritePlan {
    let gate = temporal_memory_graph_write_gate(&nodes, &edges, &backlinks);

    MemoryGraphWritePlan {
        operation: operation.into(),
        accepted: gate.high_confidence_projection_allowed,
        node_count: nodes.len(),
        edge_count: edges.len(),
        backlink_count: backlinks.len(),
        revision_count: 1,
        nodes,
        edges,
        backlinks,
        gate_failures: gate.failures,
    }
}

pub(super) fn temporal_memory_graph_write_gate(
    nodes: &[MemoryGraphNode],
    edges: &[MemoryGraphEdge],
    backlinks: &[EvidenceBacklink],
) -> TemporalMemoryGraphGateReport {
    let mut gate = temporal_memory_graph_gate_report(nodes, edges, backlinks);
    let node_ids = nodes
        .iter()
        .map(|node| node.node_id.as_str())
        .collect_btree_set();
    for edge in edges {
        if !node_ids.contains(edge.from_node_id.as_str()) {
            gate.failures.push(format!(
                "edge:{}:memory_graph_edge_from_missing",
                edge.edge_id
            ));
        }
        if !node_ids.contains(edge.to_node_id.as_str()) {
            gate.failures.push(format!(
                "edge:{}:memory_graph_edge_to_missing",
                edge.edge_id
            ));
        }
    }
    gate.failures.compact_sort();
    gate.failures.dedup();
    gate.high_confidence_projection_allowed = gate.failures.is_empty();
    gate
}

pub fn memory_graph_recall_index_key(
    memory_space_id: &str,
    mounted_subject_id: &str,
    owner_candidate_id: &str,
) -> String {
    scoped_memory_graph_storage_key(
        memory_space_id,
        mounted_subject_id,
        &format!("graph_index:{owner_candidate_id}"),
    )
}
