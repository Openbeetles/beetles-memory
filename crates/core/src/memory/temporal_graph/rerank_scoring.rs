use std::collections::BTreeSet;

use super::builder::TemporalMemoryGraphBuildReport;
use super::rerank::{
    graph_facet_authority_score, graph_facet_diversity_score, graph_facet_evidence_groups,
    graph_facet_exact_score, graph_facet_expanded_score, graph_facet_temporal_score,
    GraphFacetPropagationContext, GraphRecallCandidateScore,
};
use super::{
    canonical_recall_evidence_group, EvidenceBacklink, MemoryGraphEdge, MemoryGraphEdgeKind,
    MemoryGraphNode, MemoryGraphNodeKind,
};
use crate::util::{collect_retrieval_terms, normalize_retrieval_text};

pub(super) fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

pub(super) fn graph_recall_candidate_score_with_facets(
    query: &str,
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
    facet_context: &GraphFacetPropagationContext,
) -> GraphRecallCandidateScore {
    let node = graph.nodes.iter().find(|node| node.node_id == node_id);
    let connected_edges = graph
        .edges
        .iter()
        .filter(|edge| edge.from_node_id == node_id || edge.to_node_id == node_id)
        .collect::<Vec<_>>();
    let observed_rank = connected_edges
        .iter()
        .map(|edge| edge.validity.observed_at)
        .max()
        .or_else(|| {
            node.and_then(|node| {
                node.evidence_refs
                    .iter()
                    .filter_map(|evidence_ref| {
                        graph
                            .backlinks
                            .iter()
                            .find(|backlink| backlink.source_id == *evidence_ref)
                            .map(|_| 1)
                    })
                    .max()
            })
        })
        .unwrap_or(0);
    let lexical_score = lexical_graph_score(query, node);
    let graph_neighborhood_score = (connected_edges.len() as u32).saturating_mul(100);
    let temporal_validity_score = observed_rank.min(10_000) as u32;
    let entity_alias_score = graph_entity_alias_score(query, node);
    let temporal_anchor_score = graph_temporal_anchor_score(query, node);
    let session_alias_score = graph_session_alias_score(query, node);
    let temporal_reasoning_score = graph_temporal_reasoning_score(node_id, graph);
    let evidence_quality_score = node
        .map(|node| node.evidence_refs.len() as u32)
        .unwrap_or(0)
        .saturating_mul(100)
        .saturating_add(
            node.map(|node| {
                node.evidence_refs
                    .iter()
                    .filter(|evidence_ref| {
                        graph.backlinks.iter().any(|backlink| {
                            backlink.source_id == **evidence_ref && !backlink.fingerprint.is_empty()
                        })
                    })
                    .count() as u32
            })
            .unwrap_or(0)
            .saturating_mul(100),
        );
    let multi_evidence_coverage_score = node
        .map(|node| graph_multi_evidence_coverage_score(graph_evidence_group_count(node)))
        .unwrap_or(0);
    let source_authority_score = node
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
    let facet_exact_score = graph_facet_exact_score(node_id, graph, facet_context);
    let facet_expanded_score = graph_facet_expanded_score(node_id, graph, facet_context);
    let facet_groups = graph_facet_evidence_groups(node_id, graph, facet_context);
    let facet_authority_score = graph_facet_authority_score(
        node_id,
        graph,
        facet_context,
        source_authority_score,
        !facet_groups.is_empty(),
    );
    let facet_diversity_score = graph_facet_diversity_score(&facet_groups, facet_context);
    let facet_temporal_score = graph_facet_temporal_score(node_id, graph, facet_context);
    let privacy_profile_eligibility_score = if node
        .map(|node| node.validate_contract().accepted)
        .unwrap_or(false)
    {
        100
    } else {
        0
    };
    let supersedes_bonus =
        if graph.edges.iter().any(|edge| {
            edge.kind == MemoryGraphEdgeKind::Supersedes && edge.from_node_id == node_id
        }) {
            1_000
        } else {
            0
        };
    let stale_superseded_penalty = if graph_node_is_superseded(node_id, graph) {
        10_000
    } else {
        0
    };
    let facet_stale_penalty =
        if !facet_context.is_empty() && graph_node_is_superseded(node_id, graph) {
            2_500
        } else {
            0
        };
    let total_score = lexical_score
        .saturating_add(entity_alias_score)
        .saturating_add(temporal_anchor_score)
        .saturating_add(session_alias_score)
        .saturating_add(graph_neighborhood_score)
        .saturating_add(temporal_validity_score)
        .saturating_add(temporal_reasoning_score)
        .saturating_add(evidence_quality_score)
        .saturating_add(multi_evidence_coverage_score)
        .saturating_add(source_authority_score)
        .saturating_add(facet_exact_score)
        .saturating_add(facet_expanded_score)
        .saturating_add(facet_authority_score)
        .saturating_add(facet_diversity_score)
        .saturating_add(facet_temporal_score)
        .saturating_add(privacy_profile_eligibility_score)
        .saturating_add(supersedes_bonus)
        .saturating_sub(facet_stale_penalty)
        .saturating_sub(stale_superseded_penalty);

    GraphRecallCandidateScore {
        candidate_id: node_id.to_string(),
        lexical_score,
        entity_alias_score,
        temporal_anchor_score,
        session_alias_score,
        graph_neighborhood_score,
        temporal_validity_score,
        temporal_reasoning_score,
        evidence_quality_score,
        multi_evidence_coverage_score,
        source_authority_score,
        facet_exact_score,
        facet_expanded_score,
        facet_authority_score,
        facet_diversity_score,
        facet_temporal_score,
        facet_stale_penalty,
        privacy_profile_eligibility_score,
        stale_superseded_penalty,
        total_score,
    }
}

pub(super) fn lexical_graph_score(query: &str, node: Option<&MemoryGraphNode>) -> u32 {
    let Some(node) = node else {
        return 0;
    };
    let haystack = graph_node_retrieval_text(node);
    let normalized = normalize_retrieval_text(query);
    if normalized.chars().count() == 1 && normalized.chars().next().is_some_and(crate::util::is_cjk)
    {
        return if haystack.contains(&normalized) {
            25
        } else {
            0
        };
    }
    collect_retrieval_terms(query, 2, 32, &[2, 3])
        .into_iter()
        .filter(|term| haystack.contains(term))
        .count() as u32
        * 25
}

pub(super) fn graph_node_retrieval_text(node: &MemoryGraphNode) -> String {
    let mut parts = vec![node.node_id.as_str(), node.label.as_str()];
    parts.extend(node.evidence_refs.iter().map(String::as_str));
    let normalized = normalize_retrieval_text(&parts.join(" "));
    let compact = normalized.replace(' ', "");
    if compact.is_empty() {
        normalized
    } else {
        format!("{normalized} {compact}")
    }
}

pub(super) fn graph_entity_alias_score(query: &str, node: Option<&MemoryGraphNode>) -> u32 {
    let Some(node) = node else {
        return 0;
    };
    let haystack = graph_node_retrieval_text(node);
    collect_retrieval_terms(query, 2, 32, &[2, 3])
        .into_iter()
        .filter(|term| !graph_anchor_is_noise(term))
        .filter(|term| !graph_anchor_is_temporal(term))
        .filter(|term| haystack.contains(term))
        .fold(0u32, |score, term| {
            score.saturating_add(if term.len() >= 4 { 80 } else { 40 })
        })
        .min(400)
}

pub(super) fn graph_temporal_anchor_score(query: &str, node: Option<&MemoryGraphNode>) -> u32 {
    let Some(node) = node else {
        return 0;
    };
    let haystack = graph_node_retrieval_text(node);
    collect_retrieval_terms(query, 2, 32, &[2, 3])
        .into_iter()
        .filter(|term| graph_anchor_is_temporal(term))
        .filter(|term| haystack.contains(term))
        .fold(0u32, |score, term| {
            score.saturating_add(if term.len() >= 4 { 120 } else { 45 })
        })
        .min(360)
}

pub(super) fn graph_session_alias_score(query: &str, node: Option<&MemoryGraphNode>) -> u32 {
    let Some(node) = node else {
        return 0;
    };
    let haystack = graph_node_retrieval_text(node);
    let normalized_query = normalize_retrieval_text(query);
    let compact_query = normalized_query.replace(' ', "");
    let mut score = 0u32;
    for term in collect_retrieval_terms(query, 2, 32, &[2, 3]) {
        if (term.starts_with("session") || term.starts_with('d')) && haystack.contains(&term) {
            score = score.saturating_add(120);
        }
    }
    if !compact_query.is_empty() && haystack.contains(&compact_query) {
        score = score.saturating_add(160);
    }
    score.min(360)
}

pub(super) fn graph_temporal_reasoning_score(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
) -> u32 {
    graph
        .edges
        .iter()
        .filter(|edge| edge.from_node_id == node_id || edge.to_node_id == node_id)
        .map(|edge| {
            let mut score = edge.validity.observed_at.min(10_000) as u32 / 10;
            if edge.validity.valid_until.is_none() && edge.validity.superseded_by.is_none() {
                score = score.saturating_add(80);
            }
            if matches!(edge.kind, MemoryGraphEdgeKind::Supersedes) && edge.from_node_id == node_id
            {
                score = score.saturating_add(120);
            }
            score
        })
        .max()
        .unwrap_or(0)
}

pub(super) fn graph_evidence_group_count(node: &MemoryGraphNode) -> u32 {
    let mut groups: Vec<String> = Vec::new();
    for evidence_ref in &node.evidence_refs {
        let group = canonical_recall_evidence_group(evidence_ref);
        if !group.is_empty() && !groups.iter().any(|existing| existing == &group) {
            groups.push(group);
        }
    }
    groups.len() as u32
}

pub(super) fn graph_multi_evidence_coverage_score(group_count: u32) -> u32 {
    if group_count == 0 {
        0
    } else {
        120u32.saturating_add(group_count.saturating_sub(1).saturating_mul(40))
    }
}

pub(super) fn graph_anchor_is_temporal(term: &str) -> bool {
    let digits = term.chars().filter(|ch| ch.is_ascii_digit()).count();
    (term.len() == 4 && digits == 4 && ("1900"..="2100").contains(&term))
        || (term.len() == 2
            && digits == 2
            && term
                .parse::<u8>()
                .is_ok_and(|value| (1..=31).contains(&value)))
}

pub(super) fn graph_anchor_is_noise(term: &str) -> bool {
    matches!(
        term,
        "what"
            | "when"
            | "where"
            | "which"
            | "that"
            | "this"
            | "with"
            | "from"
            | "into"
            | "was"
            | "were"
            | "the"
            | "and"
            | "for"
            | "target"
            | "session"
            | "evidence"
            | "packet"
    )
}

pub(super) fn source_authority_score(source_kind: &str) -> u32 {
    match source_kind {
        "conversation_transcript"
        | "turn_ledger"
        | "archive"
        | "accepted_long_term_revision"
        | "procedural_memory"
        | "runtime_skill"
        | "explicit_sdk_write" => 100,
        other if other.trim().is_empty() => 0,
        _ => 50,
    }
}

pub(super) fn graph_node_rank(node_id: &str, graph: &TemporalMemoryGraphBuildReport) -> u64 {
    graph
        .edges
        .iter()
        .filter(|edge| edge.from_node_id == node_id || edge.to_node_id == node_id)
        .map(|edge| edge.validity.observed_at)
        .max()
        .unwrap_or(0)
}

pub(super) fn graph_node_is_superseded(
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
) -> bool {
    let graph_observed_at = graph_reference_observed_at(graph);
    graph.edges.iter().any(|edge| {
        let touches_node = edge.from_node_id == node_id || edge.to_node_id == node_id;
        (edge.kind == MemoryGraphEdgeKind::Supersedes && edge.to_node_id == node_id)
            || (touches_node
                && edge
                    .validity
                    .superseded_by
                    .as_deref()
                    .is_some_and(|superseded_by| {
                        !superseded_by.trim().is_empty() && superseded_by != node_id
                    }))
            || (touches_node
                && edge
                    .validity
                    .valid_until
                    .is_some_and(|valid_until| valid_until < graph_observed_at))
    })
}

pub(super) fn graph_reference_observed_at(graph: &TemporalMemoryGraphBuildReport) -> u64 {
    graph
        .edges
        .iter()
        .map(|edge| edge.validity.observed_at)
        .max()
        .unwrap_or(0)
}

pub(super) fn estimate_compact_graph_budget_bytes(
    nodes: &[MemoryGraphNode],
    edges: &[MemoryGraphEdge],
    backlinks: &[EvidenceBacklink],
) -> u64 {
    let node_bytes = nodes
        .iter()
        .map(|node| {
            node.node_id.len()
                + node.label.len()
                + node.evidence_refs.iter().map(String::len).sum::<usize>()
        })
        .sum::<usize>();
    let edge_bytes = edges
        .iter()
        .map(|edge| edge.edge_id.len() + edge.from_node_id.len() + edge.to_node_id.len())
        .sum::<usize>();
    let backlink_bytes = backlinks
        .iter()
        .map(|backlink| {
            backlink.source_kind.len() + backlink.source_id.len() + backlink.fingerprint.len()
        })
        .sum::<usize>();
    (node_bytes + edge_bytes + backlink_bytes) as u64
}

#[cfg(test)]
mod single_char_graph_tests {
    use super::*;

    #[test]
    fn lexical_graph_score_handles_single_char_cjk_without_ascii_pollution() {
        let node = MemoryGraphNode {
            node_id: "node:tea".into(),
            kind: MemoryGraphNodeKind::Concept,
            label: "杭州龙井茶偏好".into(),
            evidence_refs: vec!["ref:1".into()],
        };
        assert_eq!(lexical_graph_score("茶", Some(&node)), 25);
        assert_eq!(lexical_graph_score("猫", Some(&node)), 0);
        assert_eq!(lexical_graph_score("a", Some(&node)), 0);
    }
}
