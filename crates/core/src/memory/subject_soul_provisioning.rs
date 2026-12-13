//! Typed Core contracts for subject Soul provisioning and lifecycle closure.
//!
//! This module owns canonical Soul intent/material shapes. Registry admission and
//! persistence remain SDK/Store responsibilities; callers cannot smuggle raw
//! profile blobs, revision authority, or a second relationship policy through
//! these types.

#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::{
    append_core_revision_record, compute_self_authored_core_expected_prior_v1, CoreRevisionLedger,
    CoreRevisionOutcome, CoreRevisionRecord, SelfAuthoredCore, SelfAuthoredCoreExpectedPriorV1,
    SelfAuthoredCoreRefreshPlanV1,
};
use crate::util::truncate_content_to_max;

mod source_lineage;
pub use source_lineage::*;

pub const SUBJECT_SOUL_SCHEMA_VERSION: u32 = 3;
pub const SUBJECT_SOUL_MAX_CLAUSE_CHARS: usize = 220;
pub const SUBJECT_SOUL_MAX_CLAUSES_PER_FIELD: usize = 16;
pub const SUBJECT_SOUL_MAX_TOTAL_CHARS: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulLifecycleErrorKey {
    TargetNotMounted,
    SubjectNotFound,
    TargetMustBeActiveAgentPersona,
    AuthorityDenied,
    InvalidFoundingCharter,
    GenerationConflict,
    AlreadyInitialized,
    Archived,
    Deleted,
    OperationConflict,
    CapacityExceeded,
    RepairRequired,
    SourceReviewRequired,
    RevisionSourceWithdrawn,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{key:?}: {reason}")]
pub struct SubjectSoulContractError {
    pub key: SubjectSoulLifecycleErrorKey,
    pub reason: String,
}

impl SubjectSoulContractError {
    fn invalid(reason: impl Into<String>) -> Self {
        Self {
            key: SubjectSoulLifecycleErrorKey::InvalidFoundingCharter,
            reason: reason.into(),
        }
    }

    fn repair(reason: impl Into<String>) -> Self {
        Self {
            key: SubjectSoulLifecycleErrorKey::RepairRequired,
            reason: reason.into(),
        }
    }
}

pub type SubjectSoulContractResult<T> = Result<T, SubjectSoulContractError>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulFoundingCharterSeedV1 {
    #[serde(default)]
    pub identity_anchor: Option<String>,
    #[serde(default)]
    pub character_tendencies: Vec<String>,
    #[serde(default)]
    pub priority_constitution: Vec<String>,
    #[serde(default)]
    pub non_negotiables: Vec<String>,
    #[serde(default)]
    pub default_response_mode: Option<String>,
    #[serde(default)]
    pub default_initiative_posture: Option<String>,
    #[serde(default)]
    pub default_relationship_posture: Option<String>,
    #[serde(default)]
    pub boundary_doctrine: Option<String>,
    #[serde(default)]
    pub truth_seeking_commitment: Option<String>,
    #[serde(default)]
    pub self_preservation_doctrine: Option<String>,
    #[serde(default)]
    pub repair_doctrine: Option<String>,
    #[serde(default)]
    pub change_principle: Option<String>,
}

impl SubjectSoulFoundingCharterSeedV1 {
    pub fn canonicalize(mut self) -> SubjectSoulContractResult<Self> {
        canonicalize_optional(&mut self.identity_anchor, "identity_anchor")?;
        canonicalize_list(&mut self.character_tendencies, "character_tendencies")?;
        canonicalize_list(&mut self.priority_constitution, "priority_constitution")?;
        canonicalize_list(&mut self.non_negotiables, "non_negotiables")?;
        canonicalize_optional(&mut self.default_response_mode, "default_response_mode")?;
        canonicalize_optional(
            &mut self.default_initiative_posture,
            "default_initiative_posture",
        )?;
        canonicalize_optional(
            &mut self.default_relationship_posture,
            "default_relationship_posture",
        )?;
        canonicalize_optional(&mut self.boundary_doctrine, "boundary_doctrine")?;
        canonicalize_optional(
            &mut self.truth_seeking_commitment,
            "truth_seeking_commitment",
        )?;
        canonicalize_optional(
            &mut self.self_preservation_doctrine,
            "self_preservation_doctrine",
        )?;
        canonicalize_optional(&mut self.repair_doctrine, "repair_doctrine")?;
        canonicalize_optional(&mut self.change_principle, "change_principle")?;

        if self.total_chars() == 0 {
            return Err(SubjectSoulContractError::invalid(
                "founding charter must contain at least one non-empty clause",
            ));
        }
        if self.total_chars() > SUBJECT_SOUL_MAX_TOTAL_CHARS {
            return Err(SubjectSoulContractError::invalid(
                "founding charter exceeds the total character budget",
            ));
        }
        Ok(self)
    }

    pub fn validate_canonical(&self) -> SubjectSoulContractResult<()> {
        let canonical = self.clone().canonicalize()?;
        if canonical != *self {
            return Err(SubjectSoulContractError::invalid(
                "founding charter is not canonical",
            ));
        }
        Ok(())
    }

    fn total_chars(&self) -> usize {
        [
            self.identity_anchor.as_deref(),
            self.default_response_mode.as_deref(),
            self.default_initiative_posture.as_deref(),
            self.default_relationship_posture.as_deref(),
            self.boundary_doctrine.as_deref(),
            self.truth_seeking_commitment.as_deref(),
            self.self_preservation_doctrine.as_deref(),
            self.repair_doctrine.as_deref(),
            self.change_principle.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::chars)
        .map(Iterator::count)
        .sum::<usize>()
            + self
                .character_tendencies
                .iter()
                .chain(&self.priority_constitution)
                .chain(&self.non_negotiables)
                .map(|value| value.chars().count())
                .sum::<usize>()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulProvisionIntentV1 {
    Unseeded,
    Founding {
        operation_id: String,
        human_actor_subject_id: String,
        charter: Box<SubjectSoulFoundingCharterSeedV1>,
        source_asserted_at: Option<u64>,
    },
}

impl SubjectSoulProvisionIntentV1 {
    pub fn validate_canonical(&self) -> SubjectSoulContractResult<()> {
        if let Self::Founding {
            operation_id,
            human_actor_subject_id,
            charter,
            ..
        } = self
        {
            validate_component(operation_id, "operation_id")?;
            validate_component(human_actor_subject_id, "human_actor_subject_id")?;
            charter.validate_canonical()?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulRevisionOriginV1 {
    HumanFoundingCharter,
    SelfAuthoredBootstrap,
    SelfGovernedRevision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulSourceAuthorityV1 {
    ActiveHumanUser,
    SoulSelfGovernance,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulRevisionProvenanceV1 {
    pub origin: SubjectSoulRevisionOriginV1,
    pub source_authority: SubjectSoulSourceAuthorityV1,
    pub source_subject_id: String,
    pub source_asserted_at: Option<u64>,
    pub recorded_at: u64,
    pub operation_ref: Option<String>,
    pub proposal_ref: Option<String>,
    pub source_refs: Vec<String>,
}

impl SubjectSoulRevisionProvenanceV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.source_subject_id, "source_subject_id")?;
        validate_sorted_unique_components(&self.source_refs, "source_refs")?;
        if self.recorded_at == 0
            || self
                .source_asserted_at
                .is_some_and(|value| value > self.recorded_at)
        {
            return Err(SubjectSoulContractError::repair(
                "Soul revision provenance time binding is invalid",
            ));
        }
        match (self.origin, self.source_authority) {
            (
                SubjectSoulRevisionOriginV1::HumanFoundingCharter,
                SubjectSoulSourceAuthorityV1::ActiveHumanUser,
            ) => {
                validate_optional_component(&self.operation_ref, "operation_ref")?;
                if self.operation_ref.is_none() || self.proposal_ref.is_some() {
                    return Err(SubjectSoulContractError::repair(
                        "human founding provenance requires only operation_ref",
                    ));
                }
            }
            (
                SubjectSoulRevisionOriginV1::SelfAuthoredBootstrap,
                SubjectSoulSourceAuthorityV1::SoulSelfGovernance,
            )
            | (
                SubjectSoulRevisionOriginV1::SelfGovernedRevision,
                SubjectSoulSourceAuthorityV1::SoulSelfGovernance,
            ) => {
                validate_optional_component(&self.proposal_ref, "proposal_ref")?;
                if self.proposal_ref.is_none() || self.operation_ref.is_some() {
                    return Err(SubjectSoulContractError::repair(
                        "self-governed provenance requires only proposal_ref",
                    ));
                }
            }
            _ => {
                return Err(SubjectSoulContractError::repair(
                    "Soul revision origin does not match its source authority",
                ));
            }
        }
        Ok(())
    }
}

pub fn compile_subject_soul_founding_core(
    seed: &SubjectSoulFoundingCharterSeedV1,
    recorded_at: u64,
) -> SubjectSoulContractResult<SelfAuthoredCore> {
    seed.validate_canonical()?;
    Ok(SelfAuthoredCore {
        revision: 1,
        supersedes_revision: None,
        stability_score: 0,
        last_reviewed_at: recorded_at,
        adopted_change_summary: Vec::new(),
        rejected_change_summary: Vec::new(),
        identity_anchor: seed.identity_anchor.clone().unwrap_or_default(),
        character_tendencies: seed.character_tendencies.clone(),
        non_negotiables: seed.non_negotiables.clone(),
        priority_constitution: seed.priority_constitution.clone(),
        default_response_mode: seed.default_response_mode.clone().unwrap_or_default(),
        default_task_scope: String::new(),
        default_initiative_posture: seed.default_initiative_posture.clone().unwrap_or_default(),
        default_relationship_posture: seed
            .default_relationship_posture
            .clone()
            .unwrap_or_default(),
        boundary_doctrine: seed.boundary_doctrine.clone().unwrap_or_default(),
        truth_doctrine: seed.truth_seeking_commitment.clone().unwrap_or_default(),
        self_preservation_doctrine: seed.self_preservation_doctrine.clone().unwrap_or_default(),
        repair_doctrine: seed.repair_doctrine.clone().unwrap_or_default(),
        change_protocol: seed.change_principle.clone().unwrap_or_default(),
        updated_at: recorded_at,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulConstitutionalViewV1 {
    pub core: SelfAuthoredCore,
    pub provenance: SubjectSoulRevisionProvenanceV1,
    pub material_digest: String,
}

impl SubjectSoulConstitutionalViewV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        if !self.core.is_meaningful() || self.core.revision == 0 {
            return Err(SubjectSoulContractError::repair(
                "constitutional view requires a meaningful revisioned Core",
            ));
        }
        self.provenance.validate_contract()?;
        validate_digest(&self.material_digest, "material_digest")
    }
}

pub fn render_subject_soul_constitutional_block(
    view: &SubjectSoulConstitutionalViewV1,
    max_len: usize,
) -> SubjectSoulContractResult<Option<String>> {
    view.validate_contract()?;
    if max_len < 96 {
        return Ok(None);
    }
    let title = match view.provenance.origin {
        SubjectSoulRevisionOriginV1::HumanFoundingCharter => {
            "## Human-Sourced Founding Constitution"
        }
        SubjectSoulRevisionOriginV1::SelfAuthoredBootstrap
        | SubjectSoulRevisionOriginV1::SelfGovernedRevision => "## Self-Governed Soul Constitution",
    };
    let core = &view.core;
    let mut rendered = String::with_capacity(max_len.min(1_024));
    let _ = writeln!(rendered, "{title}");
    let _ = writeln!(
        rendered,
        "Source authority: {:?}; material: {}",
        view.provenance.source_authority, view.material_digest
    );
    let _ = writeln!(rendered, "Revision: {}", core.revision);
    if !core.identity_anchor.trim().is_empty() {
        let _ = writeln!(rendered, "Identity anchor: {}", core.identity_anchor.trim());
    }
    if !core.character_tendencies.is_empty() {
        let _ = writeln!(
            rendered,
            "Character tendencies: {}",
            core.character_tendencies.join(" | ")
        );
    }
    if !core.priority_constitution.is_empty() {
        let _ = writeln!(
            rendered,
            "Priority constitution: {}",
            core.priority_constitution.join(" > ")
        );
    }
    if !core.non_negotiables.is_empty() {
        let _ = writeln!(
            rendered,
            "Non-negotiables: {}",
            core.non_negotiables.join(" | ")
        );
    }
    for (label, value) in [
        ("Default response mode", core.default_response_mode.as_str()),
        (
            "Default initiative posture",
            core.default_initiative_posture.as_str(),
        ),
        (
            "Default relationship posture",
            core.default_relationship_posture.as_str(),
        ),
        ("Boundary doctrine", core.boundary_doctrine.as_str()),
        ("Truth doctrine", core.truth_doctrine.as_str()),
        (
            "Self-preservation doctrine",
            core.self_preservation_doctrine.as_str(),
        ),
        ("Repair doctrine", core.repair_doctrine.as_str()),
        ("Change protocol", core.change_protocol.as_str()),
    ] {
        if !value.trim().is_empty() {
            let _ = writeln!(rendered, "{label}: {}", value.trim());
        }
    }
    Ok(Some(
        truncate_content_to_max(rendered.trim_end(), max_len).into_owned(),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulLifecycleStateV1 {
    Unseeded,
    Active,
    Archived,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulLifecycleHeadV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub generation: u64,
    pub state: SubjectSoulLifecycleStateV1,
    pub current_revision: Option<u64>,
    pub current_material_digest: Option<String>,
    pub current_ledger_digest: Option<String>,
    pub scope_manifest_digest: String,
    pub retained_revision_refs: Vec<String>,
    pub retained_tombstone_refs: Vec<String>,
    pub updated_at: u64,
    pub head_digest: String,
}

impl SubjectSoulLifecycleHeadV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.head_digest.clear();
        self.head_digest = canonical_digest("subject_soul_head_v1", self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_owner(
            self.schema_version,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )?;
        if self.generation == 0 {
            return Err(SubjectSoulContractError::repair(
                "Soul generation must be positive",
            ));
        }
        match self.state {
            SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Deleted => {
                if self.current_revision.is_some()
                    || self.current_material_digest.is_some()
                    || self.current_ledger_digest.is_some()
                {
                    return Err(SubjectSoulContractError::repair(
                        "unseeded/deleted head cannot reference current revision material",
                    ));
                }
            }
            SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Archived => {
                if self.current_revision.is_none()
                    || self.current_material_digest.is_none()
                    || self.current_ledger_digest.is_none()
                {
                    return Err(SubjectSoulContractError::repair(
                        "active/archived head requires exact current revision closure",
                    ));
                }
            }
        }
        validate_digest(&self.scope_manifest_digest, "scope_manifest_digest")?;
        validate_sorted_unique_components(&self.retained_revision_refs, "retained_revision_refs")?;
        validate_sorted_unique_components(
            &self.retained_tombstone_refs,
            "retained_tombstone_refs",
        )?;
        validate_digest(&self.head_digest, "head_digest")?;
        let mut canonical = self.clone();
        canonical.head_digest.clear();
        if canonical_digest("subject_soul_head_v1", &canonical)? != self.head_digest {
            return Err(SubjectSoulContractError::repair("head digest mismatch"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulRevisionMaterialV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub generation: u64,
    pub revision: u64,
    pub supersedes_revision: Option<u64>,
    pub core: SelfAuthoredCore,
    pub provenance: SubjectSoulRevisionProvenanceV1,
    pub source_lineage: Vec<SubjectSoulSourceRefV1>,
    pub source_review_basis: Option<SubjectSoulSourceReviewBasisV1>,
    pub content_digest: String,
}

impl SubjectSoulRevisionMaterialV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.content_digest.clear();
        self.content_digest = canonical_digest("subject_soul_material_v2", self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_owner(
            self.schema_version,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )?;
        if self.generation == 0 || self.revision == 0 || self.core.revision != self.revision {
            return Err(SubjectSoulContractError::repair(
                "material generation/revision must match the Core post-image",
            ));
        }
        if self.core.supersedes_revision != self.supersedes_revision {
            return Err(SubjectSoulContractError::repair(
                "material supersedes_revision must match the Core post-image",
            ));
        }
        self.provenance.validate_contract()?;
        if let Some(basis) = &self.source_review_basis {
            if basis.epoch == 0
                || self.provenance.origin == SubjectSoulRevisionOriginV1::HumanFoundingCharter
            {
                return Err(SubjectSoulContractError::repair(
                    "material review basis is invalid",
                ));
            }
            validate_digest(&basis.pending_digest, "material_review_basis")?;
        }
        source_lineage::validate_source_lineage(
            &SubjectSoulOwnerV1 {
                memory_space_id: self.memory_space_id.clone(),
                subject_id: self.subject_id.clone(),
                soul_id: self.soul_id.clone(),
            },
            &self.source_lineage,
        )?;
        if (self.provenance.origin == SubjectSoulRevisionOriginV1::HumanFoundingCharter)
            != self.source_lineage.is_empty()
        {
            return Err(SubjectSoulContractError::repair("autonomous material requires source lineage; founding uses its HumanUser authority"));
        }
        validate_digest(&self.content_digest, "content_digest")?;
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        if canonical_digest("subject_soul_material_v2", &canonical)? != self.content_digest {
            return Err(SubjectSoulContractError::repair("material digest mismatch"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulManifestOwnerRoleV1 {
    SubjectGlobal,
    RelationshipProjection,
    GenerationDerived,
    Private,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulScopeManifestEntryV1 {
    pub namespace: String,
    pub physical_key: String,
    pub owner_role: SubjectSoulManifestOwnerRoleV1,
    pub generation: u64,
    pub revision: Option<u64>,
    pub content_digest: String,
    pub source_lineage: Vec<SubjectSoulSourceRefV1>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulScopeManifestV1 {
    pub source_review: SubjectSoulSourceReviewStateV1,
    pub schema_version: u32,
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub generation: u64,
    pub manifest_revision: u64,
    pub entries: Vec<SubjectSoulScopeManifestEntryV1>,
    pub closure_digest: String,
}

impl SubjectSoulScopeManifestV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.closure_digest.clear();
        self.closure_digest = canonical_digest("subject_soul_manifest_v2", self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_owner(
            self.schema_version,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )?;
        if self.generation == 0 || self.manifest_revision == 0 {
            return Err(SubjectSoulContractError::repair(
                "manifest generation and revision must be positive",
            ));
        }
        self.source_review.validate(
            &SubjectSoulOwnerV1 {
                memory_space_id: self.memory_space_id.clone(),
                subject_id: self.subject_id.clone(),
                soul_id: self.soul_id.clone(),
            },
            self.generation,
        )?;
        let mut previous: Option<(&str, &str)> = None;
        for entry in &self.entries {
            source_lineage::validate_source_lineage(
                &SubjectSoulOwnerV1 {
                    memory_space_id: self.memory_space_id.clone(),
                    subject_id: self.subject_id.clone(),
                    soul_id: self.soul_id.clone(),
                },
                &entry.source_lineage,
            )?;
            validate_component(&entry.namespace, "manifest.namespace")?;
            validate_component(&entry.physical_key, "manifest.physical_key")?;
            validate_digest(&entry.content_digest, "manifest.content_digest")?;
            if entry.generation != self.generation {
                return Err(SubjectSoulContractError::repair(
                    "manifest entry generation mismatch",
                ));
            }
            let current = (entry.namespace.as_str(), entry.physical_key.as_str());
            if previous.is_some_and(|value| value >= current) {
                return Err(SubjectSoulContractError::repair(
                    "manifest entries must be sorted and unique",
                ));
            }
            previous = Some(current);
        }
        validate_digest(&self.closure_digest, "closure_digest")?;
        let mut canonical = self.clone();
        canonical.closure_digest.clear();
        if canonical_digest("subject_soul_manifest_v2", &canonical)? != self.closure_digest {
            return Err(SubjectSoulContractError::repair("manifest digest mismatch"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulGenerationTombstoneV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub generation: u64,
    pub terminal_action: SubjectSoulTerminalActionV1,
    pub terminal_revision: Option<u64>,
    pub terminal_material_digest: Option<String>,
    pub actor_subject_id: String,
    pub reason_code: String,
    pub terminated_at: u64,
    pub prior_head_digest: String,
    pub next_generation: Option<u64>,
    pub tombstone_digest: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulTerminalActionV1 {
    Reset,
    Reseed,
    Delete,
}

impl SubjectSoulGenerationTombstoneV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.tombstone_digest.clear();
        self.tombstone_digest = canonical_digest("subject_soul_tombstone_v1", self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_owner(
            self.schema_version,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )?;
        validate_component(&self.reason_code, "reason_code")?;
        validate_component(&self.actor_subject_id, "actor_subject_id")?;
        validate_digest(&self.prior_head_digest, "prior_head_digest")?;
        match (
            self.terminal_revision,
            self.terminal_material_digest.as_ref(),
        ) {
            (Some(revision), Some(digest)) if revision > 0 => {
                validate_digest(digest, "terminal_material_digest")?;
            }
            (None, None) => {}
            _ => {
                return Err(SubjectSoulContractError::repair(
                    "terminal revision and material digest must be present together",
                ));
            }
        }
        match self.terminal_action {
            SubjectSoulTerminalActionV1::Reset | SubjectSoulTerminalActionV1::Reseed => {
                if self.next_generation != self.generation.checked_add(1) {
                    return Err(SubjectSoulContractError::repair(
                        "reset/reseed tombstone must point to the next generation",
                    ));
                }
            }
            SubjectSoulTerminalActionV1::Delete => {
                if self.next_generation.is_some() {
                    return Err(SubjectSoulContractError::repair(
                        "terminal delete cannot point to a reusable generation",
                    ));
                }
            }
        }
        validate_digest(&self.tombstone_digest, "tombstone_digest")?;
        let mut canonical = self.clone();
        canonical.tombstone_digest.clear();
        if canonical_digest("subject_soul_tombstone_v1", &canonical)? != self.tombstone_digest {
            return Err(SubjectSoulContractError::repair(
                "tombstone digest mismatch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulExpectedStateV1 {
    PristineAbsent {
        closure_certificate_digest: String,
    },
    Exact {
        generation: u64,
        revision: Option<u64>,
        lifecycle_state: SubjectSoulLifecycleStateV1,
        head_digest: String,
        manifest_digest: String,
    },
}

impl SubjectSoulExpectedStateV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        match self {
            Self::PristineAbsent {
                closure_certificate_digest,
            } => validate_digest(closure_certificate_digest, "closure_certificate_digest"),
            Self::Exact {
                generation,
                revision,
                lifecycle_state,
                head_digest,
                manifest_digest,
            } => {
                if *generation == 0 {
                    return Err(SubjectSoulContractError::repair(
                        "expected generation must be positive",
                    ));
                }
                match lifecycle_state {
                    SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Archived
                        if revision.is_none() =>
                    {
                        return Err(SubjectSoulContractError::repair(
                            "active expected state requires revision",
                        ));
                    }
                    SubjectSoulLifecycleStateV1::Unseeded
                    | SubjectSoulLifecycleStateV1::Deleted
                        if revision.is_some() =>
                    {
                        return Err(SubjectSoulContractError::repair(
                            "unseeded/deleted expected state cannot carry revision",
                        ));
                    }
                    _ => {}
                }
                validate_digest(head_digest, "head_digest")?;
                validate_digest(manifest_digest, "manifest_digest")
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanSoulLifecycleConfirmationV1 {
    pub human_subject_id: String,
    pub target_subject_id: String,
    pub expected_generation: u64,
    pub action: SubjectSoulTerminalActionV1,
    pub reason_code: String,
    pub confirmed_at: u64,
    pub evidence_digest: String,
}

impl HumanSoulLifecycleConfirmationV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.human_subject_id, "human_subject_id")?;
        validate_component(&self.target_subject_id, "target_subject_id")?;
        if self.human_subject_id == self.target_subject_id
            || self.expected_generation == 0
            || self.confirmed_at == 0
        {
            return Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
                reason:
                    "destructive confirmation must bind distinct subjects, generation, and time"
                        .to_string(),
            });
        }
        validate_component(&self.reason_code, "reason_code")?;
        validate_digest(&self.evidence_digest, "evidence_digest")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "authority", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulLifecycleAuthorityV1 {
    Provision {
        human_actor_subject_id: String,
    },
    SelfGovernance {
        capability_digest: String,
    },
    Maintenance {
        system_actor_subject_id: String,
    },
    Destructive {
        system_actor_subject_id: String,
        human_confirmation: HumanSoulLifecycleConfirmationV1,
    },
}

impl SubjectSoulLifecycleAuthorityV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        match self {
            Self::Provision {
                human_actor_subject_id,
            } => validate_component(human_actor_subject_id, "human_actor_subject_id"),
            Self::SelfGovernance { capability_digest } => {
                validate_digest(capability_digest, "capability_digest")
            }
            Self::Maintenance {
                system_actor_subject_id,
            } => validate_component(system_actor_subject_id, "system_actor_subject_id"),
            Self::Destructive {
                system_actor_subject_id,
                human_confirmation,
            } => {
                validate_component(system_actor_subject_id, "system_actor_subject_id")?;
                human_confirmation.validate_contract()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulLifecycleActionV1 {
    Archive,
    Restore,
    Reset {
        reason_code: String,
    },
    Reseed {
        charter: Box<SubjectSoulFoundingCharterSeedV1>,
        reason_code: String,
        source_asserted_at: Option<u64>,
    },
    Delete {
        reason_code: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulLifecycleMutationRequestV1 {
    pub operation_id: String,
    pub target_subject_id: String,
    pub expected_state: SubjectSoulExpectedStateV1,
    pub authority: SubjectSoulLifecycleAuthorityV1,
    pub action: SubjectSoulLifecycleActionV1,
}

impl SubjectSoulLifecycleMutationRequestV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.operation_id, "operation_id")?;
        validate_component(&self.target_subject_id, "target_subject_id")?;
        self.expected_state.validate_contract()?;
        self.authority.validate_contract()?;
        if let SubjectSoulLifecycleAuthorityV1::Destructive {
            human_confirmation, ..
        } = &self.authority
        {
            let SubjectSoulExpectedStateV1::Exact { generation, .. } = self.expected_state else {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
                    reason: "destructive lifecycle action requires exact current generation"
                        .to_string(),
                });
            };
            if human_confirmation.expected_generation != generation {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
                    reason: "human confirmation generation does not match expected state"
                        .to_string(),
                });
            }
        }
        match (&self.action, &self.authority) {
            (
                SubjectSoulLifecycleActionV1::Archive | SubjectSoulLifecycleActionV1::Restore,
                SubjectSoulLifecycleAuthorityV1::SelfGovernance { .. }
                | SubjectSoulLifecycleAuthorityV1::Maintenance { .. },
            ) => Ok(()),
            (
                SubjectSoulLifecycleActionV1::Reset { reason_code }
                | SubjectSoulLifecycleActionV1::Delete { reason_code },
                SubjectSoulLifecycleAuthorityV1::Destructive {
                    human_confirmation, ..
                },
            ) => {
                validate_component(reason_code, "reason_code")?;
                validate_destructive_binding(
                    &self.target_subject_id,
                    reason_code,
                    &self.action,
                    human_confirmation,
                )
            }
            (
                SubjectSoulLifecycleActionV1::Reseed {
                    charter,
                    reason_code,
                    ..
                },
                SubjectSoulLifecycleAuthorityV1::Destructive {
                    human_confirmation, ..
                },
            ) => {
                charter.validate_canonical()?;
                validate_component(reason_code, "reason_code")?;
                validate_destructive_binding(
                    &self.target_subject_id,
                    reason_code,
                    &self.action,
                    human_confirmation,
                )
            }
            _ => Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
                reason: "lifecycle action does not match its typed authority".to_string(),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulOwnerV1 {
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
}

impl SubjectSoulOwnerV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_owner(
            SUBJECT_SOUL_SCHEMA_VERSION,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulManifestAddressV1 {
    pub namespace: String,
    pub physical_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulOwnedDocumentV1 {
    pub source_lineage: Vec<SubjectSoulSourceRefV1>,
    pub schema_version: u32,
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub generation: u64,
    pub revision: Option<u64>,
    pub namespace: String,
    pub physical_key: String,
    pub body: serde_json::Value,
    pub content_digest: String,
}

impl SubjectSoulOwnedDocumentV1 {
    pub fn new<T: Serialize>(
        owner: &SubjectSoulOwnerV1,
        generation: u64,
        revision: Option<u64>,
        address: &SubjectSoulManifestAddressV1,
        body: &T,
    ) -> SubjectSoulContractResult<Self> {
        owner.validate_contract()?;
        address.validate_contract()?;
        if generation == 0 || revision == Some(0) {
            return Err(SubjectSoulContractError::repair(
                "owned Soul document generation/revision is invalid",
            ));
        }
        let body = crate::compact_runtime::json::to_value(body).map_err(|_| {
            SubjectSoulContractError::repair("owned Soul document body is not serializable")
        })?;
        let mut document = Self {
            source_lineage: Vec::new(),
            schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
            memory_space_id: owner.memory_space_id.clone(),
            subject_id: owner.subject_id.clone(),
            soul_id: owner.soul_id.clone(),
            generation,
            revision,
            namespace: address.namespace.clone(),
            physical_key: address.physical_key.clone(),
            body,
            content_digest: String::new(),
        };
        document.refresh_digest()?;
        document.validate_contract()?;
        Ok(document)
    }

    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.content_digest.clear();
        self.content_digest = subject_soul_owned_document_digest(self)?;
        Ok(())
    }

    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_owner(
            self.schema_version,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )?;
        if self.generation == 0 || self.revision == Some(0) {
            return Err(SubjectSoulContractError::repair(
                "owned Soul document generation/revision is invalid",
            ));
        }
        source_lineage::validate_source_lineage(
            &SubjectSoulOwnerV1 {
                memory_space_id: self.memory_space_id.clone(),
                subject_id: self.subject_id.clone(),
                soul_id: self.soul_id.clone(),
            },
            &self.source_lineage,
        )?;
        validate_component(&self.namespace, "owned_document.namespace")?;
        validate_component(&self.physical_key, "owned_document.physical_key")?;
        validate_digest(&self.content_digest, "owned_document.content_digest")?;
        if subject_soul_owned_document_digest(self)? != self.content_digest {
            return Err(SubjectSoulContractError::repair(
                "owned Soul document digest mismatch",
            ));
        }
        Ok(())
    }
}

impl SubjectSoulManifestAddressV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_component(&self.namespace, "manifest.namespace")?;
        validate_component(&self.physical_key, "manifest.physical_key")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulRevisionAddressBindingsV1 {
    pub material: SubjectSoulManifestAddressV1,
    pub core: SubjectSoulManifestAddressV1,
    pub revision_ledger: SubjectSoulManifestAddressV1,
}

impl SubjectSoulRevisionAddressBindingsV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        self.material.validate_contract()?;
        self.core.validate_contract()?;
        self.revision_ledger.validate_contract()?;
        let addresses = [
            (&self.material.namespace, &self.material.physical_key),
            (&self.core.namespace, &self.core.physical_key),
            (
                &self.revision_ledger.namespace,
                &self.revision_ledger.physical_key,
            ),
        ];
        if addresses.iter().collect_btree_set().len() != addresses.len() {
            return Err(SubjectSoulContractError::repair(
                "Soul revision artifact addresses must be exact and distinct",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulVerifiedSnapshotV1 {
    pub head: SubjectSoulLifecycleHeadV1,
    pub manifest: SubjectSoulScopeManifestV1,
    pub current_material: Option<SubjectSoulRevisionMaterialV1>,
    pub current_core: Option<SelfAuthoredCore>,
    pub current_core_document: Option<SubjectSoulOwnedDocumentV1>,
    pub current_revision_ledger: Option<CoreRevisionLedger>,
    pub current_revision_ledger_document: Option<SubjectSoulOwnedDocumentV1>,
}

impl SubjectSoulVerifiedSnapshotV1 {
    pub fn validate_contract(&self) -> SubjectSoulContractResult<()> {
        validate_subject_soul_snapshot_documents(self)?;
        let ledger_digest = self
            .current_revision_ledger_document
            .as_ref()
            .map(|document| document.content_digest.as_str());
        validate_subject_soul_post_image(
            &self.head,
            &self.manifest,
            self.current_material.as_ref(),
            self.current_core.as_ref(),
            ledger_digest,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulProvisionPlanV1 {
    UnseededNoEffect {
        owner: SubjectSoulOwnerV1,
        expected_state: SubjectSoulExpectedStateV1,
    },
    Commit {
        expected_state: SubjectSoulExpectedStateV1,
        intent_digest: String,
        head: Box<SubjectSoulLifecycleHeadV1>,
        manifest: Box<SubjectSoulScopeManifestV1>,
        material: Box<SubjectSoulRevisionMaterialV1>,
        core: Box<SelfAuthoredCore>,
        core_document: Box<SubjectSoulOwnedDocumentV1>,
        revision_ledger: Box<CoreRevisionLedger>,
        revision_ledger_document: Box<SubjectSoulOwnedDocumentV1>,
        revision_ledger_digest: String,
    },
}

pub fn subject_soul_provision_intent_digest_v1(
    owner: &SubjectSoulOwnerV1,
    intent: &SubjectSoulProvisionIntentV1,
) -> SubjectSoulContractResult<String> {
    owner.validate_contract()?;
    intent.validate_canonical()?;
    canonical_digest("subject_soul_provision_intent_v1", &(owner, intent))
}

pub fn subject_soul_lifecycle_intent_digest_v1(
    owner: &SubjectSoulOwnerV1,
    request: &SubjectSoulLifecycleMutationRequestV1,
) -> SubjectSoulContractResult<String> {
    owner.validate_contract()?;
    request.validate_contract()?;
    if request.target_subject_id != owner.subject_id {
        return Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::TargetNotMounted,
            reason: "Soul lifecycle intent target does not match its owner".to_string(),
        });
    }
    canonical_digest("subject_soul_lifecycle_intent_v1", &(owner, request))
}

pub fn plan_subject_soul_provision_v1(
    owner: &SubjectSoulOwnerV1,
    intent: &SubjectSoulProvisionIntentV1,
    expected_state: &SubjectSoulExpectedStateV1,
    revision_addresses: Option<&SubjectSoulRevisionAddressBindingsV1>,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulProvisionPlanV1> {
    owner.validate_contract()?;
    intent.validate_canonical()?;
    expected_state.validate_contract()?;
    if !matches!(
        expected_state,
        SubjectSoulExpectedStateV1::PristineAbsent { .. }
    ) {
        return Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::AlreadyInitialized,
            reason: "Soul provisioning requires verified pristine absence".to_string(),
        });
    }
    let SubjectSoulProvisionIntentV1::Founding {
        operation_id,
        human_actor_subject_id,
        charter,
        source_asserted_at,
    } = intent
    else {
        if revision_addresses.is_some() {
            return Err(SubjectSoulContractError::repair(
                "unseeded provisioning cannot allocate revision artifacts",
            ));
        }
        return Ok(SubjectSoulProvisionPlanV1::UnseededNoEffect {
            owner: owner.clone(),
            expected_state: expected_state.clone(),
        });
    };
    if recorded_at == 0 || source_asserted_at.is_some_and(|value| value > recorded_at) {
        return Err(SubjectSoulContractError::repair(
            "founding charter time binding is invalid",
        ));
    }
    let revision_addresses = revision_addresses.ok_or_else(|| {
        SubjectSoulContractError::repair("founding charter requires exact revision addresses")
    })?;
    let built = build_subject_soul_founding_revision(
        owner,
        1,
        1,
        operation_id,
        human_actor_subject_id,
        charter,
        *source_asserted_at,
        revision_addresses,
        recorded_at,
    )?;
    validate_subject_soul_post_image(
        &built.head,
        &built.manifest,
        Some(&built.material),
        Some(&built.core),
        Some(&built.revision_ledger_digest),
    )?;
    let intent_digest = subject_soul_provision_intent_digest_v1(owner, intent)?;
    Ok(SubjectSoulProvisionPlanV1::Commit {
        expected_state: expected_state.clone(),
        intent_digest,
        head: Box::new(built.head),
        manifest: Box::new(built.manifest),
        material: Box::new(built.material),
        core: Box::new(built.core),
        core_document: Box::new(built.core_document),
        revision_ledger: Box::new(built.revision_ledger),
        revision_ledger_document: Box::new(built.revision_ledger_document),
        revision_ledger_digest: built.revision_ledger_digest,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulLifecyclePlanV1 {
    pub expected_state: SubjectSoulExpectedStateV1,
    pub intent_digest: String,
    pub post_head: Box<SubjectSoulLifecycleHeadV1>,
    pub post_manifest: Box<SubjectSoulScopeManifestV1>,
    pub new_material: Option<Box<SubjectSoulRevisionMaterialV1>>,
    pub new_core: Option<Box<SelfAuthoredCore>>,
    pub new_core_document: Option<Box<SubjectSoulOwnedDocumentV1>>,
    pub new_revision_ledger: Option<Box<CoreRevisionLedger>>,
    pub new_revision_ledger_document: Option<Box<SubjectSoulOwnedDocumentV1>>,
    pub new_revision_ledger_digest: Option<String>,
    pub tombstone: Option<Box<SubjectSoulGenerationTombstoneV1>>,
    pub purge_manifest_addresses: Vec<SubjectSoulManifestAddressV1>,
    pub purge_retained_revision_refs: Vec<String>,
}

pub fn plan_subject_soul_lifecycle_v1(
    owner: &SubjectSoulOwnerV1,
    request: &SubjectSoulLifecycleMutationRequestV1,
    previous: &SubjectSoulVerifiedSnapshotV1,
    revision_addresses: Option<&SubjectSoulRevisionAddressBindingsV1>,
    tombstone_physical_ref: Option<&str>,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulLifecyclePlanV1> {
    owner.validate_contract()?;
    request.validate_contract()?;
    previous.validate_contract()?;
    if recorded_at == 0 || request.target_subject_id != owner.subject_id {
        return Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::TargetNotMounted,
            reason: "Soul lifecycle planner target/time binding is invalid".to_string(),
        });
    }
    validate_subject_soul_snapshot_owner(owner, previous)?;
    validate_subject_soul_expected_snapshot(&request.expected_state, previous)?;
    let intent_digest = subject_soul_lifecycle_intent_digest_v1(owner, request)?;
    let mut post_head = previous.head.clone();
    let mut post_manifest = previous.manifest.clone();
    let mut new_material = None;
    let mut new_core = None;
    let mut new_core_document = None;
    let mut new_revision_ledger = None;
    let mut new_revision_ledger_document = None;
    let mut new_revision_ledger_digest = None;
    let mut tombstone = None;
    let mut purge_manifest_addresses = Vec::new();
    let mut purge_retained_revision_refs = Vec::new();

    match &request.action {
        SubjectSoulLifecycleActionV1::Archive => {
            if previous.head.state != SubjectSoulLifecycleStateV1::Active {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::Archived,
                    reason: "archive requires an active Soul".to_string(),
                });
            }
            ensure_no_lifecycle_allocation(revision_addresses, tombstone_physical_ref)?;
            purge_manifest_addresses =
                purge_subject_soul_relationship_projections(&mut post_manifest)?;
            post_head.state = SubjectSoulLifecycleStateV1::Archived;
        }
        SubjectSoulLifecycleActionV1::Restore => {
            if previous.head.state != SubjectSoulLifecycleStateV1::Archived {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                    reason: "restore requires an archived Soul".to_string(),
                });
            }
            ensure_no_lifecycle_allocation(revision_addresses, tombstone_physical_ref)?;
            if post_manifest.entries.iter().any(|entry| {
                entry.owner_role == SubjectSoulManifestOwnerRoleV1::RelationshipProjection
            }) {
                return Err(SubjectSoulContractError::repair(
                    "archived Soul must purge relationship projections before restore",
                ));
            }
            post_head.state = SubjectSoulLifecycleStateV1::Active;
        }
        SubjectSoulLifecycleActionV1::Reset { reason_code }
        | SubjectSoulLifecycleActionV1::Delete { reason_code } => {
            if previous.head.state == SubjectSoulLifecycleStateV1::Deleted {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::Deleted,
                    reason: "deleted Soul generation is terminal".to_string(),
                });
            }
            if revision_addresses.is_some() {
                return Err(SubjectSoulContractError::repair(
                    "reset/delete cannot allocate revision artifacts",
                ));
            }
            let tombstone_ref = required_tombstone_ref(tombstone_physical_ref)?;
            let (terminal_action, next_generation, next_state) = match request.action {
                SubjectSoulLifecycleActionV1::Reset { .. } => (
                    SubjectSoulTerminalActionV1::Reset,
                    Some(next_subject_soul_generation(previous.head.generation)?),
                    SubjectSoulLifecycleStateV1::Unseeded,
                ),
                SubjectSoulLifecycleActionV1::Delete { .. } => (
                    SubjectSoulTerminalActionV1::Delete,
                    None,
                    SubjectSoulLifecycleStateV1::Deleted,
                ),
                _ => unreachable!("matched reset/delete"),
            };
            let next_generation_value = next_generation.unwrap_or(previous.head.generation);
            tombstone = Some(Box::new(build_subject_soul_tombstone(
                owner,
                previous,
                terminal_action,
                destructive_system_actor(&request.authority)?,
                reason_code,
                recorded_at,
                next_generation,
            )?));
            post_manifest = empty_subject_soul_manifest(
                owner,
                next_generation_value,
                next_subject_soul_manifest_revision(previous.manifest.manifest_revision)?,
            )?;
            post_head.generation = next_generation_value;
            post_head.state = next_state;
            clear_subject_soul_current(&mut post_head);
            (purge_manifest_addresses, purge_retained_revision_refs) =
                subject_soul_destructive_purge_set(previous);
            retain_subject_soul_tombstone_only(&mut post_head, previous, tombstone_ref);
        }
        SubjectSoulLifecycleActionV1::Reseed {
            charter,
            reason_code,
            source_asserted_at,
        } => {
            if previous.head.state == SubjectSoulLifecycleStateV1::Deleted {
                return Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::Deleted,
                    reason: "deleted Soul cannot be reseeded".to_string(),
                });
            }
            let addresses = revision_addresses.ok_or_else(|| {
                SubjectSoulContractError::repair("reseed requires exact revision addresses")
            })?;
            addresses.validate_contract()?;
            let tombstone_ref = required_tombstone_ref(tombstone_physical_ref)?;
            let next_generation = next_subject_soul_generation(previous.head.generation)?;
            tombstone = Some(Box::new(build_subject_soul_tombstone(
                owner,
                previous,
                SubjectSoulTerminalActionV1::Reseed,
                destructive_system_actor(&request.authority)?,
                reason_code,
                recorded_at,
                Some(next_generation),
            )?));
            let human_actor = destructive_human_actor(&request.authority)?;
            let built = build_subject_soul_founding_revision(
                owner,
                next_generation,
                next_subject_soul_manifest_revision(previous.manifest.manifest_revision)?,
                &request.operation_id,
                human_actor,
                charter,
                *source_asserted_at,
                addresses,
                recorded_at,
            )?;
            post_head = built.head;
            post_manifest = built.manifest;
            (purge_manifest_addresses, purge_retained_revision_refs) =
                subject_soul_destructive_purge_set(previous);
            retain_subject_soul_tombstone_only(&mut post_head, previous, tombstone_ref);
            post_head.scope_manifest_digest = post_manifest.closure_digest.clone();
            post_head.refresh_digest()?;
            new_material = Some(Box::new(built.material));
            new_core = Some(Box::new(built.core));
            new_core_document = Some(Box::new(built.core_document));
            new_revision_ledger = Some(Box::new(built.revision_ledger));
            new_revision_ledger_document = Some(Box::new(built.revision_ledger_document));
            new_revision_ledger_digest = Some(built.revision_ledger_digest);
        }
    }
    post_head.updated_at = recorded_at;
    post_head.scope_manifest_digest = post_manifest.closure_digest.clone();
    post_head.refresh_digest()?;

    match request.action {
        SubjectSoulLifecycleActionV1::Archive | SubjectSoulLifecycleActionV1::Restore => {
            let ledger_digest = previous
                .current_revision_ledger_document
                .as_ref()
                .map(|document| document.content_digest.as_str());
            validate_subject_soul_post_image(
                &post_head,
                &post_manifest,
                previous.current_material.as_ref(),
                previous.current_core.as_ref(),
                ledger_digest,
            )?;
        }
        SubjectSoulLifecycleActionV1::Reset { .. }
        | SubjectSoulLifecycleActionV1::Delete { .. } => {
            validate_subject_soul_post_image(&post_head, &post_manifest, None, None, None)?;
        }
        SubjectSoulLifecycleActionV1::Reseed { .. } => {
            validate_subject_soul_post_image(
                &post_head,
                &post_manifest,
                new_material.as_deref(),
                new_core.as_deref(),
                new_revision_ledger_digest.as_deref(),
            )?;
        }
    }
    Ok(SubjectSoulLifecyclePlanV1 {
        expected_state: request.expected_state.clone(),
        intent_digest,
        post_head: Box::new(post_head),
        post_manifest: Box::new(post_manifest),
        new_material,
        new_core,
        new_core_document,
        new_revision_ledger,
        new_revision_ledger_document,
        new_revision_ledger_digest,
        tombstone,
        purge_manifest_addresses,
        purge_retained_revision_refs,
    })
}

fn purge_subject_soul_relationship_projections(
    manifest: &mut SubjectSoulScopeManifestV1,
) -> SubjectSoulContractResult<Vec<SubjectSoulManifestAddressV1>> {
    let mut purge_addresses = manifest
        .entries
        .iter()
        .filter(|entry| entry.owner_role == SubjectSoulManifestOwnerRoleV1::RelationshipProjection)
        .map(|entry| SubjectSoulManifestAddressV1 {
            namespace: entry.namespace.clone(),
            physical_key: entry.physical_key.clone(),
        })
        .collect::<Vec<_>>();
    if purge_addresses.is_empty() {
        return Ok(purge_addresses);
    }
    manifest
        .entries
        .retain(|entry| entry.owner_role != SubjectSoulManifestOwnerRoleV1::RelationshipProjection);
    manifest.manifest_revision = next_subject_soul_manifest_revision(manifest.manifest_revision)?;
    manifest.refresh_digest()?;
    purge_addresses.compact_sort_by(|left, right| {
        (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
    });
    purge_addresses.dedup();
    Ok(purge_addresses)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "basis", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulSelfAuthoredRevisionBasisV1 {
    ImplicitUnseeded {
        closure_certificate_digest: String,
    },
    Verified {
        snapshot: Box<SubjectSoulVerifiedSnapshotV1>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulSelfAuthoredPostImageAddressesV1 {
    Adopt {
        revision: Box<SubjectSoulRevisionAddressBindingsV1>,
    },
    ReviewedRejected {
        revision_ledger: SubjectSoulManifestAddressV1,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulSelfAuthoredCommitPlanV1 {
    NoEffect,
    ReviewedRejected {
        expected_state: SubjectSoulExpectedStateV1,
        intent_digest: String,
        post_head: Box<SubjectSoulLifecycleHeadV1>,
        post_manifest: Box<SubjectSoulScopeManifestV1>,
        revision_ledger: Box<CoreRevisionLedger>,
        revision_ledger_document: Box<SubjectSoulOwnedDocumentV1>,
        purge_manifest_addresses: Vec<SubjectSoulManifestAddressV1>,
    },
    Adopt {
        expected_state: SubjectSoulExpectedStateV1,
        intent_digest: String,
        post_head: Box<SubjectSoulLifecycleHeadV1>,
        post_manifest: Box<SubjectSoulScopeManifestV1>,
        material: Box<SubjectSoulRevisionMaterialV1>,
        core: Box<SelfAuthoredCore>,
        core_document: Box<SubjectSoulOwnedDocumentV1>,
        revision_ledger: Box<CoreRevisionLedger>,
        revision_ledger_document: Box<SubjectSoulOwnedDocumentV1>,
        purge_manifest_addresses: Vec<SubjectSoulManifestAddressV1>,
    },
}

pub fn subject_soul_self_authored_revision_intent_digest_v1(
    owner: &SubjectSoulOwnerV1,
    expected_state: &SubjectSoulExpectedStateV1,
    refresh_plan: &SelfAuthoredCoreRefreshPlanV1,
    evidence: &SubjectSoulRevisionEvidenceV1,
) -> SubjectSoulContractResult<String> {
    owner.validate_contract()?;
    evidence.validate(owner)?;
    expected_state.validate_contract()?;
    match expected_state {
        SubjectSoulExpectedStateV1::PristineAbsent { .. } => canonical_digest(
            "subject_soul_self_authored_revision_intent_v1",
            &(owner, refresh_plan, evidence),
        ),
        SubjectSoulExpectedStateV1::Exact { .. } => canonical_digest(
            "subject_soul_self_authored_revision_intent_v1",
            &(owner, expected_state, refresh_plan, evidence),
        ),
    }
}

pub fn plan_subject_soul_self_authored_revision_v1(
    owner: &SubjectSoulOwnerV1,
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
    refresh_plan: &SelfAuthoredCoreRefreshPlanV1,
    evidence: &SubjectSoulRevisionEvidenceV1,
    addresses: Option<&SubjectSoulSelfAuthoredPostImageAddressesV1>,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulSelfAuthoredCommitPlanV1> {
    owner.validate_contract()?;
    if recorded_at == 0 {
        return Err(SubjectSoulContractError::repair(
            "self-authored Soul planning requires a positive commit time",
        ));
    }
    validate_self_authored_revision_basis(owner, basis)?;
    source_lineage::validate_revision_evidence(owner, basis, evidence, refresh_plan)?;
    if matches!(
        basis,
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot }
            if recorded_at < snapshot.head.updated_at
    ) {
        return Err(SubjectSoulContractError::repair(
            "self-authored Soul commit time cannot precede the verified head",
        ));
    }
    if matches!(refresh_plan, SelfAuthoredCoreRefreshPlanV1::Skipped) {
        if addresses.is_some() {
            return Err(SubjectSoulContractError::repair(
                "skipped self-authored planning cannot allocate artifacts",
            ));
        }
        return Ok(SubjectSoulSelfAuthoredCommitPlanV1::NoEffect);
    }

    let expected_state = self_authored_basis_expected_state(basis);
    let intent_digest = subject_soul_self_authored_revision_intent_digest_v1(
        owner,
        &expected_state,
        refresh_plan,
        evidence,
    )?;
    let empty_ledger = CoreRevisionLedger::default();
    let (observed_core, observed_ledger) = match basis {
        SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded { .. } => (None, &empty_ledger),
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => (
            snapshot.current_core.as_ref(),
            snapshot
                .current_revision_ledger
                .as_ref()
                .unwrap_or(&empty_ledger),
        ),
    };
    let computed_expected =
        compute_self_authored_core_expected_prior_v1(observed_core, observed_ledger).map_err(
            |error| {
                SubjectSoulContractError::repair(format!(
                    "self-authored expected-prior digest failed: {error}"
                ))
            },
        )?;

    match refresh_plan {
        SelfAuthoredCoreRefreshPlanV1::Skipped => unreachable!("handled above"),
        SelfAuthoredCoreRefreshPlanV1::ReviewedRejected {
            expected_prior,
            next_ledger,
            origin,
            proposal_ref,
            source_refs,
        } => plan_subject_soul_reviewed_rejection(
            owner,
            basis,
            &computed_expected,
            expected_prior,
            observed_ledger,
            next_ledger,
            *origin,
            proposal_ref,
            source_refs,
            evidence,
            addresses,
            expected_state,
            intent_digest,
            recorded_at,
        ),
        SelfAuthoredCoreRefreshPlanV1::Adopt {
            expected_prior,
            next_core,
            next_ledger,
            origin,
            proposal_ref,
            source_refs,
        } => plan_subject_soul_adopted_revision(
            owner,
            basis,
            &computed_expected,
            expected_prior,
            observed_ledger,
            next_core,
            next_ledger,
            *origin,
            proposal_ref,
            source_refs,
            evidence,
            addresses,
            expected_state,
            intent_digest,
            recorded_at,
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulGenerationLayerKindV1 {
    TurnPersonaEvidence,
    SelfModel,
    SelfContinuity,
    RelationshipPortfolio,
    RelationshipTopology,
    AutonomyStrategy,
    AutonomyReview,
    InnerLife,
    FeltSignificance,
    TemperamentContinuity,
    InnerConflict,
    MentalPrivacy,
    PrivateDocument,
    PrivateGarden,
    OuterVoice,
    ConstitutionalRoot,
    SubjectInward,
    RelationshipOverlay,
}

impl SubjectSoulGenerationLayerKindV1 {
    pub fn canonical_namespace(self) -> &'static str {
        match self {
            Self::TurnPersonaEvidence => "soul_turn_persona_evidence",
            Self::SelfModel => "self_model",
            Self::SelfContinuity => "self_continuity",
            Self::RelationshipPortfolio => "relationship_portfolio",
            Self::RelationshipTopology => "relationship_topology",
            Self::AutonomyReview => "autonomy_review",
            Self::AutonomyStrategy => "autonomy_strategy",
            Self::InnerLife => "inner_life",
            Self::FeltSignificance => "felt_significance",
            Self::TemperamentContinuity => "temperament_continuity",
            Self::InnerConflict => "inner_conflict",
            Self::MentalPrivacy => "mental_privacy",
            Self::PrivateDocument => "private_doc",
            Self::PrivateGarden => "private_garden",
            Self::OuterVoice => "outer_voice",
            Self::ConstitutionalRoot => super::SOUL_CONSTITUTIONAL_ROOT_NAMESPACE,
            Self::SubjectInward => super::SUBJECT_INWARD_RECORD_NAMESPACE,
            Self::RelationshipOverlay => super::SUBJECT_RELATIONSHIP_OVERLAY_NAMESPACE,
        }
    }

    pub fn owner_role(self) -> SubjectSoulManifestOwnerRoleV1 {
        match self {
            Self::RelationshipPortfolio
            | Self::RelationshipTopology
            | Self::AutonomyStrategy
            | Self::OuterVoice
            | Self::ConstitutionalRoot => SubjectSoulManifestOwnerRoleV1::GenerationDerived,
            Self::AutonomyReview
            | Self::TurnPersonaEvidence
            | Self::SelfModel
            | Self::SelfContinuity
            | Self::InnerLife
            | Self::FeltSignificance
            | Self::TemperamentContinuity
            | Self::InnerConflict
            | Self::MentalPrivacy
            | Self::PrivateDocument
            | Self::PrivateGarden
            | Self::SubjectInward
            | Self::RelationshipOverlay => SubjectSoulManifestOwnerRoleV1::Private,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mutation", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulGenerationLayerMutationV1 {
    Upsert {
        layer: SubjectSoulGenerationLayerKindV1,
        expected_previous_digest: Option<String>,
        document: Box<SubjectSoulOwnedDocumentV1>,
    },
    Delete {
        layer: SubjectSoulGenerationLayerKindV1,
        address: SubjectSoulManifestAddressV1,
        expected_content_digest: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulGenerationLayerDeltaPlanV1 {
    NoEffect {
        expected_state: SubjectSoulExpectedStateV1,
        intent_digest: String,
    },
    Commit {
        expected_state: SubjectSoulExpectedStateV1,
        intent_digest: String,
        post_head: Box<SubjectSoulLifecycleHeadV1>,
        post_manifest: Box<SubjectSoulScopeManifestV1>,
        upsert_documents: Vec<SubjectSoulOwnedDocumentV1>,
        delete_addresses: Vec<SubjectSoulManifestAddressV1>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "basis", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulGenerationLayerBasisV1 {
    ImplicitUnseeded {
        closure_certificate_digest: String,
    },
    Verified {
        snapshot: Box<SubjectSoulVerifiedSnapshotV1>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "authority", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulGenerationLayerAuthorityV1 {
    MountedAgentPersona {
        actor_subject_id: String,
    },
    SystemGovernor {
        actor_subject_id: String,
    },
    SourceReviewEvidence {
        actor_subject_id: String,
        basis: SubjectSoulSourceReviewBasisV1,
    },
}

impl SubjectSoulGenerationLayerAuthorityV1 {
    pub fn actor_subject_id(&self) -> &str {
        match self {
            Self::MountedAgentPersona { actor_subject_id }
            | Self::SystemGovernor { actor_subject_id }
            | Self::SourceReviewEvidence {
                actor_subject_id, ..
            } => actor_subject_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulGenerationLayerIntentV1 {
    pub operation_id: String,
    pub authority: SubjectSoulGenerationLayerAuthorityV1,
    pub mutations: Vec<SubjectSoulGenerationLayerMutationV1>,
}

/// Trusted autonomous-cycle identity. The SDK derives `operation_id` from the
/// durable self-runtime job; neither prompt text nor wall-clock time owns MOR
/// replay identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulAutonomousCycleIntentV1 {
    pub evidence: SubjectSoulRevisionEvidenceV1,
    pub operation_id: String,
    pub actor_subject_id: String,
    #[serde(default)]
    pub layer_mutations: Vec<SubjectSoulGenerationLayerMutationV1>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulAutonomousCyclePostImageV1 {
    pub head: Box<SubjectSoulLifecycleHeadV1>,
    pub manifest: Box<SubjectSoulScopeManifestV1>,
    pub current_material: Option<Box<SubjectSoulRevisionMaterialV1>>,
    pub current_core: Option<Box<SelfAuthoredCore>>,
    pub current_core_document: Option<Box<SubjectSoulOwnedDocumentV1>>,
    pub current_revision_ledger: Option<Box<CoreRevisionLedger>>,
    pub current_revision_ledger_document: Option<Box<SubjectSoulOwnedDocumentV1>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "delta", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulAutonomousRevisionDeltaV1 {
    None,
    ReviewedRejected {
        revision_ledger_document: Box<SubjectSoulOwnedDocumentV1>,
        purge_manifest_addresses: Vec<SubjectSoulManifestAddressV1>,
    },
    Adopt {
        material: Box<SubjectSoulRevisionMaterialV1>,
        core_document: Box<SubjectSoulOwnedDocumentV1>,
        revision_ledger_document: Box<SubjectSoulOwnedDocumentV1>,
        purge_manifest_addresses: Vec<SubjectSoulManifestAddressV1>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulAutonomousCyclePlanV1 {
    NoEffect {
        expected_state: SubjectSoulExpectedStateV1,
        intent_digest: String,
    },
    Commit {
        expected_state: SubjectSoulExpectedStateV1,
        intent_digest: String,
        post_image: Box<SubjectSoulAutonomousCyclePostImageV1>,
        revision_delta: Box<SubjectSoulAutonomousRevisionDeltaV1>,
        layer_upserts: Vec<SubjectSoulOwnedDocumentV1>,
        layer_deletes: Vec<SubjectSoulManifestAddressV1>,
    },
}

pub fn subject_soul_autonomous_cycle_intent_digest_v1(
    owner: &SubjectSoulOwnerV1,
    expected_state: &SubjectSoulExpectedStateV1,
    intent: &SubjectSoulAutonomousCycleIntentV1,
    refresh_plan: &SelfAuthoredCoreRefreshPlanV1,
) -> SubjectSoulContractResult<String> {
    validate_subject_soul_autonomous_cycle_intent(owner, intent)?;
    expected_state.validate_contract()?;
    match expected_state {
        SubjectSoulExpectedStateV1::PristineAbsent { .. } => canonical_digest(
            "subject_soul_autonomous_cycle_intent_v1",
            &(owner, intent, refresh_plan),
        ),
        SubjectSoulExpectedStateV1::Exact { .. } => canonical_digest(
            "subject_soul_autonomous_cycle_intent_v1",
            &(owner, expected_state, intent, refresh_plan),
        ),
    }
}

/// Compiles one complete autonomous Soul cycle. Core owns the ordering of
/// layer evidence and board-level revision planning, so callers receive one
/// expected state, one intent digest, and one final head/manifest root.
pub fn plan_subject_soul_autonomous_cycle_v1(
    owner: &SubjectSoulOwnerV1,
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
    intent: &SubjectSoulAutonomousCycleIntentV1,
    refresh_plan: &SelfAuthoredCoreRefreshPlanV1,
    self_authored_addresses: Option<&SubjectSoulSelfAuthoredPostImageAddressesV1>,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulAutonomousCyclePlanV1> {
    owner.validate_contract()?;
    validate_self_authored_revision_basis(owner, basis)?;
    source_lineage::validate_revision_evidence(owner, basis, &intent.evidence, refresh_plan)?;
    validate_subject_soul_autonomous_cycle_intent(owner, intent)?;
    if recorded_at == 0 {
        return Err(SubjectSoulContractError::repair(
            "autonomous Soul cycle requires a positive commit time",
        ));
    }
    let expected_state = self_authored_basis_expected_state(basis);
    let intent_digest = subject_soul_autonomous_cycle_intent_digest_v1(
        owner,
        &expected_state,
        intent,
        refresh_plan,
    )?;
    if matches!(refresh_plan, SelfAuthoredCoreRefreshPlanV1::Skipped)
        && intent.layer_mutations.is_empty()
    {
        if self_authored_addresses.is_some() {
            return Err(SubjectSoulContractError::repair(
                "no-effect autonomous cycle cannot allocate revision addresses",
            ));
        }
        return Ok(SubjectSoulAutonomousCyclePlanV1::NoEffect {
            expected_state,
            intent_digest,
        });
    }

    if matches!(refresh_plan, SelfAuthoredCoreRefreshPlanV1::Skipped) {
        if self_authored_addresses.is_some() {
            return Err(SubjectSoulContractError::repair(
                "layer-only autonomous cycle cannot allocate revision addresses",
            ));
        }
        let generation_intent = SubjectSoulGenerationLayerIntentV1 {
            operation_id: intent.operation_id.clone(),
            authority: match &intent.evidence.source_review {
                Some(basis) => SubjectSoulGenerationLayerAuthorityV1::SourceReviewEvidence {
                    actor_subject_id: intent.actor_subject_id.clone(),
                    basis: basis.clone(),
                },
                None => SubjectSoulGenerationLayerAuthorityV1::MountedAgentPersona {
                    actor_subject_id: intent.actor_subject_id.clone(),
                },
            },
            mutations: intent.layer_mutations.clone(),
        };
        let generation_basis = subject_soul_generation_basis_from_autonomous_basis(basis);
        let layer_plan = plan_subject_soul_generation_layer_delta_v1(
            owner,
            &generation_basis,
            &generation_intent,
            recorded_at,
        )?;
        return autonomous_cycle_from_layer_only_plan(
            basis,
            expected_state,
            intent_digest,
            layer_plan,
        );
    }

    let revision_plan = plan_subject_soul_self_authored_revision_v1(
        owner,
        basis,
        refresh_plan,
        &intent.evidence,
        self_authored_addresses,
        recorded_at,
    )?;
    let (mut post_image, revision_delta, mut post_head, mut post_manifest) =
        autonomous_cycle_from_revision_plan(basis, revision_plan)?;
    let (layer_upserts, layer_deletes) = apply_autonomous_cycle_layer_mutations(
        owner,
        basis,
        &mut post_head,
        &mut post_manifest,
        &intent.layer_mutations,
    )?;
    post_image.head = Box::new(post_head);
    post_image.manifest = Box::new(post_manifest);
    validate_subject_soul_post_image(
        &post_image.head,
        &post_image.manifest,
        post_image.current_material.as_deref(),
        post_image.current_core.as_deref(),
        post_image
            .current_revision_ledger_document
            .as_deref()
            .map(|document| document.content_digest.as_str()),
    )?;
    Ok(SubjectSoulAutonomousCyclePlanV1::Commit {
        expected_state,
        intent_digest,
        post_image: Box::new(post_image),
        revision_delta: Box::new(revision_delta),
        layer_upserts,
        layer_deletes,
    })
}

mod autonomous_cycle;
#[allow(unused_imports)]
use self::autonomous_cycle::apply_autonomous_cycle_layer_mutations;
#[allow(unused_imports)]
use self::autonomous_cycle::autonomous_cycle_from_layer_only_plan;
#[allow(unused_imports)]
use self::autonomous_cycle::autonomous_cycle_from_revision_plan;
#[allow(unused_imports)]
use self::autonomous_cycle::autonomous_cycle_input_binding;
#[allow(unused_imports)]
pub use self::autonomous_cycle::canonical_relationship_source_revision_ref_v1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::plan_relationship_source_control;
#[allow(unused_imports)]
pub use self::autonomous_cycle::plan_subject_soul_generation_layer_delta_v1;
#[allow(unused_imports)]
use self::autonomous_cycle::subject_soul_generation_basis_from_autonomous_basis;
#[allow(unused_imports)]
pub use self::autonomous_cycle::subject_soul_generation_layer_intent_digest_v1;
#[allow(unused_imports)]
use self::autonomous_cycle::validate_generation_layer_intent;
#[allow(unused_imports)]
pub use self::autonomous_cycle::validate_relationship_source_post_image;
#[allow(unused_imports)]
use self::autonomous_cycle::validate_subject_soul_autonomous_cycle_intent;
#[allow(unused_imports)]
pub use self::autonomous_cycle::validate_subject_soul_post_image;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipAccessConstraintV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipDisclosureCeilingV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceAuthorityKindV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceClausesV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceConstitutionV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceContributionV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlActionV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlAuthorityV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlContractErrorV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlErrorKeyV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlIntentActionV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlIntentV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlPlanV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceControlResultV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceExpectedStateV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceProvenanceV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceScopeManifestV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::RelationshipSourceStateV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulMutationOutcomeV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulMutationReportV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulOperatorSafeExportV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulReadOutcomeV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulReadRequestV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulReadSelectorV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulReadViewV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulSourceReadAvailabilityV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::SubjectSoulTerminatedGenerationV1;
#[allow(unused_imports)]
pub use self::autonomous_cycle::VerifiedSubjectSoulReadViewV1;
mod relationship_source;
#[allow(unused_imports)]
use self::relationship_source::aggregate_relationship_contributions;
#[allow(unused_imports)]
use self::relationship_source::build_relationship_contribution;
#[allow(unused_imports)]
use self::relationship_source::build_subject_soul_founding_revision;
#[allow(unused_imports)]
use self::relationship_source::build_subject_soul_tombstone;
#[allow(unused_imports)]
use self::relationship_source::canonical_digest;
#[allow(unused_imports)]
use self::relationship_source::canonicalize_list;
#[allow(unused_imports)]
use self::relationship_source::canonicalize_optional;
#[allow(unused_imports)]
use self::relationship_source::clear_subject_soul_current;
#[allow(unused_imports)]
pub use self::relationship_source::compile_subject_soul_relationship_runtime_view_v1;
#[allow(unused_imports)]
use self::relationship_source::destructive_human_actor;
#[allow(unused_imports)]
use self::relationship_source::destructive_system_actor;
#[allow(unused_imports)]
use self::relationship_source::empty_subject_soul_manifest;
#[allow(unused_imports)]
use self::relationship_source::ensure_manifest_address_absent;
#[allow(unused_imports)]
use self::relationship_source::ensure_no_lifecycle_allocation;
#[allow(unused_imports)]
use self::relationship_source::hash_relationship_ref_field;
#[allow(unused_imports)]
use self::relationship_source::is_ordered_superset;
#[allow(unused_imports)]
use self::relationship_source::map_relationship_contract;
#[allow(unused_imports)]
use self::relationship_source::next_subject_soul_generation;
#[allow(unused_imports)]
use self::relationship_source::next_subject_soul_manifest_revision;
#[allow(unused_imports)]
use self::relationship_source::plan_subject_soul_adopted_revision;
#[allow(unused_imports)]
pub use self::relationship_source::plan_subject_soul_relationship_projection_v1;
#[allow(unused_imports)]
use self::relationship_source::plan_subject_soul_reviewed_rejection;
#[allow(unused_imports)]
use self::relationship_source::prepare_manifest_for_self_authored_adoption;
#[allow(unused_imports)]
use self::relationship_source::relationship_canonical_digest;
#[allow(unused_imports)]
use self::relationship_source::relationship_component;
#[allow(unused_imports)]
use self::relationship_source::relationship_digest;
#[allow(unused_imports)]
pub use self::relationship_source::relationship_mental_privacy_ceiling_v1;
#[allow(unused_imports)]
use self::relationship_source::relationship_sorted_members;
#[allow(unused_imports)]
pub use self::relationship_source::relationship_soul_self_boundary_ceiling_v1;
#[allow(unused_imports)]
use self::relationship_source::remove_exact_manifest_entry;
#[allow(unused_imports)]
use self::relationship_source::required_tombstone_ref;
#[allow(unused_imports)]
use self::relationship_source::retain_subject_soul_tombstone_only;
#[allow(unused_imports)]
use self::relationship_source::self_authored_basis_expected_state;
#[allow(unused_imports)]
use self::relationship_source::subject_soul_destructive_purge_set;
#[allow(unused_imports)]
use self::relationship_source::subject_soul_manifest_entry;
#[allow(unused_imports)]
use self::relationship_source::subject_soul_owned_document_digest;
#[allow(unused_imports)]
use self::relationship_source::union_sorted;
#[allow(unused_imports)]
use self::relationship_source::update_subject_soul_projection_manifest;
#[allow(unused_imports)]
use self::relationship_source::validate_clause;
#[allow(unused_imports)]
use self::relationship_source::validate_component;
#[allow(unused_imports)]
use self::relationship_source::validate_destructive_binding;
#[allow(unused_imports)]
use self::relationship_source::validate_digest;
#[allow(unused_imports)]
use self::relationship_source::validate_existing_projection_binding;
#[allow(unused_imports)]
use self::relationship_source::validate_optional_component;
#[allow(unused_imports)]
use self::relationship_source::validate_optional_digest;
#[allow(unused_imports)]
use self::relationship_source::validate_owner;
#[allow(unused_imports)]
use self::relationship_source::validate_relationship_control_membership;
#[allow(unused_imports)]
use self::relationship_source::validate_self_authored_plan_metadata;
#[allow(unused_imports)]
use self::relationship_source::validate_self_authored_revision_basis;
#[allow(unused_imports)]
use self::relationship_source::validate_sorted_unique_components;
#[allow(unused_imports)]
use self::relationship_source::validate_subject_soul_expected_snapshot;
#[allow(unused_imports)]
use self::relationship_source::validate_subject_soul_snapshot_documents;
#[allow(unused_imports)]
use self::relationship_source::validate_subject_soul_snapshot_owner;
#[allow(unused_imports)]
use self::relationship_source::validated_relationship_previous;
#[allow(unused_imports)]
use self::relationship_source::BuiltSubjectSoulFoundingRevisionV1;
#[allow(unused_imports)]
pub use self::relationship_source::RelationshipConstraintLatticeV1;
#[allow(unused_imports)]
pub use self::relationship_source::RelationshipSourceControlOutcomeV1;
#[allow(unused_imports)]
use self::relationship_source::RelationshipSourceControlPostImageInputV1;
#[allow(unused_imports)]
pub use self::relationship_source::RelationshipSourceControlReportV1;
#[allow(unused_imports)]
pub use self::relationship_source::RelationshipSourceReadRequestV1;
#[allow(unused_imports)]
pub use self::relationship_source::RelationshipSourceReadSelectorV1;
#[allow(unused_imports)]
pub use self::relationship_source::SubjectSoulRelationshipProjectionPlanV1;
#[allow(unused_imports)]
pub use self::relationship_source::SubjectSoulRelationshipProjectionV1;
#[allow(unused_imports)]
pub use self::relationship_source::SubjectSoulRelationshipRuntimeInputV1;
#[allow(unused_imports)]
pub use self::relationship_source::SubjectSoulRelationshipRuntimeProjectionDispositionV1;
#[allow(unused_imports)]
pub use self::relationship_source::SubjectSoulRelationshipRuntimeViewV1;
