//! Backend-neutral governed RuntimeSkill contracts frozen by P8.1.

#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use std::collections::BTreeSet;

use serde::{ser::SerializeStruct, Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::memory::{
    build_runtime_skill_premise_evaluation_report, GovernedMemoryOwnerPlane,
    GovernedMemoryOwnerRef, GovernedOwnerRevisionRef, MemoryPrivacyClass, PremiseEvaluationReport,
    PremiseTypedSource,
};

pub const RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION: u32 = 1;
pub const RUNTIME_SKILL_OWNER_RECORD_SCHEMA_VERSION: u32 = 2;
pub const RUNTIME_SKILL_SCOPE_MANIFEST_SCHEMA_VERSION: u32 = 1;
const RUNTIME_SKILL_OWNER_ID_DOMAIN: &str = "runtime_skill_owner_id_v1";
const RUNTIME_SKILL_OWNER_KEY_DOMAIN: &str = "runtime_skill_physical_owner_key_v1";
const RUNTIME_SKILL_CONTENT_DIGEST_DOMAIN: &str = "runtime_skill_content_digest_v1";
const RUNTIME_SKILL_SCOPE_MANIFEST_KEY_DOMAIN: &str = "runtime_skill_scope_manifest_key_v1";
const RUNTIME_SKILL_SCOPE_BINDINGS_DIGEST_DOMAIN: &str = "runtime_skill_scope_bindings_digest_v1";
const RUNTIME_SKILL_MATERIALIZED_VIEW_REF_DOMAIN: &str = "runtime_skill_materialized_view_ref_v1";
const RUNTIME_SKILL_PROJECTION_CANDIDATE_REF_DOMAIN: &str =
    "runtime_skill_projection_candidate_ref_v1";
const MAX_RUNTIME_SKILL_QUERY_TERMS: usize = 32;
const MAX_RUNTIME_SKILL_QUERY_TERM_BYTES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeSkillOwningScope {
    Subject { mounted_subject_id: String },
    SharedProgram,
}

impl RuntimeSkillOwningScope {
    fn canonical_subject_id(&self) -> Option<&str> {
        match self {
            Self::Subject { mounted_subject_id } => Some(mounted_subject_id),
            Self::SharedProgram => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillFeedbackKind {
    AgentSkillUsage,
    AgentToolUsage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeSkillCreationRef {
    AgentToolExperiencePromotion {
        experience_owner_ref: GovernedMemoryOwnerRef,
    },
    GovernedCandidate {
        candidate_id: String,
        candidate_digest: String,
    },
    TaskLearningPromotion {
        learning_id: String,
        learning_digest: String,
    },
    ReplayPromotion {
        candidate_ref: String,
        verification_receipt_digest: String,
    },
    GovernedUsageFeedback {
        feedback_kind: RuntimeSkillFeedbackKind,
        feedback_ref: String,
        observation_digest: String,
    },
}

impl RuntimeSkillCreationRef {
    pub fn validate_contract(&self) -> bool {
        match self {
            Self::AgentToolExperiencePromotion {
                experience_owner_ref,
            } => {
                experience_owner_ref.is_valid()
                    && experience_owner_ref.owner_plane
                        == GovernedMemoryOwnerPlane::AgentToolExperience
            }
            Self::GovernedCandidate {
                candidate_id,
                candidate_digest,
            } => is_canonical(candidate_id) && is_sha256_digest(candidate_digest),
            Self::TaskLearningPromotion {
                learning_id,
                learning_digest,
            } => is_canonical(learning_id) && is_sha256_digest(learning_digest),
            Self::ReplayPromotion {
                candidate_ref,
                verification_receipt_digest,
            } => is_canonical(candidate_ref) && is_sha256_digest(verification_receipt_digest),
            Self::GovernedUsageFeedback {
                feedback_ref,
                observation_digest,
                ..
            } => is_canonical(feedback_ref) && is_sha256_digest(observation_digest),
        }
    }

    fn hash_fields(&self, hasher: &mut Sha256) {
        match self {
            Self::AgentToolExperiencePromotion {
                experience_owner_ref,
            } => {
                hash_field(hasher, b"agent_tool_experience_promotion");
                hash_field(hasher, experience_owner_ref.owner_id.as_bytes());
            }
            Self::GovernedCandidate {
                candidate_id,
                candidate_digest,
            } => {
                hash_field(hasher, b"governed_candidate");
                hash_field(hasher, candidate_id.as_bytes());
                hash_field(hasher, candidate_digest.as_bytes());
            }
            Self::TaskLearningPromotion {
                learning_id,
                learning_digest,
            } => {
                hash_field(hasher, b"task_learning_promotion");
                hash_field(hasher, learning_id.as_bytes());
                hash_field(hasher, learning_digest.as_bytes());
            }
            Self::ReplayPromotion {
                candidate_ref,
                verification_receipt_digest,
            } => {
                hash_field(hasher, b"replay_promotion");
                hash_field(hasher, candidate_ref.as_bytes());
                hash_field(hasher, verification_receipt_digest.as_bytes());
            }
            Self::GovernedUsageFeedback {
                feedback_kind,
                feedback_ref,
                observation_digest,
            } => {
                hash_field(hasher, b"governed_usage_feedback");
                hash_field(
                    hasher,
                    match feedback_kind {
                        RuntimeSkillFeedbackKind::AgentSkillUsage => {
                            b"agent_skill_usage".as_slice()
                        }
                        RuntimeSkillFeedbackKind::AgentToolUsage => b"agent_tool_usage".as_slice(),
                    },
                );
                hash_field(hasher, feedback_ref.as_bytes());
                hash_field(hasher, observation_digest.as_bytes());
            }
        }
    }
}

#[inline(never)]
pub fn canonical_runtime_skill_owner_id(
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    creation_ref: &RuntimeSkillCreationRef,
) -> crate::error::Result<String> {
    if !is_canonical(memory_space_id)
        || owning_scope
            .canonical_subject_id()
            .is_some_and(|subject_id| !is_canonical(subject_id))
        || !creation_ref.validate_contract()
    {
        return Err(crate::error::Error::config(
            "runtime_skill_owner_id",
            "memory space, physical owning scope, and creation ref must be canonical",
        ));
    }

    let mut hasher = Sha256::new();
    hash_field(&mut hasher, RUNTIME_SKILL_OWNER_ID_DOMAIN.as_bytes());
    hash_field(&mut hasher, memory_space_id.as_bytes());
    match owning_scope {
        RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
            hash_field(&mut hasher, b"subject");
            hash_field(&mut hasher, mounted_subject_id.as_bytes());
        }
        RuntimeSkillOwningScope::SharedProgram => {
            hash_field(&mut hasher, b"shared_program");
        }
    }
    creation_ref.hash_fields(&mut hasher);
    Ok(format!("runtime_skill:sha256:{:x}", hasher.finalize()))
}

#[inline(never)]
pub fn canonical_runtime_skill_owner_key(
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    canonical_owner_id: &str,
) -> crate::error::Result<String> {
    validate_physical_scope(memory_space_id, owning_scope, "runtime_skill_owner_key")?;
    if !is_runtime_skill_owner_id(canonical_owner_id) {
        return Err(crate::error::Error::config(
            "runtime_skill_owner_key",
            "runtime skill owner id must be canonical",
        ));
    }
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, RUNTIME_SKILL_OWNER_KEY_DOMAIN.as_bytes());
    hash_field(&mut hasher, memory_space_id.as_bytes());
    hash_owning_scope(&mut hasher, owning_scope);
    hash_field(&mut hasher, canonical_owner_id.as_bytes());
    Ok(format!(
        "runtime_skill_owner:sha256:{:x}",
        hasher.finalize()
    ))
}

#[inline(never)]
pub fn runtime_skill_scope_manifest_key(
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
) -> crate::error::Result<String> {
    validate_physical_scope(
        memory_space_id,
        owning_scope,
        "runtime_skill_scope_manifest_key",
    )?;
    let mut hasher = Sha256::new();
    hash_field(
        &mut hasher,
        RUNTIME_SKILL_SCOPE_MANIFEST_KEY_DOMAIN.as_bytes(),
    );
    hash_field(&mut hasher, memory_space_id.as_bytes());
    hash_owning_scope(&mut hasher, owning_scope);
    Ok(format!(
        "runtime_skill_scope:sha256:{:x}",
        hasher.finalize()
    ))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeSkillApplicabilityTarget {
    Project { project_id: String },
    Workspace { workspace_id: String },
    Conversation { conversation_id: String },
    User { user_ref: String },
    Organization { organization_id: String },
    Device { device_id: String },
}

impl RuntimeSkillApplicabilityTarget {
    fn validate_contract(&self) -> bool {
        match self {
            Self::Project { project_id } => is_canonical(project_id),
            Self::Workspace { workspace_id } => is_canonical(workspace_id),
            Self::Conversation { conversation_id } => is_canonical(conversation_id),
            Self::User { user_ref } => is_canonical(user_ref),
            Self::Organization { organization_id } => is_canonical(organization_id),
            Self::Device { device_id } => is_canonical(device_id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeSkillApplicability {
    Global,
    AllOf {
        required: Vec<RuntimeSkillApplicabilityTarget>,
    },
}

impl RuntimeSkillApplicability {
    pub fn try_all_of(
        mut required: Vec<RuntimeSkillApplicabilityTarget>,
    ) -> crate::error::Result<Self> {
        if required.is_empty() || required.iter().any(|target| !target.validate_contract()) {
            return Err(crate::error::Error::config(
                "runtime_skill_applicability",
                "all-of applicability requires canonical non-empty targets",
            ));
        }
        required.compact_sort();
        if required.windows(2).any(|window| window[0] == window[1]) {
            return Err(crate::error::Error::config(
                "runtime_skill_applicability",
                "all-of applicability targets must be unique",
            ));
        }
        Ok(Self::AllOf { required })
    }

    pub fn required_targets(&self) -> &[RuntimeSkillApplicabilityTarget] {
        match self {
            Self::Global => &[],
            Self::AllOf { required } => required,
        }
    }

    fn validate_contract(&self) -> bool {
        match self {
            Self::Global => true,
            Self::AllOf { required } => {
                !required.is_empty()
                    && required.iter().all(|target| target.validate_contract())
                    && required.windows(2).all(|window| window[0] < window[1])
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillTriggerKind {
    QueryIntent,
    TaskRequirement,
    CapabilityRequirement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillTrigger {
    pub kind: RuntimeSkillTriggerKind,
    pub canonical_ref: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillConstraintKind {
    /// Observed tool boundary metadata; never grants execution permission.
    ObservedToolBoundary,
    Profile,
    Privacy,
    ResourceBudget,
    EnvironmentPremise,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillConstraint {
    pub kind: RuntimeSkillConstraintKind,
    pub policy_safe_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeSkillPremise {
    RegisteredCapability {
        capability_id: String,
        version_constraint: RuntimeSkillVersionConstraint,
    },
    GovernedEnvironmentEvidence {
        evidence_revision_ref: GovernedOwnerRevisionRef,
    },
    OpaquePresenceAttestation {
        handle_ref: String,
    },
    TaskEvidence {
        source: PremiseTypedSource,
        evidence_kind: RuntimeSkillEvidenceKind,
        safe_ref: String,
    },
}

impl RuntimeSkillPremise {
    pub(crate) const fn typed_source(&self) -> PremiseTypedSource {
        match self {
            Self::RegisteredCapability { .. } => PremiseTypedSource::RegisteredCapability,
            Self::GovernedEnvironmentEvidence { .. } => {
                PremiseTypedSource::GovernedEnvironmentEvidence
            }
            Self::OpaquePresenceAttestation { .. } => PremiseTypedSource::OpaquePresenceAttestation,
            Self::TaskEvidence { source, .. } => *source,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillVersionConstraint {
    pub min_inclusive: Option<u64>,
    pub max_exclusive: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillPremiseRequirement {
    pub premise: RuntimeSkillPremise,
    pub required: bool,
    pub valid_from: u64,
    pub valid_until: Option<u64>,
    pub privacy_class: MemoryPrivacyClass,
    pub governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillFailureMode {
    RequiredPremiseUnsatisfied,
    GovernedEvidenceInsufficient,
    ExecutionFailed,
    OutputRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillEvidenceKind {
    ProceduralFeedbackSource,
    GovernedEvidence,
    TaskLearning,
    TaskRun,
    TaskArtifact,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillEvidenceBinding {
    pub kind: RuntimeSkillEvidenceKind,
    pub safe_ref: String,
    pub source_digest: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillCapabilityAffinity {
    DynamicState,
    HistoricalAsOf,
    ProceduralRecall,
    EnvironmentPremise,
    UpdateLineage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillProjectionPolicy {
    pub privacy_class: MemoryPrivacyClass,
    pub model_projection_allowed: bool,
    pub require_all_mandatory_premises: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillIntrinsicContract {
    pub schema_version: u32,
    pub applicability: RuntimeSkillApplicability,
    pub triggers: Vec<RuntimeSkillTrigger>,
    pub constraints: Vec<RuntimeSkillConstraint>,
    pub premises: Vec<RuntimeSkillPremiseRequirement>,
    pub failure_modes: Vec<RuntimeSkillFailureMode>,
    pub evidence_bindings: Vec<RuntimeSkillEvidenceBinding>,
    pub projection_policy: RuntimeSkillProjectionPolicy,
    pub capability_affinities: Vec<RuntimeSkillCapabilityAffinity>,
}

impl RuntimeSkillIntrinsicContract {
    pub fn validate_contract(&self) -> RuntimeSkillRecallPlanValidation {
        validation_from_failures(validate_intrinsic_contract_fields(
            self.schema_version,
            Some(&self.applicability),
            &self.triggers,
            &self.constraints,
            &self.premises,
            &self.evidence_bindings,
            &self.capability_affinities,
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillProceduralContent {
    pub title: String,
    pub topic: String,
    pub summary: String,
    pub procedure: String,
}

impl RuntimeSkillProceduralContent {
    fn validate_contract(&self) -> bool {
        [
            self.title.as_str(),
            self.topic.as_str(),
            self.summary.as_str(),
            self.procedure.as_str(),
        ]
        .into_iter()
        .all(is_canonical)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillAvailability {
    Enabled,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillLifecycleState {
    Active,
    Stale,
    LowValue,
    Retired,
    Superseded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillUsageOutcome {
    Neutral,
    Succeeded,
    Mismatch,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillUsageOutcomeSummary {
    pub observation_count: u32,
    pub succeeded_count: u32,
    pub mismatch_count: u32,
    pub last_outcome: Option<RuntimeSkillUsageOutcome>,
    pub last_outcome_at: Option<u64>,
    pub contributions: Vec<crate::memory::ProceduralContributionRefV1>,
    /// Exact applied provenance survives temporary withdrawal; never a grant
    /// to include its contents or outcome in the current summary.
    pub retained_contributions: Vec<crate::memory::ProceduralContributionRefV1>,
}

impl RuntimeSkillUsageOutcomeSummary {
    fn validate_between(&self, observed_at: u64, updated_at: u64) -> bool {
        if self.contributions.len() != self.observation_count as usize
            || !self
                .contributions
                .iter()
                .all(|reference| reference.validate_contract())
            || !self
                .contributions
                .windows(2)
                .all(|pair| pair[0].contribution_id < pair[1].contribution_id)
        {
            return false;
        }
        if !self
            .retained_contributions
            .iter()
            .all(|reference| reference.validate_contract())
            || !self
                .retained_contributions
                .windows(2)
                .all(|pair| pair[0].contribution_id < pair[1].contribution_id)
            || self
                .contributions
                .iter()
                .any(|reference| !self.retained_contributions.contains(reference))
        {
            return false;
        }
        let Some(classified_count) = self.succeeded_count.checked_add(self.mismatch_count) else {
            return false;
        };
        if classified_count > self.observation_count {
            return false;
        }
        if self.observation_count == 0 {
            return self.succeeded_count == 0
                && self.mismatch_count == 0
                && self.last_outcome.is_none()
                && self.last_outcome_at.is_none();
        }
        let Some(last_outcome) = self.last_outcome else {
            return false;
        };
        let Some(last_outcome_at) = self.last_outcome_at else {
            return false;
        };
        if last_outcome_at < observed_at || last_outcome_at > updated_at {
            return false;
        }
        match last_outcome {
            RuntimeSkillUsageOutcome::Neutral => classified_count < self.observation_count,
            RuntimeSkillUsageOutcome::Succeeded => self.succeeded_count > 0,
            RuntimeSkillUsageOutcome::Mismatch => self.mismatch_count > 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillLifecycleLineage {
    pub predecessor: Option<RuntimeSkillOwnerBinding>,
    pub successor: Option<RuntimeSkillOwnerBinding>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillLifecycleContractFailure {
    ObservedAtInvalid,
    UpdatedAtInvalid,
    InitialStateInvalid,
    AvailabilityStateInvalid,
    PredecessorInvalid,
    SuccessorInvalid,
    UsageOutcomeInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillLifecycleContractValidation {
    pub accepted: bool,
    pub failures: Vec<RuntimeSkillLifecycleContractFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillLifecycle {
    pub availability: RuntimeSkillAvailability,
    pub state: RuntimeSkillLifecycleState,
    pub lineage: RuntimeSkillLifecycleLineage,
    pub observed_at: u64,
    pub updated_at: u64,
    pub usage_outcome: RuntimeSkillUsageOutcomeSummary,
}

impl RuntimeSkillLifecycle {
    pub fn created(observed_at: u64) -> crate::error::Result<Self> {
        if observed_at == 0 {
            return Err(crate::error::Error::config(
                "runtime_skill_lifecycle",
                "created lifecycle requires a positive observation time",
            ));
        }
        Ok(Self {
            availability: RuntimeSkillAvailability::Enabled,
            state: RuntimeSkillLifecycleState::Active,
            lineage: RuntimeSkillLifecycleLineage::default(),
            observed_at,
            updated_at: observed_at,
            usage_outcome: RuntimeSkillUsageOutcomeSummary::default(),
        })
    }

    pub fn validate_for(
        &self,
        memory_space_id: &str,
        owning_scope: &RuntimeSkillOwningScope,
        owner_ref: &GovernedMemoryOwnerRef,
        owner_revision: u64,
    ) -> RuntimeSkillLifecycleContractValidation {
        let mut failures = Vec::new();
        if self.observed_at == 0 {
            failures.push(RuntimeSkillLifecycleContractFailure::ObservedAtInvalid);
        }
        if self.updated_at < self.observed_at {
            failures.push(RuntimeSkillLifecycleContractFailure::UpdatedAtInvalid);
        }
        if owner_revision == 1 && self.state != RuntimeSkillLifecycleState::Active {
            failures.push(RuntimeSkillLifecycleContractFailure::InitialStateInvalid);
        }
        if matches!(
            self.state,
            RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
        ) && self.availability != RuntimeSkillAvailability::Disabled
        {
            failures.push(RuntimeSkillLifecycleContractFailure::AvailabilityStateInvalid);
        }

        let predecessor_valid = match (owner_revision, &self.lineage.predecessor) {
            (1, None) => true,
            (revision, Some(predecessor)) if revision > 1 => {
                predecessor.validate_for(memory_space_id, owning_scope)
                    && predecessor.owner_ref == *owner_ref
                    && predecessor.owner_revision == revision - 1
            }
            _ => false,
        };
        if !predecessor_valid {
            failures.push(RuntimeSkillLifecycleContractFailure::PredecessorInvalid);
        }

        let successor_valid = match (self.state, &self.lineage.successor) {
            (RuntimeSkillLifecycleState::Superseded, Some(successor)) => {
                successor.validate_for(memory_space_id, owning_scope)
                    && successor.owner_ref.owner_plane == GovernedMemoryOwnerPlane::RuntimeSkill
                    && successor.owner_ref != *owner_ref
                    && successor.owner_revision == 1
            }
            (RuntimeSkillLifecycleState::Superseded, None) => false,
            (_, None) => true,
            (_, Some(_)) => false,
        };
        if !successor_valid {
            failures.push(RuntimeSkillLifecycleContractFailure::SuccessorInvalid);
        }

        if !self
            .usage_outcome
            .validate_between(self.observed_at, self.updated_at)
        {
            failures.push(RuntimeSkillLifecycleContractFailure::UsageOutcomeInvalid);
        }
        if owner_revision == 1 && self.updated_at != self.observed_at {
            failures.push(RuntimeSkillLifecycleContractFailure::UpdatedAtInvalid);
        }
        failures.compact_sort();
        failures.dedup();
        RuntimeSkillLifecycleContractValidation {
            accepted: failures.is_empty(),
            failures,
        }
    }

    fn lineage_privacy_matches(&self, privacy_class: MemoryPrivacyClass) -> bool {
        self.lineage
            .predecessor
            .as_ref()
            .is_none_or(|binding| binding.privacy_class == privacy_class)
            && self
                .lineage
                .successor
                .as_ref()
                .is_none_or(|binding| binding.privacy_class == privacy_class)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillOwnerContractFailure {
    SchemaMismatch,
    ScopeInvalid,
    OwnerIdentityInvalid,
    OwnerRevisionInvalid,
    PhysicalKeyMismatch,
    IntrinsicContractInvalid,
    ProceduralContentInvalid,
    LifecycleInvalid,
    PrivacyMismatch,
    ContentDigestMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillOwnerContractValidation {
    pub accepted: bool,
    pub failures: Vec<RuntimeSkillOwnerContractFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillOwnerRecord {
    pub schema_version: u32,
    pub physical_key: String,
    pub memory_space_id: String,
    pub owning_scope: RuntimeSkillOwningScope,
    pub creation_ref: RuntimeSkillCreationRef,
    pub owner_ref: GovernedMemoryOwnerRef,
    pub owner_revision: u64,
    pub intrinsic_contract: RuntimeSkillIntrinsicContract,
    pub procedural_content: RuntimeSkillProceduralContent,
    pub lifecycle: RuntimeSkillLifecycle,
    pub privacy_class: MemoryPrivacyClass,
    pub content_digest: String,
}

impl RuntimeSkillOwnerRecord {
    pub fn matches_query(&self, query: &RuntimeSkillRecallQuery) -> bool {
        runtime_skill_query_matches(self, query)
    }

    /// Validate the actual persisted transition, not just a self-consistent
    /// post-image. Store invokes this again under its commit lock.
    pub fn validate_successor(&self, next: &Self) -> crate::error::Result<()> {
        let invalid = || {
            crate::error::Error::invalid_input(
                "runtime_skill_owner_transition",
                "runtime skill successor violates immutable identity or lifecycle continuity",
            )
        };
        if !self.validate_contract().accepted
            || !next.validate_contract().accepted
            || self.memory_space_id != next.memory_space_id
            || self.owning_scope != next.owning_scope
            || self.owner_ref != next.owner_ref
            || self.physical_key != next.physical_key
            || self.creation_ref != next.creation_ref
            || self.intrinsic_contract != next.intrinsic_contract
            || self.privacy_class != next.privacy_class
            || self.lifecycle.observed_at != next.lifecycle.observed_at
            || self.owner_revision.checked_add(1) != Some(next.owner_revision)
            || self.lifecycle.updated_at >= next.lifecycle.updated_at
            || next.lifecycle.lineage.predecessor.as_ref()
                != Some(&RuntimeSkillOwnerBinding::from_record(self)?)
            || self
                .lifecycle
                .usage_outcome
                .retained_contributions
                .iter()
                .any(|reference| {
                    !next
                        .lifecycle
                        .usage_outcome
                        .retained_contributions
                        .contains(reference)
                })
        {
            return Err(invalid());
        }
        if matches!(
            self.lifecycle.state,
            RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
        ) && (next.lifecycle.state != self.lifecycle.state
            || next.lifecycle.availability != self.lifecycle.availability
            || next.procedural_content != self.procedural_content
            || next.lifecycle.lineage.successor != self.lifecycle.lineage.successor
            || next.lifecycle.usage_outcome.retained_contributions
                != self.lifecycle.usage_outcome.retained_contributions)
        {
            return Err(invalid());
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build(
        memory_space_id: &str,
        owning_scope: RuntimeSkillOwningScope,
        creation_ref: RuntimeSkillCreationRef,
        owner_revision: u64,
        mut intrinsic_contract: RuntimeSkillIntrinsicContract,
        procedural_content: RuntimeSkillProceduralContent,
        lifecycle: RuntimeSkillLifecycle,
        privacy_class: MemoryPrivacyClass,
    ) -> crate::error::Result<Self> {
        validate_physical_scope(memory_space_id, &owning_scope, "runtime_skill_owner_record")?;
        if owner_revision == 0
            || !creation_ref.validate_contract()
            || !procedural_content.validate_contract()
        {
            return Err(crate::error::Error::config(
                "runtime_skill_owner_record",
                "revision, creation ref, or procedural content is invalid",
            ));
        }
        canonicalize_intrinsic_contract(&mut intrinsic_contract)?;
        if !intrinsic_contract.validate_contract().accepted
            || intrinsic_contract.projection_policy.privacy_class != privacy_class
        {
            return Err(crate::error::Error::config(
                "runtime_skill_owner_record",
                "intrinsic contract or privacy binding is invalid",
            ));
        }
        let owner_id =
            canonical_runtime_skill_owner_id(memory_space_id, &owning_scope, &creation_ref)?;
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::RuntimeSkill, owner_id);
        if !lifecycle
            .validate_for(memory_space_id, &owning_scope, &owner_ref, owner_revision)
            .accepted
            || !lifecycle.lineage_privacy_matches(privacy_class)
        {
            return Err(crate::error::Error::config(
                "runtime_skill_owner_record",
                "runtime skill lifecycle or lineage privacy is invalid for the owner revision",
            ));
        }
        let physical_key =
            canonical_runtime_skill_owner_key(memory_space_id, &owning_scope, &owner_ref.owner_id)?;
        let mut record = Self {
            schema_version: RUNTIME_SKILL_OWNER_RECORD_SCHEMA_VERSION,
            physical_key,
            memory_space_id: memory_space_id.to_string(),
            owning_scope,
            creation_ref,
            owner_ref,
            owner_revision,
            intrinsic_contract,
            procedural_content,
            lifecycle,
            privacy_class,
            content_digest: String::new(),
        };
        record.content_digest = record.canonical_content_digest()?;
        Ok(record)
    }

    pub fn owner_revision_ref(&self) -> GovernedOwnerRevisionRef {
        GovernedOwnerRevisionRef {
            owner_ref: self.owner_ref.clone(),
            owner_revision: self.owner_revision,
        }
    }

    pub fn revise_procedural_content(
        &self,
        procedural_content: RuntimeSkillProceduralContent,
        updated_at: u64,
    ) -> crate::error::Result<Self> {
        self.advance(
            procedural_content,
            self.lifecycle.availability,
            self.lifecycle.state,
            updated_at,
        )
    }

    pub fn revise_availability(
        &self,
        availability: RuntimeSkillAvailability,
        updated_at: u64,
    ) -> crate::error::Result<Self> {
        self.advance(
            self.procedural_content.clone(),
            availability,
            self.lifecycle.state,
            updated_at,
        )
    }

    pub fn retire(&self, updated_at: u64) -> crate::error::Result<Self> {
        self.advance(
            self.procedural_content.clone(),
            RuntimeSkillAvailability::Disabled,
            RuntimeSkillLifecycleState::Retired,
            updated_at,
        )
    }

    /// Rebuild usage from the exact authorized immutable contributions. This is
    /// shared by intake and reconciliation; neither reauthors skill content.
    pub fn apply_usage_contributions(
        &self,
        contributions: &[crate::memory::RuntimeSkillUsageContributionV1],
        max_contributions: usize,
        updated_at: u64,
    ) -> crate::error::Result<Self> {
        if !self.validate_contract().accepted
            // Owner revisions advance a logical timestamp even when several
            // transitions share one wall-clock second. Validate observations
            // against the real clock, not that logical revision timestamp.
            || updated_at < self.lifecycle.observed_at
            || contributions.iter().any(|value| {
                value.observed_at < self.lifecycle.observed_at || value.observed_at > updated_at
            })
        {
            return Err(crate::error::Error::invalid_input(
                "runtime_skill_usage",
                "invalid owner or observation timestamp",
            ));
        }
        let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &self.owning_scope else {
            return Err(crate::error::Error::invalid_input(
                "runtime_skill_usage",
                "usage contributions require an exact subject owner",
            ));
        };
        let terminal = matches!(
            self.lifecycle.state,
            RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
        );
        if terminal
            && contributions.iter().any(|contribution| {
                !contribution.reference().is_ok_and(|reference| {
                    self.lifecycle
                        .usage_outcome
                        .retained_contributions
                        .contains(&reference)
                })
            })
        {
            return Err(crate::error::Error::invalid_input(
                "runtime_skill_usage",
                "terminal owners cannot acquire new usage sources",
            ));
        }
        let mut usage = crate::memory::reduce_runtime_skill_usage_contributions(
            &self.memory_space_id,
            mounted_subject_id,
            &self.owner_ref.owner_id,
            contributions,
            max_contributions,
        )
        .map_err(|_| {
            crate::error::Error::invalid_input(
                "runtime_skill_usage",
                "usage contribution closure is invalid",
            )
        })?;
        let mut retained = self
            .lifecycle
            .usage_outcome
            .retained_contributions
            .iter()
            .map(|reference| (reference.contribution_id.clone(), reference.clone()))
            .collect_btree_map();
        for reference in &usage.retained_contributions {
            if retained
                .insert(reference.contribution_id.clone(), reference.clone())
                .is_some_and(|before| before != *reference)
            {
                return Err(crate::error::Error::invalid_input(
                    "runtime_skill_usage",
                    "retained contribution identity conflicts",
                ));
            }
        }
        if retained.len() > max_contributions {
            return Err(crate::error::Error::invalid_input(
                "runtime_skill_usage",
                "retained contribution capacity exhausted",
            ));
        }
        usage.retained_contributions = retained.into_values().collect();
        if usage == self.lifecycle.usage_outcome {
            return Ok(self.clone());
        }
        let mut next = if terminal {
            // Source withdrawal/restoration maintains retained statistics; it
            // does not edit, enable, retire again, or replace the successor.
            let mut next = self.clone();
            next.owner_revision = self.owner_revision.checked_add(1).ok_or_else(|| {
                crate::error::Error::invalid_input(
                    "runtime_skill_usage",
                    "owner revision exhausted",
                )
            })?;
            next.lifecycle.updated_at =
                updated_at.max(self.lifecycle.updated_at.checked_add(1).ok_or_else(|| {
                    crate::error::Error::invalid_input(
                        "runtime_skill_usage",
                        "owner timestamp exhausted",
                    )
                })?);
            next.lifecycle.lineage.predecessor = Some(RuntimeSkillOwnerBinding::from_record(self)?);
            next
        } else {
            self.advance(
                self.procedural_content.clone(),
                self.lifecycle.availability,
                self.lifecycle.state,
                updated_at,
            )?
        };
        next.lifecycle.usage_outcome = usage;
        next.content_digest = next.canonical_content_digest()?;
        if !next.validate_contract().accepted {
            return Err(crate::error::Error::invalid_input(
                "runtime_skill_usage",
                "usage transition is invalid",
            ));
        }
        Ok(next)
    }

    fn advance(
        &self,
        procedural_content: RuntimeSkillProceduralContent,
        availability: RuntimeSkillAvailability,
        state: RuntimeSkillLifecycleState,
        updated_at: u64,
    ) -> crate::error::Result<Self> {
        if !self.validate_contract().accepted
            || matches!(
                self.lifecycle.state,
                RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
            )
            || updated_at == 0
            || matches!(
                state,
                RuntimeSkillLifecycleState::Retired | RuntimeSkillLifecycleState::Superseded
            ) && availability != RuntimeSkillAvailability::Disabled
        {
            return Err(crate::error::Error::config(
                "runtime_skill_owner_advance",
                "runtime skill transition is terminal, non-monotonic, or invalid",
            ));
        }
        let next_updated_at = self.lifecycle.updated_at.checked_add(1).ok_or_else(|| {
            crate::error::Error::config(
                "runtime_skill_owner_advance",
                "runtime skill lifecycle timestamp exhausted",
            )
        })?;
        let next_owner_revision = self.owner_revision.checked_add(1).ok_or_else(|| {
            crate::error::Error::config(
                "runtime_skill_owner_advance",
                "runtime skill owner revision exhausted",
            )
        })?;
        let effective_updated_at = updated_at.max(next_updated_at);
        let mut lifecycle = self.lifecycle.clone();
        lifecycle.availability = availability;
        lifecycle.state = state;
        lifecycle.updated_at = effective_updated_at;
        lifecycle.lineage = RuntimeSkillLifecycleLineage {
            predecessor: Some(RuntimeSkillOwnerBinding::from_record(self)?),
            successor: None,
        };
        Self::build(
            &self.memory_space_id,
            self.owning_scope.clone(),
            self.creation_ref.clone(),
            next_owner_revision,
            self.intrinsic_contract.clone(),
            procedural_content,
            lifecycle,
            self.privacy_class,
        )
    }

    #[inline(never)]
    pub fn canonical_content_digest(&self) -> crate::error::Result<String> {
        #[derive(Serialize)]
        struct DigestInput<'a> {
            schema_version: u32,
            memory_space_id: &'a str,
            owning_scope: &'a RuntimeSkillOwningScope,
            creation_ref: &'a RuntimeSkillCreationRef,
            owner_ref: &'a GovernedMemoryOwnerRef,
            owner_revision: u64,
            intrinsic_contract: &'a RuntimeSkillIntrinsicContract,
            procedural_content: &'a RuntimeSkillProceduralContent,
            lifecycle: &'a RuntimeSkillLifecycle,
            privacy_class: MemoryPrivacyClass,
        }

        let encoded = crate::compact_runtime::json::to_vec(&DigestInput {
            schema_version: self.schema_version,
            memory_space_id: &self.memory_space_id,
            owning_scope: &self.owning_scope,
            creation_ref: &self.creation_ref,
            owner_ref: &self.owner_ref,
            owner_revision: self.owner_revision,
            intrinsic_contract: &self.intrinsic_contract,
            procedural_content: &self.procedural_content,
            lifecycle: &self.lifecycle,
            privacy_class: self.privacy_class,
        })
        .map_err(|error| {
            crate::error::Error::config("runtime_skill_content_digest", error.to_string())
        })?;
        Ok(domain_separated_sha256(
            RUNTIME_SKILL_CONTENT_DIGEST_DOMAIN,
            &[&encoded],
        ))
    }

    #[inline(never)]
    pub fn validate_contract(&self) -> RuntimeSkillOwnerContractValidation {
        let mut failures = Vec::new();
        if self.schema_version != RUNTIME_SKILL_OWNER_RECORD_SCHEMA_VERSION {
            failures.push(RuntimeSkillOwnerContractFailure::SchemaMismatch);
        }
        if validate_physical_scope(
            &self.memory_space_id,
            &self.owning_scope,
            "runtime_skill_owner_record",
        )
        .is_err()
        {
            failures.push(RuntimeSkillOwnerContractFailure::ScopeInvalid);
        }
        let expected_owner_id = canonical_runtime_skill_owner_id(
            &self.memory_space_id,
            &self.owning_scope,
            &self.creation_ref,
        );
        if self.owner_ref.owner_plane != GovernedMemoryOwnerPlane::RuntimeSkill
            || !self.owner_ref.is_valid()
            || !expected_owner_id.is_ok_and(|owner_id| owner_id == self.owner_ref.owner_id)
        {
            failures.push(RuntimeSkillOwnerContractFailure::OwnerIdentityInvalid);
        }
        if self.owner_revision == 0 {
            failures.push(RuntimeSkillOwnerContractFailure::OwnerRevisionInvalid);
        }
        if !canonical_runtime_skill_owner_key(
            &self.memory_space_id,
            &self.owning_scope,
            &self.owner_ref.owner_id,
        )
        .is_ok_and(|physical_key| physical_key == self.physical_key)
        {
            failures.push(RuntimeSkillOwnerContractFailure::PhysicalKeyMismatch);
        }
        let mut canonical_intrinsic = self.intrinsic_contract.clone();
        if canonicalize_intrinsic_contract(&mut canonical_intrinsic).is_err()
            || canonical_intrinsic != self.intrinsic_contract
            || !self.intrinsic_contract.validate_contract().accepted
        {
            failures.push(RuntimeSkillOwnerContractFailure::IntrinsicContractInvalid);
        }
        if !self.procedural_content.validate_contract() {
            failures.push(RuntimeSkillOwnerContractFailure::ProceduralContentInvalid);
        }
        if !self
            .lifecycle
            .validate_for(
                &self.memory_space_id,
                &self.owning_scope,
                &self.owner_ref,
                self.owner_revision,
            )
            .accepted
        {
            failures.push(RuntimeSkillOwnerContractFailure::LifecycleInvalid);
        }
        if self.intrinsic_contract.projection_policy.privacy_class != self.privacy_class
            || !self.lifecycle.lineage_privacy_matches(self.privacy_class)
        {
            failures.push(RuntimeSkillOwnerContractFailure::PrivacyMismatch);
        }
        if !self
            .canonical_content_digest()
            .is_ok_and(|digest| digest == self.content_digest)
        {
            failures.push(RuntimeSkillOwnerContractFailure::ContentDigestMismatch);
        }
        failures.compact_sort();
        failures.dedup();
        RuntimeSkillOwnerContractValidation {
            accepted: failures.is_empty(),
            failures,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillOwnerLocator {
    owning_scope: RuntimeSkillOwningScope,
    owner_revision_ref: GovernedOwnerRevisionRef,
}

impl Serialize for RuntimeSkillOwnerLocator {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("RuntimeSkillOwnerLocator", 3)?;
        state.serialize_field("owning_scope", &self.owning_scope)?;
        state.serialize_field("owner_id", self.owner_id())?;
        state.serialize_field("owner_revision", &self.owner_revision())?;
        state.end()
    }
}

impl<'de> Deserialize<'de> for RuntimeSkillOwnerLocator {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RuntimeSkillOwnerLocatorWire {
            owning_scope: RuntimeSkillOwningScope,
            owner_id: String,
            owner_revision: u64,
        }

        let wire = RuntimeSkillOwnerLocatorWire::deserialize(deserializer)?;
        Self::try_new(wire.owning_scope, wire.owner_id, wire.owner_revision)
            .map_err(serde::de::Error::custom)
    }
}

impl RuntimeSkillOwnerLocator {
    pub fn try_new(
        owning_scope: RuntimeSkillOwningScope,
        owner_id: impl Into<String>,
        owner_revision: u64,
    ) -> crate::error::Result<Self> {
        Ok(Self {
            owning_scope,
            owner_revision_ref: GovernedOwnerRevisionRef::try_new(
                GovernedMemoryOwnerRef::new(
                    GovernedMemoryOwnerPlane::RuntimeSkill,
                    owner_id.into(),
                ),
                owner_revision,
            )?,
        })
    }

    pub fn from_record(record: &RuntimeSkillOwnerRecord) -> Self {
        Self {
            owning_scope: record.owning_scope.clone(),
            owner_revision_ref: record.owner_revision_ref(),
        }
    }

    pub fn owning_scope(&self) -> &RuntimeSkillOwningScope {
        &self.owning_scope
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_revision_ref.owner_ref.owner_id
    }

    pub const fn owner_revision(&self) -> u64 {
        self.owner_revision_ref.owner_revision
    }

    pub fn validate_for(&self, memory_space_id: &str) -> bool {
        self.owner_revision_ref.owner_ref.owner_plane == GovernedMemoryOwnerPlane::RuntimeSkill
            && self.owner_revision_ref.owner_ref.is_valid()
            && self.owner_revision_ref.owner_revision > 0
            && validate_physical_scope(
                memory_space_id,
                &self.owning_scope,
                "runtime_skill_owner_locator",
            )
            .is_ok()
            && canonical_runtime_skill_owner_key(
                memory_space_id,
                &self.owning_scope,
                &self.owner_revision_ref.owner_ref.owner_id,
            )
            .is_ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillOwnerBinding {
    pub owner_ref: GovernedMemoryOwnerRef,
    pub owner_revision: u64,
    pub owner_physical_key: String,
    pub privacy_class: MemoryPrivacyClass,
    pub content_digest: String,
}

impl RuntimeSkillOwnerBinding {
    fn from_validated_record(record: &RuntimeSkillOwnerRecord) -> Self {
        Self {
            owner_ref: record.owner_ref.clone(),
            owner_revision: record.owner_revision,
            owner_physical_key: record.physical_key.clone(),
            privacy_class: record.privacy_class,
            content_digest: record.content_digest.clone(),
        }
    }

    pub fn from_record(record: &RuntimeSkillOwnerRecord) -> crate::error::Result<Self> {
        if !record.validate_contract().accepted {
            return Err(crate::error::Error::config(
                "runtime_skill_owner_binding",
                "runtime skill owner record is invalid",
            ));
        }
        Ok(Self::from_validated_record(record))
    }

    pub fn validate_for(
        &self,
        memory_space_id: &str,
        owning_scope: &RuntimeSkillOwningScope,
    ) -> bool {
        self.owner_ref.owner_plane == GovernedMemoryOwnerPlane::RuntimeSkill
            && self.owner_ref.is_valid()
            && self.owner_revision > 0
            && is_sha256_digest(&self.content_digest)
            && canonical_runtime_skill_owner_key(
                memory_space_id,
                owning_scope,
                &self.owner_ref.owner_id,
            )
            .is_ok_and(|physical_key| physical_key == self.owner_physical_key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillScopeManifest {
    pub schema_version: u32,
    pub physical_key: String,
    pub revision: u64,
    pub memory_space_id: String,
    pub owning_scope: RuntimeSkillOwningScope,
    pub owner_count: usize,
    pub owner_bindings: Vec<RuntimeSkillOwnerBinding>,
    pub bindings_digest: String,
}

impl RuntimeSkillScopeManifest {
    #[inline(never)]
    pub fn build(
        revision: u64,
        memory_space_id: &str,
        owning_scope: RuntimeSkillOwningScope,
        owner_bindings: impl IntoIterator<Item = RuntimeSkillOwnerBinding>,
        max_entries: usize,
    ) -> crate::error::Result<Self> {
        validate_physical_scope(
            memory_space_id,
            &owning_scope,
            "runtime_skill_scope_manifest",
        )?;
        if revision == 0 || max_entries == 0 {
            return Err(crate::error::Error::config(
                "runtime_skill_scope_manifest",
                "revision and max_entries must be greater than zero",
            ));
        }
        let mut owner_bindings = owner_bindings.into_iter().collect::<Vec<_>>();
        if owner_bindings
            .iter()
            .any(|binding| !binding.validate_for(memory_space_id, &owning_scope))
        {
            return Err(crate::error::Error::config(
                "runtime_skill_scope_manifest",
                "owner binding identity, scope, revision, key, or digest is invalid",
            ));
        }
        owner_bindings.compact_sort_by(|left, right| {
            left.owner_ref
                .cmp(&right.owner_ref)
                .then_with(|| left.owner_revision.cmp(&right.owner_revision))
                .then_with(|| left.owner_physical_key.cmp(&right.owner_physical_key))
        });
        if owner_bindings.len() > max_entries
            || owner_bindings.windows(2).any(|pair| {
                pair[0].owner_ref == pair[1].owner_ref
                    || pair[0].owner_physical_key == pair[1].owner_physical_key
            })
        {
            return Err(crate::error::Error::config(
                "runtime_skill_scope_manifest",
                "owner bindings are duplicate or exceed the pinned bound",
            ));
        }
        let physical_key = runtime_skill_scope_manifest_key(memory_space_id, &owning_scope)?;
        let bindings_digest = runtime_skill_scope_bindings_digest(
            revision,
            memory_space_id,
            &owning_scope,
            &owner_bindings,
        )?;
        Ok(Self {
            schema_version: RUNTIME_SKILL_SCOPE_MANIFEST_SCHEMA_VERSION,
            physical_key,
            revision,
            memory_space_id: memory_space_id.to_string(),
            owning_scope,
            owner_count: owner_bindings.len(),
            owner_bindings,
            bindings_digest,
        })
    }

    #[inline(never)]
    pub fn validate_exact(
        &self,
        memory_space_id: &str,
        owning_scope: &RuntimeSkillOwningScope,
        owner_bindings: impl IntoIterator<Item = RuntimeSkillOwnerBinding>,
        max_entries: usize,
    ) -> crate::error::Result<()> {
        let expected = Self::build(
            self.revision,
            memory_space_id,
            owning_scope.clone(),
            owner_bindings,
            max_entries,
        )?;
        if self == &expected
            && self.schema_version == RUNTIME_SKILL_SCOPE_MANIFEST_SCHEMA_VERSION
            && self.owner_count == self.owner_bindings.len()
        {
            Ok(())
        } else {
            Err(crate::error::Error::config(
                "runtime_skill_scope_manifest",
                "scope manifest differs from the exact canonical owner closure",
            ))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillOperationAuthorityRef {
    value: String,
}

impl RuntimeSkillOperationAuthorityRef {
    pub fn try_new(value: impl Into<String>) -> crate::error::Result<Self> {
        let value = value.into();
        if !is_prefixed_sha256(&value, "runtime_skill_operation:sha256:") {
            return Err(crate::error::Error::config(
                "runtime_skill_operation_authority_ref",
                "operation authority ref must be a canonical opaque digest",
            ));
        }
        Ok(Self { value })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RuntimeSkillMaterializedViewRef {
    value: String,
}

impl RuntimeSkillMaterializedViewRef {
    pub(crate) fn try_new(value: impl Into<String>) -> crate::error::Result<Self> {
        let value = value.into();
        if !is_prefixed_sha256(&value, "runtime_skill_view:sha256:") {
            return Err(crate::error::Error::config(
                "runtime_skill_materialized_view_ref",
                "materialized view ref must be a canonical opaque digest",
            ));
        }
        Ok(Self { value })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillRecallQuery {
    pub terms: Vec<String>,
}

impl RuntimeSkillRecallQuery {
    pub fn try_from_text(text: &str) -> crate::error::Result<Self> {
        let terms = canonical_runtime_skill_terms(text);
        let query = Self { terms };
        if !query.validate_contract() {
            return Err(crate::error::Error::config(
                "runtime_skill_recall_query",
                "query must contain bounded canonical terms",
            ));
        }
        Ok(query)
    }

    fn validate_contract(&self) -> bool {
        !self.terms.is_empty()
            && self.terms.len() <= MAX_RUNTIME_SKILL_QUERY_TERMS
            && self.terms.iter().all(|term| {
                !term.is_empty()
                    && term.len() <= MAX_RUNTIME_SKILL_QUERY_TERM_BYTES
                    && term == &term.to_lowercase()
            })
            && self.terms.windows(2).all(|pair| pair[0] < pair[1])
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillApplicabilityContext {
    pub targets: Vec<RuntimeSkillApplicabilityTarget>,
}

impl RuntimeSkillApplicabilityContext {
    pub fn try_new(
        mut targets: Vec<RuntimeSkillApplicabilityTarget>,
    ) -> crate::error::Result<Self> {
        if targets.iter().any(|target| !target.validate_contract()) {
            return Err(crate::error::Error::config(
                "runtime_skill_applicability_context",
                "applicability targets must be canonical",
            ));
        }
        targets.compact_sort();
        if targets.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(crate::error::Error::config(
                "runtime_skill_applicability_context",
                "applicability targets must be unique",
            ));
        }
        Ok(Self { targets })
    }

    fn validate_contract(&self) -> bool {
        self.targets
            .iter()
            .all(RuntimeSkillApplicabilityTarget::validate_contract)
            && self.targets.windows(2).all(|pair| pair[0] < pair[1])
    }

    pub fn satisfies(&self, applicability: &RuntimeSkillApplicability) -> bool {
        applicability
            .required_targets()
            .iter()
            .all(|required| self.targets.binary_search(required).is_ok())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeSkillPremiseObservation {
    RegisteredCapability {
        capability_id: String,
        version: u64,
    },
    GovernedEnvironmentEvidence {
        evidence_revision_ref: GovernedOwnerRevisionRef,
        present: bool,
    },
    OpaquePresenceAttestation {
        handle_ref: String,
        present: bool,
    },
    TaskEvidence {
        source: PremiseTypedSource,
        evidence_kind: RuntimeSkillEvidenceKind,
        safe_ref: String,
        present: bool,
    },
}

impl RuntimeSkillPremiseObservation {
    pub fn validate_contract(&self) -> bool {
        match self {
            Self::RegisteredCapability {
                capability_id,
                version,
            } => is_canonical(capability_id) && *version > 0,
            Self::GovernedEnvironmentEvidence {
                evidence_revision_ref,
                ..
            } => {
                evidence_revision_ref.is_valid()
                    && evidence_revision_ref.owner_ref.owner_plane
                        == GovernedMemoryOwnerPlane::EvidenceDocument
            }
            Self::OpaquePresenceAttestation { handle_ref, .. } => is_canonical(handle_ref),
            Self::TaskEvidence {
                source,
                evidence_kind,
                safe_ref,
                ..
            } => task_evidence_source_matches(*source, *evidence_kind) && is_canonical(safe_ref),
        }
    }

    pub fn canonical_identity(&self) -> Vec<u8> {
        match self {
            Self::RegisteredCapability { capability_id, .. } => {
                crate::compact_runtime::json::to_vec(&("registered_capability", capability_id))
            }
            Self::GovernedEnvironmentEvidence {
                evidence_revision_ref,
                ..
            } => crate::compact_runtime::json::to_vec(&(
                "governed_environment_evidence",
                evidence_revision_ref,
            )),
            Self::OpaquePresenceAttestation { handle_ref, .. } => {
                crate::compact_runtime::json::to_vec(&("opaque_presence_attestation", handle_ref))
            }
            Self::TaskEvidence {
                source,
                evidence_kind,
                safe_ref,
                ..
            } => crate::compact_runtime::json::to_vec(&(
                "task_evidence",
                source,
                evidence_kind,
                safe_ref,
            )),
        }
        .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillRecallAuthority {
    procedural_recall_allowed: bool,
    governed_environment_evidence_allowed: bool,
    task_evidence_allowed: bool,
    mounted_subject_id: Option<String>,
}

impl RuntimeSkillRecallAuthority {
    pub fn try_new(
        procedural_recall_allowed: bool,
        governed_environment_evidence_allowed: bool,
        task_evidence_allowed: bool,
        mounted_subject_id: Option<String>,
    ) -> crate::error::Result<Self> {
        if mounted_subject_id
            .as_deref()
            .is_some_and(|subject_id| !is_canonical(subject_id))
        {
            return Err(crate::error::Error::config(
                "runtime_skill_recall_authority",
                "mounted subject id must be canonical",
            ));
        }
        Ok(Self {
            procedural_recall_allowed,
            governed_environment_evidence_allowed,
            task_evidence_allowed,
            mounted_subject_id,
        })
    }

    pub(crate) const fn governed_environment_evidence_allowed(&self) -> bool {
        self.governed_environment_evidence_allowed
    }

    pub(crate) const fn task_evidence_allowed(&self) -> bool {
        self.task_evidence_allowed
    }

    pub fn privacy_allows(
        &self,
        owning_scope: &RuntimeSkillOwningScope,
        privacy_class: MemoryPrivacyClass,
    ) -> bool {
        if let RuntimeSkillOwningScope::Subject { mounted_subject_id } = owning_scope {
            if self.mounted_subject_id.as_deref() != Some(mounted_subject_id) {
                return false;
            }
        }
        match privacy_class {
            MemoryPrivacyClass::PublicRuntime => true,
            MemoryPrivacyClass::SharedWithSubject => {
                matches!(owning_scope, RuntimeSkillOwningScope::Subject { .. })
            }
            MemoryPrivacyClass::PrivateGarden
            | MemoryPrivacyClass::SoulPrivate
            | MemoryPrivacyClass::OperatorDiagnostic => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeSkillRecallBudgetAuthority {
    max_retained_runtime_skill_owners_per_scope: usize,
    max_runtime_skill_lineage_depth: usize,
    max_procedural_candidates: usize,
    max_premises_per_skill: usize,
    max_premise_evidence_reads: usize,
}

impl RuntimeSkillRecallBudgetAuthority {
    pub fn try_new(
        max_retained_runtime_skill_owners_per_scope: usize,
        max_runtime_skill_lineage_depth: usize,
        max_procedural_candidates: usize,
        max_premises_per_skill: usize,
        max_premise_evidence_reads: usize,
    ) -> crate::error::Result<Self> {
        let authority = Self {
            max_retained_runtime_skill_owners_per_scope,
            max_runtime_skill_lineage_depth,
            max_procedural_candidates,
            max_premises_per_skill,
            max_premise_evidence_reads,
        };
        if !authority.validate_contract() {
            return Err(crate::error::Error::config(
                "runtime_skill_recall_budget_authority",
                "all RuntimeSkill recall budget dimensions must be positive",
            ));
        }
        Ok(authority)
    }

    pub const fn max_procedural_candidates(self) -> usize {
        self.max_procedural_candidates
    }

    fn validate_contract(&self) -> bool {
        self.max_retained_runtime_skill_owners_per_scope > 0
            && self.max_runtime_skill_lineage_depth > 0
            && self.max_procedural_candidates > 0
            && self.max_premises_per_skill > 0
            && self.max_premise_evidence_reads > 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillSafeEvidenceRef {
    pub kind: RuntimeSkillEvidenceKind,
    pub safe_ref: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillDeliveryDropReason {
    QueryUnmatched,
    LifecycleBlocked,
    ApplicabilityBlocked,
    ProfileBlocked,
    PrivacyBlocked,
    RequiredPremiseBlocked,
    ProjectionBlocked,
    RenderBudgetExceeded,
    DuplicateProviderContent,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeSkillProjectionMaterial {
    candidate_ref: String,
    provider_content: RuntimeSkillProceduralContent,
    content_digest: String,
    owner_binding: RuntimeSkillOwnerBinding,
    materialized_view_ref: RuntimeSkillMaterializedViewRef,
}

impl RuntimeSkillProjectionMaterial {
    pub fn owner_binding(&self) -> &RuntimeSkillOwnerBinding {
        &self.owner_binding
    }

    pub fn candidate_ref(&self) -> &str {
        &self.candidate_ref
    }

    pub fn provider_content(&self) -> &RuntimeSkillProceduralContent {
        &self.provider_content
    }

    pub fn content_digest(&self) -> &str {
        &self.content_digest
    }

    pub(crate) fn validates_plan(&self, plan: &RuntimeSkillRecallPlan) -> bool {
        plan.selected
            && self.owner_binding == plan.owner_binding
            && self.materialized_view_ref == plan.materialized_view_ref
            && self.content_digest == plan.owner_binding.content_digest
            && derive_runtime_skill_projection_candidate_ref(
                plan,
                &self.owner_binding,
                &self.content_digest,
            )
            .is_ok_and(|candidate_ref| candidate_ref == self.candidate_ref)
    }
}

mod validation_ops;
#[allow(unused_imports)]
pub use self::validation_ops::build_runtime_skill_projection_material;
#[allow(unused_imports)]
pub use self::validation_ops::build_runtime_skill_recall_plan;
#[allow(unused_imports)]
pub use self::validation_ops::build_runtime_skill_recall_plan_boxed;
#[allow(unused_imports)]
use self::validation_ops::canonical_runtime_skill_terms;
#[allow(unused_imports)]
use self::validation_ops::canonicalize_intrinsic_contract;
#[allow(unused_imports)]
use self::validation_ops::derive_runtime_skill_materialized_view_ref;
#[allow(unused_imports)]
use self::validation_ops::derive_runtime_skill_projection_candidate_ref;
#[allow(unused_imports)]
use self::validation_ops::domain_separated_sha256;
#[allow(unused_imports)]
use self::validation_ops::hash_field;
#[allow(unused_imports)]
use self::validation_ops::hash_owning_scope;
#[allow(unused_imports)]
use self::validation_ops::is_canonical;
#[allow(unused_imports)]
use self::validation_ops::is_lower_hex_sha256;
#[allow(unused_imports)]
use self::validation_ops::is_prefixed_sha256;
#[allow(unused_imports)]
use self::validation_ops::is_runtime_skill_owner_id;
#[allow(unused_imports)]
use self::validation_ops::is_runtime_skill_projection_candidate_ref;
#[allow(unused_imports)]
use self::validation_ops::is_sha256_digest;
#[allow(unused_imports)]
pub use self::validation_ops::runtime_skill_projection_candidate_ref;
#[allow(unused_imports)]
use self::validation_ops::runtime_skill_query_matches;
#[allow(unused_imports)]
use self::validation_ops::runtime_skill_scope_bindings_digest;
#[allow(unused_imports)]
use self::validation_ops::task_evidence_source_matches;
#[allow(unused_imports)]
use self::validation_ops::validate_intrinsic_contract_fields;
#[allow(unused_imports)]
use self::validation_ops::validate_physical_scope;
#[allow(unused_imports)]
use self::validation_ops::validation_from_failures;
#[allow(unused_imports)]
pub use self::validation_ops::RuntimeSkillProjectionRenderOutcome;
#[allow(unused_imports)]
pub use self::validation_ops::RuntimeSkillProjectionRenderReceipt;
#[allow(unused_imports)]
pub use self::validation_ops::RuntimeSkillRecallPlan;
#[allow(unused_imports)]
pub use self::validation_ops::RuntimeSkillRecallPlanFailure;
#[allow(unused_imports)]
pub use self::validation_ops::RuntimeSkillRecallPlanValidation;
