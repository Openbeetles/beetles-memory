#![allow(unused_imports)]
use super::*;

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

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProceduralMemoryRecordV2 {
    pub trigger: String,
    pub procedure: String,
    pub constraints: Vec<String>,
    pub failure_modes: Vec<String>,
    pub counterfactual_fix: String,
    pub evidence_refs: Vec<String>,
    pub quality_score: u8,
    pub lineage: Vec<String>,
    pub capability_affinity: Vec<String>,
    pub projection_policy: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProcedureGenome {
    pub goal: String,
    pub prerequisites: Vec<String>,
    pub steps: Vec<String>,
    pub forbidden_zones: Vec<String>,
    pub failure_review: Vec<String>,
    pub revision_sources: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillEvolutionReport {
    pub added: Vec<String>,
    pub merged: Vec<String>,
    pub retired: Vec<String>,
    pub demoted: Vec<String>,
    pub rejected: Vec<String>,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskExperienceToProcedure {
    pub task_id: String,
    pub proposal_id: String,
    pub evidence_refs: Vec<String>,
    pub submitted_to_runtime_write: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryOperationSkill {
    pub operation: String,
    pub governance_strategy: String,
    pub executor_authorized: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryAutopilotPlan {
    pub profile: ProfileId,
    pub jobs: Vec<String>,
    pub deferred_jobs: Vec<String>,
    pub mutation_policy: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryHygieneDiff {
    pub deduplicated: Vec<String>,
    pub merged: Vec<String>,
    pub stale: Vec<String>,
    pub conflicts: Vec<String>,
    pub privacy_risks: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConsolidationProposal {
    pub proposal_id: String,
    pub source_refs: Vec<String>,
    pub candidate_refs: Vec<String>,
    pub requires_write_governance: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportanceDecayModel {
    pub felt_significance_weight: u8,
    pub use_count_weight: u8,
    pub recency_weight: u8,
    pub evidence_quality_weight: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutopilotAuditReport {
    pub job_id: String,
    pub profile: ProfileId,
    pub budget_reason: String,
    pub mutation_decision: String,
    pub lifecycle_event_ref: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultManifest {
    pub identity_id: String,
    pub profile: ProfileId,
    pub store_backend: String,
    pub snapshot_fingerprint: String,
    pub event_fingerprint: String,
    pub privacy_policy_fingerprint: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncryptedSnapshotEnvelope {
    pub envelope_id: String,
    pub cipher: String,
    pub key_ref: String,
    pub snapshot_fingerprint: String,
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultMigrationPreflight {
    pub source_profile: ProfileId,
    pub target_profile: ProfileId,
    pub snapshot_fingerprint: String,
    pub event_fingerprint: String,
    pub privacy_policy_fingerprint: String,
    pub source_schema_id: String,
    pub target_schema_id: String,
    pub schema_allowed: bool,
    pub capability_allowed: bool,
    pub privacy_allowed: bool,
    pub lineage_allowed: bool,
    pub passed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceTrustRecord {
    pub device_id: String,
    pub trust_scope: String,
    pub memory_runtime_authorized: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactSoulProfile {
    pub self_core: String,
    pub relationship_posture: String,
    pub privacy_digest: String,
    pub projection_digest: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactGraphIndex {
    pub node_ids: Vec<String>,
    pub edge_ids: Vec<String>,
    pub evidence_fingerprints: Vec<String>,
    pub memory_budget_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EdgeMemoryBudgetReport {
    pub profile: ProfileId,
    pub binary_size_bytes: u64,
    pub heap_bytes: u64,
    pub stack_bytes: u64,
    pub store_size_bytes: u64,
    pub projection_size_chars: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceSyncProposal {
    pub proposal_id: String,
    pub device_id: String,
    pub summary_refs: Vec<String>,
    pub governed_by_full_runtime: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EdgeRecoveryFixture {
    pub fixture_id: String,
    pub failure_mode: String,
    pub expected_recovery_report: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSurface {
    pub surface_id: String,
    pub report_api: String,
    pub private_raw_allowed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchApiMap {
    pub surfaces: Vec<WorkbenchSurface>,
    pub missing_report_apis: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoulKernel2GateReport {
    pub release_gate_passed: bool,
    pub accepted_proposals: usize,
    pub rejected_or_deferred_proposals: usize,
    pub feedback_surfaces_applied: Vec<String>,
    pub blocked_reasons: Vec<String>,
    pub contract_only_capabilities: Vec<String>,
}

pub fn build_soul_kernel2_gate_report(
    proposals: Vec<SoulGrowthProposal>,
    regression_suite: SoulRegressionSuite,
    feedback: SoulFeedbackReport,
) -> SoulKernel2GateReport {
    let mut blocked_reasons = Vec::new();
    if regression_suite.privacy_leakage_count > 0 {
        blocked_reasons.push("privacy_leakage_detected".to_string());
    }
    if regression_suite.soul_regression_count > 0 {
        blocked_reasons.push("soul_regression_detected".to_string());
    }
    if !regression_suite.passed {
        blocked_reasons.push("soul_regression_suite_failed".to_string());
    }

    for proposal in &proposals {
        let validation = proposal.validate_contract();
        if !validation.accepted {
            blocked_reasons.push(validation.reason);
        }
    }

    let accepted_proposals = proposals
        .iter()
        .filter(|proposal| proposal.decision == SoulGrowthDecision::Accepted)
        .count();
    let rejected_or_deferred_proposals = proposals.len().saturating_sub(accepted_proposals);
    let mut feedback_surfaces_applied = Vec::new();
    if feedback.reply_applied {
        feedback_surfaces_applied.push("reply".to_string());
    }
    if feedback.initiative_applied {
        feedback_surfaces_applied.push("initiative".to_string());
    }
    if feedback.strategy_applied {
        feedback_surfaces_applied.push("strategy".to_string());
    }
    if feedback.evidence_refs.is_empty() && !feedback_surfaces_applied.is_empty() {
        blocked_reasons.push("soul_feedback_evidence_missing".to_string());
    }

    SoulKernel2GateReport {
        release_gate_passed: blocked_reasons.is_empty(),
        accepted_proposals,
        rejected_or_deferred_proposals,
        feedback_surfaces_applied,
        blocked_reasons,
        contract_only_capabilities: vec![
            "runtime_soul_mutation_apply".to_string(),
            "relationship_boundary_mutation_apply".to_string(),
        ],
    }
}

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
