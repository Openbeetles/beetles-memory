#![allow(unused_imports)]
use super::*;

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

pub(super) fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

pub(super) fn graph_recall_candidate_score(
    query: &str,
    node_id: &str,
    graph: &TemporalMemoryGraphBuildReport,
) -> GraphRecallCandidateScore {
    graph_recall_candidate_score_with_facets(
        query,
        node_id,
        graph,
        &GraphFacetPropagationContext::default(),
    )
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

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProceduralEvolutionGateReport {
    pub passed: bool,
    pub active_records: usize,
    pub requires_runtime_write_governance: bool,
    pub executor_authorized: bool,
    pub blocked_reasons: Vec<String>,
    pub contract_only_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProceduralMemoryPromotionPolicy {
    pub min_quality_score: u8,
    pub min_evidence_refs: usize,
    pub require_repeated_evidence: bool,
}

impl Default for ProceduralMemoryPromotionPolicy {
    fn default() -> Self {
        Self {
            min_quality_score: 70,
            min_evidence_refs: 2,
            require_repeated_evidence: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProceduralMemoryPromotionInput {
    pub task_id: String,
    pub learning_id: String,
    pub learning_digest: String,
    pub trigger: String,
    pub procedure: String,
    pub constraints: Vec<String>,
    pub failure_modes: Vec<String>,
    pub counterfactual_fix: String,
    pub evidence_refs: Vec<String>,
    pub quality_score: u8,
    pub repeated_evidence_count: usize,
    pub capability_affinity: Vec<String>,
    pub privacy_class: MemoryPrivacyClass,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProceduralMemoryPromotionReport {
    pub promoted: bool,
    pub record: Option<ProceduralMemoryRecordV2>,
    pub genome: ProcedureGenome,
    pub task_experience: TaskExperienceToProcedure,
    pub evolution: SkillEvolutionReport,
    pub gate: ProceduralEvolutionGateReport,
    pub blocked_reasons: Vec<String>,
}

pub fn promote_task_experience_to_procedure(
    input: ProceduralMemoryPromotionInput,
    policy: ProceduralMemoryPromotionPolicy,
) -> ProceduralMemoryPromotionReport {
    let mut blocked_reasons = Vec::new();
    if input.evidence_refs.len() < policy.min_evidence_refs {
        blocked_reasons.push("procedural_evidence_below_threshold".to_string());
    }
    if policy.require_repeated_evidence && input.repeated_evidence_count < policy.min_evidence_refs
    {
        blocked_reasons.push("procedural_repeated_evidence_below_threshold".to_string());
    }
    if input.quality_score < policy.min_quality_score {
        blocked_reasons.push("procedural_quality_below_threshold".to_string());
    }
    if input.failure_modes.is_empty() {
        blocked_reasons.push("procedural_failure_modes_empty".to_string());
    }
    if !(RuntimeSkillCreationRef::TaskLearningPromotion {
        learning_id: input.learning_id.clone(),
        learning_digest: input.learning_digest.clone(),
    })
    .validate_contract()
    {
        blocked_reasons.push("procedural_learning_authority_invalid".to_string());
    }

    let genome = ProcedureGenome {
        goal: input.trigger.clone(),
        prerequisites: input.constraints.clone(),
        steps: vec![input.procedure.clone()],
        forbidden_zones: input.constraints.clone(),
        failure_review: input.failure_modes.clone(),
        revision_sources: input.evidence_refs.clone(),
    };
    let proposal_id = format!("procedure:{}", input.task_id);
    let task_experience = TaskExperienceToProcedure {
        task_id: input.task_id.clone(),
        proposal_id: proposal_id.clone(),
        evidence_refs: input.evidence_refs.clone(),
        submitted_to_runtime_write: blocked_reasons.is_empty(),
    };
    let record = blocked_reasons
        .is_empty()
        .then(|| ProceduralMemoryRecordV2 {
            trigger: input.trigger,
            procedure: input.procedure,
            constraints: input.constraints,
            failure_modes: input.failure_modes,
            counterfactual_fix: input.counterfactual_fix,
            evidence_refs: input.evidence_refs,
            quality_score: input.quality_score,
            lineage: vec![input.task_id],
            capability_affinity: input.capability_affinity,
            projection_policy: "method_hint_only".to_string(),
        });
    let evolution = if record.is_some() {
        SkillEvolutionReport {
            added: vec![proposal_id],
            reasons: vec!["promotion_policy_passed".to_string()],
            ..SkillEvolutionReport::default()
        }
    } else {
        SkillEvolutionReport {
            rejected: vec![proposal_id],
            reasons: blocked_reasons.clone(),
            ..SkillEvolutionReport::default()
        }
    };
    let gate = build_procedural_evolution_gate_report(
        record.iter().cloned().collect(),
        genome.clone(),
        evolution.clone(),
    );

    ProceduralMemoryPromotionReport {
        promoted: record.is_some(),
        record,
        genome,
        task_experience,
        evolution,
        gate,
        blocked_reasons,
    }
}

pub fn build_procedural_evolution_gate_report(
    records: Vec<ProceduralMemoryRecordV2>,
    genome: ProcedureGenome,
    evolution: SkillEvolutionReport,
) -> ProceduralEvolutionGateReport {
    let mut blocked_reasons = Vec::new();
    for record in &records {
        if record.evidence_refs.is_empty() {
            blocked_reasons.push("procedural_record_evidence_missing".to_string());
        }
        if record.quality_score < 50 {
            blocked_reasons.push("procedural_record_quality_below_threshold".to_string());
        }
    }
    if genome.steps.is_empty() {
        blocked_reasons.push("procedure_genome_steps_empty".to_string());
    }
    if evolution.reasons.is_empty() {
        blocked_reasons.push("skill_evolution_reason_missing".to_string());
    }

    ProceduralEvolutionGateReport {
        passed: blocked_reasons.is_empty(),
        active_records: records.len(),
        requires_runtime_write_governance: true,
        executor_authorized: false,
        blocked_reasons,
        contract_only_capabilities: vec![
            "automatic_procedure_merge_apply".to_string(),
            "procedure_supersede_mutation_apply".to_string(),
        ],
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryAutopilotGateReport {
    pub passed: bool,
    pub profile: Option<ProfileId>,
    pub planned_jobs: usize,
    pub deferred_jobs: usize,
    pub hygiene_changes: usize,
    pub mutation_requires_write_governance: bool,
    pub blocked_reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryAutopilotInput {
    pub profile: ProfileId,
    pub pressure: String,
    pub recovery_safe_mode: bool,
    pub pending_stale_items: usize,
    pub pending_conflicts: usize,
    pub privacy_risk_count: usize,
}

pub fn plan_memory_autopilot_for_profile(input: MemoryAutopilotInput) -> MemoryAutopilotPlan {
    let constrained = matches!(
        input.profile,
        ProfileId::EspEmbeddedSdk | ProfileId::EspStandaloneMemory
    ) || input.recovery_safe_mode
        || input.pressure == "critical";
    let mut jobs = vec!["compact_hygiene_scan".to_string()];
    let mut deferred_jobs = Vec::new();
    if input.pending_stale_items > 0 && !constrained {
        jobs.push("stale_memory_review".to_string());
    } else if input.pending_stale_items > 0 {
        deferred_jobs.push("stale_memory_review".to_string());
    }
    if input.pending_conflicts > 0 && !constrained {
        jobs.push("deep_consolidation".to_string());
    } else if input.pending_conflicts > 0 {
        deferred_jobs.push("deep_consolidation".to_string());
    }
    if input.privacy_risk_count > 0 {
        deferred_jobs.push("privacy_risk_review".to_string());
    }
    MemoryAutopilotPlan {
        profile: input.profile,
        jobs,
        deferred_jobs,
        mutation_policy: "proposal_only".to_string(),
    }
}

pub fn build_memory_autopilot_gate_report(
    plan: MemoryAutopilotPlan,
    hygiene_diff: MemoryHygieneDiff,
    lifecycle_event_written: bool,
) -> MemoryAutopilotGateReport {
    let mut blocked_reasons = Vec::new();
    let mutation_requires_write_governance = plan.mutation_policy == "proposal_only"
        || plan.mutation_policy == "write_governance_required";
    if !mutation_requires_write_governance {
        blocked_reasons.push("autopilot_mutation_policy_not_governed".to_string());
    }
    if !lifecycle_event_written {
        blocked_reasons.push("autopilot_lifecycle_event_missing".to_string());
    }
    let hygiene_changes = hygiene_diff.deduplicated.len()
        + hygiene_diff.merged.len()
        + hygiene_diff.stale.len()
        + hygiene_diff.conflicts.len()
        + hygiene_diff.privacy_risks.len();

    MemoryAutopilotGateReport {
        passed: blocked_reasons.is_empty(),
        profile: Some(plan.profile),
        planned_jobs: plan.jobs.len(),
        deferred_jobs: plan.deferred_jobs.len(),
        hygiene_changes,
        mutation_requires_write_governance,
        blocked_reasons,
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrivacyVaultGateReport {
    pub passed: bool,
    pub raw_private_leakage_blocked: bool,
    pub encrypted_envelope_present: bool,
    pub preflight_passed: bool,
    pub blocked_reasons: Vec<String>,
}

pub fn build_privacy_vault_gate_report(
    manifest: VaultManifest,
    envelope: EncryptedSnapshotEnvelope,
    redaction: PrivateMaterialRedactionReport,
    preflight: VaultMigrationPreflight,
) -> PrivacyVaultGateReport {
    let mut blocked_reasons = Vec::new();
    if manifest.snapshot_fingerprint != envelope.snapshot_fingerprint {
        blocked_reasons.push("vault_snapshot_fingerprint_mismatch".to_string());
    }
    let encrypted_envelope_present = !envelope.envelope_id.is_empty()
        && !envelope.cipher.is_empty()
        && !envelope.key_ref.is_empty();
    if !encrypted_envelope_present {
        blocked_reasons.push("vault_encrypted_envelope_missing".to_string());
    }
    let raw_private_leakage_blocked = redaction.raw_private_leak_count == 0;
    if !raw_private_leakage_blocked {
        blocked_reasons.push("vault_raw_private_leakage_detected".to_string());
    }
    if !preflight.passed {
        blocked_reasons.push("vault_migration_preflight_failed".to_string());
    }

    PrivacyVaultGateReport {
        passed: blocked_reasons.is_empty(),
        raw_private_leakage_blocked,
        encrypted_envelope_present,
        preflight_passed: preflight.passed,
        blocked_reasons,
    }
}

pub fn build_vault_migration_preflight(
    manifest: VaultManifest,
    target_profile: ProfileId,
    redaction: PrivateMaterialRedactionReport,
    source_schema_id: impl AsRef<str>,
    target_schema_id: impl AsRef<str>,
) -> VaultMigrationPreflight {
    let schema_allowed = source_schema_id.as_ref() == target_schema_id.as_ref();
    let capability_allowed = !matches!(target_profile, ProfileId::EspEmbeddedSdk);
    let privacy_allowed = redaction.raw_private_leak_count == 0;
    let lineage_allowed = !manifest.snapshot_fingerprint.is_empty()
        && !manifest.event_fingerprint.is_empty()
        && !manifest.privacy_policy_fingerprint.is_empty();
    VaultMigrationPreflight {
        source_profile: manifest.profile,
        target_profile,
        snapshot_fingerprint: manifest.snapshot_fingerprint,
        event_fingerprint: manifest.event_fingerprint,
        privacy_policy_fingerprint: manifest.privacy_policy_fingerprint,
        source_schema_id: source_schema_id.as_ref().to_string(),
        target_schema_id: target_schema_id.as_ref().to_string(),
        schema_allowed,
        capability_allowed,
        privacy_allowed,
        lineage_allowed,
        passed: schema_allowed && capability_allowed && privacy_allowed && lineage_allowed,
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EdgeMemoryApplianceGateReport {
    pub passed: bool,
    pub profile: Option<ProfileId>,
    pub compact_graph_items: usize,
    pub memory_budget_bytes: u64,
    pub heavy_feature_violations: Vec<String>,
    pub recovery_fixture_count: usize,
}

pub fn compile_edge_memory_budget_report(
    profile: ProfileId,
    binary_size_bytes: u64,
    heap_bytes: u64,
    stack_bytes: u64,
    store_size_bytes: u64,
    projection_size_chars: usize,
) -> EdgeMemoryBudgetReport {
    EdgeMemoryBudgetReport {
        profile,
        binary_size_bytes,
        heap_bytes,
        stack_bytes,
        store_size_bytes,
        projection_size_chars,
    }
}

pub fn build_edge_memory_appliance_gate_report(
    compact_soul: CompactSoulProfile,
    compact_graph: CompactGraphIndex,
    budget: EdgeMemoryBudgetReport,
    recovery_fixtures: Vec<EdgeRecoveryFixture>,
    compiled_heavy_features: Vec<String>,
) -> EdgeMemoryApplianceGateReport {
    let mut heavy_feature_violations = Vec::new();
    if matches!(
        budget.profile,
        ProfileId::EspStandaloneMemory | ProfileId::EspEmbeddedSdk
    ) {
        for feature in compiled_heavy_features {
            if matches!(
                feature.as_str(),
                "sqlite" | "heavy_embedding" | "full_replay" | "mcp_server"
            ) {
                heavy_feature_violations.push(feature);
            }
        }
    }
    if compact_soul.self_core.trim().is_empty() {
        heavy_feature_violations.push("compact_soul_profile_empty".to_string());
    }
    if compact_graph.memory_budget_bytes > budget.store_size_bytes {
        heavy_feature_violations.push("compact_graph_exceeds_store_budget".to_string());
    }

    EdgeMemoryApplianceGateReport {
        passed: heavy_feature_violations.is_empty() && !recovery_fixtures.is_empty(),
        profile: Some(budget.profile),
        compact_graph_items: compact_graph.node_ids.len() + compact_graph.edge_ids.len(),
        memory_budget_bytes: budget.store_size_bytes,
        heavy_feature_violations,
        recovery_fixture_count: recovery_fixtures.len(),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkbenchGateReport {
    pub passed: bool,
    pub surfaces: usize,
    pub private_raw_surface_count: usize,
    pub missing_report_apis: usize,
}

pub fn build_workbench_gate_report(api_map: WorkbenchApiMap) -> WorkbenchGateReport {
    let private_raw_surface_count = api_map
        .surfaces
        .iter()
        .filter(|surface| surface.private_raw_allowed)
        .count();
    let missing_surface_apis = api_map
        .surfaces
        .iter()
        .filter(|surface| surface.report_api.trim().is_empty())
        .count();
    let missing_report_apis = api_map.missing_report_apis.len() + missing_surface_apis;
    WorkbenchGateReport {
        passed: private_raw_surface_count == 0 && missing_report_apis == 0,
        surfaces: api_map.surfaces.len(),
        private_raw_surface_count,
        missing_report_apis,
    }
}

pub(super) fn validate_nonempty(
    value: &str,
    reason: &'static str,
) -> Option<NextGenContractValidation> {
    value.trim().is_empty().then(|| rejected(reason))
}

pub(super) fn validate_vec<T>(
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

pub(super) fn accepted() -> NextGenContractValidation {
    NextGenContractValidation {
        accepted: true,
        reason: "accepted".to_string(),
    }
}

pub(super) fn rejected(reason: &'static str) -> NextGenContractValidation {
    NextGenContractValidation {
        accepted: false,
        reason: reason.to_string(),
    }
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
