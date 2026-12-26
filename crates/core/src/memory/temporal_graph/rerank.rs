use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::builder::{MemoryGraphEvidence, TemporalMemoryGraphBuildReport};
use super::rerank_scoring::{
    estimate_compact_graph_budget_bytes, graph_node_is_superseded, graph_node_rank,
    graph_recall_candidate_score_with_facets, graph_reference_observed_at, push_unique,
    source_authority_score,
};
use super::{EvidenceBacklink, MemoryGraphEdge, MemoryGraphEdgeKind, MemoryGraphNode};
use crate::compact_runtime::CompactSortExt;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphRecallCandidateScore {
    pub candidate_id: String,
    pub lexical_score: u32,
    pub entity_alias_score: u32,
    pub temporal_anchor_score: u32,
    pub session_alias_score: u32,
    pub graph_neighborhood_score: u32,
    pub temporal_validity_score: u32,
    pub temporal_reasoning_score: u32,
    pub evidence_quality_score: u32,
    pub multi_evidence_coverage_score: u32,
    pub source_authority_score: u32,
    pub facet_exact_score: u32,
    pub facet_expanded_score: u32,
    pub facet_authority_score: u32,
    pub facet_diversity_score: u32,
    pub facet_temporal_score: u32,
    pub facet_stale_penalty: u32,
    pub privacy_profile_eligibility_score: u32,
    pub stale_superseded_penalty: u32,
    pub total_score: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphFacetPropagationContext {
    pub exact_anchor_ids: Vec<String>,
    pub expanded_anchor_ids: Vec<String>,
    pub covered_evidence_groups: Vec<String>,
    pub candidate_evidence_groups: BTreeMap<String, Vec<String>>,
    pub candidate_observed_at: BTreeMap<String, u64>,
}

impl GraphFacetPropagationContext {
    pub(super) fn is_empty(&self) -> bool {
        self.exact_anchor_ids.is_empty()
            && self.expanded_anchor_ids.is_empty()
            && self.covered_evidence_groups.is_empty()
            && self.candidate_evidence_groups.is_empty()
            && self.candidate_observed_at.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphRecallExpansionBudget {
    pub max_hops: u8,
    pub max_neighbors_per_candidate: usize,
    pub max_expanded_candidates: usize,
}

impl GraphRecallExpansionBudget {
    pub const fn runtime_default() -> Self {
        Self {
            max_hops: 1,
            max_neighbors_per_candidate: 16,
            max_expanded_candidates: 64,
        }
    }

    pub fn from_runtime_budget(budget: &crate::budget::GraphExpansionRuntimeBudget) -> Self {
        Self {
            max_hops: budget.max_hops,
            max_neighbors_per_candidate: budget.max_neighbors_per_candidate,
            max_expanded_candidates: budget.max_expanded_candidates,
        }
    }
}

impl Default for GraphRecallExpansionBudget {
    fn default() -> Self {
        Self::runtime_default()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphRecallExpansionBudgetReport {
    pub max_hops: u8,
    pub max_neighbors_per_candidate: usize,
    pub max_expanded_candidates: usize,
    pub source_candidate_count: usize,
    pub expanded_candidate_count: usize,
    pub hop1_candidate_count: usize,
    pub hop2_candidate_count: usize,
    pub truncated_candidate_count: usize,
    pub profile_budget_applied: bool,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphRecallRerankReport {
    pub query: String,
    pub candidate_ids: Vec<String>,
    pub expanded_candidate_ids: Vec<String>,
    pub graph_neighbor_ids: Vec<String>,
    pub reranked_candidate_ids: Vec<String>,
    pub score_breakdown: Vec<GraphRecallCandidateScore>,
    pub expansion_budget: GraphRecallExpansionBudgetReport,
    pub stale_false_positive_count: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactMemoryGraph {
    pub nodes: Vec<MemoryGraphNode>,
    pub edges: Vec<MemoryGraphEdge>,
    pub memory_budget_bytes: u64,
}

pub fn rerank_recall_with_temporal_graph(
    query: impl Into<String>,
    candidate_ids: Vec<String>,
    graph: &TemporalMemoryGraphBuildReport,
    expansion_budget: GraphRecallExpansionBudget,
) -> GraphRecallRerankReport {
    rerank_recall_with_temporal_graph_and_facets(
        query,
        candidate_ids,
        graph,
        expansion_budget,
        &GraphFacetPropagationContext::default(),
    )
}

pub fn rerank_recall_with_temporal_graph_and_facets(
    query: impl Into<String>,
    candidate_ids: Vec<String>,
    graph: &TemporalMemoryGraphBuildReport,
    expansion_budget: GraphRecallExpansionBudget,
    facet_context: &GraphFacetPropagationContext,
) -> GraphRecallRerankReport {
    let query = query.into();
    let stale_false_positive_count = candidate_ids
        .iter()
        .filter(|candidate_id| graph_node_is_superseded(candidate_id, graph))
        .count() as u32;
    let expansion = expand_recall_candidates(
        &query,
        &candidate_ids,
        graph,
        expansion_budget,
        facet_context,
    );

    let mut score_breakdown = expansion
        .expanded_candidate_ids
        .iter()
        .map(|candidate_id| {
            graph_recall_candidate_score_with_facets(&query, candidate_id, graph, facet_context)
        })
        .collect::<Vec<_>>();
    score_breakdown.compact_sort_by(|left, right| {
        right
            .total_score
            .cmp(&left.total_score)
            .then_with(|| left.candidate_id.cmp(&right.candidate_id))
    });
    let reranked_candidate_ids = score_breakdown
        .iter()
        .map(|score| score.candidate_id.clone())
        .collect::<Vec<_>>();

    GraphRecallRerankReport {
        query,
        candidate_ids,
        expanded_candidate_ids: expansion.expanded_candidate_ids,
        graph_neighbor_ids: expansion.graph_neighbor_ids,
        reranked_candidate_ids,
        score_breakdown,
        expansion_budget: expansion.budget_report,
        stale_false_positive_count,
    }
}

pub(super) struct GraphRecallExpansion {
    pub(super) expanded_candidate_ids: Vec<String>,
    pub(super) graph_neighbor_ids: Vec<String>,
    pub(super) budget_report: GraphRecallExpansionBudgetReport,
}

pub(super) fn expand_recall_candidates(
    query: &str,
    candidate_ids: &[String],
    graph: &TemporalMemoryGraphBuildReport,
    budget: GraphRecallExpansionBudget,
    facet_context: &GraphFacetPropagationContext,
) -> GraphRecallExpansion {
    let max_hops = budget.max_hops.min(2);
    let max_neighbors_per_candidate = budget.max_neighbors_per_candidate;
    let max_expanded_candidates = budget.max_expanded_candidates.max(candidate_ids.len());
    let mut expanded_candidate_ids = Vec::new();
    for candidate_id in candidate_ids {
        push_unique(&mut expanded_candidate_ids, candidate_id.clone());
    }

    let mut frontier = expanded_candidate_ids.clone();
    let mut hop1_candidate_count = 0usize;
    let mut hop2_candidate_count = 0usize;
    let mut truncated_candidate_count = 0usize;
    let mut blocked_reasons = Vec::new();
    let mut hop1_frontier = Vec::new();

    for hop in 1..=max_hops {
        let mut next_frontier = Vec::new();
        for source_id in &frontier {
            let neighbors = graph_expansion_neighbors(query, source_id, graph, facet_context);
            if max_neighbors_per_candidate == 0 && !neighbors.is_empty() {
                truncated_candidate_count =
                    truncated_candidate_count.saturating_add(neighbors.len());
                push_unique(
                    &mut blocked_reasons,
                    "graph_expansion_neighbor_budget_exhausted".to_string(),
                );
                continue;
            }
            for (neighbor_index, neighbor_id) in neighbors.iter().enumerate() {
                if neighbor_index >= max_neighbors_per_candidate {
                    truncated_candidate_count = truncated_candidate_count
                        .saturating_add(neighbors.len().saturating_sub(neighbor_index));
                    push_unique(
                        &mut blocked_reasons,
                        "graph_expansion_neighbor_budget_exhausted".to_string(),
                    );
                    break;
                }
                if expanded_candidate_ids
                    .iter()
                    .any(|candidate| candidate == neighbor_id)
                {
                    continue;
                }
                if expanded_candidate_ids.len() >= max_expanded_candidates {
                    truncated_candidate_count = truncated_candidate_count.saturating_add(1);
                    push_unique(
                        &mut blocked_reasons,
                        "graph_expansion_candidate_budget_exhausted".to_string(),
                    );
                    continue;
                }
                expanded_candidate_ids.push(neighbor_id.clone());
                next_frontier.push(neighbor_id.clone());
            }
        }
        if hop == 1 {
            hop1_candidate_count = next_frontier.len();
            hop1_frontier = next_frontier.clone();
        } else if hop == 2 {
            hop2_candidate_count = next_frontier.len();
        }
        frontier = next_frontier;
    }

    if max_hops < 2
        && hop1_frontier.iter().any(|node_id| {
            graph_expansion_neighbors(query, node_id, graph, facet_context)
                .into_iter()
                .any(|neighbor_id| {
                    !expanded_candidate_ids
                        .iter()
                        .any(|candidate| candidate == &neighbor_id)
                })
        })
    {
        push_unique(
            &mut blocked_reasons,
            "graph_expansion_second_hop_requires_budget".to_string(),
        );
    }

    let mut graph_neighbor_ids = expanded_candidate_ids
        .iter()
        .filter(|candidate_id| !candidate_ids.iter().any(|source| source == *candidate_id))
        .cloned()
        .collect::<Vec<_>>();
    graph_neighbor_ids.compact_sort();
    graph_neighbor_ids.dedup();

    GraphRecallExpansion {
        budget_report: GraphRecallExpansionBudgetReport {
            max_hops,
            max_neighbors_per_candidate,
            max_expanded_candidates,
            source_candidate_count: candidate_ids.len(),
            expanded_candidate_count: expanded_candidate_ids.len(),
            hop1_candidate_count,
            hop2_candidate_count,
            truncated_candidate_count,
            profile_budget_applied: !blocked_reasons.is_empty(),
            blocked_reasons,
        },
        expanded_candidate_ids,
        graph_neighbor_ids,
    }
}

pub(super) fn graph_expansion_neighbors(
    query: &str,
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
) -> Vec<String> {
    let mut neighbors = graph
        .edges
        .iter()
        .filter(|edge| graph_edge_allows_recall_expansion(edge.kind))
        .filter_map(|edge| {
            if edge.from_node_id == node_id {
                Some(edge.to_node_id.clone())
            } else if edge.to_node_id == node_id {
                Some(edge.from_node_id.clone())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    neighbors.compact_sort_by(|left, right| {
        let left_node = graph.nodes.iter().find(|node| node.node_id == *left);
        let right_node = graph.nodes.iter().find(|node| node.node_id == *right);
        graph_expansion_neighbor_score(query, right, graph, right_node, facet_context)
            .cmp(&graph_expansion_neighbor_score(
                query,
                left,
                graph,
                left_node,
                facet_context,
            ))
            .then_with(|| graph_node_rank(right, graph).cmp(&graph_node_rank(left, graph)))
            .then_with(|| left.cmp(right))
    });
    neighbors.dedup();
    neighbors
}

pub(super) fn graph_expansion_neighbor_score(
    query: &str,
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    _node: Option<&MemoryGraphNode>,
    facet_context: &GraphFacetPropagationContext,
) -> u32 {
    graph_recall_candidate_score_with_facets(query, node_id, graph, facet_context).total_score
}

pub(super) fn graph_facet_exact_score(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
) -> u32 {
    if facet_context
        .exact_anchor_ids
        .iter()
        .any(|anchor| anchor == node_id)
    {
        700
    } else if graph_node_connected_to_any(node_id, &facet_context.exact_anchor_ids, graph) {
        350
    } else {
        0
    }
}

pub(super) fn graph_facet_expanded_score(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
) -> u32 {
    if facet_context
        .expanded_anchor_ids
        .iter()
        .any(|anchor| anchor == node_id)
    {
        350
    } else if graph_node_connected_to_any(node_id, &facet_context.expanded_anchor_ids, graph) {
        175
    } else {
        0
    }
}

pub(super) fn graph_node_connected_to_any(
    node_id: &str,
    anchors: &[String],
    graph: &TemporalMemoryGraphBuildReport,
) -> bool {
    graph.edges.iter().any(|edge| {
        anchors.iter().any(|anchor| {
            (edge.from_node_id == node_id && edge.to_node_id == *anchor)
                || (edge.to_node_id == node_id && edge.from_node_id == *anchor)
        })
    })
}

pub(super) fn graph_facet_evidence_groups(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
) -> Vec<String> {
    let mut groups = Vec::new();
    if let Some(candidate_groups) = facet_context.candidate_evidence_groups.get(node_id) {
        for group in candidate_groups {
            push_unique(&mut groups, group.clone());
        }
    }
    for anchor_id in facet_context
        .exact_anchor_ids
        .iter()
        .chain(facet_context.expanded_anchor_ids.iter())
    {
        if !graph_node_connected_to_any(node_id, std::slice::from_ref(anchor_id), graph) {
            continue;
        }
        if let Some(candidate_groups) = facet_context.candidate_evidence_groups.get(anchor_id) {
            for group in candidate_groups {
                push_unique(&mut groups, group.clone());
            }
        }
    }
    groups
}

pub(super) fn graph_facet_authority_score(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
    base_source_authority_score: u32,
    has_facet_groups: bool,
) -> u32 {
    if !has_facet_groups
        && !facet_context
            .exact_anchor_ids
            .iter()
            .chain(facet_context.expanded_anchor_ids.iter())
            .any(|anchor| anchor == node_id)
    {
        return 0;
    }
    let graph_authority = graph
        .nodes
        .iter()
        .find(|node| node.node_id == node_id)
        .map(|node| {
            node.evidence_refs
                .iter()
                .filter_map(|evidence_ref| {
                    graph
                        .backlinks
                        .iter()
                        .find(|backlink| backlink.source_id == *evidence_ref)
                })
                .map(|backlink| source_authority_score(&backlink.source_kind))
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    graph_authority.max(base_source_authority_score) / 2
}

pub(super) fn graph_facet_diversity_score(
    facet_groups: &[String],
    facet_context: &GraphFacetPropagationContext,
) -> u32 {
    if facet_groups.is_empty() {
        return 0;
    }
    let covered = facet_groups
        .iter()
        .filter(|group| {
            facet_context
                .covered_evidence_groups
                .iter()
                .any(|covered| covered == *group)
        })
        .count() as u32;
    if covered == 0 {
        120
    } else {
        180u32.saturating_add(covered.saturating_sub(1).saturating_mul(60))
    }
}

pub(super) fn graph_facet_temporal_score(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
) -> u32 {
    let observed_at = graph_facet_observed_at(node_id, graph, facet_context);
    if observed_at == 0 {
        return 0;
    }
    80u32.saturating_add((observed_at.min(10_000) as u32) / 100)
}

pub(super) fn graph_facet_observed_at(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
) -> u64 {
    let mut observed_at = facet_context
        .candidate_observed_at
        .get(node_id)
        .copied()
        .unwrap_or(0);
    for anchor_id in facet_context
        .exact_anchor_ids
        .iter()
        .chain(facet_context.expanded_anchor_ids.iter())
    {
        if !graph_node_connected_to_any(node_id, std::slice::from_ref(anchor_id), graph) {
            continue;
        }
        observed_at = observed_at.max(
            facet_context
                .candidate_observed_at
                .get(anchor_id)
                .copied()
                .unwrap_or(0),
        );
    }
    observed_at
}

pub(super) fn graph_edge_allows_recall_expansion(kind: MemoryGraphEdgeKind) -> bool {
    matches!(
        kind,
        MemoryGraphEdgeKind::Supports
            | MemoryGraphEdgeKind::Supersedes
            | MemoryGraphEdgeKind::DerivedFrom
            | MemoryGraphEdgeKind::RelationshipBoundary
    )
}
