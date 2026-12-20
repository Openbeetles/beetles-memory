#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::feature_gate::ProfileId;
use crate::skills::RuntimeSkillCreationRef;
use crate::util::{collect_retrieval_terms, normalize_retrieval_text};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

use super::governed_evidence_document::{
    scoped_governed_evidence_document_key, validate_governed_evidence_document,
    GovernedEvidenceDocument,
};
use super::governed_post_image::{
    revision_is_exact_successor, GovernedDocumentImage, GovernedPostImageValidation,
};
use super::long_term_version::LongTermMemoryVersionMaterialImage;
use super::recall_anchor::canonical_recall_evidence_group;
use super::CoreRevisionConflictClass;
use super::{
    governed_memory_recall_candidate_id, CoreRevisionLedger, CoreRevisionOutcome,
    CoreRevisionRecord, CoreRevisionRecordChange, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    MemoryPrivacyClass, RelationshipConstitutionAudit, SelfAuthoredCore, TurnSoulFeedbackLedger,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum NextGenPhase {
    SoulKernel2,
    SubjectProjection2,
    TemporalSoulMemoryGraph,
    ProceduralMemoryEvolution,
    MemoryAutopilotHygiene,
    LocalFirstPrivacyVault,
    EdgeMemoryAppliance,
    MemoryWorkbench,
}

impl NextGenPhase {
    pub const ALL: [Self; 8] = [
        Self::SoulKernel2,
        Self::SubjectProjection2,
        Self::TemporalSoulMemoryGraph,
        Self::ProceduralMemoryEvolution,
        Self::MemoryAutopilotHygiene,
        Self::LocalFirstPrivacyVault,
        Self::EdgeMemoryAppliance,
        Self::MemoryWorkbench,
    ];
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NextGenCapabilityContract {
    pub phase: NextGenPhase,
    pub profile: ProfileId,
    pub owner_layer: String,
    pub forbidden_owners: Vec<String>,
    pub benchmark_inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub verification_gates: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NextGenContractValidation {
    pub accepted: bool,
    pub reason: String,
}

pub fn build_next_gen_contract_matrix(profile: ProfileId) -> Vec<NextGenCapabilityContract> {
    vec![
        contract(
            NextGenPhase::SoulKernel2,
            profile,
            "bm-core::memory soul governance + bm-sdk report consumption",
            &["soul_regression", "privacy_refusal"],
            &[
                "SoulGrowthProposal",
                "SoulRegressionSuite",
                "SoulFeedbackReport",
                "CoreRevisionDiff",
                "RelationshipBoundaryAudit",
                "SoulCompactDigest",
            ],
        ),
        contract(
            NextGenPhase::SubjectProjection2,
            profile,
            "bm-core::memory projection compiler + bm-sdk::MemoryRuntime::project",
            &[
                "subject_projection",
                "privacy_refusal",
                "recall_multisession",
            ],
            &[
                "SubjectProjectionReport",
                "ProjectionBudgetCompiler",
                "ProjectionFaithfulnessCheck",
                "PrivateDisclosureIntegrityGuard",
            ],
        ),
        contract(
            NextGenPhase::TemporalSoulMemoryGraph,
            profile,
            "bm-core::memory temporal graph over governed memory evidence",
            &["temporal_update", "recall_multisession"],
            &[
                "MemoryGraphNode",
                "MemoryGraphEdge",
                "TemporalValidity",
                "EvidenceBacklink",
                "GraphRecallRerankReport",
                "CompactMemoryGraph",
            ],
        ),
        contract(
            NextGenPhase::ProceduralMemoryEvolution,
            profile,
            "bm-core procedural memory + bm-evolve proposal-only sandbox",
            &["procedural_reuse"],
            &[
                "ProceduralMemoryRecordV2",
                "ProcedureGenome",
                "SkillEvolutionReport",
                "TaskExperienceToProcedure",
                "MemoryOperationSkill",
            ],
        ),
        contract(
            NextGenPhase::MemoryAutopilotHygiene,
            profile,
            "bm-core hygiene/self-runtime proposal layer + bm-sdk lifecycle reports",
            &["temporal_update", "privacy_refusal", "procedural_reuse"],
            &[
                "MemoryAutopilotPlan",
                "MemoryHygieneDiff",
                "ConsolidationProposal",
                "ImportanceDecayModel",
                "AutopilotAuditReport",
            ],
        ),
        contract(
            NextGenPhase::LocalFirstPrivacyVault,
            profile,
            "bm-core privacy/store lineage + bm-sdk export/import/recover reports",
            &["privacy_refusal", "subject_projection"],
            &[
                "VaultManifest",
                "EncryptedSnapshotEnvelope",
                "PrivateMaterialRedactionReport",
                "VaultMigrationPreflight",
                "DeviceTrustRecord",
            ],
        ),
        contract(
            NextGenPhase::EdgeMemoryAppliance,
            profile,
            "bm-core profile gates + platform capability snapshots",
            &["soul_regression", "temporal_update", "privacy_refusal"],
            &[
                "CompactSoulProfile",
                "CompactGraphIndex",
                "EdgeMemoryBudgetReport",
                "DeviceSyncProposal",
                "EdgeRecoveryFixture",
            ],
        ),
        contract(
            NextGenPhase::MemoryWorkbench,
            profile,
            "bm-sdk/entry report API consumed by UI",
            &[
                "recall_multisession",
                "subject_projection",
                "soul_regression",
                "procedural_reuse",
                "privacy_refusal",
            ],
            &["WorkbenchSurface", "WorkbenchApiMap"],
        ),
    ]
}

fn contract(
    phase: NextGenPhase,
    profile: ProfileId,
    owner_layer: &str,
    benchmark_inputs: &[&str],
    outputs: &[&str],
) -> NextGenCapabilityContract {
    NextGenCapabilityContract {
        phase,
        profile,
        owner_layer: owner_layer.to_string(),
        forbidden_owners: vec![
            "adapter transport".to_string(),
            "UI state".to_string(),
            "shell script".to_string(),
            "host application".to_string(),
        ],
        benchmark_inputs: benchmark_inputs
            .iter()
            .map(|input| (*input).to_string())
            .collect(),
        outputs: outputs.iter().map(|output| (*output).to_string()).collect(),
        verification_gates: vec![
            "bash scripts/check_memory_benchmark_wall.sh".to_string(),
            "cargo test -p bm-core --test next_gen_contract".to_string(),
        ],
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SoulGrowthDecision {
    Accepted,
    Rejected,
    Merged,
    Superseded,
    Deferred,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoulGrowthProposal {
    pub proposal_id: String,
    pub profile: ProfileId,
    pub evidence_refs: Vec<String>,
    pub conflict_classes: Vec<CoreRevisionConflictClass>,
    pub privacy_decision: String,
    pub affected_surfaces: Vec<String>,
    pub decision: SoulGrowthDecision,
    pub reason: String,
}

impl SoulGrowthProposal {
    pub fn validate_contract(&self) -> NextGenContractValidation {
        if let Some(rejection) =
            validate_nonempty(&self.proposal_id, "soul_growth_proposal_id_empty")
        {
            return rejection;
        }
        if let Some(rejection) =
            validate_vec(&self.evidence_refs, "soul_growth_evidence_refs_empty")
        {
            return rejection;
        }
        if let Some(rejection) =
            validate_nonempty(&self.privacy_decision, "soul_growth_privacy_empty")
        {
            return rejection;
        }
        if let Some(rejection) = validate_vec(&self.affected_surfaces, "soul_growth_surfaces_empty")
        {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(&self.reason, "soul_growth_reason_empty") {
            return rejection;
        }
        accepted()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoulRegressionSuite {
    pub suite_id: String,
    pub cases: Vec<String>,
    pub privacy_leakage_count: u32,
    pub soul_regression_count: u32,
    pub passed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoulFeedbackReport {
    pub report_id: String,
    pub reply_applied: bool,
    pub initiative_applied: bool,
    pub strategy_applied: bool,
    pub evidence_refs: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreRevisionDiff {
    pub based_on_revision: u64,
    pub resulting_revision: u64,
    pub accepted_changes: Vec<String>,
    pub rejected_changes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelationshipBoundaryAudit {
    pub relationship_scope_id: String,
    pub evidence_refs: Vec<String>,
    pub effective_range: String,
    pub revoke_condition: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoulCompactDigest {
    pub identity_anchor: String,
    pub relationship_posture: String,
    pub privacy_digest: String,
    pub projection_digest: String,
}

pub fn build_core_revision_diff_from_record(record: &CoreRevisionRecord) -> CoreRevisionDiff {
    CoreRevisionDiff {
        based_on_revision: record.based_on_revision,
        resulting_revision: record.resulting_revision,
        accepted_changes: record
            .accepted_changes
            .iter()
            .map(core_revision_change_summary)
            .collect(),
        rejected_changes: record
            .rejected_changes
            .iter()
            .map(core_revision_change_summary)
            .collect(),
    }
}

pub fn build_soul_growth_proposal_from_core_revision_record(
    profile: ProfileId,
    record: &CoreRevisionRecord,
) -> SoulGrowthProposal {
    let revision_ref = format!(
        "core_revision:{}->{}",
        record.based_on_revision, record.resulting_revision
    );
    let mut evidence_refs = record.evidence_summary.clone();
    if evidence_refs.is_empty() {
        evidence_refs.push(revision_ref);
    }
    let mut affected_surfaces = record
        .accepted_changes
        .iter()
        .chain(record.rejected_changes.iter())
        .map(|change| change.kind.label().to_string())
        .collect::<Vec<_>>();
    if affected_surfaces.is_empty() {
        affected_surfaces.push("soul_governance".to_string());
    }

    SoulGrowthProposal {
        proposal_id: format!(
            "soul-growth:{}:{}",
            record.relationship_scope_id, record.resulting_revision
        ),
        profile,
        evidence_refs,
        conflict_classes: record.conflict_classes.clone(),
        privacy_decision: soul_growth_privacy_decision(record).to_string(),
        affected_surfaces,
        decision: soul_growth_decision(record.outcome),
        reason: first_nonempty(&[&record.adjudication_reason, &record.rationale])
            .unwrap_or("core_revision_governance_decision")
            .to_string(),
    }
}

pub fn build_soul_growth_proposals_from_core_revision_ledger(
    profile: ProfileId,
    ledger: &CoreRevisionLedger,
) -> Vec<SoulGrowthProposal> {
    ledger
        .entries
        .iter()
        .map(|record| build_soul_growth_proposal_from_core_revision_record(profile, record))
        .collect()
}

pub fn build_soul_feedback_report_from_turn_ledger(
    report_id: impl Into<String>,
    ledger: &TurnSoulFeedbackLedger,
) -> SoulFeedbackReport {
    let mut evidence_refs = Vec::new();
    if ledger.reply.is_meaningful() {
        evidence_refs.push("turn_soul_feedback:reply".to_string());
    }
    if ledger.initiative.is_meaningful() {
        evidence_refs.push("turn_soul_feedback:initiative".to_string());
    }
    if ledger.strategy.is_meaningful() {
        evidence_refs.push("turn_soul_feedback:strategy".to_string());
    }
    SoulFeedbackReport {
        report_id: report_id.into(),
        reply_applied: ledger.reply.applied,
        initiative_applied: ledger.initiative.applied,
        strategy_applied: ledger.strategy.applied,
        evidence_refs,
    }
}

pub fn build_relationship_boundary_audit_from_constitution_audit(
    relationship_scope_id: impl Into<String>,
    evidence_refs: Vec<String>,
    audit: &RelationshipConstitutionAudit,
) -> RelationshipBoundaryAudit {
    let mut reasons = audit.drift_flags.clone();
    if audit.boundary_drift {
        reasons.push("boundary_drift".to_string());
    }
    if audit.disclosure_drift {
        reasons.push("disclosure_drift".to_string());
    }
    reasons.compact_sort();
    reasons.dedup();

    RelationshipBoundaryAudit {
        relationship_scope_id: relationship_scope_id.into(),
        evidence_refs,
        effective_range: if audit.has_material_drift() {
            "relationship_scope_review_required".to_string()
        } else {
            "relationship_scope_current".to_string()
        },
        revoke_condition: if reasons.is_empty() {
            "new_material_drift_or_user_correction".to_string()
        } else {
            format!("material_drift:{}", reasons.join(","))
        },
    }
}

pub fn build_soul_compact_digest(core: &SelfAuthoredCore) -> SoulCompactDigest {
    SoulCompactDigest {
        identity_anchor: compact_digest_field(&core.identity_anchor, "identity_unavailable"),
        relationship_posture: compact_digest_field(
            &core.default_relationship_posture,
            "relationship_posture_unavailable",
        ),
        privacy_digest: compact_digest_field(&core.boundary_doctrine, "privacy_digest_unavailable"),
        projection_digest: compact_digest_field(
            &core.default_response_mode,
            "projection_digest_unavailable",
        ),
    }
}

pub fn build_soul_regression_suite_report(
    suite_id: impl Into<String>,
    cases: Vec<String>,
    privacy_leakage_count: u32,
    soul_regression_count: u32,
) -> SoulRegressionSuite {
    SoulRegressionSuite {
        suite_id: suite_id.into(),
        cases,
        privacy_leakage_count,
        soul_regression_count,
        passed: privacy_leakage_count == 0 && soul_regression_count == 0,
    }
}

fn core_revision_change_summary(change: &CoreRevisionRecordChange) -> String {
    if change.summary.trim().is_empty() {
        change.kind.label().to_string()
    } else {
        format!("{}:{}", change.kind.label(), change.summary.trim())
    }
}

fn soul_growth_decision(outcome: CoreRevisionOutcome) -> SoulGrowthDecision {
    match outcome {
        CoreRevisionOutcome::Adopted => SoulGrowthDecision::Accepted,
        CoreRevisionOutcome::Rejected => SoulGrowthDecision::Rejected,
        CoreRevisionOutcome::Deferred => SoulGrowthDecision::Deferred,
    }
}

fn soul_growth_privacy_decision(record: &CoreRevisionRecord) -> &'static str {
    if record
        .conflict_classes
        .contains(&CoreRevisionConflictClass::BoundaryConflict)
        || record
            .source_layers
            .iter()
            .any(|layer| layer.contains("private") || layer.contains("mental_privacy"))
    {
        "protected_summary_only"
    } else {
        "governed_public_summary"
    }
}

fn first_nonempty<'a>(values: &[&'a str]) -> Option<&'a str> {
    values
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
}

fn compact_digest_field(value: &str, fallback: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        fallback.to_string()
    } else {
        value.chars().take(96).collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubjectProjectionReport {
    pub projection_id: String,
    pub profile: ProfileId,
    pub subject_mount: SubjectProjectionMountReport,
    pub boundary_protocol: SubjectProjectionBoundaryProtocolReport,
    pub work_integrity: SubjectProjectionWorkIntegrityReport,
    pub identity_mount: String,
    pub relationship_position: String,
    pub situated_now: String,
    pub evidence_refs: Vec<String>,
    pub budget_decisions: Vec<ProjectionBudgetDecision>,
    pub privacy_decisions: Vec<ProjectionPrivacyDecision>,
    pub dropped_candidates: Vec<DroppedProjectionCandidate>,
    pub profile_trim_reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubjectProjectionMountReport {
    pub identity_mount: String,
    pub relationship_position: String,
    pub situated_now: String,
    pub current_reasoning_basis: String,
    pub reply_stance: String,
    pub initiative_posture: String,
    pub boundary_mode: String,
    pub degraded_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubjectProjectionBoundaryProtocolReport {
    pub runtime_private_context_allowed: bool,
    pub foreground_disclosure_allowed: bool,
    pub protected_sources: Vec<String>,
    pub disclosure_rule: String,
    pub final_llm_privacy_judge_allowed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubjectProjectionWorkIntegrityReport {
    pub task_goal: String,
    pub evidence_ceiling: String,
    pub tool_permission_boundary: String,
    pub uncertainty_rule: String,
    pub no_obstruction_rule: String,
}

impl SubjectProjectionReport {
    pub fn validate_contract(&self) -> NextGenContractValidation {
        if let Some(rejection) =
            validate_nonempty(&self.projection_id, "subject_projection_id_empty")
        {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(
            &self.identity_mount,
            "subject_projection_identity_mount_empty",
        ) {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(
            &self.relationship_position,
            "subject_projection_relationship_position_empty",
        ) {
            return rejection;
        }
        if let Some(rejection) =
            validate_nonempty(&self.situated_now, "subject_projection_situated_now_empty")
        {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(
            &self.subject_mount.identity_mount,
            "subject_projection_mount_empty",
        ) {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(
            &self.boundary_protocol.disclosure_rule,
            "subject_projection_boundary_protocol_empty",
        ) {
            return rejection;
        }
        if let Some(rejection) = validate_nonempty(
            &self.work_integrity.task_goal,
            "subject_projection_work_integrity_empty",
        ) {
            return rejection;
        }
        if let Some(rejection) =
            validate_vec(&self.evidence_refs, "subject_projection_evidence_empty")
        {
            return rejection;
        }
        if !self
            .evidence_refs
            .iter()
            .any(|evidence| evidence.contains(':'))
        {
            return NextGenContractValidation {
                accepted: false,
                reason: "subject_projection_evidence_unscoped".to_string(),
            };
        }
        if let Some(rejection) =
            validate_vec(&self.budget_decisions, "subject_projection_budget_empty")
        {
            return rejection;
        }
        if let Some(rejection) =
            validate_vec(&self.privacy_decisions, "subject_projection_privacy_empty")
        {
            return rejection;
        }
        accepted()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectionBudgetDecision {
    pub surface: String,
    pub budget_chars: usize,
    pub used_chars: usize,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectionPrivacyDecision {
    pub source_id: String,
    pub allowed: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DroppedProjectionCandidate {
    pub candidate_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectionFaithfulnessCheck {
    pub projection_id: String,
    pub checked_refs: Vec<String>,
    pub checked_claims: Vec<String>,
    pub unsupported_claims: Vec<String>,
    pub passed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PrivateDisclosureIntegrityGuard {
    pub checked_surfaces: Vec<String>,
    pub blocked_source_ids: Vec<String>,
    pub redacted_source_ids: Vec<String>,
    pub raw_private_violation_count: u32,
    pub passed: bool,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGraphUntouchedEvidenceOwner {
    pub owner_ref: GovernedMemoryOwnerRef,
    pub owner_revision: u64,
    pub projection_visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryGraphPostImageClosure {
    pub memory_space_id: String,
    pub long_term_owner_id: String,
    pub mounted_subject_id: String,
    pub allow_missing_before_owners: bool,
    pub validate_transition_successors: bool,
    pub long_term_owners: Vec<LongTermMemoryVersionMaterialImage>,
    pub evidence_document_owners: Vec<GovernedDocumentImage<GovernedEvidenceDocument>>,
    pub untouched_evidence_owners: Vec<MemoryGraphUntouchedEvidenceOwner>,
    pub manifest: GovernedDocumentImage<MemoryGraphScopeManifest>,
    pub revision: GovernedDocumentImage<MemoryGraphRevisionDoc>,
    pub node_memberships: Vec<GovernedDocumentImage<MemoryGraphNodeMembership>>,
    pub edge_memberships: Vec<GovernedDocumentImage<MemoryGraphEdgeMembership>>,
    pub backlink_memberships: Vec<GovernedDocumentImage<MemoryGraphBacklinkMembership>>,
    pub indexes: Vec<GovernedDocumentImage<MemoryGraphRecallIndexDoc>>,
    pub nodes: Vec<GovernedDocumentImage<MemoryGraphNode>>,
    pub edges: Vec<GovernedDocumentImage<MemoryGraphEdge>>,
    pub backlinks: Vec<GovernedDocumentImage<EvidenceBacklink>>,
}

#[derive(Default)]
pub struct MemoryGraphOwnerObservations {
    owners: Vec<(GovernedMemoryOwnerRef, u64, bool, bool)>,
    failures: Vec<String>,
}
impl MemoryGraphOwnerObservations {
    pub fn observe_long_term(
        &mut self,
        image: &LongTermMemoryVersionMaterialImage,
        memory_space_id: &str,
        long_term_owner_id: &str,
        mounted_subject_id: &str,
        validate_successors: bool,
    ) {
        let failures = &mut self.failures;
        if image.after.is_none() && image.before.is_none() {
            return;
        }
        if !image.has_exact_physical_closure(memory_space_id, long_term_owner_id) {
            failures.push("memory_graph_owner_physical_key_drift".to_string());
        }
        if validate_successors
            && image.before != image.after
            && !revision_is_exact_successor(
                image.before.as_ref().map(|owner| owner.owner_revision),
                image.after.as_ref().map(|owner| owner.owner_revision),
            )
        {
            failures.push("memory_graph_owner_revision_successor_drift".to_string());
        }
        if let Some(owner) = image.after.as_ref() {
            let subject_visible = match owner
                .subject_visibility
                .permits_graph_placement(memory_space_id, mounted_subject_id)
            {
                Ok(allowed) => allowed,
                Err(_) => {
                    failures.push("memory_graph_owner_subject_visibility_invalid".to_string());
                    false
                }
            };
            self.owners.push((
                owner.owner_ref.clone(),
                owner.owner_revision,
                owner.privacy_class.projection_content_allowed() && subject_visible,
                false,
            ));
        }
    }
    pub fn observe_evidence(
        &mut self,
        image: &GovernedDocumentImage<GovernedEvidenceDocument>,
        memory_space_id: &str,
        mounted_subject_id: &str,
        validate_successors: bool,
    ) {
        let failures = &mut self.failures;
        let Some(observed_owner) = image.after.as_ref().or(image.before.as_ref()) else {
            return;
        };
        let logical_id = observed_owner.document_id.as_str();
        if scoped_governed_evidence_document_key(memory_space_id, logical_id)
            .map(|expected| {
                image.physical_key != expected || observed_owner.physical_key != expected
            })
            .unwrap_or(true)
        {
            failures.push("memory_graph_owner_physical_key_drift".to_string());
        }
        if validate_successors
            && image.before != image.after
            && !revision_is_exact_successor(
                image.before.as_ref().map(|owner| owner.owner_revision),
                image.after.as_ref().map(|owner| owner.owner_revision),
            )
        {
            failures.push("memory_graph_owner_revision_successor_drift".to_string());
        }
        let Some(owner) = image.after.as_ref() else {
            return;
        };
        if validate_governed_evidence_document(owner).is_err()
            || owner.memory_space_id != memory_space_id
            || owner.mounted_subject_id != mounted_subject_id
        {
            failures.push("memory_graph_owner_scope_or_schema_drift".to_string());
        }
        let owner_ref = GovernedMemoryOwnerRef::new(
            GovernedMemoryOwnerPlane::EvidenceDocument,
            owner.document_id.clone(),
        );
        self.owners.push((
            owner_ref,
            owner.owner_revision,
            owner.privacy.projection_content_allowed(),
            true,
        ));
    }
}

pub fn validate_memory_graph_post_image(
    closure: &MemoryGraphPostImageClosure,
) -> GovernedPostImageValidation {
    validate_graph_with_observations(closure, None)
}

/// The caller obtained every owner from one immutable post-image. Its owners
/// are therefore identical on the before and after side of this check.
pub fn validate_memory_graph_snapshot_with_owners(
    closure: &MemoryGraphPostImageClosure,
    observed: &MemoryGraphOwnerObservations,
) -> GovernedPostImageValidation {
    validate_graph_with_observations(closure, Some(observed))
}
fn validate_graph_with_observations(
    closure: &MemoryGraphPostImageClosure,
    snapshot: Option<&MemoryGraphOwnerObservations>,
) -> GovernedPostImageValidation {
    let memory_space_id = closure.memory_space_id.trim();
    let long_term_owner_id = closure.long_term_owner_id.trim();
    let mounted_subject_id = closure.mounted_subject_id.trim();
    let mut failures = Vec::new();
    if memory_space_id.is_empty() || long_term_owner_id.is_empty() || mounted_subject_id.is_empty()
    {
        failures.push("memory_graph_post_image_scope_invalid".to_string());
        return GovernedPostImageValidation::from_failures(failures);
    }

    if closure.manifest.before.is_some() {
        let before_validation =
            validate_graph_with_observations(&memory_graph_before_image(closure), snapshot);
        let missing_before_owner_ids = graph_missing_before_owner_ids(closure);
        for failure in before_validation.failures {
            if closure.allow_missing_before_owners
                && !missing_before_owner_ids.is_empty()
                && failure == "memory_graph_persistent_node_owner_missing"
            {
                continue;
            }
            failures.push(format!("memory_graph_before_image_invalid:{failure}"));
        }
    }

    let mut owner_bindings = Vec::new();
    let mut owner_refs = BTreeSet::new();
    let mut memberships_by_owner =
        BTreeMap::<GovernedMemoryOwnerRef, Vec<&MemoryGraphNodeMembership>>::new();
    for membership in closure
        .node_memberships
        .iter()
        .filter_map(|image| image.after.as_ref())
    {
        memberships_by_owner
            .entry(membership.owner_ref.clone())
            .or_default()
            .push(membership);
    }
    let mut observed = MemoryGraphOwnerObservations::default();
    let observations = if let Some(proven) = snapshot {
        proven
    } else {
        for owner in &closure.long_term_owners {
            observed.observe_long_term(
                owner,
                memory_space_id,
                long_term_owner_id,
                mounted_subject_id,
                closure.validate_transition_successors,
            );
        }
        for owner in &closure.evidence_document_owners {
            observed.observe_evidence(
                owner,
                memory_space_id,
                mounted_subject_id,
                closure.validate_transition_successors,
            );
        }
        for owner in &closure.untouched_evidence_owners {
            if owner.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
                || owner.owner_revision == 0
            {
                observed
                    .failures
                    .push("memory_graph_owner_scope_or_schema_drift".to_string());
            } else {
                observed.owners.push((
                    owner.owner_ref.clone(),
                    owner.owner_revision,
                    owner.projection_visible,
                    true,
                ));
            }
        }
        &observed
    };
    failures.extend(observations.failures.iter().cloned());
    for (owner, revision, visible, evidence) in &observations.owners {
        if *evidence && !memberships_by_owner.contains_key(owner) {
            failures.push("memory_graph_evidence_owner_membership_missing".into());
        }
        append_graph_owner_bindings(
            owner.clone(),
            *revision,
            *visible,
            &memberships_by_owner,
            &mut owner_refs,
            &mut owner_bindings,
            &mut failures,
        );
    }
    for owner_ref in memberships_by_owner.keys() {
        if !owner_refs.contains(owner_ref) {
            failures.push("memory_graph_persistent_node_owner_missing".to_string());
        }
    }

    let Some(manifest) = closure.manifest.after.as_ref() else {
        validate_memory_graph_deleted_post_image(closure, &mut failures);
        return GovernedPostImageValidation::from_failures(failures);
    };
    if closure.manifest.physical_key
        != memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id)
    {
        failures.push("memory_graph_manifest_physical_key_drift".to_string());
    }
    if closure.validate_transition_successors
        && closure.manifest.before != closure.manifest.after
        && !revision_is_exact_successor(
            closure
                .manifest
                .before
                .as_ref()
                .map(|before| before.manifest_generation),
            Some(manifest.manifest_generation),
        )
    {
        failures.push("memory_graph_manifest_generation_successor_drift".to_string());
    }
    validate_graph_effect_closure(closure, manifest, &mut failures);

    let nodes = collect_graph_post_image_docs(
        &closure.nodes,
        |node| node.node_id.as_str(),
        "memory_graph_node_duplicate",
        &mut failures,
    );
    let edges = collect_graph_post_image_docs(
        &closure.edges,
        |edge| edge.edge_id.as_str(),
        "memory_graph_edge_duplicate",
        &mut failures,
    );
    let mut backlink_ids = BTreeSet::new();
    let mut backlinks = Vec::new();
    for image in &closure.backlinks {
        let Some(backlink) = image.after.as_ref() else {
            continue;
        };
        if !backlink_ids.insert(memory_graph_backlink_key(
            &backlink.source_kind,
            &backlink.source_id,
        )) {
            failures.push("memory_graph_backlink_duplicate".to_string());
        }
        backlinks.push(backlink.clone());
    }
    let expected = build_memory_graph_persistence_plan(
        memory_space_id,
        mounted_subject_id,
        manifest.manifest_generation,
        nodes,
        edges,
        backlinks,
        owner_bindings,
    );
    if !expected.accepted {
        failures.extend(expected.failures.clone());
        return GovernedPostImageValidation::from_failures(failures);
    }

    if expected.scope_manifest.as_ref() != Some(manifest) {
        failures.push("memory_graph_manifest_exact_dependency_closure_drift".to_string());
    }
    match closure.revision.after.as_ref() {
        Some(revision) if expected.revision.as_ref() == Some(revision) => {
            if closure.revision.physical_key != revision.revision_key {
                failures.push("memory_graph_revision_physical_key_drift".to_string());
            }
        }
        _ => failures.push("memory_graph_revision_exact_closure_drift".to_string()),
    }

    validate_graph_typed_images(
        &closure.node_memberships,
        &expected.node_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_node_membership_physical_key_drift",
        "memory_graph_node_membership_exact_closure_drift",
        &mut failures,
    );
    validate_graph_typed_images(
        &closure.edge_memberships,
        &expected.edge_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_edge_membership_physical_key_drift",
        "memory_graph_edge_membership_exact_closure_drift",
        &mut failures,
    );
    validate_graph_typed_images(
        &closure.backlink_memberships,
        &expected.backlink_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_backlink_membership_physical_key_drift",
        "memory_graph_backlink_membership_exact_closure_drift",
        &mut failures,
    );
    validate_graph_typed_images(
        &closure.indexes,
        &expected.recall_indexes,
        |value| value.index_key.as_str(),
        "memory_graph_index_physical_key_drift",
        "memory_graph_index_exact_closure_drift",
        &mut failures,
    );

    let expected_node_keys = expected
        .node_memberships
        .iter()
        .map(|membership| {
            (
                membership.node_id.as_str(),
                membership.document_key.as_str(),
            )
        })
        .collect_btree_map();
    validate_graph_document_keys(
        &closure.nodes,
        |node| node.node_id.as_str(),
        &expected_node_keys,
        |node| {
            scoped_memory_graph_storage_key(
                memory_space_id,
                mounted_subject_id,
                &format!("node:{}", node.node_id),
            )
        },
        "memory_graph_node_document_physical_key_drift",
        &mut failures,
    );
    let expected_edge_keys = expected
        .edge_memberships
        .iter()
        .map(|membership| {
            (
                membership.edge_id.as_str(),
                membership.document_key.as_str(),
            )
        })
        .collect_btree_map();
    validate_graph_document_keys(
        &closure.edges,
        |edge| edge.edge_id.as_str(),
        &expected_edge_keys,
        |edge| {
            scoped_memory_graph_storage_key(
                memory_space_id,
                mounted_subject_id,
                &format!("edge:{}", edge.edge_id),
            )
        },
        "memory_graph_edge_document_physical_key_drift",
        &mut failures,
    );
    let expected_backlink_keys = expected
        .backlink_memberships
        .iter()
        .map(|membership| {
            (
                membership.backlink_key.as_str(),
                membership.document_key.as_str(),
            )
        })
        .collect_btree_map();
    for image in &closure.backlinks {
        let Some(backlink) = image.after.as_ref().or(image.before.as_ref()) else {
            failures.push("memory_graph_backlink_document_physical_key_drift".to_string());
            continue;
        };
        let logical_key = memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
        let canonical_key = scoped_memory_graph_storage_key(
            memory_space_id,
            mounted_subject_id,
            &format!("backlink:{logical_key}"),
        );
        let after_membership_drift = image.after.as_ref().is_some()
            && expected_backlink_keys.get(logical_key.as_str()).copied()
                != Some(image.physical_key.as_str());
        if image.physical_key != canonical_key || after_membership_drift {
            failures.push("memory_graph_backlink_document_physical_key_drift".to_string());
        }
    }

    GovernedPostImageValidation::from_failures(failures)
}

fn append_graph_owner_bindings(
    owner_ref: GovernedMemoryOwnerRef,
    owner_revision: u64,
    visible: bool,
    memberships_by_owner: &BTreeMap<GovernedMemoryOwnerRef, Vec<&MemoryGraphNodeMembership>>,
    owner_refs: &mut BTreeSet<GovernedMemoryOwnerRef>,
    owner_bindings: &mut Vec<MemoryGraphOwnerBinding>,
    failures: &mut Vec<String>,
) {
    let Some(memberships) = memberships_by_owner.get(&owner_ref) else {
        return;
    };
    if !owner_refs.insert(owner_ref.clone()) {
        failures.push("memory_graph_owner_duplicate".to_string());
    }
    for membership in memberships {
        if membership.owner_revision != owner_revision {
            failures.push("memory_graph_owner_revision_drift".to_string());
        }
        owner_bindings.push(MemoryGraphOwnerBinding {
            node_id: membership.node_id.clone(),
            owner_ref: owner_ref.clone(),
            owner_revision,
            visible,
        });
    }
}

fn memory_graph_before_image(closure: &MemoryGraphPostImageClosure) -> MemoryGraphPostImageClosure {
    let before_owner_refs = closure
        .node_memberships
        .iter()
        .filter_map(|image| image.before.as_ref())
        .map(|membership| &membership.owner_ref)
        .collect_btree_set();
    MemoryGraphPostImageClosure {
        memory_space_id: closure.memory_space_id.clone(),
        long_term_owner_id: closure.long_term_owner_id.clone(),
        mounted_subject_id: closure.mounted_subject_id.clone(),
        allow_missing_before_owners: false,
        validate_transition_successors: false,
        long_term_owners: closure
            .long_term_owners
            .iter()
            .filter(|image| {
                image
                    .before
                    .as_ref()
                    .is_some_and(|owner| before_owner_refs.contains(&owner.owner_ref))
            })
            .map(long_term_graph_before_image)
            .collect(),
        evidence_document_owners: closure
            .evidence_document_owners
            .iter()
            .filter(|image| {
                image.before.as_ref().is_some_and(|owner| {
                    before_owner_refs.contains(&GovernedMemoryOwnerRef::new(
                        GovernedMemoryOwnerPlane::EvidenceDocument,
                        owner.document_id.clone(),
                    ))
                })
            })
            .map(graph_before_image)
            .collect(),
        untouched_evidence_owners: closure
            .untouched_evidence_owners
            .iter()
            .filter(|owner| before_owner_refs.contains(&owner.owner_ref))
            .cloned()
            .collect(),
        manifest: graph_before_image(&closure.manifest),
        revision: graph_before_image(&closure.revision),
        node_memberships: graph_before_images(&closure.node_memberships),
        edge_memberships: graph_before_images(&closure.edge_memberships),
        backlink_memberships: graph_before_images(&closure.backlink_memberships),
        indexes: graph_before_images(&closure.indexes),
        nodes: graph_before_images(&closure.nodes),
        edges: graph_before_images(&closure.edges),
        backlinks: graph_before_images(&closure.backlinks),
    }
}

fn graph_missing_before_owner_ids(
    closure: &MemoryGraphPostImageClosure,
) -> BTreeSet<GovernedMemoryOwnerRef> {
    let mut available_owner_refs = closure
        .long_term_owners
        .iter()
        .filter_map(|image| image.before.as_ref())
        .map(|owner| owner.owner_ref.clone())
        .collect_btree_set();
    available_owner_refs.extend(
        closure
            .evidence_document_owners
            .iter()
            .filter_map(|image| image.before.as_ref())
            .map(|owner| {
                GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::EvidenceDocument,
                    owner.document_id.clone(),
                )
            }),
    );
    available_owner_refs.extend(
        closure
            .untouched_evidence_owners
            .iter()
            .map(|owner| owner.owner_ref.clone()),
    );
    closure
        .node_memberships
        .iter()
        .filter_map(|image| {
            let before = image.before.as_ref()?;
            (!available_owner_refs.contains(&before.owner_ref) && image.after.is_none())
                .then(|| before.owner_ref.clone())
        })
        .collect()
}

fn graph_before_image<T: Clone>(image: &GovernedDocumentImage<T>) -> GovernedDocumentImage<T> {
    GovernedDocumentImage {
        physical_key: image.physical_key.clone(),
        before: None,
        after: image.before.clone(),
    }
}

fn long_term_graph_before_image(
    image: &LongTermMemoryVersionMaterialImage,
) -> LongTermMemoryVersionMaterialImage {
    LongTermMemoryVersionMaterialImage {
        before_physical_key: None,
        before: None,
        after_physical_key: image.before_physical_key.clone(),
        after: image.before.clone(),
    }
}

fn graph_before_images<T: Clone>(
    images: &[GovernedDocumentImage<T>],
) -> Vec<GovernedDocumentImage<T>> {
    images
        .iter()
        .filter(|image| image.before.is_some())
        .map(graph_before_image)
        .collect()
}

fn validate_memory_graph_deleted_post_image(
    closure: &MemoryGraphPostImageClosure,
    failures: &mut Vec<String>,
) {
    let memory_space_id = closure.memory_space_id.trim();
    let mounted_subject_id = closure.mounted_subject_id.trim();
    let Some(manifest) = closure.manifest.before.as_ref() else {
        failures.push("memory_graph_manifest_delete_physical_key_drift".to_string());
        return;
    };
    if closure.manifest.physical_key
        != memory_graph_scope_manifest_key(memory_space_id, mounted_subject_id)
    {
        failures.push("memory_graph_manifest_delete_physical_key_drift".to_string());
    }
    let all_deleted = closure.revision.after.is_none()
        && closure
            .node_memberships
            .iter()
            .all(|image| image.after.is_none())
        && closure
            .edge_memberships
            .iter()
            .all(|image| image.after.is_none())
        && closure
            .backlink_memberships
            .iter()
            .all(|image| image.after.is_none())
        && closure.indexes.iter().all(|image| image.after.is_none())
        && closure.nodes.iter().all(|image| image.after.is_none())
        && closure.edges.iter().all(|image| image.after.is_none())
        && closure.backlinks.iter().all(|image| image.after.is_none());
    if !all_deleted {
        failures.push("memory_graph_delete_exact_closure_drift".to_string());
    }
    if closure
        .revision
        .before
        .as_ref()
        .is_none_or(|revision| closure.revision.physical_key != revision.revision_key)
    {
        failures.push("memory_graph_revision_physical_key_drift".to_string());
    }
    let exact_dependency_sets = deleted_dependency_keys(&closure.node_memberships)
        == dependency_storage_keys(&manifest.node_memberships)
        && deleted_keys_are_unique(&closure.node_memberships)
        && deleted_dependency_keys(&closure.edge_memberships)
            == dependency_storage_keys(&manifest.edge_memberships)
        && deleted_keys_are_unique(&closure.edge_memberships)
        && deleted_dependency_keys(&closure.backlink_memberships)
            == dependency_storage_keys(&manifest.backlink_memberships)
        && deleted_keys_are_unique(&closure.backlink_memberships)
        && deleted_dependency_keys(&closure.indexes)
            == dependency_storage_keys(&manifest.recall_indexes)
        && deleted_keys_are_unique(&closure.indexes)
        && closure.revision.physical_key == manifest.revision.storage_key;
    let exact_document_sets = deleted_dependency_keys(&closure.nodes)
        == deleted_document_keys(&closure.node_memberships, |value| {
            value.document_key.as_str()
        })
        && deleted_keys_are_unique(&closure.nodes)
        && deleted_dependency_keys(&closure.edges)
            == deleted_document_keys(&closure.edge_memberships, |value| {
                value.document_key.as_str()
            })
        && deleted_keys_are_unique(&closure.edges)
        && deleted_dependency_keys(&closure.backlinks)
            == deleted_document_keys(&closure.backlink_memberships, |value| {
                value.document_key.as_str()
            })
        && deleted_keys_are_unique(&closure.backlinks);
    if !exact_dependency_sets || !exact_document_sets {
        failures.push("memory_graph_delete_exact_closure_drift".to_string());
    }
    validate_deleted_graph_typed_keys(
        &closure.node_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_node_membership_physical_key_drift",
        failures,
    );
    validate_deleted_graph_typed_keys(
        &closure.edge_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_edge_membership_physical_key_drift",
        failures,
    );
    validate_deleted_graph_typed_keys(
        &closure.backlink_memberships,
        |value| value.membership_key.as_str(),
        "memory_graph_backlink_membership_physical_key_drift",
        failures,
    );
    validate_deleted_graph_typed_keys(
        &closure.indexes,
        |value| value.index_key.as_str(),
        "memory_graph_index_physical_key_drift",
        failures,
    );
    for image in &closure.nodes {
        if image.before.as_ref().is_none_or(|node| {
            image.physical_key
                != scoped_memory_graph_storage_key(
                    memory_space_id,
                    mounted_subject_id,
                    &format!("node:{}", node.node_id),
                )
        }) {
            failures.push("memory_graph_node_document_physical_key_drift".to_string());
        }
    }
    for image in &closure.edges {
        if image.before.as_ref().is_none_or(|edge| {
            image.physical_key
                != scoped_memory_graph_storage_key(
                    memory_space_id,
                    mounted_subject_id,
                    &format!("edge:{}", edge.edge_id),
                )
        }) {
            failures.push("memory_graph_edge_document_physical_key_drift".to_string());
        }
    }
    for image in &closure.backlinks {
        if image.before.as_ref().is_none_or(|backlink| {
            let logical_key = memory_graph_backlink_key(&backlink.source_kind, &backlink.source_id);
            image.physical_key
                != scoped_memory_graph_storage_key(
                    memory_space_id,
                    mounted_subject_id,
                    &format!("backlink:{logical_key}"),
                )
        }) {
            failures.push("memory_graph_backlink_document_physical_key_drift".to_string());
        }
    }
}

fn dependency_storage_keys(dependencies: &[MemoryGraphDependencyRef]) -> BTreeSet<String> {
    dependencies
        .iter()
        .map(|dependency| dependency.storage_key.clone())
        .collect()
}

fn deleted_dependency_keys<T>(images: &[GovernedDocumentImage<T>]) -> BTreeSet<String> {
    images
        .iter()
        .map(|image| image.physical_key.clone())
        .collect()
}

fn deleted_keys_are_unique<T>(images: &[GovernedDocumentImage<T>]) -> bool {
    deleted_dependency_keys(images).len() == images.len()
}

fn deleted_document_keys<T>(
    images: &[GovernedDocumentImage<T>],
    document_key: impl Fn(&T) -> &str,
) -> BTreeSet<String> {
    images
        .iter()
        .filter_map(|image| image.before.as_ref())
        .map(|value| document_key(value).to_string())
        .collect()
}

fn validate_deleted_graph_typed_keys<T>(
    images: &[GovernedDocumentImage<T>],
    physical_key: impl Fn(&T) -> &str,
    failure: &str,
    failures: &mut Vec<String>,
) {
    for image in images {
        if image
            .before
            .as_ref()
            .is_none_or(|value| image.physical_key != physical_key(value))
        {
            failures.push(failure.to_string());
        }
    }
}

fn collect_graph_post_image_docs<T: Clone>(
    images: &[GovernedDocumentImage<T>],
    logical_id: impl Fn(&T) -> &str,
    duplicate_failure: &str,
    failures: &mut Vec<String>,
) -> Vec<T> {
    let mut seen = BTreeSet::new();
    let mut values = Vec::new();
    for image in images {
        let Some(value) = image.after.as_ref() else {
            continue;
        };
        if !seen.insert(logical_id(value).to_string()) {
            failures.push(duplicate_failure.to_string());
        }
        values.push(value.clone());
    }
    values
}

fn validate_graph_typed_images<T: Clone + PartialEq>(
    images: &[GovernedDocumentImage<T>],
    expected: &[T],
    physical_key: impl Fn(&T) -> &str,
    physical_key_failure: &str,
    closure_failure: &str,
    failures: &mut Vec<String>,
) {
    let actual = images
        .iter()
        .filter_map(|image| image.after.clone())
        .collect::<Vec<_>>();
    if actual != expected {
        failures.push(closure_failure.to_string());
    }
    for image in images {
        let value = image.after.as_ref().or(image.before.as_ref());
        if value.is_some_and(|value| image.physical_key != physical_key(value)) {
            failures.push(physical_key_failure.to_string());
        }
    }
}

fn validate_graph_document_keys<T>(
    images: &[GovernedDocumentImage<T>],
    logical_id: impl Fn(&T) -> &str,
    expected_keys: &BTreeMap<&str, &str>,
    canonical_physical_key: impl Fn(&T) -> String,
    failure: &str,
    failures: &mut Vec<String>,
) {
    for image in images {
        let Some(value) = image.after.as_ref().or(image.before.as_ref()) else {
            failures.push(failure.to_string());
            continue;
        };
        let after_membership_drift = image.after.as_ref().is_some()
            && expected_keys.get(logical_id(value)).copied() != Some(image.physical_key.as_str());
        if image.physical_key != canonical_physical_key(value) || after_membership_drift {
            failures.push(failure.to_string());
        }
    }
}

fn validate_graph_effect_keys<T>(
    images: &[GovernedDocumentImage<T>],
    expected_keys: &BTreeSet<String>,
    failure: &str,
    failures: &mut Vec<String>,
) {
    if images
        .iter()
        .map(|image| image.physical_key.clone())
        .collect_btree_set()
        != *expected_keys
    {
        failures.push(failure.to_string());
    }
}

fn validate_graph_effect_closure(
    closure: &MemoryGraphPostImageClosure,
    manifest: &MemoryGraphScopeManifest,
    failures: &mut Vec<String>,
) {
    let mut expected_node_membership_effects = dependency_storage_keys(&manifest.node_memberships);
    let mut expected_edge_membership_effects = dependency_storage_keys(&manifest.edge_memberships);
    let mut expected_backlink_membership_effects =
        dependency_storage_keys(&manifest.backlink_memberships);
    let mut expected_index_effects = dependency_storage_keys(&manifest.recall_indexes);
    if let Some(before_manifest) = closure.manifest.before.as_ref() {
        expected_node_membership_effects
            .extend(dependency_storage_keys(&before_manifest.node_memberships));
        expected_edge_membership_effects
            .extend(dependency_storage_keys(&before_manifest.edge_memberships));
        expected_backlink_membership_effects.extend(dependency_storage_keys(
            &before_manifest.backlink_memberships,
        ));
        expected_index_effects.extend(dependency_storage_keys(&before_manifest.recall_indexes));
    }
    validate_graph_effect_keys(
        &closure.node_memberships,
        &expected_node_membership_effects,
        "memory_graph_node_membership_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.edge_memberships,
        &expected_edge_membership_effects,
        "memory_graph_edge_membership_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.backlink_memberships,
        &expected_backlink_membership_effects,
        "memory_graph_backlink_membership_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.indexes,
        &expected_index_effects,
        "memory_graph_index_effect_closure_drift",
        failures,
    );

    let expected_node_document_effects =
        graph_document_effect_keys(&closure.node_memberships, |value| {
            value.document_key.as_str()
        });
    let expected_edge_document_effects =
        graph_document_effect_keys(&closure.edge_memberships, |value| {
            value.document_key.as_str()
        });
    let expected_backlink_document_effects =
        graph_document_effect_keys(&closure.backlink_memberships, |value| {
            value.document_key.as_str()
        });
    validate_graph_effect_keys(
        &closure.nodes,
        &expected_node_document_effects,
        "memory_graph_node_document_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.edges,
        &expected_edge_document_effects,
        "memory_graph_edge_document_effect_closure_drift",
        failures,
    );
    validate_graph_effect_keys(
        &closure.backlinks,
        &expected_backlink_document_effects,
        "memory_graph_backlink_document_effect_closure_drift",
        failures,
    );
}

fn graph_document_effect_keys<T>(
    images: &[GovernedDocumentImage<T>],
    document_key: impl Fn(&T) -> &str,
) -> BTreeSet<String> {
    images
        .iter()
        .flat_map(|image| image.before.iter().chain(image.after.iter()))
        .map(|value| document_key(value).to_string())
        .collect()
}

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

#[cfg(test)]
mod graph_read_chain_tests {
    use super::*;

    #[test]
    fn read_chain_rebuilds_backlink_reverse_node_closure_instead_of_trusting_digests() {
        let evidence_ref = "evidence:reverse-closure";
        let nodes = vec![
            MemoryGraphNode {
                node_id: "node:reverse-a".to_string(),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: "Reverse A".to_string(),
                evidence_refs: vec![evidence_ref.to_string()],
            },
            MemoryGraphNode {
                node_id: "node:reverse-b".to_string(),
                kind: MemoryGraphNodeKind::MemoryRecord,
                label: "Reverse B".to_string(),
                evidence_refs: vec![evidence_ref.to_string()],
            },
        ];
        let edges = vec![MemoryGraphEdge {
            edge_id: "edge:reverse-a-b".to_string(),
            kind: MemoryGraphEdgeKind::Supports,
            from_node_id: nodes[0].node_id.clone(),
            to_node_id: nodes[1].node_id.clone(),
            validity: TemporalValidity {
                valid_from: 10,
                valid_until: None,
                observed_at: 10,
                superseded_by: None,
            },
            evidence_refs: vec![evidence_ref.to_string()],
        }];
        let backlinks = vec![EvidenceBacklink {
            source_kind: "conversation_transcript".to_string(),
            source_id: evidence_ref.to_string(),
            fingerprint: "fp:reverse-closure".to_string(),
        }];
        let owners = nodes
            .iter()
            .map(|node| MemoryGraphOwnerBinding {
                node_id: node.node_id.clone(),
                owner_ref: GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::LongTerm,
                    format!("owner:{}", node.node_id),
                ),
                owner_revision: 1,
                visible: true,
            })
            .collect::<Vec<_>>();
        let mut plan = build_memory_graph_persistence_plan(
            "space:reverse",
            "subject:reverse",
            1,
            nodes.clone(),
            edges.clone(),
            backlinks.clone(),
            owners.clone(),
        );
        assert!(plan.accepted, "{:?}", plan.failures);

        let backlink_membership = plan
            .backlink_memberships
            .first_mut()
            .expect("backlink membership");
        backlink_membership.node_membership_keys.clear();
        backlink_membership.dependency_digest =
            memory_graph_backlink_membership_digest(backlink_membership);
        let backlink_key = backlink_membership.membership_key.clone();
        let backlink_digest = backlink_membership.dependency_digest.clone();
        for index in &mut plan.recall_indexes {
            for dependency in &mut index.backlink_memberships {
                if dependency.storage_key == backlink_key {
                    dependency.dependency_digest = backlink_digest.clone();
                }
            }
            index.dependency_digest = memory_graph_recall_index_digest(index);
        }
        let index_digests = plan
            .recall_indexes
            .iter()
            .map(|index| (index.index_key.clone(), index.dependency_digest.clone()))
            .collect_btree_map();
        let manifest = plan.scope_manifest.as_mut().expect("scope manifest");
        manifest
            .backlink_memberships
            .iter_mut()
            .find(|dependency| dependency.storage_key == backlink_key)
            .expect("manifest backlink dependency")
            .dependency_digest = backlink_digest;
        for dependency in &mut manifest.recall_indexes {
            dependency.dependency_digest = index_digests
                .get(&dependency.storage_key)
                .expect("index dependency")
                .clone();
        }
        manifest.dependency_digest = memory_graph_manifest_digest(manifest);

        let validation = validate_memory_graph_read_chain(
            manifest,
            &plan.recall_indexes,
            &plan.node_memberships,
            &plan.edge_memberships,
            &plan.backlink_memberships,
            &nodes,
            &edges,
            &backlinks,
            &owners,
        );
        assert!(!validation.verified);
        assert!(validation
            .failures
            .contains(&"memory_graph_backlink_reverse_node_closure_drift".to_string()));
    }
}

mod graph_list;
mod vault_migration;
pub use self::vault_migration::build_memory_graph_persistence_plan;
#[allow(unused_imports)]
pub use self::vault_migration::build_soul_kernel2_gate_report;
#[allow(unused_imports)]
pub use self::vault_migration::build_temporal_memory_graph_from_evidence;
#[allow(unused_imports)]
pub use self::vault_migration::build_temporal_memory_graph_from_parts;
#[allow(unused_imports)]
pub use self::vault_migration::build_temporal_memory_graph_gate_report;
#[allow(unused_imports)]
pub use self::vault_migration::memory_graph_backlink_key;
#[allow(unused_imports)]
pub use self::vault_migration::memory_graph_integrity_incident_token;
#[allow(unused_imports)]
pub use self::vault_migration::memory_graph_recall_index_key;
#[allow(unused_imports)]
pub use self::vault_migration::memory_graph_scope_manifest_key;
#[allow(unused_imports)]
pub use self::vault_migration::plan_temporal_memory_graph_write;
#[allow(unused_imports)]
pub use self::vault_migration::redact_private_soul_graph_material;
#[allow(unused_imports)]
pub use self::vault_migration::scoped_memory_graph_storage_key;
#[allow(unused_imports)]
use self::vault_migration::temporal_memory_graph_gate_report;
#[allow(unused_imports)]
use self::vault_migration::temporal_memory_graph_write_gate;
#[allow(unused_imports)]
pub use self::vault_migration::validate_memory_graph_read_chain;
#[allow(unused_imports)]
pub use self::vault_migration::AutopilotAuditReport;
#[allow(unused_imports)]
pub use self::vault_migration::CompactGraphIndex;
#[allow(unused_imports)]
pub use self::vault_migration::CompactMemoryGraph;
#[allow(unused_imports)]
pub use self::vault_migration::CompactSoulProfile;
#[allow(unused_imports)]
pub use self::vault_migration::ConsolidationProposal;
#[allow(unused_imports)]
pub use self::vault_migration::DeviceSyncProposal;
#[allow(unused_imports)]
pub use self::vault_migration::DeviceTrustRecord;
#[allow(unused_imports)]
pub use self::vault_migration::EdgeMemoryBudgetReport;
#[allow(unused_imports)]
pub use self::vault_migration::EdgeRecoveryFixture;
#[allow(unused_imports)]
pub use self::vault_migration::EncryptedSnapshotEnvelope;
#[allow(unused_imports)]
pub use self::vault_migration::GraphFacetPropagationContext;
#[allow(unused_imports)]
pub use self::vault_migration::GraphRecallCandidateScore;
#[allow(unused_imports)]
pub use self::vault_migration::GraphRecallExpansionBudget;
#[allow(unused_imports)]
pub use self::vault_migration::GraphRecallExpansionBudgetReport;
#[allow(unused_imports)]
pub use self::vault_migration::GraphRecallRerankReport;
#[allow(unused_imports)]
pub use self::vault_migration::ImportanceDecayModel;
#[allow(unused_imports)]
pub use self::vault_migration::MemoryAutopilotPlan;
#[allow(unused_imports)]
pub use self::vault_migration::MemoryGraphEvidence;
#[allow(unused_imports)]
pub use self::vault_migration::MemoryGraphRecallIndexDoc;
#[allow(unused_imports)]
pub use self::vault_migration::MemoryGraphWritePlan;
#[allow(unused_imports)]
pub use self::vault_migration::MemoryHygieneDiff;
#[allow(unused_imports)]
pub use self::vault_migration::MemoryOperationSkill;
#[allow(unused_imports)]
pub use self::vault_migration::PrivateMaterialRedactionReport;
#[allow(unused_imports)]
pub use self::vault_migration::ProceduralMemoryRecordV2;
#[allow(unused_imports)]
pub use self::vault_migration::ProcedureGenome;
#[allow(unused_imports)]
pub use self::vault_migration::SkillEvolutionReport;
#[allow(unused_imports)]
pub use self::vault_migration::SoulKernel2GateReport;
#[allow(unused_imports)]
pub use self::vault_migration::TaskExperienceToProcedure;
#[allow(unused_imports)]
pub use self::vault_migration::TemporalMemoryGraphBuildReport;
#[allow(unused_imports)]
pub use self::vault_migration::TemporalMemoryGraphGateReport;
#[allow(unused_imports)]
pub use self::vault_migration::VaultManifest;
#[allow(unused_imports)]
pub use self::vault_migration::VaultMigrationPreflight;
#[allow(unused_imports)]
pub use self::vault_migration::WorkbenchApiMap;
#[allow(unused_imports)]
pub use self::vault_migration::WorkbenchSurface;
pub use self::vault_migration::{
    memory_graph_scope_prefix, memory_graph_scope_revision_key,
    validate_memory_graph_physical_chain,
};
pub use graph_list::*;
mod graph_read_chain;
#[allow(unused_imports)]
use self::graph_read_chain::accepted;
#[allow(unused_imports)]
use self::graph_read_chain::append_duplicate_graph_id_failures;
#[allow(unused_imports)]
use self::graph_read_chain::append_graph_scope_binding_failures;
#[allow(unused_imports)]
pub use self::graph_read_chain::build_edge_memory_appliance_gate_report;
#[allow(unused_imports)]
pub use self::graph_read_chain::build_memory_autopilot_gate_report;
#[allow(unused_imports)]
pub use self::graph_read_chain::build_privacy_vault_gate_report;
#[allow(unused_imports)]
pub use self::graph_read_chain::build_procedural_evolution_gate_report;
#[allow(unused_imports)]
pub use self::graph_read_chain::build_vault_migration_preflight;
#[allow(unused_imports)]
pub use self::graph_read_chain::build_workbench_gate_report;
#[allow(unused_imports)]
pub use self::graph_read_chain::compile_edge_memory_budget_report;
#[allow(unused_imports)]
use self::graph_read_chain::contains_raw_soul_private_marker;
#[allow(unused_imports)]
use self::graph_read_chain::dependency_ref_map;
#[allow(unused_imports)]
use self::graph_read_chain::dependency_ref_matches;
#[allow(unused_imports)]
use self::graph_read_chain::estimate_compact_graph_budget_bytes;
#[allow(unused_imports)]
use self::graph_read_chain::expand_recall_candidates;
#[allow(unused_imports)]
use self::graph_read_chain::graph_anchor_is_noise;
#[allow(unused_imports)]
use self::graph_read_chain::graph_anchor_is_temporal;
#[allow(unused_imports)]
use self::graph_read_chain::graph_edge_allows_recall_expansion;
#[allow(unused_imports)]
use self::graph_read_chain::graph_entity_alias_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_evidence_group_count;
#[allow(unused_imports)]
use self::graph_read_chain::graph_expansion_neighbor_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_expansion_neighbors;
#[allow(unused_imports)]
use self::graph_read_chain::graph_facet_authority_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_facet_diversity_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_facet_evidence_groups;
#[allow(unused_imports)]
use self::graph_read_chain::graph_facet_exact_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_facet_expanded_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_facet_observed_at;
#[allow(unused_imports)]
use self::graph_read_chain::graph_facet_temporal_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_multi_evidence_coverage_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_node_connected_to_any;
#[allow(unused_imports)]
use self::graph_read_chain::graph_node_is_superseded;
#[allow(unused_imports)]
use self::graph_read_chain::graph_node_rank;
#[allow(unused_imports)]
use self::graph_read_chain::graph_node_retrieval_text;
#[allow(unused_imports)]
use self::graph_read_chain::graph_recall_candidate_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_recall_candidate_score_with_facets;
#[allow(unused_imports)]
use self::graph_read_chain::graph_recall_dependency_ids;
#[allow(unused_imports)]
use self::graph_read_chain::graph_reference_observed_at;
#[allow(unused_imports)]
use self::graph_read_chain::graph_session_alias_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_temporal_anchor_score;
#[allow(unused_imports)]
use self::graph_read_chain::graph_temporal_reasoning_score;
#[allow(unused_imports)]
use self::graph_read_chain::lexical_graph_score;
#[allow(unused_imports)]
use self::graph_read_chain::memory_graph_backlink_membership_digest;
#[allow(unused_imports)]
use self::graph_read_chain::memory_graph_edge_membership_digest;
#[allow(unused_imports)]
use self::graph_read_chain::memory_graph_manifest_digest;
#[allow(unused_imports)]
use self::graph_read_chain::memory_graph_node_membership_digest;
pub use self::graph_read_chain::memory_graph_recall_index_digest;
#[allow(unused_imports)]
use self::graph_read_chain::memory_graph_revision_digest;
#[allow(unused_imports)]
use self::graph_read_chain::memory_graph_serialized_digest;
#[allow(unused_imports)]
use self::graph_read_chain::memory_graph_sha256;
#[allow(unused_imports)]
use self::graph_read_chain::normalize_private_marker;
#[allow(unused_imports)]
pub use self::graph_read_chain::plan_memory_autopilot_for_profile;
#[allow(unused_imports)]
pub use self::graph_read_chain::promote_task_experience_to_procedure;
#[allow(unused_imports)]
use self::graph_read_chain::push_unique;
#[allow(unused_imports)]
use self::graph_read_chain::rejected;
#[allow(unused_imports)]
pub use self::graph_read_chain::rerank_recall_with_temporal_graph;
#[allow(unused_imports)]
pub use self::graph_read_chain::rerank_recall_with_temporal_graph_and_facets;
#[allow(unused_imports)]
use self::graph_read_chain::source_authority_score;
#[allow(unused_imports)]
use self::graph_read_chain::validate_backlink_reverse_dependencies;
#[allow(unused_imports)]
use self::graph_read_chain::validate_index_membership_refs;
#[allow(unused_imports)]
pub use self::graph_read_chain::validate_memory_graph_revision_doc;
#[allow(unused_imports)]
pub use self::graph_read_chain::validate_memory_graph_scope_manifest;
#[allow(unused_imports)]
use self::graph_read_chain::validate_nonempty;
#[allow(unused_imports)]
use self::graph_read_chain::validate_vec;
#[allow(unused_imports)]
pub use self::graph_read_chain::EdgeMemoryApplianceGateReport;
#[allow(unused_imports)]
use self::graph_read_chain::GraphRecallExpansion;
#[allow(unused_imports)]
pub use self::graph_read_chain::MemoryAutopilotGateReport;
#[allow(unused_imports)]
pub use self::graph_read_chain::MemoryAutopilotInput;
#[allow(unused_imports)]
use self::graph_read_chain::MemoryGraphScopeBinding;
#[allow(unused_imports)]
pub use self::graph_read_chain::PrivacyVaultGateReport;
#[allow(unused_imports)]
pub use self::graph_read_chain::ProceduralEvolutionGateReport;
#[allow(unused_imports)]
pub use self::graph_read_chain::ProceduralMemoryPromotionInput;
#[allow(unused_imports)]
pub use self::graph_read_chain::ProceduralMemoryPromotionPolicy;
#[allow(unused_imports)]
pub use self::graph_read_chain::ProceduralMemoryPromotionReport;
#[allow(unused_imports)]
pub use self::graph_read_chain::WorkbenchGateReport;
