#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

pub(super) fn record_facet_posting_owner_score<K: Ord>(
    scores: &mut BTreeMap<K, (u32, u32)>,
    key: K,
    posting_len: usize,
) {
    let weight = (10_000_usize / posting_len.max(1)).max(1) as u32;
    let entry = scores.entry(key).or_insert((0, 0));
    entry.0 = entry.0.saturating_add(1);
    entry.1 = entry.1.saturating_add(weight);
}

pub(super) fn facet_long_term_join_cap(max_validity_joins: usize) -> usize {
    if max_validity_joins <= 3 {
        return max_validity_joins;
    }
    let graph_reserved = (max_validity_joins / 8).max(2);
    let projection_reserved = (max_validity_joins / 8).max(1);
    let total_reserved = graph_reserved
        .saturating_add(projection_reserved)
        .min(max_validity_joins - 1);
    max_validity_joins.saturating_sub(total_reserved)
}

pub(super) fn projection_subject_long_term_join_cap(max_validity_joins: usize) -> usize {
    if max_validity_joins <= 2 {
        return max_validity_joins;
    }
    let graph_reserved = (max_validity_joins / 8).max(2).min(max_validity_joins - 1);
    max_validity_joins.saturating_sub(graph_reserved)
}

pub(super) fn rank_facet_owner_keys<K: Ord>(scores: BTreeMap<K, (u32, u32)>) -> Vec<K> {
    let mut ranked = scores.into_iter().collect::<Vec<_>>();
    ranked.sort_by(|(left_key, left_score), (right_key, right_score)| {
        right_score
            .0
            .cmp(&left_score.0)
            .then_with(|| right_score.1.cmp(&left_score.1))
            .then_with(|| left_key.cmp(right_key))
    });
    ranked.into_iter().map(|(key, _)| key).collect()
}

pub(super) fn project_persistent_graph_to_owner_candidates(
    closure: &LoadedMemoryGraphClosure,
) -> Option<TemporalMemoryGraphBuildReport> {
    if closure.nodes.is_empty() {
        return None;
    }
    let memberships = closure
        .node_memberships
        .iter()
        .map(|membership| (membership.node_id.as_str(), membership))
        .collect::<BTreeMap<_, _>>();
    let mut source_nodes = closure.nodes.clone();
    source_nodes.sort_by(|left, right| left.node_id.cmp(&right.node_id));
    let mut node_projection = BTreeMap::<String, String>::new();
    let mut projected_nodes = BTreeMap::<String, MemoryGraphNode>::new();
    for node in source_nodes {
        let membership = memberships
            .get(node.node_id.as_str())
            .expect("validated graph node membership");
        let candidate_id = governed_memory_recall_candidate_id(&membership.owner_ref);
        node_projection.insert(node.node_id.clone(), candidate_id.clone());
        projected_nodes
            .entry(candidate_id.clone())
            .and_modify(|projected| {
                projected.evidence_refs.extend(node.evidence_refs.clone());
                projected.evidence_refs.sort();
                projected.evidence_refs.dedup();
            })
            .or_insert_with(|| MemoryGraphNode {
                node_id: candidate_id,
                kind: node.kind,
                label: node.label,
                evidence_refs: node.evidence_refs,
            });
    }

    let mut projected_edges = Vec::new();
    for edge in &closure.edges {
        let Some(from_node_id) = node_projection.get(&edge.from_node_id).cloned() else {
            continue;
        };
        let Some(to_node_id) = node_projection.get(&edge.to_node_id).cloned() else {
            continue;
        };
        if from_node_id == to_node_id {
            let projected = projected_nodes
                .get_mut(&from_node_id)
                .expect("projected graph owner node");
            projected.evidence_refs.extend(edge.evidence_refs.clone());
            projected.evidence_refs.sort();
            projected.evidence_refs.dedup();
        } else {
            projected_edges.push(MemoryGraphEdge {
                edge_id: edge.edge_id.clone(),
                kind: edge.kind,
                from_node_id,
                to_node_id,
                validity: edge.validity.clone(),
                evidence_refs: edge.evidence_refs.clone(),
            });
        }
    }
    projected_edges.sort_by(|left, right| left.edge_id.cmp(&right.edge_id));
    Some(build_temporal_memory_graph_from_parts(
        projected_nodes.into_values().collect(),
        projected_edges,
        closure.backlinks.clone(),
    ))
}

pub(super) struct GraphClosureRewritePlan {
    pub(super) mutations: Vec<StoreMutation>,
    pub(super) manifest_generation: Option<u64>,
    pub(super) graph_revision: Option<String>,
    pub(super) scope_digest: String,
    pub(super) removed_node_count: usize,
    pub(super) removed_edge_count: usize,
    pub(super) removed_backlink_count: usize,
    pub(super) retained_shared_backlink_count: usize,
}

#[derive(Clone, Copy)]
pub(super) struct GraphClosureLoadLimits {
    pub(super) max_nodes: usize,
    pub(super) max_edges: usize,
    pub(super) max_backlinks: usize,
}

pub(crate) struct RuntimeKnownJsonDoc {
    pub(super) key: String,
    pub(super) value: serde_json::Value,
}

pub(crate) trait RuntimeKnownJsonRead {
    fn read_known_json_docs(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<RuntimeKnownJsonDoc>>;
}

impl RuntimeKnownJsonRead for StorePlatform {
    fn read_known_json_docs(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<RuntimeKnownJsonDoc>> {
        Ok(self
            .read_json_docs_by_keys(namespace, keys)?
            .into_iter()
            .map(|doc| RuntimeKnownJsonDoc {
                key: doc.key,
                value: doc.value,
            })
            .collect())
    }
}

impl RuntimeKnownJsonRead for RecallReadView {
    fn read_known_json_docs(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<RuntimeKnownJsonDoc>> {
        Ok(self
            .json_docs_by_keys(namespace, keys)?
            .into_iter()
            .map(|doc| RuntimeKnownJsonDoc {
                key: doc.key,
                value: doc.value,
            })
            .collect())
    }
}

pub(super) fn read_memory_graph_scope_manifest(
    store: &dyn RuntimeKnownJsonRead,
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> std::result::Result<Option<MemoryGraphScopeManifest>, Vec<String>> {
    let key = memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id);
    let docs = store
        .read_known_json_docs(MEMORY_GRAPH_MANIFEST_NAMESPACE, std::slice::from_ref(&key))
        .map_err(|_| vec!["memory_graph_manifest_read_failed".to_string()])?;
    let Some(doc) = docs.into_iter().next() else {
        return Ok(None);
    };
    if doc.key != key {
        return Err(vec!["memory_graph_manifest_address_drift".to_string()]);
    }
    let manifest = serde_json::from_value::<MemoryGraphScopeManifest>(doc.value)
        .map_err(|_| vec!["memory_graph_manifest_decode_failed".to_string()])?;
    let validation = validate_memory_graph_scope_manifest(&manifest);
    if validation.verified {
        Ok(Some(manifest))
    } else {
        Err(validation.failures)
    }
}

pub(super) fn load_memory_graph_closure(
    store: &dyn RuntimeKnownJsonRead,
    manifest: &MemoryGraphScopeManifest,
    selected_index_refs: &[MemoryGraphDependencyRef],
    limits: Option<GraphClosureLoadLimits>,
) -> std::result::Result<LoadedMemoryGraphClosure, Vec<String>> {
    let mut failures = validate_memory_graph_scope_manifest(manifest).failures;
    let manifest_index_refs = manifest
        .recall_indexes
        .iter()
        .map(|dependency| (dependency.storage_key.as_str(), dependency))
        .collect::<BTreeMap<_, _>>();
    for dependency in selected_index_refs {
        if manifest_index_refs
            .get(dependency.storage_key.as_str())
            .is_none_or(|expected| expected.dependency_digest != dependency.dependency_digest)
        {
            failures.push("memory_graph_index_manifest_dependency_drift".to_string());
        }
    }
    let index_keys = selected_index_refs
        .iter()
        .map(|dependency| dependency.storage_key.clone())
        .collect::<Vec<_>>();
    let indexes = read_required_graph_docs::<MemoryGraphRecallIndexDoc>(
        store,
        MEMORY_GRAPH_INDEX_NAMESPACE,
        &index_keys,
        "memory_graph_index",
        &mut failures,
    );

    let full_closure = selected_index_refs.len() == manifest.recall_indexes.len()
        && selected_index_refs
            .iter()
            .all(|dependency| manifest_index_refs.contains_key(dependency.storage_key.as_str()));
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
                .flat_map(|index| index.node_memberships.iter().cloned())
                .collect::<Vec<_>>(),
            indexes
                .iter()
                .flat_map(|index| index.edge_memberships.iter().cloned())
                .collect::<Vec<_>>(),
            indexes
                .iter()
                .flat_map(|index| index.backlink_memberships.iter().cloned())
                .collect::<Vec<_>>(),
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

    let node_membership_keys = node_refs
        .iter()
        .map(|dependency| dependency.storage_key.clone())
        .collect::<Vec<_>>();
    let edge_membership_keys = edge_refs
        .iter()
        .map(|dependency| dependency.storage_key.clone())
        .collect::<Vec<_>>();
    let backlink_membership_keys = backlink_refs
        .iter()
        .map(|dependency| dependency.storage_key.clone())
        .collect::<Vec<_>>();
    let node_memberships = read_required_graph_docs::<MemoryGraphNodeMembership>(
        store,
        MEMORY_GRAPH_NODE_MEMBERSHIP_NAMESPACE,
        &node_membership_keys,
        "memory_graph_node_membership",
        &mut failures,
    );
    let edge_memberships = read_required_graph_docs::<MemoryGraphEdgeMembership>(
        store,
        MEMORY_GRAPH_EDGE_MEMBERSHIP_NAMESPACE,
        &edge_membership_keys,
        "memory_graph_edge_membership",
        &mut failures,
    );
    let backlink_memberships = read_required_graph_docs::<MemoryGraphBacklinkMembership>(
        store,
        MEMORY_GRAPH_BACKLINK_MEMBERSHIP_NAMESPACE,
        &backlink_membership_keys,
        "memory_graph_backlink_membership",
        &mut failures,
    );
    let node_keys = node_memberships
        .iter()
        .map(|membership| membership.document_key.clone())
        .collect::<Vec<_>>();
    let edge_keys = edge_memberships
        .iter()
        .map(|membership| membership.document_key.clone())
        .collect::<Vec<_>>();
    let backlink_keys = backlink_memberships
        .iter()
        .map(|membership| membership.document_key.clone())
        .collect::<Vec<_>>();
    let nodes = read_required_graph_docs::<MemoryGraphNode>(
        store,
        MEMORY_GRAPH_NODE_NAMESPACE,
        &node_keys,
        "memory_graph_node",
        &mut failures,
    );
    let edges = read_required_graph_docs::<MemoryGraphEdge>(
        store,
        MEMORY_GRAPH_EDGE_NAMESPACE,
        &edge_keys,
        "memory_graph_edge",
        &mut failures,
    );
    let backlinks = read_required_graph_docs::<EvidenceBacklink>(
        store,
        MEMORY_GRAPH_BACKLINK_NAMESPACE,
        &backlink_keys,
        "memory_graph_backlink",
        &mut failures,
    );
    let revisions = read_required_graph_docs::<MemoryGraphRevisionDoc>(
        store,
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

pub(super) fn read_required_graph_docs<T: DeserializeOwned>(
    store: &dyn RuntimeKnownJsonRead,
    namespace: &str,
    keys: &[String],
    failure_prefix: &str,
    failures: &mut Vec<String>,
) -> Vec<T> {
    let unique_keys = keys.iter().cloned().collect::<BTreeSet<_>>();
    let docs = match store.read_known_json_docs(namespace, keys) {
        Ok(docs) => docs,
        Err(_) => {
            failures.push(format!("{failure_prefix}_read_failed"));
            return Vec::new();
        }
    };
    if docs.len() != unique_keys.len() {
        failures.push(format!("{failure_prefix}_missing"));
    }
    docs.into_iter()
        .filter_map(|doc| match serde_json::from_value::<T>(doc.value) {
            Ok(value) => Some(value),
            Err(_) => {
                failures.push(format!("{failure_prefix}_decode_failed"));
                None
            }
        })
        .collect()
}

pub(super) fn validate_selected_graph_dependencies(
    selected: &[MemoryGraphDependencyRef],
    manifest: &[MemoryGraphDependencyRef],
    failure: &str,
    failures: &mut Vec<String>,
) {
    let manifest = manifest
        .iter()
        .map(|dependency| {
            (
                dependency.storage_key.as_str(),
                dependency.dependency_digest.as_str(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    if selected.iter().any(|dependency| {
        manifest.get(dependency.storage_key.as_str()).copied()
            != Some(dependency.dependency_digest.as_str())
    }) {
        failures.push(failure.to_string());
    }
}

pub(super) fn persistent_graph_integrity_incident(
    scope_digest: String,
    manifest_generation: Option<u64>,
    graph_revision: Option<String>,
    mut failures: Vec<String>,
) -> PersistentRecallGraphLoadReport {
    failures.sort();
    failures.dedup();
    let incident_token = memory_graph_integrity_incident_token(
        &scope_digest,
        manifest_generation,
        graph_revision.as_deref(),
        &failures,
    );
    PersistentRecallGraphLoadReport {
        graph: None,
        indexes: Vec::new(),
        index_failures: failures.clone(),
        failures,
        manifest_contract_verified: false,
        selected_dependency_chain_verified: false,
        full_scope_closure_verified: false,
        manifest_generation,
        graph_revision,
        scope_digest,
        maintenance_required: true,
        incident_token: Some(incident_token),
        read_path_mutation_delta: 0,
        matched_source_anchor_ids: Vec::new(),
        budget_deferred_source_anchor_count: 0,
        budget_deferred_source_anchor_ids: BTreeSet::new(),
        expanded_node_ids: Vec::new(),
        candidate_owner_refs: BTreeMap::new(),
    }
}

#[derive(Default)]
pub(super) struct PersistentRecallGraphLoadReport {
    pub(super) graph: Option<TemporalMemoryGraphBuildReport>,
    pub(super) indexes: Vec<MemoryGraphRecallIndexDoc>,
    pub(super) failures: Vec<String>,
    pub(super) index_failures: Vec<String>,
    pub(super) manifest_contract_verified: bool,
    pub(super) selected_dependency_chain_verified: bool,
    pub(super) full_scope_closure_verified: bool,
    pub(super) manifest_generation: Option<u64>,
    pub(super) graph_revision: Option<String>,
    pub(super) scope_digest: String,
    pub(super) maintenance_required: bool,
    pub(super) incident_token: Option<String>,
    pub(super) read_path_mutation_delta: usize,
    pub(super) matched_source_anchor_ids: Vec<String>,
    pub(super) budget_deferred_source_anchor_count: usize,
    pub(super) budget_deferred_source_anchor_ids: BTreeSet<String>,
    pub(super) expanded_node_ids: Vec<String>,
    pub(super) candidate_owner_refs: BTreeMap<String, GovernedMemoryOwnerRef>,
}

pub(super) fn build_recall_graph_report(
    query: &str,
    mut evidence: Vec<MemoryGraphEvidence>,
    graph_anchor_candidate_ids: &[String],
    persistent_graph: &PersistentRecallGraphLoadReport,
    expansion_budget: GraphRecallExpansionBudget,
    facet_context: &GraphFacetPropagationContext,
) -> RuntimeRecallGraphReport {
    let candidate_ids = retain_unique_recall_graph_evidence(&mut evidence);
    let graph = build_temporal_memory_graph_from_evidence(evidence);
    let mut index_report =
        build_memory_graph_index_report(persistent_graph, graph_anchor_candidate_ids);
    if let Some(persistent) = persistent_graph.graph.as_ref() {
        if graph_anchor_candidate_ids.iter().any(|candidate_id| {
            persistent
                .nodes
                .iter()
                .any(|node| node.node_id == *candidate_id)
        }) {
            let indexed_graph = if index_report.used {
                filter_temporal_graph_for_index(
                    persistent,
                    graph_anchor_candidate_ids,
                    &index_report.expanded_node_ids,
                )
            } else {
                persistent.clone()
            };
            record_index_graph_input_counts(&mut index_report, &indexed_graph);
            let empty_facet_context = GraphFacetPropagationContext::default();
            let indexed_facet_context = if index_report.used && !index_report.fallback_full_scan {
                facet_context
            } else {
                &empty_facet_context
            };
            let rerank = rerank_recall_with_temporal_graph_and_facets(
                query,
                graph_anchor_candidate_ids.to_vec(),
                &indexed_graph,
                expansion_budget,
                indexed_facet_context,
            );
            let mut gate = indexed_graph.gate.clone();
            gate.failures.extend(persistent_graph.failures.clone());
            gate.failures.sort();
            gate.failures.dedup();
            gate.high_confidence_projection_allowed =
                gate.high_confidence_projection_allowed && gate.failures.is_empty();
            return RuntimeRecallGraphReport {
                rerank,
                gate,
                candidate_evidence_ref_index: graph_candidate_evidence_ref_index(&indexed_graph),
                compact_graph: indexed_graph.compact_graph,
                index_report,
            };
        }
    }

    let rerank = rerank_recall_with_temporal_graph(query, candidate_ids, &graph, expansion_budget);
    if !index_report.maintenance_required {
        record_index_graph_input_counts(&mut index_report, &graph);
    }
    let candidate_evidence_ref_index = graph_candidate_evidence_ref_index(&graph);
    let mut gate = graph.gate;
    gate.high_confidence_projection_allowed = false;
    if !gate
        .failures
        .iter()
        .any(|failure| failure == "runtime_recall_graph_preview_not_persistent")
    {
        gate.failures
            .push("runtime_recall_graph_preview_not_persistent".to_string());
    }
    if persistent_graph.graph.is_some()
        && !gate
            .failures
            .iter()
            .any(|failure| failure == "persistent_recall_graph_source_anchor_missing")
    {
        gate.failures
            .push("persistent_recall_graph_source_anchor_missing".to_string());
    }
    gate.failures.extend(persistent_graph.failures.clone());
    gate.failures.sort();
    gate.failures.dedup();
    RuntimeRecallGraphReport {
        rerank,
        gate,
        candidate_evidence_ref_index,
        compact_graph: graph.compact_graph,
        index_report,
    }
}

pub(super) fn runtime_recall_graph_source_evidence(
    working: &crate::WorkingRecallInspection,
    now_secs: u64,
) -> Vec<MemoryGraphEvidence> {
    let mut evidence = Vec::new();
    append_recall_report_graph_evidence(&mut evidence, &working.shared_factual_report, now_secs);
    append_recall_report_graph_evidence(
        &mut evidence,
        &working.continuity_capsule_report,
        now_secs,
    );
    append_recall_report_graph_evidence(&mut evidence, &working.archive_recall_report, now_secs);
    append_recall_report_graph_evidence(&mut evidence, &working.runtime_skill_report, now_secs);
    if let Some(report) = working.task_recall_report.as_ref() {
        append_recall_report_graph_evidence(&mut evidence, report, now_secs);
    }
    evidence
}

pub(super) fn working_recall_candidate_owner_refs(
    working: &crate::WorkingRecallInspection,
) -> BTreeMap<String, GovernedMemoryOwnerRef> {
    let mut refs = BTreeMap::new();
    let reports = [
        &working.shared_factual_report,
        &working.continuity_capsule_report,
        &working.archive_recall_report,
        &working.runtime_skill_report,
    ];
    for candidate in reports
        .into_iter()
        .flat_map(|report| report.candidates.iter())
        .chain(
            working
                .task_recall_report
                .iter()
                .flat_map(|report| report.candidates.iter()),
        )
    {
        let Some(owner_ref) = candidate.owner_ref.as_ref() else {
            continue;
        };
        if matches!(
            owner_ref.owner_plane,
            GovernedMemoryOwnerPlane::LongTerm
                | GovernedMemoryOwnerPlane::EvidenceDocument
                | GovernedMemoryOwnerPlane::RuntimeSkill
        ) {
            refs.insert(candidate.candidate_id.clone(), owner_ref.clone());
        }
    }
    refs
}

pub(super) fn merged_candidate_owner_refs(
    source: &BTreeMap<String, GovernedMemoryOwnerRef>,
    facet: &BTreeMap<String, FacetRecallCandidate>,
) -> BTreeMap<String, GovernedMemoryOwnerRef> {
    let mut merged = source.clone();
    merged.extend(
        facet
            .iter()
            .map(|(candidate_id, candidate)| (candidate_id.clone(), candidate.owner_ref.clone())),
    );
    merged
}

pub(super) fn runtime_recall_graph_anchor_evidence(
    working: &crate::WorkingRecallInspection,
    now_secs: u64,
    limit: usize,
) -> Vec<MemoryGraphEvidence> {
    let mut evidence = runtime_recall_graph_source_evidence(working, now_secs);
    append_recall_report_graph_anchor_evidence(
        &mut evidence,
        &working.shared_factual_report,
        now_secs,
    );
    append_recall_report_graph_anchor_evidence(
        &mut evidence,
        &working.continuity_capsule_report,
        now_secs,
    );
    append_recall_report_graph_anchor_evidence(
        &mut evidence,
        &working.archive_recall_report,
        now_secs,
    );
    append_recall_report_graph_anchor_evidence(
        &mut evidence,
        &working.runtime_skill_report,
        now_secs,
    );
    if let Some(report) = working.task_recall_report.as_ref() {
        append_recall_report_graph_anchor_evidence(&mut evidence, report, now_secs);
    }
    let mut candidate_ids = Vec::new();
    evidence.retain(|item| {
        if item.node_id.trim().is_empty() {
            return false;
        }
        if candidate_ids
            .iter()
            .any(|candidate| candidate == &item.node_id)
        {
            return false;
        }
        candidate_ids.push(item.node_id.clone());
        limit == 0 || candidate_ids.len() <= limit
    });
    evidence
}

pub(super) fn recall_graph_candidate_ids(evidence: &[MemoryGraphEvidence]) -> Vec<String> {
    let mut candidate_ids = Vec::new();
    for item in evidence {
        if item.node_id.trim().is_empty()
            || candidate_ids
                .iter()
                .any(|candidate| candidate == &item.node_id)
        {
            continue;
        }
        candidate_ids.push(item.node_id.clone());
    }
    candidate_ids
}

pub(super) fn retain_unique_recall_graph_evidence(
    evidence: &mut Vec<MemoryGraphEvidence>,
) -> Vec<String> {
    let mut candidate_ids = Vec::new();
    evidence.retain(|item| {
        if candidate_ids
            .iter()
            .any(|candidate| candidate == &item.node_id)
        {
            false
        } else {
            candidate_ids.push(item.node_id.clone());
            true
        }
    });
    candidate_ids
}

pub(super) fn build_memory_graph_index_report(
    persistent_graph: &PersistentRecallGraphLoadReport,
    candidate_ids: &[String],
) -> MemoryGraphRecallIndexReport {
    let mut failures = persistent_graph.index_failures.clone();
    failures.extend(persistent_graph.failures.iter().cloned());
    failures.sort();
    failures.dedup();
    let source_anchor_ids = persistent_graph.matched_source_anchor_ids.clone();
    let expanded_node_ids = persistent_graph.expanded_node_ids.clone();
    let mut unmatched_source_anchor_ids = if persistent_graph.maintenance_required {
        Vec::new()
    } else {
        candidate_ids
            .iter()
            .filter(|candidate_id| {
                !source_anchor_ids.contains(candidate_id)
                    && !persistent_graph
                        .budget_deferred_source_anchor_ids
                        .contains(*candidate_id)
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    unmatched_source_anchor_ids.sort();
    unmatched_source_anchor_ids.dedup();
    let used = persistent_graph.selected_dependency_chain_verified
        && persistent_graph.graph.is_some()
        && !source_anchor_ids.is_empty()
        && failures.is_empty();

    MemoryGraphRecallIndexReport {
        owner: "bm-sdk::MemoryRuntime".to_string(),
        used,
        fallback_full_scan: false,
        manifest_contract_verified: persistent_graph.manifest_contract_verified,
        selected_dependency_chain_verified: persistent_graph.selected_dependency_chain_verified,
        full_scope_closure_verified: persistent_graph.full_scope_closure_verified,
        manifest_generation: persistent_graph.manifest_generation,
        graph_revision: persistent_graph.graph_revision.clone(),
        scope_digest: persistent_graph.scope_digest.clone(),
        maintenance_required: persistent_graph.maintenance_required,
        incident_token: persistent_graph.incident_token.clone(),
        read_path_mutation_delta: persistent_graph.read_path_mutation_delta,
        source_candidate_count: candidate_ids.len(),
        matched_source_anchor_count: source_anchor_ids.len(),
        budget_deferred_source_anchor_count: persistent_graph.budget_deferred_source_anchor_count,
        source_anchor_ids,
        unmatched_source_anchor_ids,
        indexed_neighbor_count: expanded_node_ids.len(),
        expanded_node_ids,
        index_doc_count: persistent_graph.indexes.len(),
        filtered_node_count: 0,
        filtered_edge_count: 0,
        filtered_backlink_count: 0,
        failures,
    }
}

pub(super) fn unavailable_memory_facet_index_report(
    source_candidate_ids: &[String],
    failure: &str,
) -> MemoryFacetRecallIndexReport {
    MemoryFacetRecallIndexReport {
        owner: "bm-sdk::MemoryRuntime".to_string(),
        used: false,
        report_only: true,
        fallback_full_scan: false,
        source_candidate_count: source_candidate_ids.len(),
        matched_source_candidate_count: 0,
        posting_key_lookup_count: 0,
        manifest_matched_posting_count: 0,
        posting_doc_read_count: 0,
        owner_key_lookup_count: 0,
        owner_doc_read_count: 0,
        exact_facet_match_count: 0,
        expanded_facet_match_count: 0,
        exact_facet_candidate_ids: Vec::new(),
        expanded_facet_candidate_ids: Vec::new(),
        manifest_owner_doc_count: 0,
        manifest_posting_doc_count: 0,
        manifest_integrity_verified: false,
        index_revision: None,
        render_growth: 0,
        failures: vec![failure.to_string()],
    }
}

pub(super) fn facet_doc_visible_to_runtime(
    doc: &MemoryFacetIndexDoc,
    owner: &LongTermMemoryEntry,
    memory_space_id: &str,
    subject_ids: &[String],
) -> bool {
    let privacy_visible = match owner.privacy {
        MemoryPrivacyClass::PublicRuntime => true,
        MemoryPrivacyClass::SharedWithSubject => doc
            .subject_ids
            .iter()
            .any(|subject| subject_ids.iter().any(|allowed| allowed == subject)),
        MemoryPrivacyClass::PrivateGarden
        | MemoryPrivacyClass::SoulPrivate
        | MemoryPrivacyClass::OperatorDiagnostic => false,
    };
    doc.schema_version == bm_core::memory::MEMORY_FACET_SCHEMA_VERSION
        && doc.owner_ref.owner_plane == GovernedMemoryOwnerPlane::LongTerm
        && doc.status == MemoryFacetStatus::Active
        && doc.memory_space_id == memory_space_id
        && doc.owner_ref.owner_id == owner.id
        && doc.owner_revision == owner.owner_revision
        && doc.privacy == owner.privacy
        && privacy_visible
}

pub(super) fn parse_runtime_query_facets(
    query: &str,
    structured_query_facets: &[QueryFacetInput],
    max_facets: usize,
) -> Result<Vec<QueryFacet>> {
    let limit = max_facets.max(1);
    let mut unique = Vec::new();
    for input in structured_query_facets {
        let outcome = QueryFacetParser::parse(input.clone());
        if !outcome.accepted {
            return Err(Error::config("memory_facet_query", outcome.reason));
        }
        for facet in outcome.facets {
            if !unique.iter().any(|existing| existing == &facet) {
                unique.push(facet);
            }
            if unique.len() > limit {
                return Err(Error::config(
                    "memory_facet_query",
                    "structured_query_facets_exceed_profile_budget",
                ));
            }
        }
    }
    if unique.len() >= limit {
        return Ok(unique);
    }

    let trimmed = query.trim();
    if trimmed.chars().count() == 1 && trimmed.chars().next().is_some_and(bm_core::util::is_cjk) {
        let mut single_facets =
            QueryFacetParser::parse(QueryFacetInput::Keyword(trimmed.to_string())).facets;
        single_facets.extend(
            QueryFacetParser::parse(QueryFacetInput::TopicFull(trimmed.to_string())).facets,
        );
        for facet in single_facets {
            if !unique.iter().any(|existing| existing == &facet) {
                unique.push(facet);
            }
            if unique.len() >= limit {
                break;
            }
        }
        return Ok(unique);
    }

    // Core owns free-text tokenization. Keep explicit structured facets first,
    // then spend the profile-bounded remainder on mixed Latin + Chinese terms
    // while reserving up to 2 slots for topic facets when capacity allows.
    let remaining = limit.saturating_sub(unique.len());
    let topic_reserve = if remaining >= 6 { 2 } else { 0 };
    let free_text_limit = unique
        .len()
        .saturating_add(remaining.saturating_sub(topic_reserve));
    let bounded_free_text = if query.chars().count() > 128 {
        let head: String = query.chars().take(64).collect();
        let tail: String = query
            .chars()
            .skip(query.chars().count().saturating_sub(63))
            .collect();
        format!("{head} {tail}")
    } else {
        query.to_string()
    };
    for facet in QueryFacetParser::parse(QueryFacetInput::FreeText(bounded_free_text)).facets {
        if unique.len() >= free_text_limit {
            break;
        }
        if !unique.iter().any(|existing| existing == &facet) {
            unique.push(facet);
        }
    }
    if unique.len() >= limit {
        return Ok(unique);
    }

    let mut text_facets =
        QueryFacetParser::parse(QueryFacetInput::TopicFull(query.to_string())).facets;
    let segments = bm_core::memory::extract_mixed_lexical_terms(query, limit);
    text_facets
        .extend(QueryFacetParser::parse(QueryFacetInput::TopicSegments(segments.clone())).facets);
    for segment in segments {
        text_facets.extend(QueryFacetParser::parse(QueryFacetInput::Keyword(segment)).facets);
    }
    for facet in text_facets {
        if !unique.iter().any(|existing| existing == &facet) {
            unique.push(facet);
        }
        if unique.len() >= limit {
            break;
        }
    }
    Ok(unique)
}

#[cfg(test)]
mod visual_query_facet_tests {
    use super::super::*;

    #[test]
    fn natural_chinese_visual_query_matches_bounded_keyword_without_overriding_structured_facets() {
        let query = "你还记得那条红裙子吗？";
        let keyword = QueryFacetParser::parse(QueryFacetInput::Keyword("红裙子".into()))
            .facets
            .into_iter()
            .next()
            .unwrap();
        let facets = parse_runtime_query_facets(query, &[], 8).unwrap();
        assert!(facets.len() <= 8);
        assert!(facets.contains(&keyword));

        let structured = QueryFacetInput::Kind(LongTermMemoryKind::Fact);
        let expected = QueryFacetParser::parse(structured.clone()).facets;
        assert_eq!(
            parse_runtime_query_facets(query, &[structured], 1).unwrap(),
            expected
        );

        // Single-char CJK query uses Keyword + TopicFull without touching FreeText.
        let single = parse_runtime_query_facets("茶", &[], 8).unwrap();
        let tea_kw = QueryFacetParser::parse(QueryFacetInput::Keyword("茶".into()))
            .facets
            .into_iter()
            .next()
            .unwrap();
        assert!(single.contains(&tea_kw));
        assert!(single.len() <= 2);

        // Topic reserve preserves TopicFull/TopicSegments when remaining >= 6.
        let reserved = parse_runtime_query_facets("饮食偏好/杭州龙井茶", &[], 16).unwrap();
        assert!(reserved.len() <= 16);
        assert!(reserved
            .iter()
            .any(|f| f.namespace() == bm_core::memory::MemoryFacetNamespace::Topic));
    }
}

pub(super) fn facet_matches_query(facet: &MemoryFacet, query_facets: &[QueryFacet]) -> bool {
    query_facets
        .iter()
        .any(|query_facet| facet.matches_query_facet(query_facet))
}

pub(super) fn facet_rank_fusion_unavailable_report(
    source_candidate_ids: &[String],
    blocked_reasons: &[String],
) -> FacetRankFusionReport {
    FacetRankFusionReport {
        owner: "bm-sdk::MemoryRuntime".to_string(),
        used: false,
        strategy: "rrf_source_facet_pool_v1".to_string(),
        source_pool_count: source_candidate_ids.len(),
        exact_facet_pool_count: 0,
        expanded_facet_pool_count: 0,
        candidate_reports: source_candidate_ids
            .iter()
            .enumerate()
            .map(|(index, candidate_id)| FacetRankFusionCandidateReport {
                candidate_id: candidate_id.clone(),
                source_rank: Some(index + 1),
                fused_rank: index + 1,
                blocked_reasons: blocked_reasons.to_vec(),
                ..FacetRankFusionCandidateReport::default()
            })
            .collect(),
        blocked_reasons: blocked_reasons.to_vec(),
    }
}

pub(super) fn facet_coverage_passthrough_report(
    source_candidate_ids: &[String],
    blocked_reasons: &[String],
) -> FacetCoverageSelectionReport {
    FacetCoverageSelectionReport {
        owner: "bm-sdk::MemoryRuntime".to_string(),
        used: false,
        strategy: "evidence_group_coverage_v1".to_string(),
        selected_candidate_ids: source_candidate_ids.to_vec(),
        blocked_reasons: blocked_reasons.to_vec(),
        ..FacetCoverageSelectionReport::default()
    }
}

pub(super) fn build_facet_rank_fusion_report(
    source_candidate_ids: &[String],
    exact_facet_candidate_ids: &[String],
    expanded_facet_candidate_ids: &[String],
) -> FacetRankFusionReport {
    let mut candidate_ids = Vec::new();
    for candidate_id in source_candidate_ids
        .iter()
        .chain(exact_facet_candidate_ids.iter())
        .chain(expanded_facet_candidate_ids.iter())
    {
        push_unique_string(&mut candidate_ids, candidate_id.clone());
    }

    let mut reports = candidate_ids
        .into_iter()
        .map(|candidate_id| {
            let source_rank = one_based_rank(source_candidate_ids, &candidate_id);
            let exact_facet_rank = one_based_rank(exact_facet_candidate_ids, &candidate_id);
            let expanded_facet_rank = one_based_rank(expanded_facet_candidate_ids, &candidate_id);
            let facet_rank = match (exact_facet_rank, expanded_facet_rank) {
                (Some(exact), Some(expanded)) => Some(exact.min(expanded)),
                (Some(exact), None) => Some(exact),
                (None, Some(expanded)) => Some(expanded),
                (None, None) => None,
            };
            let fused_score_bps = rrf_score(source_rank, 10_000)
                .saturating_add(rrf_score(exact_facet_rank, 10_000))
                .saturating_add(rrf_score(expanded_facet_rank, 5_000));
            FacetRankFusionCandidateReport {
                candidate_id,
                source_rank,
                exact_facet_rank,
                expanded_facet_rank,
                facet_rank,
                fused_rank: 0,
                fused_score_bps,
                blocked_reasons: Vec::new(),
            }
        })
        .collect::<Vec<_>>();
    reports.sort_by(|left, right| {
        right
            .fused_score_bps
            .cmp(&left.fused_score_bps)
            .then_with(|| left.candidate_id.cmp(&right.candidate_id))
    });
    for (index, report) in reports.iter_mut().enumerate() {
        report.fused_rank = index + 1;
    }

    FacetRankFusionReport {
        owner: "bm-sdk::MemoryRuntime".to_string(),
        used: !exact_facet_candidate_ids.is_empty() || !expanded_facet_candidate_ids.is_empty(),
        strategy: "rrf_source_facet_pool_v1".to_string(),
        source_pool_count: source_candidate_ids.len(),
        exact_facet_pool_count: exact_facet_candidate_ids.len(),
        expanded_facet_pool_count: expanded_facet_candidate_ids.len(),
        candidate_reports: reports,
        blocked_reasons: Vec::new(),
    }
}

pub(super) fn build_facet_coverage_selection_report(
    rank_fusion: &FacetRankFusionReport,
    facet_candidates: &BTreeMap<String, FacetRecallCandidate>,
    max_selected: usize,
) -> FacetCoverageSelectionReport {
    let limit = max_selected.max(1);
    let mut selected_candidate_ids = Vec::new();
    let mut covered_evidence_groups = Vec::new();
    let mut budget_truncated_candidate_ids = Vec::new();
    let mut coverage_dropped_candidate_ids = Vec::new();

    for candidate in &rank_fusion.candidate_reports {
        let groups = facet_candidates
            .get(&candidate.candidate_id)
            .map(|candidate| candidate.evidence_groups.as_slice())
            .unwrap_or(&[]);
        let has_new_group = groups.is_empty()
            || groups
                .iter()
                .any(|group| !covered_evidence_groups.iter().any(|seen| seen == group));
        if selected_candidate_ids.len() >= limit {
            budget_truncated_candidate_ids.push(candidate.candidate_id.clone());
            continue;
        }
        if !has_new_group {
            coverage_dropped_candidate_ids.push(candidate.candidate_id.clone());
            continue;
        }
        selected_candidate_ids.push(candidate.candidate_id.clone());
        for group in groups {
            push_unique_string(&mut covered_evidence_groups, group.clone());
        }
    }

    FacetCoverageSelectionReport {
        owner: "bm-sdk::MemoryRuntime".to_string(),
        used: rank_fusion.used,
        strategy: "evidence_group_coverage_v1".to_string(),
        selected_candidate_ids,
        covered_evidence_groups,
        coverage_dropped_candidate_ids,
        fusion_dropped_candidate_ids: Vec::new(),
        budget_truncated_candidate_ids,
        blocked_reasons: Vec::new(),
    }
}

pub(super) fn build_facet_rank_order_selection_report(
    rank_fusion: &FacetRankFusionReport,
    max_selected: usize,
    blocked_reason: &str,
) -> FacetCoverageSelectionReport {
    let limit = max_selected.max(1);
    let selected_candidate_ids = rank_fusion
        .candidate_reports
        .iter()
        .take(limit)
        .map(|candidate| candidate.candidate_id.clone())
        .collect::<Vec<_>>();
    let budget_truncated_candidate_ids = rank_fusion
        .candidate_reports
        .iter()
        .skip(limit)
        .map(|candidate| candidate.candidate_id.clone())
        .collect::<Vec<_>>();

    FacetCoverageSelectionReport {
        owner: "bm-sdk::MemoryRuntime".to_string(),
        used: rank_fusion.used,
        strategy: "rank_order_without_evidence_group_coverage_v1".to_string(),
        selected_candidate_ids,
        covered_evidence_groups: Vec::new(),
        coverage_dropped_candidate_ids: Vec::new(),
        fusion_dropped_candidate_ids: Vec::new(),
        budget_truncated_candidate_ids,
        blocked_reasons: vec![blocked_reason.to_string()],
    }
}

pub(super) fn build_graph_facet_propagation_context(
    exact_candidate_ids: &[String],
    expanded_candidate_ids: &[String],
    coverage_selection: &FacetCoverageSelectionReport,
    facet_candidates: &BTreeMap<String, FacetRecallCandidate>,
) -> GraphFacetPropagationContext {
    let mut candidate_evidence_groups = BTreeMap::new();
    let mut candidate_observed_at = BTreeMap::new();
    for candidate_id in coverage_selection
        .selected_candidate_ids
        .iter()
        .chain(exact_candidate_ids.iter())
        .chain(expanded_candidate_ids.iter())
    {
        let Some(candidate) = facet_candidates.get(candidate_id) else {
            continue;
        };
        candidate_evidence_groups.insert(candidate_id.clone(), candidate.evidence_groups.clone());
        candidate_observed_at.insert(candidate_id.clone(), candidate.observed_at);
    }

    GraphFacetPropagationContext {
        exact_anchor_ids: exact_candidate_ids.to_vec(),
        expanded_anchor_ids: expanded_candidate_ids.to_vec(),
        covered_evidence_groups: coverage_selection.covered_evidence_groups.clone(),
        candidate_evidence_groups,
        candidate_observed_at,
    }
}

pub(super) fn build_facet_graph_evidence(
    selected_candidate_ids: &[String],
    facet_candidates: &BTreeMap<String, FacetRecallCandidate>,
) -> Vec<MemoryGraphEvidence> {
    let mut evidence = Vec::new();
    for candidate_id in selected_candidate_ids {
        let Some(candidate) = facet_candidates.get(candidate_id) else {
            continue;
        };
        let source_id = candidate
            .evidence_refs
            .first()
            .cloned()
            .unwrap_or_else(|| format!("memory_facet_index:{}", candidate.candidate_id));
        push_recall_graph_evidence(
            &mut evidence,
            candidate.candidate_id.clone(),
            MemoryGraphNodeKind::MemoryRecord,
            candidate.owner_ref.owner_plane.as_str().to_string(),
            MEMORY_FACET_INDEX_NAMESPACE,
            source_id,
            candidate.observed_at,
        );
    }
    evidence
}

pub(super) fn one_based_rank(candidate_ids: &[String], candidate_id: &str) -> Option<usize> {
    candidate_ids
        .iter()
        .position(|candidate| candidate == candidate_id)
        .map(|index| index + 1)
}

pub(super) fn rrf_score(rank: Option<usize>, weight: u32) -> u32 {
    rank.map(|rank| weight / (60 + rank as u32)).unwrap_or(0)
}

pub(super) fn merge_recall_graph_evidence_by_candidate_ids(
    source_evidence: Vec<MemoryGraphEvidence>,
    facet_evidence: Vec<MemoryGraphEvidence>,
    selected_candidate_ids: &[String],
) -> Vec<MemoryGraphEvidence> {
    let mut by_id = BTreeMap::new();
    for item in facet_evidence {
        by_id.insert(item.node_id.clone(), item);
    }
    for item in source_evidence {
        by_id.insert(item.node_id.clone(), item);
    }
    selected_candidate_ids
        .iter()
        .filter_map(|candidate_id| by_id.get(candidate_id).cloned())
        .collect()
}

pub(super) fn record_index_graph_input_counts(
    index_report: &mut MemoryGraphRecallIndexReport,
    graph: &TemporalMemoryGraphBuildReport,
) {
    index_report.filtered_node_count = graph.nodes.len();
    index_report.filtered_edge_count = graph.edges.len();
    index_report.filtered_backlink_count = graph.backlinks.len();
}

pub(super) fn graph_candidate_evidence_ref_index(
    graph: &TemporalMemoryGraphBuildReport,
) -> Vec<MemoryEvalRecallEvidenceRefIndexEntry> {
    graph
        .nodes
        .iter()
        .map(|node| MemoryEvalRecallEvidenceRefIndexEntry {
            candidate_id: node.node_id.clone(),
            evidence_refs: node.evidence_refs.clone(),
        })
        .collect()
}

pub(super) fn public_safe_recall_graph_report(
    mut report: RuntimeRecallGraphReport,
) -> RuntimeRecallGraphReport {
    for entry in &mut report.candidate_evidence_ref_index {
        canonicalize_public_graph_evidence_refs(&mut entry.evidence_refs);
    }
    for node in &mut report.compact_graph.nodes {
        canonicalize_public_graph_evidence_refs(&mut node.evidence_refs);
    }
    for edge in &mut report.compact_graph.edges {
        canonicalize_public_graph_evidence_refs(&mut edge.evidence_refs);
    }
    for failure in &mut report.gate.failures {
        for prefix in [
            "missing_evidence_backlink:",
            "evidence_backlink_raw_soul_private:",
        ] {
            if let Some(reference) = failure.strip_prefix(prefix) {
                *failure = format!("{prefix}{}", canonical_recall_evidence_group(reference));
                break;
            }
        }
    }
    report.gate.failures.sort();
    report.gate.failures.dedup();
    report
}

pub(super) fn canonicalize_public_graph_evidence_refs(evidence_refs: &mut Vec<String>) {
    for reference in evidence_refs.iter_mut() {
        *reference = canonical_recall_evidence_group(reference);
    }
    evidence_refs.retain(|reference| !reference.is_empty());
    evidence_refs.sort();
    evidence_refs.dedup();
}

pub(super) fn filter_temporal_graph_for_index(
    graph: &TemporalMemoryGraphBuildReport,
    candidate_ids: &[String],
    expanded_node_ids: &[String],
) -> TemporalMemoryGraphBuildReport {
    let mut allowed_node_ids = candidate_ids.to_vec();
    for node_id in expanded_node_ids {
        if !allowed_node_ids.iter().any(|existing| existing == node_id) {
            allowed_node_ids.push(node_id.clone());
        }
    }

    let nodes = graph
        .nodes
        .iter()
        .filter(|node| {
            allowed_node_ids
                .iter()
                .any(|allowed| allowed == &node.node_id)
        })
        .cloned()
        .collect::<Vec<_>>();
    let edges = graph
        .edges
        .iter()
        .filter(|edge| {
            allowed_node_ids
                .iter()
                .any(|allowed| allowed == &edge.from_node_id)
                && allowed_node_ids
                    .iter()
                    .any(|allowed| allowed == &edge.to_node_id)
        })
        .cloned()
        .collect::<Vec<_>>();
    let evidence_refs = nodes
        .iter()
        .flat_map(|node| node.evidence_refs.iter())
        .chain(edges.iter().flat_map(|edge| edge.evidence_refs.iter()))
        .cloned()
        .collect::<Vec<_>>();
    let backlinks = graph
        .backlinks
        .iter()
        .filter(|backlink| {
            evidence_refs
                .iter()
                .any(|evidence_ref| evidence_ref == &backlink.source_id)
        })
        .cloned()
        .collect::<Vec<_>>();

    build_temporal_memory_graph_from_parts(nodes, edges, backlinks)
}

pub(super) fn push_unique_string(values: &mut Vec<String>, value: String) {
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

pub(super) fn evidence_ref_view(
    reference: &str,
    privacy: MemoryPrivacyClass,
) -> MemoryEvidenceRefView {
    if !privacy.projection_content_allowed() {
        return redacted_evidence_ref_view("privacy_class_denied_source_locator");
    }
    let digest = Sha256::digest(reference.trim().as_bytes());
    MemoryEvidenceRefView {
        visibility: MemoryEvidenceRefVisibility::GovernedOpaque,
        reference: Some(format!("opaque:evidence:{digest:x}")),
        reason: Some("source_locator_governed_opaque".to_string()),
    }
}

pub(super) fn opaque_governed_source_key_view(physical_key: &str) -> MemoryEvidenceRefView {
    MemoryEvidenceRefView {
        visibility: MemoryEvidenceRefVisibility::GovernedOpaque,
        reference: Some(format!("opaque:governed-source:{physical_key}")),
        reason: Some("source_locator_governed_opaque".to_string()),
    }
}

pub(super) fn redacted_evidence_ref_view(reason: &str) -> MemoryEvidenceRefView {
    MemoryEvidenceRefView {
        visibility: MemoryEvidenceRefVisibility::Redacted,
        reference: None,
        reason: Some(reason.to_string()),
    }
}

pub(super) fn append_recall_report_graph_evidence(
    evidence: &mut Vec<MemoryGraphEvidence>,
    report: &RecallSelectionReport,
    now_secs: u64,
) {
    for candidate in selected_recall_candidates(report) {
        let node_id = candidate.candidate_id.trim();
        if node_id.is_empty() {
            continue;
        }
        let label = first_non_empty(&[&candidate.title, &candidate.excerpt, node_id]);
        push_recall_graph_evidence(
            evidence,
            node_id.to_string(),
            MemoryGraphNodeKind::MemoryRecord,
            label.to_string(),
            report.plane.label(),
            format!("{}:{node_id}", report.plane.label()),
            candidate.observed_at.unwrap_or(now_secs),
        );
    }
    for selected_id in &report.selected_ids {
        if selected_id.trim().is_empty()
            || evidence
                .iter()
                .any(|item| item.node_id == selected_id.trim())
        {
            continue;
        }
        push_recall_graph_evidence(
            evidence,
            selected_id.trim().to_string(),
            MemoryGraphNodeKind::MemoryRecord,
            selected_id.trim().to_string(),
            report.plane.label(),
            format!("{}:{}", report.plane.label(), selected_id.trim()),
            now_secs,
        );
    }
}

pub(super) fn append_recall_report_graph_anchor_evidence(
    evidence: &mut Vec<MemoryGraphEvidence>,
    report: &RecallSelectionReport,
    now_secs: u64,
) {
    for candidate in &report.candidates {
        let node_id = candidate.candidate_id.trim();
        if node_id.is_empty() {
            continue;
        }
        let label = first_non_empty(&[&candidate.title, &candidate.excerpt, node_id]);
        push_recall_graph_evidence(
            evidence,
            node_id.to_string(),
            MemoryGraphNodeKind::MemoryRecord,
            label.to_string(),
            report.plane.label(),
            format!("{}:{node_id}", report.plane.label()),
            candidate.observed_at.unwrap_or(now_secs),
        );
    }
}

pub(super) fn selected_recall_candidates(report: &RecallSelectionReport) -> Vec<&RecallCandidate> {
    report
        .candidates
        .iter()
        .filter(|candidate| {
            candidate.selected
                || report
                    .selected_ids
                    .iter()
                    .any(|selected_id| selected_id == &candidate.candidate_id)
        })
        .collect()
}

pub(super) fn push_recall_graph_evidence(
    evidence: &mut Vec<MemoryGraphEvidence>,
    node_id: String,
    kind: MemoryGraphNodeKind,
    label: String,
    source_kind: &str,
    source_id: String,
    observed_at: u64,
) {
    if node_id.trim().is_empty() || source_id.trim().is_empty() {
        return;
    }
    let fingerprint_seed = format!("{source_kind}:{source_id}:{node_id}:{observed_at}");
    evidence.push(MemoryGraphEvidence {
        node_id,
        kind,
        label,
        source_kind: source_kind.to_string(),
        source_id,
        fingerprint: format!("{:016x}", fnv1a64(fingerprint_seed.as_bytes())),
        observed_at,
        supports: Vec::new(),
        supersedes: None,
    });
}

pub(super) fn build_eval_recall_candidates(
    candidate_ids: &[String],
    recall: &MemoryRecallReport,
    include_graph_neighbors: bool,
    include_score_breakdown: bool,
) -> Vec<MemoryEvalRecallCandidate> {
    candidate_ids
        .iter()
        .map(|candidate_id| {
            build_eval_recall_candidate(
                candidate_id,
                recall,
                include_graph_neighbors,
                include_score_breakdown,
            )
        })
        .collect()
}

pub(super) fn eval_recall_candidate_evidence_refs(
    candidates: &[MemoryEvalRecallCandidate],
) -> Vec<String> {
    let mut references = candidates
        .iter()
        .flat_map(|candidate| candidate.evidence_refs.iter().cloned())
        .collect::<Vec<_>>();
    references.sort();
    references.dedup();
    references
}

pub(super) fn eval_recall_candidate_ids(candidates: &[MemoryEvalRecallCandidate]) -> Vec<String> {
    candidates
        .iter()
        .map(|candidate| candidate.candidate_id.clone())
        .collect()
}

pub(super) fn eval_recall_candidate_evidence_bindings(
    candidates: &[MemoryEvalRecallCandidate],
) -> Vec<crate::MemoryEvalRecallCandidateEvidenceBinding> {
    candidates
        .iter()
        .map(|candidate| {
            let canonical_evidence_groups = candidate
                .evidence_refs
                .iter()
                .map(|reference| canonical_recall_evidence_group(reference))
                .filter(|group| !group.is_empty())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            crate::MemoryEvalRecallCandidateEvidenceBinding {
                candidate_id: candidate.candidate_id.clone(),
                canonical_evidence_groups,
            }
        })
        .collect()
}

pub(super) fn build_eval_recall_rendered_candidates(
    capsules: &[MemoryRenderedEvidenceCapsule],
    recall: &MemoryRecallReport,
    include_graph_neighbors: bool,
    include_score_breakdown: bool,
) -> Vec<MemoryEvalRecallCandidate> {
    capsules
        .iter()
        .map(|capsule| {
            let mut candidate = build_eval_recall_candidate(
                &capsule.candidate_id,
                recall,
                include_graph_neighbors,
                include_score_breakdown,
            );
            candidate.evidence_refs = capsule.canonical_evidence_groups.clone();
            candidate.source = candidate
                .evidence_refs
                .first()
                .cloned()
                .unwrap_or_else(|| "redacted".to_string());
            candidate
        })
        .collect()
}

pub(super) fn build_eval_candidate_pool(
    source_candidates: &[MemoryEvalRecallCandidate],
    graph_anchor_candidates: &[MemoryEvalRecallCandidate],
    expanded_candidates: &[MemoryEvalRecallCandidate],
    reranked_candidates: &[MemoryEvalRecallCandidate],
) -> Vec<MemoryEvalRecallCandidate> {
    let mut pool = Vec::new();
    for candidate in source_candidates
        .iter()
        .chain(graph_anchor_candidates.iter())
        .chain(expanded_candidates.iter())
        .chain(reranked_candidates.iter())
    {
        push_unique_eval_candidate(&mut pool, candidate.clone());
    }
    pool
}

pub(super) fn push_unique_eval_candidate(
    candidates: &mut Vec<MemoryEvalRecallCandidate>,
    candidate: MemoryEvalRecallCandidate,
) {
    if !candidates
        .iter()
        .any(|existing| existing.candidate_id == candidate.candidate_id)
    {
        candidates.push(candidate);
    }
}

pub(super) fn build_eval_recall_evidence_ref_index(
    candidates: &[MemoryEvalRecallCandidate],
    ablation_report: &crate::MemoryEvalRecallAblationReport,
) -> Result<Vec<MemoryEvalRecallEvidenceRefIndexEntry>> {
    let mut baseline_groups_by_candidate = BTreeMap::<String, BTreeSet<String>>::new();
    for candidate in candidates {
        if candidate.candidate_id.trim().is_empty() {
            return Err(Error::config(
                "memory_eval_recall_evidence_index_candidate_id",
                "authoritative evidence index candidate id must be non-empty",
            ));
        }
        baseline_groups_by_candidate.insert(
            candidate.candidate_id.clone(),
            canonical_eval_recall_evidence_groups(&candidate.evidence_refs),
        );
    }
    let mut selected_full_groups_by_candidate = BTreeMap::<String, BTreeSet<String>>::new();
    for slice in &ablation_report.slices {
        for binding in &slice.baseline_selected_candidate_bindings {
            if !baseline_groups_by_candidate.contains_key(&binding.candidate_id) {
                return Err(Error::config(
                    "memory_eval_recall_evidence_index_full_binding",
                    "baseline selected candidate is absent from the baseline eval candidate pool",
                ));
            }
            insert_selected_eval_recall_evidence_binding(
                &mut selected_full_groups_by_candidate,
                &binding.candidate_id,
                &binding.canonical_evidence_groups,
            )?;
        }
        for binding in &slice.off_run_selected_candidate_bindings {
            insert_selected_eval_recall_evidence_binding(
                &mut selected_full_groups_by_candidate,
                &binding.candidate_id,
                &binding.canonical_evidence_groups,
            )?;
        }
    }
    let mut full_groups_by_candidate = baseline_groups_by_candidate;
    for (candidate_id, selected_groups) in selected_full_groups_by_candidate {
        if full_groups_by_candidate
            .get(&candidate_id)
            .is_some_and(|baseline_groups| !baseline_groups.is_subset(&selected_groups))
        {
            return Err(Error::config(
                "memory_eval_recall_evidence_index_full_binding",
                "baseline stage evidence exceeds the authoritative selected binding",
            ));
        }
        full_groups_by_candidate.insert(candidate_id, selected_groups);
    }
    for slice in &ablation_report.slices {
        require_rendered_eval_recall_bindings_match_selected(
            &slice.baseline_selected_candidate_bindings,
            &slice.baseline_rendered_candidate_bindings,
        )?;
        require_rendered_eval_recall_bindings_match_selected(
            &slice.off_run_selected_candidate_bindings,
            &slice.off_run_rendered_candidate_bindings,
        )?;
        for binding in slice
            .baseline_rendered_candidate_bindings
            .iter()
            .chain(slice.off_run_rendered_candidate_bindings.iter())
        {
            require_rendered_eval_recall_evidence_subset(
                &full_groups_by_candidate,
                &binding.candidate_id,
                &binding.canonical_evidence_groups,
            )?;
        }
    }
    Ok(full_groups_by_candidate
        .into_iter()
        .map(
            |(candidate_id, canonical_groups)| MemoryEvalRecallEvidenceRefIndexEntry {
                candidate_id,
                evidence_refs: canonical_groups.into_iter().collect(),
            },
        )
        .collect())
}

pub(super) fn canonical_eval_recall_evidence_groups(evidence_refs: &[String]) -> BTreeSet<String> {
    evidence_refs
        .iter()
        .map(|reference| canonical_recall_evidence_group(reference))
        .filter(|group| !group.is_empty())
        .collect()
}

pub(super) fn insert_selected_eval_recall_evidence_binding(
    full_groups_by_candidate: &mut BTreeMap<String, BTreeSet<String>>,
    candidate_id: &str,
    evidence_refs: &[String],
) -> Result<()> {
    if candidate_id.trim().is_empty() {
        return Err(Error::config(
            "memory_eval_recall_evidence_index_candidate_id",
            "selected evidence binding candidate id must be non-empty",
        ));
    }
    let canonical_groups = canonical_eval_recall_evidence_groups(evidence_refs);
    if canonical_groups.is_empty() {
        return Err(Error::config(
            "memory_eval_recall_evidence_index_full_binding",
            "selected evidence binding must contain canonical evidence",
        ));
    }
    if let Some(existing) = full_groups_by_candidate.get(candidate_id) {
        if existing != &canonical_groups {
            return Err(Error::config(
                "memory_eval_recall_evidence_index_full_binding",
                "candidate full evidence binding changed across baseline and ablation selected surfaces",
            ));
        }
        return Ok(());
    }
    full_groups_by_candidate.insert(candidate_id.to_string(), canonical_groups);
    Ok(())
}

pub(super) fn require_rendered_eval_recall_bindings_match_selected(
    selected_bindings: &[crate::MemoryEvalRecallCandidateEvidenceBinding],
    rendered_bindings: &[crate::MemoryEvalRecallCandidateEvidenceBinding],
) -> Result<()> {
    let selected_groups = selected_bindings
        .iter()
        .map(|binding| {
            (
                binding.candidate_id.as_str(),
                canonical_eval_recall_evidence_groups(&binding.canonical_evidence_groups),
            )
        })
        .collect::<BTreeMap<_, _>>();
    for binding in rendered_bindings {
        let rendered_groups =
            canonical_eval_recall_evidence_groups(&binding.canonical_evidence_groups);
        if rendered_groups.is_empty() {
            return Err(Error::config(
                "memory_eval_recall_evidence_index_rendered_binding",
                "rendered evidence binding must contain canonical evidence",
            ));
        }
        let Some(full_groups) = selected_groups.get(binding.candidate_id.as_str()) else {
            return Err(Error::config(
                "memory_eval_recall_evidence_index_rendered_binding",
                "rendered candidate is absent from the corresponding selected surface",
            ));
        };
        if !rendered_groups.is_subset(full_groups) {
            return Err(Error::config(
                "memory_eval_recall_evidence_index_rendered_binding",
                "rendered candidate evidence exceeds the corresponding selected binding",
            ));
        }
    }
    Ok(())
}

pub(super) fn require_rendered_eval_recall_evidence_subset(
    full_groups_by_candidate: &BTreeMap<String, BTreeSet<String>>,
    candidate_id: &str,
    evidence_refs: &[String],
) -> Result<()> {
    let rendered_groups = canonical_eval_recall_evidence_groups(evidence_refs);
    if rendered_groups.is_empty() {
        return Err(Error::config(
            "memory_eval_recall_evidence_index_rendered_binding",
            "rendered evidence binding must contain canonical evidence",
        ));
    }
    let Some(full_groups) = full_groups_by_candidate.get(candidate_id) else {
        return Err(Error::config(
            "memory_eval_recall_evidence_index_rendered_binding",
            "rendered candidate has no authoritative selected or baseline evidence binding",
        ));
    };
    if !rendered_groups.is_subset(full_groups) {
        return Err(Error::config(
            "memory_eval_recall_evidence_index_rendered_binding",
            "rendered candidate introduces evidence outside its authoritative full binding",
        ));
    }
    Ok(())
}
