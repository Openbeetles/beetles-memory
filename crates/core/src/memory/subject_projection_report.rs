use crate::feature_gate::ProfileId;
use serde::{Deserialize, Serialize};

use super::temporal_graph::{
    accepted, rejected, validate_nonempty, validate_vec, NextGenContractValidation,
};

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
