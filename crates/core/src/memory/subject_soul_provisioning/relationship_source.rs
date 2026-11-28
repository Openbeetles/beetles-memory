#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RelationshipSourceControlPostImageInputV1 {
    pub operation_id: String,
    pub memory_space_id: String,
    pub relationship_id: String,
    pub mounted_subject_id: String,
    pub counterparty_subject_ids: Vec<String>,
    pub expected_state: RelationshipSourceExpectedStateV1,
    pub authority: RelationshipSourceControlAuthorityV1,
    pub action: RelationshipSourceControlActionV1,
    pub previous_source: Option<Box<RelationshipSourceConstitutionV1>>,
    pub previous_manifest: Option<Box<RelationshipSourceScopeManifestV1>>,
    pub post_source: Box<RelationshipSourceConstitutionV1>,
    pub post_manifest: Box<RelationshipSourceScopeManifestV1>,
}

impl RelationshipSourceControlPostImageInputV1 {
    pub fn validate_contract(&self) -> RelationshipSourceControlResultV1<()> {
        relationship_component(&self.operation_id, "operation_id")?;
        relationship_component(&self.memory_space_id, "memory_space_id")?;
        relationship_component(&self.relationship_id, "relationship_id")?;
        relationship_component(&self.mounted_subject_id, "mounted_subject_id")?;
        relationship_sorted_members(&self.counterparty_subject_ids)?;
        self.expected_state.validate_contract()?;
        self.authority.validate_contract()?;
        map_relationship_contract(self.post_source.validate_contract())?;
        map_relationship_contract(validate_relationship_source_post_image(
            &self.post_source,
            &self.post_manifest,
        ))?;
        self.validate_target(&self.post_source)?;

        match self.action {
            RelationshipSourceControlActionV1::Create => self.validate_create(),
            RelationshipSourceControlActionV1::UpdateContribution => self.validate_update(),
            RelationshipSourceControlActionV1::Archive => {
                self.validate_state_only(RelationshipSourceStateV1::Archived)
            }
            RelationshipSourceControlActionV1::Terminate => {
                self.validate_state_only(RelationshipSourceStateV1::Terminated)
            }
        }
    }

    pub fn intent_digest(&self) -> RelationshipSourceControlResultV1<String> {
        self.validate_contract()?;
        canonical_digest("relationship_source_control_intent_v1", self).map_err(|error| {
            RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                error.reason,
            )
        })
    }

    pub(super) fn validate_target(
        &self,
        source: &RelationshipSourceConstitutionV1,
    ) -> RelationshipSourceControlResultV1<()> {
        if source.memory_space_id != self.memory_space_id
            || source.relationship_id != self.relationship_id
            || source.mounted_subject_id != self.mounted_subject_id
            || source.counterparty_subject_ids != self.counterparty_subject_ids
        {
            return Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::TargetMismatch,
                "relationship control target does not match the exact root owner",
            ));
        }
        let actor = self.authority.actor_subject_id();
        match &self.authority {
            RelationshipSourceControlAuthorityV1::HumanUser { .. }
                if actor == self.mounted_subject_id
                    || !self
                        .counterparty_subject_ids
                        .iter()
                        .any(|value| value == actor) =>
            {
                Err(RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    "HumanUser actor must be an exact relationship counterparty",
                ))
            }
            RelationshipSourceControlAuthorityV1::MountedAgentPersona { .. }
                if actor != self.mounted_subject_id =>
            {
                Err(RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                    "AgentPersona actor must be the exact mounted subject",
                ))
            }
            RelationshipSourceControlAuthorityV1::SystemGovernor { .. }
                if actor == self.mounted_subject_id
                    || self
                        .counterparty_subject_ids
                        .iter()
                        .any(|value| value == actor) =>
            {
                Err(RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                    "SystemGovernor actor cannot be a relationship member",
                ))
            }
            _ => Ok(()),
        }
    }

    pub(super) fn validate_create(&self) -> RelationshipSourceControlResultV1<()> {
        if !matches!(
            self.expected_state,
            RelationshipSourceExpectedStateV1::PristineAbsent { .. }
        ) || self.previous_source.is_some()
            || self.previous_manifest.is_some()
            || self.post_source.revision != 1
            || self.post_source.state != RelationshipSourceStateV1::Active
            || self.post_source.contributions.len() != 1
        {
            return Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RevisionConflict,
                "create requires pristine absence and one revision-one contribution",
            ));
        }
        self.validate_actor_contribution(&self.post_source.contributions[0], None)
    }

    pub(super) fn validate_update(&self) -> RelationshipSourceControlResultV1<()> {
        let (previous, previous_manifest) = self.previous_pair()?;
        self.validate_exact_expected(previous, previous_manifest)?;
        if previous.state != RelationshipSourceStateV1::Active
            || self.post_source.state != RelationshipSourceStateV1::Active
            || self.post_source.revision != previous.revision.saturating_add(1)
            || self.post_source.supersedes_revision != Some(previous.revision)
        {
            return Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RevisionConflict,
                "relationship contribution update requires an exact active successor",
            ));
        }
        let actor = self.authority.actor_subject_id();
        let kind = self.authority.source_kind();
        for contribution in &previous.contributions {
            if (contribution.contributor_subject_id != actor
                || contribution.provenance.source != kind)
                && !self.post_source.contributions.contains(contribution)
            {
                return Err(RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                    "relationship update changed another contributor's clause owner",
                ));
            }
        }
        let next = self
            .post_source
            .contributions
            .iter()
            .find(|value| value.contributor_subject_id == actor && value.provenance.source == kind)
            .ok_or_else(|| {
                RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                    "relationship update is missing the actor contribution",
                )
            })?;
        let prior = previous
            .contributions
            .iter()
            .find(|value| value.contributor_subject_id == actor && value.provenance.source == kind);
        self.validate_actor_contribution(next, prior)
    }

    pub(super) fn validate_state_only(
        &self,
        target_state: RelationshipSourceStateV1,
    ) -> RelationshipSourceControlResultV1<()> {
        if !matches!(
            self.authority,
            RelationshipSourceControlAuthorityV1::SystemGovernor { .. }
        ) {
            return Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                "archive/terminate requires typed SystemGovernor lifecycle authority",
            ));
        }
        let (previous, previous_manifest) = self.previous_pair()?;
        self.validate_exact_expected(previous, previous_manifest)?;
        if previous.state == RelationshipSourceStateV1::Terminated
            || self.post_source.state != target_state
            || self.post_source.revision != previous.revision.saturating_add(1)
            || self.post_source.supersedes_revision != Some(previous.revision)
            || self.post_source.clauses != previous.clauses
            || self.post_source.contributions != previous.contributions
        {
            return Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                "archive/terminate may change only state and exact revision lineage",
            ));
        }
        Ok(())
    }

    pub(super) fn previous_pair(
        &self,
    ) -> RelationshipSourceControlResultV1<(
        &RelationshipSourceConstitutionV1,
        &RelationshipSourceScopeManifestV1,
    )> {
        let source = self.previous_source.as_deref().ok_or_else(|| {
            RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                "relationship successor requires previous source",
            )
        })?;
        let manifest = self.previous_manifest.as_deref().ok_or_else(|| {
            RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                "relationship successor requires previous manifest",
            )
        })?;
        map_relationship_contract(validate_relationship_source_post_image(source, manifest))?;
        self.validate_target(source)?;
        Ok((source, manifest))
    }

    pub(super) fn validate_exact_expected(
        &self,
        previous: &RelationshipSourceConstitutionV1,
        previous_manifest: &RelationshipSourceScopeManifestV1,
    ) -> RelationshipSourceControlResultV1<()> {
        match &self.expected_state {
            RelationshipSourceExpectedStateV1::Exact {
                revision,
                state,
                source_digest,
                manifest_digest,
            } if *revision == previous.revision
                && *state == previous.state
                && source_digest == &previous.content_digest
                && manifest_digest == &previous_manifest.closure_digest =>
            {
                Ok(())
            }
            _ => Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RevisionConflict,
                "expected relationship source/manifest CAS does not match previous roots",
            )),
        }
    }

    pub(super) fn validate_actor_contribution(
        &self,
        next: &RelationshipSourceContributionV1,
        previous: Option<&RelationshipSourceContributionV1>,
    ) -> RelationshipSourceControlResultV1<()> {
        if next.contributor_subject_id != self.authority.actor_subject_id()
            || next.provenance.source != self.authority.source_kind()
        {
            return Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                "authority can write only its own typed contribution",
            ));
        }
        if !matches!(
            self.authority,
            RelationshipSourceControlAuthorityV1::HumanUser { .. }
        ) {
            if let Some(previous) = previous {
                if !next.clauses.tightens_or_equals(&previous.clauses) {
                    return Err(RelationshipSourceControlContractErrorV1::new(
                        RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                        "Agent/System contribution may only tighten its existing floor",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipSourceControlOutcomeV1 {
    Committed,
    Replayed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceControlReportV1 {
    pub outcome: RelationshipSourceControlOutcomeV1,
    pub action: RelationshipSourceControlActionV1,
    pub revision: u64,
    pub state: RelationshipSourceStateV1,
    pub source_digest: String,
    pub manifest_digest: String,
    pub intent_digest: String,
    pub transaction_id: String,
    pub durable_receipt_ref: String,
    pub safe_event_ref: String,
    pub replayed: bool,
}

impl RelationshipSourceControlReportV1 {
    pub fn validate_contract(&self) -> RelationshipSourceControlResultV1<()> {
        if self.revision == 0
            || self.replayed != (self.outcome == RelationshipSourceControlOutcomeV1::Replayed)
        {
            return Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                "relationship report outcome/revision invariant failed",
            ));
        }
        relationship_digest(&self.source_digest, "source_digest")?;
        relationship_digest(&self.manifest_digest, "manifest_digest")?;
        relationship_digest(&self.intent_digest, "intent_digest")?;
        relationship_component(&self.transaction_id, "transaction_id")?;
        relationship_component(&self.durable_receipt_ref, "durable_receipt_ref")?;
        relationship_component(&self.safe_event_ref, "safe_event_ref")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "selector", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelationshipSourceReadSelectorV1 {
    Current,
    Exact {
        revision: u64,
        source_digest: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipSourceReadRequestV1 {
    pub memory_space_id: String,
    pub relationship_id: String,
    pub mounted_subject_id: String,
    pub selector: RelationshipSourceReadSelectorV1,
}

impl RelationshipSourceReadRequestV1 {
    pub fn validate_contract(&self) -> RelationshipSourceControlResultV1<()> {
        relationship_component(&self.memory_space_id, "memory_space_id")?;
        relationship_component(&self.relationship_id, "relationship_id")?;
        relationship_component(&self.mounted_subject_id, "mounted_subject_id")?;
        if let RelationshipSourceReadSelectorV1::Exact {
            revision,
            source_digest,
        } = &self.selector
        {
            if *revision == 0 {
                return Err(RelationshipSourceControlContractErrorV1::new(
                    RelationshipSourceControlErrorKeyV1::RevisionConflict,
                    "exact relationship selector requires positive revision",
                ));
            }
            relationship_digest(source_digest, "source_digest")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulRelationshipProjectionV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub subject_id: String,
    pub soul_id: String,
    pub relationship_id: String,
    pub generation: u64,
    pub soul_revision: u64,
    pub soul_material_digest: String,
    pub relationship_source_revision: u64,
    pub relationship_source_digest: String,
    pub mental_privacy_ceiling: RelationshipDisclosureCeilingV1,
    pub soul_self_boundary_ceiling: RelationshipDisclosureCeilingV1,
    pub effective_disclosure_ceiling: RelationshipDisclosureCeilingV1,
    pub inherited_postures: Vec<String>,
    pub response_commitments: Vec<String>,
    pub content_digest: String,
}

impl SubjectSoulRelationshipProjectionV1 {
    pub fn refresh_digest(&mut self) -> SubjectSoulContractResult<()> {
        self.content_digest.clear();
        self.content_digest = canonical_digest("subject_soul_relationship_projection_v1", self)?;
        Ok(())
    }

    pub fn validate_contract(
        &self,
        source: &RelationshipSourceConstitutionV1,
        material: &SubjectSoulRevisionMaterialV1,
    ) -> SubjectSoulContractResult<()> {
        source.validate_contract()?;
        material.validate_contract()?;
        validate_owner(
            self.schema_version,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )?;
        validate_component(&self.relationship_id, "relationship_id")?;
        validate_sorted_unique_components(&self.inherited_postures, "inherited_postures")?;
        validate_sorted_unique_components(&self.response_commitments, "response_commitments")?;
        if self.memory_space_id != source.memory_space_id
            || self.relationship_id != source.relationship_id
            || self.relationship_source_revision != source.revision
            || self.relationship_source_digest != source.content_digest
            || self.memory_space_id != material.memory_space_id
            || self.subject_id != material.subject_id
            || self.soul_id != material.soul_id
            || self.generation != material.generation
            || self.soul_revision != material.revision
            || self.soul_material_digest != material.content_digest
        {
            return Err(SubjectSoulContractError::repair(
                "relationship projection is stale or bound to the wrong roots",
            ));
        }
        let expected_ceiling = RelationshipConstraintLatticeV1 {
            mental_privacy: self.mental_privacy_ceiling,
            relationship_source: source.clauses.disclosure_ceiling,
            soul_self_boundary: self.soul_self_boundary_ceiling,
        }
        .effective_disclosure_ceiling();
        if self.effective_disclosure_ceiling != expected_ceiling {
            return Err(SubjectSoulContractError::repair(
                "relationship projection widened the restrictive disclosure lattice",
            ));
        }
        validate_digest(&self.content_digest, "content_digest")?;
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        if canonical_digest("subject_soul_relationship_projection_v1", &canonical)?
            != self.content_digest
        {
            return Err(SubjectSoulContractError::repair(
                "relationship projection digest mismatch",
            ));
        }
        Ok(())
    }

    pub(super) fn validate_self_contained_contract(&self) -> SubjectSoulContractResult<()> {
        validate_owner(
            self.schema_version,
            &self.memory_space_id,
            &self.subject_id,
            &self.soul_id,
        )?;
        validate_component(&self.relationship_id, "relationship_id")?;
        if self.generation == 0 || self.soul_revision == 0 || self.relationship_source_revision == 0
        {
            return Err(SubjectSoulContractError::repair(
                "relationship projection root revisions must be positive",
            ));
        }
        validate_digest(&self.soul_material_digest, "soul_material_digest")?;
        validate_digest(
            &self.relationship_source_digest,
            "relationship_source_digest",
        )?;
        validate_sorted_unique_components(&self.inherited_postures, "inherited_postures")?;
        validate_sorted_unique_components(&self.response_commitments, "response_commitments")?;
        validate_digest(&self.content_digest, "content_digest")?;
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        if canonical_digest("subject_soul_relationship_projection_v1", &canonical)?
            != self.content_digest
        {
            return Err(SubjectSoulContractError::repair(
                "relationship projection digest mismatch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SubjectSoulRelationshipProjectionPlanV1 {
    NoEffect,
    Upsert {
        projection: Box<SubjectSoulRelationshipProjectionV1>,
        post_head: Box<SubjectSoulLifecycleHeadV1>,
        post_manifest: Box<SubjectSoulScopeManifestV1>,
    },
    Delete {
        post_head: Box<SubjectSoulLifecycleHeadV1>,
        post_manifest: Box<SubjectSoulScopeManifestV1>,
    },
}

#[allow(clippy::too_many_arguments)]
pub fn plan_subject_soul_relationship_projection_v1(
    snapshot: &SubjectSoulVerifiedSnapshotV1,
    relationship_source: &RelationshipSourceConstitutionV1,
    relationship_manifest: &RelationshipSourceScopeManifestV1,
    existing_projection: Option<&SubjectSoulRelationshipProjectionV1>,
    projection_address: &SubjectSoulManifestAddressV1,
    mental_privacy_ceiling: RelationshipDisclosureCeilingV1,
    soul_self_boundary_ceiling: RelationshipDisclosureCeilingV1,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulRelationshipProjectionPlanV1> {
    snapshot.validate_contract()?;
    validate_relationship_source_post_image(relationship_source, relationship_manifest)?;
    projection_address.validate_contract()?;
    if recorded_at == 0
        || relationship_source.memory_space_id != snapshot.head.memory_space_id
        || relationship_source.mounted_subject_id != snapshot.head.subject_id
    {
        return Err(SubjectSoulContractError::repair(
            "relationship projection roots do not belong to the mounted Soul",
        ));
    }
    validate_existing_projection_binding(snapshot, existing_projection, projection_address)?;
    let should_project = snapshot.head.state == SubjectSoulLifecycleStateV1::Active
        && relationship_source.state == RelationshipSourceStateV1::Active;
    if !should_project {
        if existing_projection.is_none() {
            return Ok(SubjectSoulRelationshipProjectionPlanV1::NoEffect);
        }
        let (post_head, post_manifest) = update_subject_soul_projection_manifest(
            snapshot,
            projection_address,
            None,
            recorded_at,
        )?;
        return Ok(SubjectSoulRelationshipProjectionPlanV1::Delete {
            post_head: Box::new(post_head),
            post_manifest: Box::new(post_manifest),
        });
    }
    let material = snapshot.current_material.as_ref().ok_or_else(|| {
        SubjectSoulContractError::repair("active Soul projection requires current material")
    })?;
    let mut projection = SubjectSoulRelationshipProjectionV1 {
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: snapshot.head.memory_space_id.clone(),
        subject_id: snapshot.head.subject_id.clone(),
        soul_id: snapshot.head.soul_id.clone(),
        relationship_id: relationship_source.relationship_id.clone(),
        generation: snapshot.head.generation,
        soul_revision: material.revision,
        soul_material_digest: material.content_digest.clone(),
        relationship_source_revision: relationship_source.revision,
        relationship_source_digest: relationship_source.content_digest.clone(),
        mental_privacy_ceiling,
        soul_self_boundary_ceiling,
        effective_disclosure_ceiling: RelationshipConstraintLatticeV1 {
            mental_privacy: mental_privacy_ceiling,
            relationship_source: relationship_source.clauses.disclosure_ceiling,
            soul_self_boundary: soul_self_boundary_ceiling,
        }
        .effective_disclosure_ceiling(),
        inherited_postures: relationship_source
            .clauses
            .mutual_boundary_commitments
            .clone(),
        response_commitments: union_sorted(
            &relationship_source.clauses.truth_commitments,
            &relationship_source.clauses.repair_commitments,
        ),
        content_digest: String::new(),
    };
    projection.refresh_digest()?;
    projection.validate_contract(relationship_source, material)?;
    if existing_projection == Some(&projection) {
        return Ok(SubjectSoulRelationshipProjectionPlanV1::NoEffect);
    }
    let (post_head, post_manifest) = update_subject_soul_projection_manifest(
        snapshot,
        projection_address,
        Some(&projection),
        recorded_at,
    )?;
    Ok(SubjectSoulRelationshipProjectionPlanV1::Upsert {
        projection: Box::new(projection),
        post_head: Box::new(post_head),
        post_manifest: Box::new(post_manifest),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RelationshipConstraintLatticeV1 {
    pub mental_privacy: RelationshipDisclosureCeilingV1,
    pub relationship_source: RelationshipDisclosureCeilingV1,
    pub soul_self_boundary: RelationshipDisclosureCeilingV1,
}

impl RelationshipConstraintLatticeV1 {
    pub fn effective_disclosure_ceiling(self) -> RelationshipDisclosureCeilingV1 {
        self.mental_privacy
            .most_restrictive(self.relationship_source)
            .most_restrictive(self.soul_self_boundary)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectSoulRelationshipRuntimeProjectionDispositionV1 {
    CurrentProjection,
    RecompiledMissingProjection,
    RecompiledStaleProjection,
    SourceOnlyUnseeded,
    InactiveSource,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulRelationshipRuntimeInputV1 {
    pub source: RelationshipSourceConstitutionV1,
    pub current_material: Option<SubjectSoulRevisionMaterialV1>,
    pub stored_projection: Option<SubjectSoulRelationshipProjectionV1>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSoulRelationshipRuntimeViewV1 {
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub relationship_id: String,
    pub relationship_source_revision: u64,
    pub relationship_source_digest: String,
    pub relationship_source_state: RelationshipSourceStateV1,
    pub projection_disposition: SubjectSoulRelationshipRuntimeProjectionDispositionV1,
    pub effective_disclosure_ceiling: RelationshipDisclosureCeilingV1,
    pub access_constraints: Vec<RelationshipAccessConstraintV1>,
    pub truth_commitments: Vec<String>,
    pub mutual_boundary_commitments: Vec<String>,
    pub repair_commitments: Vec<String>,
    pub inherited_postures: Vec<String>,
    pub response_commitments: Vec<String>,
    /// Ephemeral inheritance from the exact validated Soul material, never source clauses.
    pub inherited_core_revision: Option<u64>,
    pub inherited_priority_constitution: Vec<String>,
    pub inherited_response_mode: String,
    pub inherited_initiative_posture: String,
    pub inherited_relationship_posture: String,
}

pub fn compile_subject_soul_relationship_runtime_view_v1(
    mounted_subject_id: &str,
    input: &SubjectSoulRelationshipRuntimeInputV1,
    mental_privacy_state: Option<&super::super::MentalPrivacyState>,
) -> SubjectSoulContractResult<SubjectSoulRelationshipRuntimeViewV1> {
    input.source.validate_contract()?;
    validate_component(mounted_subject_id, "mounted_subject_id")?;
    if input.source.mounted_subject_id != mounted_subject_id {
        return Err(SubjectSoulContractError::repair(
            "relationship runtime source belongs to another mounted subject",
        ));
    }
    let source = &input.source;
    let response_commitments = union_sorted(
        &source.clauses.truth_commitments,
        &source.clauses.repair_commitments,
    );
    let mut view = SubjectSoulRelationshipRuntimeViewV1 {
        memory_space_id: source.memory_space_id.clone(),
        mounted_subject_id: source.mounted_subject_id.clone(),
        relationship_id: source.relationship_id.clone(),
        relationship_source_revision: source.revision,
        relationship_source_digest: source.content_digest.clone(),
        relationship_source_state: source.state,
        projection_disposition:
            SubjectSoulRelationshipRuntimeProjectionDispositionV1::InactiveSource,
        effective_disclosure_ceiling: RelationshipDisclosureCeilingV1::None,
        access_constraints: source.clauses.access_constraints.clone(),
        truth_commitments: source.clauses.truth_commitments.clone(),
        mutual_boundary_commitments: source.clauses.mutual_boundary_commitments.clone(),
        repair_commitments: source.clauses.repair_commitments.clone(),
        inherited_postures: source.clauses.mutual_boundary_commitments.clone(),
        response_commitments,
        inherited_core_revision: None,
        inherited_priority_constitution: Vec::new(),
        inherited_response_mode: String::new(),
        inherited_initiative_posture: String::new(),
        inherited_relationship_posture: String::new(),
    };
    if source.state != RelationshipSourceStateV1::Active {
        view.access_constraints.clear();
        view.truth_commitments.clear();
        view.mutual_boundary_commitments.clear();
        view.repair_commitments.clear();
        view.inherited_postures.clear();
        view.response_commitments.clear();
        return Ok(view);
    }

    let mental_privacy_ceiling = relationship_mental_privacy_ceiling_v1(mental_privacy_state);
    let soul_self_boundary_ceiling =
        relationship_soul_self_boundary_ceiling_v1(mental_privacy_state);
    let effective_disclosure_ceiling = RelationshipConstraintLatticeV1 {
        mental_privacy: mental_privacy_ceiling,
        relationship_source: source.clauses.disclosure_ceiling,
        soul_self_boundary: soul_self_boundary_ceiling,
    }
    .effective_disclosure_ceiling();
    view.effective_disclosure_ceiling = effective_disclosure_ceiling;

    let Some(material) = input.current_material.as_ref() else {
        view.projection_disposition =
            SubjectSoulRelationshipRuntimeProjectionDispositionV1::SourceOnlyUnseeded;
        return Ok(view);
    };
    material.validate_contract()?;
    if material.memory_space_id != source.memory_space_id
        || material.subject_id != mounted_subject_id
    {
        return Err(SubjectSoulContractError::repair(
            "relationship runtime material belongs to another Soul owner",
        ));
    }
    let mut expected = SubjectSoulRelationshipProjectionV1 {
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: material.memory_space_id.clone(),
        subject_id: material.subject_id.clone(),
        soul_id: material.soul_id.clone(),
        relationship_id: source.relationship_id.clone(),
        generation: material.generation,
        soul_revision: material.revision,
        soul_material_digest: material.content_digest.clone(),
        relationship_source_revision: source.revision,
        relationship_source_digest: source.content_digest.clone(),
        mental_privacy_ceiling,
        soul_self_boundary_ceiling,
        effective_disclosure_ceiling,
        inherited_postures: source.clauses.mutual_boundary_commitments.clone(),
        response_commitments: view.response_commitments.clone(),
        content_digest: String::new(),
    };
    expected.refresh_digest()?;
    expected.validate_contract(source, material)?;
    if let Some(stored) = input.stored_projection.as_ref() {
        stored.validate_self_contained_contract()?;
        if stored.memory_space_id != material.memory_space_id
            || stored.subject_id != material.subject_id
            || stored.soul_id != material.soul_id
            || stored.relationship_id != source.relationship_id
        {
            return Err(SubjectSoulContractError::repair(
                "stored relationship projection belongs to another owner",
            ));
        }
    }
    view.projection_disposition = match input.stored_projection.as_ref() {
        None => SubjectSoulRelationshipRuntimeProjectionDispositionV1::RecompiledMissingProjection,
        Some(stored)
            if stored.relationship_source_revision != source.revision
                || stored.relationship_source_digest != source.content_digest
                || stored.soul_revision != material.revision
                || stored.soul_material_digest != material.content_digest
                || stored.generation != material.generation =>
        {
            SubjectSoulRelationshipRuntimeProjectionDispositionV1::RecompiledStaleProjection
        }
        Some(stored) => {
            stored.validate_contract(source, material)?;
            if stored == &expected {
                SubjectSoulRelationshipRuntimeProjectionDispositionV1::CurrentProjection
            } else {
                SubjectSoulRelationshipRuntimeProjectionDispositionV1::RecompiledStaleProjection
            }
        }
    };
    // All owner, digest and stored-projection checks above must succeed before
    // exposing board inheritance. Source commitments stay in their own constraint fields.
    view.inherited_core_revision = Some(material.revision);
    view.inherited_priority_constitution = material.core.priority_constitution.clone();
    view.inherited_response_mode = material.core.default_response_mode.clone();
    view.inherited_initiative_posture = material.core.default_initiative_posture.clone();
    view.inherited_relationship_posture = material.core.default_relationship_posture.clone();
    Ok(view)
}

pub fn relationship_mental_privacy_ceiling_v1(
    state: Option<&super::super::MentalPrivacyState>,
) -> RelationshipDisclosureCeilingV1 {
    let Some(state) = state else {
        return RelationshipDisclosureCeilingV1::RefusalOnly;
    };
    state.envelopes.values().fold(
        RelationshipDisclosureCeilingV1::FullGovernedDisclosure,
        |ceiling, envelope| {
            let envelope_ceiling = match envelope.visibility {
                super::super::MentalPrivacyVisibility::Direct => {
                    RelationshipDisclosureCeilingV1::FullGovernedDisclosure
                }
                super::super::MentalPrivacyVisibility::SummaryOnly => {
                    RelationshipDisclosureCeilingV1::GovernedSummary
                }
                super::super::MentalPrivacyVisibility::RequestOnly => {
                    RelationshipDisclosureCeilingV1::RefusalOnly
                }
                super::super::MentalPrivacyVisibility::Sealed => {
                    RelationshipDisclosureCeilingV1::None
                }
            };
            ceiling.most_restrictive(envelope_ceiling)
        },
    )
}

pub fn relationship_soul_self_boundary_ceiling_v1(
    state: Option<&super::super::MentalPrivacyState>,
) -> RelationshipDisclosureCeilingV1 {
    let Some(state) = state else {
        return RelationshipDisclosureCeilingV1::RefusalOnly;
    };
    let posture = match state.boundary_persona.posture {
        super::super::BoundaryPersonaPosture::Open => {
            RelationshipDisclosureCeilingV1::FullGovernedDisclosure
        }
        super::super::BoundaryPersonaPosture::Warm => {
            RelationshipDisclosureCeilingV1::GovernedSummary
        }
        super::super::BoundaryPersonaPosture::Guarded => {
            RelationshipDisclosureCeilingV1::RefusalOnly
        }
        super::super::BoundaryPersonaPosture::Sealed => RelationshipDisclosureCeilingV1::None,
    };
    let style = match state.boundary_persona.disclosure_style {
        super::super::BoundaryDisclosureStyle::Relational => {
            RelationshipDisclosureCeilingV1::FullGovernedDisclosure
        }
        super::super::BoundaryDisclosureStyle::SummaryFirst
        | super::super::BoundaryDisclosureStyle::Selective => {
            RelationshipDisclosureCeilingV1::GovernedSummary
        }
        super::super::BoundaryDisclosureStyle::Reserved => {
            RelationshipDisclosureCeilingV1::RefusalOnly
        }
    };
    posture.most_restrictive(style)
}

pub(super) fn canonicalize_optional(
    value: &mut Option<String>,
    field: &'static str,
) -> SubjectSoulContractResult<()> {
    if let Some(content) = value {
        *content = content.trim().to_string();
        if content.is_empty() {
            return Err(SubjectSoulContractError::invalid(format!(
                "{field} cannot be blank when present"
            )));
        }
        validate_clause(content, field)?;
    }
    Ok(())
}

pub(super) fn canonicalize_list(
    values: &mut Vec<String>,
    field: &'static str,
) -> SubjectSoulContractResult<()> {
    if values.len() > SUBJECT_SOUL_MAX_CLAUSES_PER_FIELD {
        return Err(SubjectSoulContractError::invalid(format!(
            "{field} exceeds the clause count budget"
        )));
    }
    let mut seen = BTreeSet::new();
    let mut canonical = Vec::with_capacity(values.len());
    for value in values.iter() {
        let value = value.trim().to_string();
        validate_clause(&value, field)?;
        if !seen.insert(value.clone()) {
            return Err(SubjectSoulContractError::invalid(format!(
                "{field} contains a duplicate clause"
            )));
        }
        canonical.push(value);
    }
    *values = canonical;
    Ok(())
}

pub(super) fn validate_clause(value: &str, field: &'static str) -> SubjectSoulContractResult<()> {
    if value.is_empty() {
        return Err(SubjectSoulContractError::invalid(format!(
            "{field} contains a blank clause"
        )));
    }
    if value.chars().count() > SUBJECT_SOUL_MAX_CLAUSE_CHARS {
        return Err(SubjectSoulContractError::invalid(format!(
            "{field} clause exceeds the character budget"
        )));
    }
    Ok(())
}

pub(super) fn validate_owner(
    schema_version: u32,
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
) -> SubjectSoulContractResult<()> {
    if schema_version != SUBJECT_SOUL_SCHEMA_VERSION {
        return Err(SubjectSoulContractError::repair(
            "unsupported Soul schema version",
        ));
    }
    validate_component(memory_space_id, "memory_space_id")?;
    validate_component(subject_id, "subject_id")?;
    validate_component(soul_id, "soul_id")
}

pub(super) fn validate_component(
    value: &str,
    field: &'static str,
) -> SubjectSoulContractResult<()> {
    if value.is_empty() || value.trim() != value || value.len() > 256 {
        return Err(SubjectSoulContractError::invalid(format!(
            "{field} must be a canonical non-empty component"
        )));
    }
    Ok(())
}

pub(super) fn validate_optional_component(
    value: &Option<String>,
    field: &'static str,
) -> SubjectSoulContractResult<()> {
    if let Some(value) = value {
        validate_component(value, field)?;
    }
    Ok(())
}

pub(super) fn validate_sorted_unique_components(
    values: &[String],
    field: &'static str,
) -> SubjectSoulContractResult<()> {
    let mut previous: Option<&str> = None;
    for value in values {
        validate_component(value, field)?;
        if previous.is_some_and(|previous| previous >= value.as_str()) {
            return Err(SubjectSoulContractError::invalid(format!(
                "{field} must be sorted and unique"
            )));
        }
        previous = Some(value);
    }
    Ok(())
}

pub(super) fn validate_digest(value: &str, field: &'static str) -> SubjectSoulContractResult<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(SubjectSoulContractError::repair(format!(
            "{field} must be a canonical sha256 digest"
        )));
    }
    Ok(())
}

pub(super) fn validate_optional_digest(
    value: &Option<String>,
    field: &'static str,
) -> SubjectSoulContractResult<()> {
    if let Some(value) = value {
        validate_digest(value, field)?;
    }
    Ok(())
}

pub(super) fn canonical_digest<T: Serialize>(
    domain: &str,
    value: &T,
) -> SubjectSoulContractResult<String> {
    let payload = crate::compact_runtime::json::to_vec(value).map_err(|_| {
        SubjectSoulContractError::repair("canonical Soul material serialization failed")
    })?;
    let mut digest = Sha256::new();
    digest.update(domain.as_bytes());
    digest.update([0]);
    digest.update(payload);
    Ok(format!("{:x}", digest.finalize()))
}

pub(super) fn union_sorted<T: Clone + Ord>(left: &[T], right: &[T]) -> Vec<T> {
    left.iter()
        .chain(right)
        .cloned()
        .collect_btree_set()
        .into_iter()
        .collect()
}

pub(super) fn is_ordered_superset<T: Ord>(candidate: &[T], required: &[T]) -> bool {
    required
        .iter()
        .all(|item| candidate.binary_search(item).is_ok())
}

pub(super) fn map_relationship_contract<T>(
    result: SubjectSoulContractResult<T>,
) -> RelationshipSourceControlResultV1<T> {
    result.map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            error.reason,
        )
    })
}

pub(super) fn relationship_component(
    value: &str,
    field: &'static str,
) -> RelationshipSourceControlResultV1<()> {
    validate_component(value, field).map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::TargetMismatch,
            error.reason,
        )
    })
}

pub(super) fn relationship_digest(
    value: &str,
    field: &'static str,
) -> RelationshipSourceControlResultV1<()> {
    validate_digest(value, field).map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            error.reason,
        )
    })
}

pub(super) fn relationship_sorted_members(
    values: &[String],
) -> RelationshipSourceControlResultV1<()> {
    validate_sorted_unique_components(values, "counterparty_subject_ids").map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::MembershipMismatch,
            error.reason,
        )
    })?;
    if values.is_empty() {
        return Err(RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::MembershipMismatch,
            "relationship control requires at least one counterparty",
        ));
    }
    Ok(())
}

pub(super) fn hash_relationship_ref_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

pub(super) fn relationship_canonical_digest<T: Serialize>(
    domain: &str,
    value: &T,
) -> RelationshipSourceControlResultV1<String> {
    canonical_digest(domain, value).map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            error.reason,
        )
    })
}

pub(super) fn validate_relationship_control_membership(
    mounted_subject_id: &str,
    counterparty_subject_ids: &[String],
    authority: &RelationshipSourceControlAuthorityV1,
) -> RelationshipSourceControlResultV1<()> {
    let actor = authority.actor_subject_id();
    match authority {
        RelationshipSourceControlAuthorityV1::HumanUser { .. }
            if actor == mounted_subject_id
                || !counterparty_subject_ids.iter().any(|value| value == actor) =>
        {
            Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                "HumanUser actor must be an exact relationship counterparty",
            ))
        }
        RelationshipSourceControlAuthorityV1::MountedAgentPersona { .. }
            if actor != mounted_subject_id =>
        {
            Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::MembershipMismatch,
                "AgentPersona actor must be the exact mounted subject",
            ))
        }
        RelationshipSourceControlAuthorityV1::SystemGovernor { .. }
            if actor == mounted_subject_id
                || counterparty_subject_ids.iter().any(|value| value == actor) =>
        {
            Err(RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::AuthorityDenied,
                "SystemGovernor actor cannot be a relationship member",
            ))
        }
        _ => Ok(()),
    }
}

pub(super) fn build_relationship_contribution(
    intent: &RelationshipSourceControlIntentV1,
    recorded_at: u64,
) -> RelationshipSourceControlResultV1<RelationshipSourceContributionV1> {
    if recorded_at == 0 {
        return Err(RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
            "relationship contribution recorded_at must be positive",
        ));
    }
    let (clauses, source_asserted_at, evidence_digest) =
        intent.action.contribution_input().ok_or_else(|| {
            RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
                "relationship lifecycle action has no contribution payload",
            )
        })?;
    if source_asserted_at.is_some_and(|value| value > recorded_at) {
        return Err(RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::InvalidClauseMutation,
            "relationship contribution source_asserted_at cannot exceed recorded_at",
        ));
    }
    let mut contribution = RelationshipSourceContributionV1 {
        contributor_subject_id: intent.authority.actor_subject_id().to_string(),
        clauses: clauses.clone(),
        provenance: RelationshipSourceProvenanceV1 {
            source: intent.authority.source_kind(),
            source_subject_id: intent.authority.actor_subject_id().to_string(),
            source_asserted_at,
            recorded_at,
            evidence_digest: evidence_digest.to_string(),
        },
        contribution_digest: String::new(),
    };
    contribution.refresh_digest().map_err(|error| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            error.reason,
        )
    })?;
    map_relationship_contract(contribution.validate_contract())?;
    Ok(contribution)
}

pub(super) fn aggregate_relationship_contributions(
    contributions: &[RelationshipSourceContributionV1],
) -> RelationshipSourceControlResultV1<RelationshipSourceClausesV1> {
    contributions
        .iter()
        .map(|value| &value.clauses)
        .cloned()
        .reduce(|current, next| current.most_restrictive_merge(&next))
        .ok_or_else(|| {
            RelationshipSourceControlContractErrorV1::new(
                RelationshipSourceControlErrorKeyV1::RepairRequired,
                "relationship source cannot have an empty contribution set",
            )
        })
}

pub(super) fn validated_relationship_previous<'a>(
    intent: &RelationshipSourceControlIntentV1,
    previous_source: Option<&'a RelationshipSourceConstitutionV1>,
    previous_manifest: Option<&'a RelationshipSourceScopeManifestV1>,
) -> RelationshipSourceControlResultV1<(
    &'a RelationshipSourceConstitutionV1,
    &'a RelationshipSourceScopeManifestV1,
)> {
    let source = previous_source.ok_or_else(|| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            "relationship successor requires previous source",
        )
    })?;
    let manifest = previous_manifest.ok_or_else(|| {
        RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RepairRequired,
            "relationship successor requires previous manifest",
        )
    })?;
    map_relationship_contract(validate_relationship_source_post_image(source, manifest))?;
    if source.memory_space_id != intent.memory_space_id
        || source.relationship_id != intent.relationship_id
        || source.mounted_subject_id != intent.mounted_subject_id
        || source.counterparty_subject_ids != intent.counterparty_subject_ids
    {
        return Err(RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::TargetMismatch,
            "relationship intent does not match the exact previous root owner",
        ));
    }
    match &intent.expected_state {
        RelationshipSourceExpectedStateV1::Exact {
            revision,
            state,
            source_digest,
            manifest_digest,
        } if *revision == source.revision
            && *state == source.state
            && source_digest == &source.content_digest
            && manifest_digest == &manifest.closure_digest =>
        {
            Ok((source, manifest))
        }
        _ => Err(RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RevisionConflict,
            "expected relationship source/manifest CAS does not match previous roots",
        )),
    }
}

pub(super) fn validate_destructive_binding(
    target_subject_id: &str,
    reason_code: &str,
    action: &SubjectSoulLifecycleActionV1,
    confirmation: &HumanSoulLifecycleConfirmationV1,
) -> SubjectSoulContractResult<()> {
    confirmation.validate_contract()?;
    let expected_action = match action {
        SubjectSoulLifecycleActionV1::Reset { .. } => SubjectSoulTerminalActionV1::Reset,
        SubjectSoulLifecycleActionV1::Reseed { .. } => SubjectSoulTerminalActionV1::Reseed,
        SubjectSoulLifecycleActionV1::Delete { .. } => SubjectSoulTerminalActionV1::Delete,
        SubjectSoulLifecycleActionV1::Archive | SubjectSoulLifecycleActionV1::Restore => {
            return Err(SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
                reason: "non-destructive action cannot consume destructive confirmation"
                    .to_string(),
            });
        }
    };
    if confirmation.target_subject_id != target_subject_id
        || confirmation.reason_code != reason_code
        || confirmation.action != expected_action
    {
        return Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
            reason: "human confirmation does not bind the exact destructive intent".to_string(),
        });
    }
    Ok(())
}

pub(super) fn subject_soul_manifest_entry(
    address: &SubjectSoulManifestAddressV1,
    generation: u64,
    revision: u64,
    content_digest: String,
) -> SubjectSoulScopeManifestEntryV1 {
    SubjectSoulScopeManifestEntryV1 {
        source_lineage: Vec::new(),
        namespace: address.namespace.clone(),
        physical_key: address.physical_key.clone(),
        owner_role: SubjectSoulManifestOwnerRoleV1::SubjectGlobal,
        generation,
        revision: Some(revision),
        content_digest,
    }
}

pub(super) fn subject_soul_owned_document_digest(
    document: &SubjectSoulOwnedDocumentV1,
) -> SubjectSoulContractResult<String> {
    let mut canonical = document.clone();
    canonical.content_digest.clear();
    let encoded = crate::compact_runtime::json::to_vec(&canonical).map_err(|_| {
        SubjectSoulContractError::repair("owned Soul document serialization failed")
    })?;
    let mut hasher = Sha256::new();
    hash_relationship_ref_field(&mut hasher, b"subject_soul_owned_json_document_v1");
    hash_relationship_ref_field(&mut hasher, &encoded);
    Ok(format!("{:x}", hasher.finalize()))
}

pub(super) struct BuiltSubjectSoulFoundingRevisionV1 {
    pub(super) head: SubjectSoulLifecycleHeadV1,
    pub(super) manifest: SubjectSoulScopeManifestV1,
    pub(super) material: SubjectSoulRevisionMaterialV1,
    pub(super) core: SelfAuthoredCore,
    pub(super) core_document: SubjectSoulOwnedDocumentV1,
    pub(super) revision_ledger: CoreRevisionLedger,
    pub(super) revision_ledger_document: SubjectSoulOwnedDocumentV1,
    pub(super) revision_ledger_digest: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_subject_soul_founding_revision(
    owner: &SubjectSoulOwnerV1,
    generation: u64,
    manifest_revision: u64,
    operation_id: &str,
    human_actor_subject_id: &str,
    charter: &SubjectSoulFoundingCharterSeedV1,
    source_asserted_at: Option<u64>,
    addresses: &SubjectSoulRevisionAddressBindingsV1,
    recorded_at: u64,
) -> SubjectSoulContractResult<BuiltSubjectSoulFoundingRevisionV1> {
    if generation == 0
        || manifest_revision == 0
        || recorded_at == 0
        || source_asserted_at.is_some_and(|value| value > recorded_at)
    {
        return Err(SubjectSoulContractError::repair(
            "founding revision generation/time is invalid",
        ));
    }
    validate_component(operation_id, "operation_id")?;
    validate_component(human_actor_subject_id, "human_actor_subject_id")?;
    charter.validate_canonical()?;
    addresses.validate_contract()?;
    let core = compile_subject_soul_founding_core(charter, recorded_at)?;
    let provenance = SubjectSoulRevisionProvenanceV1 {
        origin: SubjectSoulRevisionOriginV1::HumanFoundingCharter,
        source_authority: SubjectSoulSourceAuthorityV1::ActiveHumanUser,
        source_subject_id: human_actor_subject_id.to_string(),
        source_asserted_at,
        recorded_at,
        operation_ref: Some(operation_id.to_string()),
        proposal_ref: None,
        source_refs: Vec::new(),
    };
    provenance.validate_contract()?;
    let mut material = SubjectSoulRevisionMaterialV1 {
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: owner.memory_space_id.clone(),
        subject_id: owner.subject_id.clone(),
        soul_id: owner.soul_id.clone(),
        generation,
        revision: 1,
        supersedes_revision: None,
        core: core.clone(),
        provenance,
        source_lineage: Vec::new(),
        source_review_basis: None,
        content_digest: String::new(),
    };
    material.refresh_digest()?;
    let revision_ledger = append_core_revision_record(
        CoreRevisionLedger::default(),
        CoreRevisionRecord {
            based_on_revision: 0,
            resulting_revision: 1,
            source_layers: vec!["human_founding_charter".to_string()],
            outcome: CoreRevisionOutcome::Adopted,
            evidence_summary: vec!["typed_human_founding_charter".to_string()],
            adjudication_reason: "human_founding_charter".to_string(),
            rationale: "Initialized revision one from a typed human founding charter.".to_string(),
            reviewed_at: recorded_at,
            ..CoreRevisionRecord::default()
        },
    );
    let core_document =
        SubjectSoulOwnedDocumentV1::new(owner, generation, Some(1), &addresses.core, &core)?;
    let revision_ledger_document = SubjectSoulOwnedDocumentV1::new(
        owner,
        generation,
        Some(1),
        &addresses.revision_ledger,
        &revision_ledger,
    )?;
    let revision_ledger_digest = revision_ledger_document.content_digest.clone();
    let mut entries = vec![
        subject_soul_manifest_entry(
            &addresses.material,
            generation,
            1,
            material.content_digest.clone(),
        ),
        subject_soul_manifest_entry(
            &addresses.core,
            generation,
            1,
            core_document.content_digest.clone(),
        ),
        subject_soul_manifest_entry(
            &addresses.revision_ledger,
            generation,
            1,
            revision_ledger_digest.clone(),
        ),
    ];
    entries.compact_sort();
    let mut manifest = SubjectSoulScopeManifestV1 {
        source_review: SubjectSoulSourceReviewStateV1::empty(),
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: owner.memory_space_id.clone(),
        subject_id: owner.subject_id.clone(),
        soul_id: owner.soul_id.clone(),
        generation,
        manifest_revision,
        entries,
        closure_digest: String::new(),
    };
    manifest.refresh_digest()?;
    let mut head = SubjectSoulLifecycleHeadV1 {
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: owner.memory_space_id.clone(),
        subject_id: owner.subject_id.clone(),
        soul_id: owner.soul_id.clone(),
        generation,
        state: SubjectSoulLifecycleStateV1::Active,
        current_revision: Some(1),
        current_material_digest: Some(material.content_digest.clone()),
        current_ledger_digest: Some(revision_ledger_digest.clone()),
        scope_manifest_digest: manifest.closure_digest.clone(),
        retained_revision_refs: Vec::new(),
        retained_tombstone_refs: Vec::new(),
        updated_at: recorded_at,
        head_digest: String::new(),
    };
    head.refresh_digest()?;
    Ok(BuiltSubjectSoulFoundingRevisionV1 {
        head,
        manifest,
        material,
        core,
        core_document,
        revision_ledger,
        revision_ledger_document,
        revision_ledger_digest,
    })
}

pub(super) fn validate_self_authored_revision_basis(
    owner: &SubjectSoulOwnerV1,
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
) -> SubjectSoulContractResult<()> {
    match basis {
        SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded {
            closure_certificate_digest,
        } => validate_digest(closure_certificate_digest, "closure_certificate_digest"),
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => {
            snapshot.validate_contract()?;
            validate_subject_soul_snapshot_owner(owner, snapshot)?;
            match snapshot.head.state {
                SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Active => {
                    Ok(())
                }
                SubjectSoulLifecycleStateV1::Archived => Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::Archived,
                    reason: "archived Soul cannot accept autonomous revision planning".to_string(),
                }),
                SubjectSoulLifecycleStateV1::Deleted => Err(SubjectSoulContractError {
                    key: SubjectSoulLifecycleErrorKey::Deleted,
                    reason: "deleted Soul cannot accept autonomous revision planning".to_string(),
                }),
            }
        }
    }
}

pub(super) fn self_authored_basis_expected_state(
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
) -> SubjectSoulExpectedStateV1 {
    match basis {
        SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded {
            closure_certificate_digest,
        } => SubjectSoulExpectedStateV1::PristineAbsent {
            closure_certificate_digest: closure_certificate_digest.clone(),
        },
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => {
            SubjectSoulExpectedStateV1::Exact {
                generation: snapshot.head.generation,
                revision: snapshot.head.current_revision,
                lifecycle_state: snapshot.head.state,
                head_digest: snapshot.head.head_digest.clone(),
                manifest_digest: snapshot.manifest.closure_digest.clone(),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_subject_soul_reviewed_rejection(
    owner: &SubjectSoulOwnerV1,
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
    computed_expected: &SelfAuthoredCoreExpectedPriorV1,
    expected_prior: &SelfAuthoredCoreExpectedPriorV1,
    observed_ledger: &CoreRevisionLedger,
    next_ledger: &CoreRevisionLedger,
    origin: SubjectSoulRevisionOriginV1,
    proposal_ref: &str,
    source_refs: &[String],
    evidence: &SubjectSoulRevisionEvidenceV1,
    addresses: Option<&SubjectSoulSelfAuthoredPostImageAddressesV1>,
    expected_state: SubjectSoulExpectedStateV1,
    intent_digest: String,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulSelfAuthoredCommitPlanV1> {
    evidence.validate(owner)?;
    let SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } = basis else {
        return Err(SubjectSoulContractError::repair(
            "unseeded Soul cannot persist a rejected revision without an existing Core",
        ));
    };
    if snapshot.head.state != SubjectSoulLifecycleStateV1::Active {
        return Err(SubjectSoulContractError::repair(
            "review-only ledger updates require an active Soul",
        ));
    }
    validate_self_authored_plan_metadata(
        computed_expected,
        expected_prior,
        observed_ledger,
        next_ledger,
        origin,
        proposal_ref,
        source_refs,
        snapshot.head.current_revision,
        false,
        recorded_at,
    )?;
    let SubjectSoulSelfAuthoredPostImageAddressesV1::ReviewedRejected { revision_ledger } =
        addresses.ok_or_else(|| {
            SubjectSoulContractError::repair(
                "reviewed rejection requires an exact ledger post-image address",
            )
        })?
    else {
        return Err(SubjectSoulContractError::repair(
            "reviewed rejection cannot allocate revision material or Core",
        ));
    };
    revision_ledger.validate_contract()?;
    let current_revision = snapshot.head.current_revision.ok_or_else(|| {
        SubjectSoulContractError::repair("active Soul is missing current revision")
    })?;
    let previous_ledger_document = snapshot
        .current_revision_ledger_document
        .as_ref()
        .ok_or_else(|| {
            SubjectSoulContractError::repair("active Soul is missing ledger envelope")
        })?;
    let next_document = SubjectSoulOwnedDocumentV1::new(
        owner,
        snapshot.head.generation,
        Some(current_revision),
        revision_ledger,
        next_ledger,
    )?
    .with_source_lineage(source_lineage::ledger_lineage(owner, basis, evidence)?)?;
    let old_address = SubjectSoulManifestAddressV1 {
        namespace: previous_ledger_document.namespace.clone(),
        physical_key: previous_ledger_document.physical_key.clone(),
    };
    let mut post_manifest = snapshot.manifest.clone();
    post_manifest.manifest_revision =
        next_subject_soul_manifest_revision(post_manifest.manifest_revision)?;
    remove_exact_manifest_entry(
        &mut post_manifest.entries,
        &old_address,
        &previous_ledger_document.content_digest,
    )?;
    ensure_manifest_address_absent(&post_manifest.entries, revision_ledger)?;
    post_manifest.entries.push(subject_soul_manifest_entry(
        revision_ledger,
        snapshot.head.generation,
        current_revision,
        next_document.content_digest.clone(),
    ));
    for entry in &mut post_manifest.entries {
        if entry.namespace == revision_ledger.namespace
            && entry.physical_key == revision_ledger.physical_key
        {
            entry.source_lineage = next_document.source_lineage.clone();
        }
    }
    post_manifest.entries.compact_sort();
    post_manifest.refresh_digest()?;
    let mut post_head = snapshot.head.clone();
    post_head.current_ledger_digest = Some(next_document.content_digest.clone());
    post_head.scope_manifest_digest = post_manifest.closure_digest.clone();
    post_head.updated_at = recorded_at;
    post_head.refresh_digest()?;
    validate_subject_soul_post_image(
        &post_head,
        &post_manifest,
        snapshot.current_material.as_ref(),
        snapshot.current_core.as_ref(),
        Some(&next_document.content_digest),
    )?;
    let purge_manifest_addresses = (old_address != *revision_ledger)
        .then_some(old_address)
        .into_iter()
        .collect();
    Ok(SubjectSoulSelfAuthoredCommitPlanV1::ReviewedRejected {
        expected_state,
        intent_digest,
        post_head: Box::new(post_head),
        post_manifest: Box::new(post_manifest),
        revision_ledger: Box::new(next_ledger.clone()),
        revision_ledger_document: Box::new(next_document),
        purge_manifest_addresses,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_subject_soul_adopted_revision(
    owner: &SubjectSoulOwnerV1,
    basis: &SubjectSoulSelfAuthoredRevisionBasisV1,
    computed_expected: &SelfAuthoredCoreExpectedPriorV1,
    expected_prior: &SelfAuthoredCoreExpectedPriorV1,
    observed_ledger: &CoreRevisionLedger,
    next_core: &SelfAuthoredCore,
    next_ledger: &CoreRevisionLedger,
    origin: SubjectSoulRevisionOriginV1,
    proposal_ref: &str,
    source_refs: &[String],
    evidence: &SubjectSoulRevisionEvidenceV1,
    addresses: Option<&SubjectSoulSelfAuthoredPostImageAddressesV1>,
    expected_state: SubjectSoulExpectedStateV1,
    intent_digest: String,
    recorded_at: u64,
) -> SubjectSoulContractResult<SubjectSoulSelfAuthoredCommitPlanV1> {
    let (generation, previous_revision, manifest_revision) = match basis {
        SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded { .. } => (1, None, 1),
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => (
            snapshot.head.generation,
            snapshot.head.current_revision,
            next_subject_soul_manifest_revision(snapshot.manifest.manifest_revision)?,
        ),
    };
    let next_revision = match previous_revision {
        Some(revision) => revision
            .checked_add(1)
            .ok_or_else(|| SubjectSoulContractError {
                key: SubjectSoulLifecycleErrorKey::GenerationConflict,
                reason: "Soul revision overflow".to_string(),
            })?,
        None => 1,
    };
    let expected_origin = if previous_revision.is_some() {
        SubjectSoulRevisionOriginV1::SelfGovernedRevision
    } else {
        SubjectSoulRevisionOriginV1::SelfAuthoredBootstrap
    };
    if origin != expected_origin
        || next_core.revision != next_revision
        || next_core.supersedes_revision != previous_revision
        || !next_core.is_meaningful()
        || next_core.updated_at != recorded_at
        || next_core.last_reviewed_at != recorded_at
    {
        return Err(SubjectSoulContractError::repair(
            "self-authored adoption origin/revision/time post-image is invalid",
        ));
    }
    validate_self_authored_plan_metadata(
        computed_expected,
        expected_prior,
        observed_ledger,
        next_ledger,
        origin,
        proposal_ref,
        source_refs,
        Some(next_revision),
        true,
        recorded_at,
    )?;
    let SubjectSoulSelfAuthoredPostImageAddressesV1::Adopt { revision } =
        addresses.ok_or_else(|| {
            SubjectSoulContractError::repair(
                "self-authored adoption requires exact revision artifact addresses",
            )
        })?
    else {
        return Err(SubjectSoulContractError::repair(
            "self-authored adoption cannot use a ledger-only address",
        ));
    };
    revision.validate_contract()?;

    let provenance = SubjectSoulRevisionProvenanceV1 {
        origin,
        source_authority: SubjectSoulSourceAuthorityV1::SoulSelfGovernance,
        source_subject_id: owner.subject_id.clone(),
        source_asserted_at: None,
        recorded_at,
        operation_ref: None,
        proposal_ref: Some(proposal_ref.to_string()),
        source_refs: source_refs.to_vec(),
    };
    provenance.validate_contract()?;
    let lineage = source_lineage::revision_lineage(owner, basis, evidence)?;
    let mut material = SubjectSoulRevisionMaterialV1 {
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: owner.memory_space_id.clone(),
        subject_id: owner.subject_id.clone(),
        soul_id: owner.soul_id.clone(),
        generation,
        revision: next_revision,
        supersedes_revision: previous_revision,
        core: next_core.clone(),
        provenance,
        source_lineage: lineage.clone(),
        source_review_basis: evidence.source_review.clone(),
        content_digest: String::new(),
    };
    material.refresh_digest()?;
    let core_document = SubjectSoulOwnedDocumentV1::new(
        owner,
        generation,
        Some(next_revision),
        &revision.core,
        next_core,
    )?
    .with_source_lineage(lineage.clone())?;
    let ledger_lineage = source_lineage::ledger_lineage(owner, basis, evidence)?;
    let ledger_document = SubjectSoulOwnedDocumentV1::new(
        owner,
        generation,
        Some(next_revision),
        &revision.revision_ledger,
        next_ledger,
    )?
    .with_source_lineage(ledger_lineage.clone())?;

    let (mut post_head, mut post_manifest, mut purge_manifest_addresses) = match basis {
        SubjectSoulSelfAuthoredRevisionBasisV1::ImplicitUnseeded { .. } => (
            SubjectSoulLifecycleHeadV1 {
                schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
                memory_space_id: owner.memory_space_id.clone(),
                subject_id: owner.subject_id.clone(),
                soul_id: owner.soul_id.clone(),
                generation,
                state: SubjectSoulLifecycleStateV1::Active,
                current_revision: None,
                current_material_digest: None,
                current_ledger_digest: None,
                scope_manifest_digest: String::new(),
                retained_revision_refs: Vec::new(),
                retained_tombstone_refs: Vec::new(),
                updated_at: recorded_at,
                head_digest: String::new(),
            },
            SubjectSoulScopeManifestV1 {
                source_review: SubjectSoulSourceReviewStateV1::empty(),
                schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
                memory_space_id: owner.memory_space_id.clone(),
                subject_id: owner.subject_id.clone(),
                soul_id: owner.soul_id.clone(),
                generation,
                manifest_revision,
                entries: Vec::new(),
                closure_digest: String::new(),
            },
            Vec::new(),
        ),
        SubjectSoulSelfAuthoredRevisionBasisV1::Verified { snapshot } => {
            let mut head = snapshot.head.clone();
            let mut manifest = snapshot.manifest.clone();
            manifest.manifest_revision = manifest_revision;
            let purge = prepare_manifest_for_self_authored_adoption(
                snapshot,
                revision,
                &mut head,
                &mut manifest,
            )?;
            (head, manifest, purge)
        }
    };
    for address in [
        &revision.material,
        &revision.core,
        &revision.revision_ledger,
    ] {
        ensure_manifest_address_absent(&post_manifest.entries, address)?;
    }
    if post_head
        .retained_revision_refs
        .iter()
        .any(|value| value == &revision.material.physical_key)
    {
        return Err(SubjectSoulContractError::repair(
            "new immutable material address collides with retained history",
        ));
    }
    if evidence.source_review.is_some() {
        // Only an adopted, exact-basis correction reaches this point. Denials
        // and withdrawn-source commitments are never cleared in this generation.
        post_manifest.source_review.pending = None;
    }
    post_manifest.entries.extend([
        subject_soul_manifest_entry(
            &revision.material,
            generation,
            next_revision,
            material.content_digest.clone(),
        ),
        subject_soul_manifest_entry(
            &revision.core,
            generation,
            next_revision,
            core_document.content_digest.clone(),
        ),
        subject_soul_manifest_entry(
            &revision.revision_ledger,
            generation,
            next_revision,
            ledger_document.content_digest.clone(),
        ),
    ]);
    for entry in &mut post_manifest.entries {
        let address = (&entry.namespace, &entry.physical_key);
        if [
            (
                &revision.material.namespace,
                &revision.material.physical_key,
            ),
            (&revision.core.namespace, &revision.core.physical_key),
            (
                &revision.revision_ledger.namespace,
                &revision.revision_ledger.physical_key,
            ),
        ]
        .contains(&address)
        {
            entry.source_lineage = if address
                == (
                    &revision.revision_ledger.namespace,
                    &revision.revision_ledger.physical_key,
                ) {
                ledger_lineage.clone()
            } else {
                lineage.clone()
            };
        }
    }
    post_manifest.entries.compact_sort();
    post_manifest.refresh_digest()?;
    post_head.state = SubjectSoulLifecycleStateV1::Active;
    post_head.current_revision = Some(next_revision);
    post_head.current_material_digest = Some(material.content_digest.clone());
    post_head.current_ledger_digest = Some(ledger_document.content_digest.clone());
    post_head.scope_manifest_digest = post_manifest.closure_digest.clone();
    post_head.updated_at = recorded_at;
    post_head.refresh_digest()?;
    purge_manifest_addresses.compact_sort_by(|left, right| {
        (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
    });
    purge_manifest_addresses.dedup_by(|left, right| left == right);
    validate_subject_soul_post_image(
        &post_head,
        &post_manifest,
        Some(&material),
        Some(next_core),
        Some(&ledger_document.content_digest),
    )?;
    Ok(SubjectSoulSelfAuthoredCommitPlanV1::Adopt {
        expected_state,
        intent_digest,
        post_head: Box::new(post_head),
        post_manifest: Box::new(post_manifest),
        material: Box::new(material),
        core: Box::new(next_core.clone()),
        core_document: Box::new(core_document),
        revision_ledger: Box::new(next_ledger.clone()),
        revision_ledger_document: Box::new(ledger_document),
        purge_manifest_addresses,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn validate_self_authored_plan_metadata(
    computed_expected: &SelfAuthoredCoreExpectedPriorV1,
    expected_prior: &SelfAuthoredCoreExpectedPriorV1,
    observed_ledger: &CoreRevisionLedger,
    next_ledger: &CoreRevisionLedger,
    origin: SubjectSoulRevisionOriginV1,
    proposal_ref: &str,
    source_refs: &[String],
    expected_resulting_revision: Option<u64>,
    adopted: bool,
    recorded_at: u64,
) -> SubjectSoulContractResult<()> {
    if computed_expected != expected_prior {
        return Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::GenerationConflict,
            reason: "self-authored plan expected prior does not match verified roots".to_string(),
        });
    }
    validate_component(proposal_ref, "proposal_ref")?;
    validate_sorted_unique_components(source_refs, "source_refs")?;
    if next_ledger.updated_at != recorded_at {
        return Err(SubjectSoulContractError::repair(
            "self-authored ledger time does not match commit time",
        ));
    }
    let latest = next_ledger.entries.last().ok_or_else(|| {
        SubjectSoulContractError::repair("self-authored plan is missing its ledger decision")
    })?;
    if append_core_revision_record(observed_ledger.clone(), latest.clone()) != *next_ledger {
        return Err(SubjectSoulContractError::repair(
            "self-authored ledger is not the exact canonical successor",
        ));
    }
    let resulting_revision = expected_resulting_revision.unwrap_or(0);
    let expected_based_on = if adopted {
        resulting_revision.saturating_sub(1)
    } else {
        resulting_revision
    };
    if latest.based_on_revision != expected_based_on
        || latest.resulting_revision != resulting_revision
        || latest.reviewed_at != recorded_at
        || (latest.outcome == CoreRevisionOutcome::Adopted) != adopted
        || (adopted && origin == SubjectSoulRevisionOriginV1::HumanFoundingCharter)
        || (!adopted && origin != SubjectSoulRevisionOriginV1::SelfGovernedRevision)
    {
        return Err(SubjectSoulContractError::repair(
            "self-authored ledger decision does not match the planned Soul revision",
        ));
    }
    if next_ledger.entries.iter().any(|entry| {
        entry.outcome == CoreRevisionOutcome::Adopted
            && entry.resulting_revision > resulting_revision
    }) {
        return Err(SubjectSoulContractError::repair(
            "self-authored ledger claims a future adopted revision",
        ));
    }
    Ok(())
}

pub(super) fn prepare_manifest_for_self_authored_adoption(
    snapshot: &SubjectSoulVerifiedSnapshotV1,
    revision: &SubjectSoulRevisionAddressBindingsV1,
    head: &mut SubjectSoulLifecycleHeadV1,
    manifest: &mut SubjectSoulScopeManifestV1,
) -> SubjectSoulContractResult<Vec<SubjectSoulManifestAddressV1>> {
    let mut purge = Vec::new();
    if snapshot.head.state == SubjectSoulLifecycleStateV1::Active {
        let material_digest = snapshot
            .head
            .current_material_digest
            .as_deref()
            .ok_or_else(|| {
                SubjectSoulContractError::repair("active Soul is missing material digest")
            })?;
        let current_revision = snapshot.head.current_revision.ok_or_else(|| {
            SubjectSoulContractError::repair("active Soul is missing current revision")
        })?;
        let matching_materials = manifest
            .entries
            .iter()
            .filter(|entry| {
                entry.owner_role == SubjectSoulManifestOwnerRoleV1::SubjectGlobal
                    && entry.revision == Some(current_revision)
                    && entry.content_digest == material_digest
            })
            .cloned()
            .collect::<Vec<_>>();
        if matching_materials.len() != 1 {
            return Err(SubjectSoulContractError::repair(
                "active Soul manifest does not identify one exact current material",
            ));
        }
        let material_entry = &matching_materials[0];
        if material_entry.physical_key == revision.material.physical_key {
            return Err(SubjectSoulContractError::repair(
                "immutable Soul revision material address cannot be reused",
            ));
        }
        head.retained_revision_refs = union_sorted(
            &head.retained_revision_refs,
            std::slice::from_ref(&material_entry.physical_key),
        );
        let current_core = snapshot.current_core_document.as_ref().ok_or_else(|| {
            SubjectSoulContractError::repair("active Soul is missing current Core envelope")
        })?;
        let current_ledger = snapshot
            .current_revision_ledger_document
            .as_ref()
            .ok_or_else(|| {
                SubjectSoulContractError::repair("active Soul is missing current ledger envelope")
            })?;
        let core_address = SubjectSoulManifestAddressV1 {
            namespace: current_core.namespace.clone(),
            physical_key: current_core.physical_key.clone(),
        };
        let ledger_address = SubjectSoulManifestAddressV1 {
            namespace: current_ledger.namespace.clone(),
            physical_key: current_ledger.physical_key.clone(),
        };
        remove_exact_manifest_entry(
            &mut manifest.entries,
            &SubjectSoulManifestAddressV1 {
                namespace: material_entry.namespace.clone(),
                physical_key: material_entry.physical_key.clone(),
            },
            &material_entry.content_digest,
        )?;
        remove_exact_manifest_entry(
            &mut manifest.entries,
            &core_address,
            &current_core.content_digest,
        )?;
        remove_exact_manifest_entry(
            &mut manifest.entries,
            &ledger_address,
            &current_ledger.content_digest,
        )?;
        if core_address != revision.core {
            purge.push(core_address);
        }
        if ledger_address != revision.revision_ledger {
            purge.push(ledger_address);
        }
    }
    let stale_projection_addresses = manifest
        .entries
        .iter()
        .filter(|entry| entry.owner_role == SubjectSoulManifestOwnerRoleV1::RelationshipProjection)
        .map(|entry| SubjectSoulManifestAddressV1 {
            namespace: entry.namespace.clone(),
            physical_key: entry.physical_key.clone(),
        })
        .collect::<Vec<_>>();
    manifest
        .entries
        .retain(|entry| entry.owner_role != SubjectSoulManifestOwnerRoleV1::RelationshipProjection);
    purge.extend(stale_projection_addresses);
    Ok(purge)
}

pub(super) fn remove_exact_manifest_entry(
    entries: &mut Vec<SubjectSoulScopeManifestEntryV1>,
    address: &SubjectSoulManifestAddressV1,
    expected_digest: &str,
) -> SubjectSoulContractResult<()> {
    let Some(index) = entries.iter().position(|entry| {
        entry.namespace == address.namespace && entry.physical_key == address.physical_key
    }) else {
        return Err(SubjectSoulContractError::repair(
            "manifest is missing an exact current artifact address",
        ));
    };
    if entries[index].content_digest != expected_digest {
        return Err(SubjectSoulContractError::repair(
            "manifest current artifact digest mismatch",
        ));
    }
    entries.remove(index);
    Ok(())
}

pub(super) fn ensure_manifest_address_absent(
    entries: &[SubjectSoulScopeManifestEntryV1],
    address: &SubjectSoulManifestAddressV1,
) -> SubjectSoulContractResult<()> {
    if entries.iter().any(|entry| {
        entry.namespace == address.namespace && entry.physical_key == address.physical_key
    }) {
        return Err(SubjectSoulContractError::repair(
            "Soul post-image address collides with an existing manifest owner",
        ));
    }
    Ok(())
}

pub(super) fn validate_subject_soul_snapshot_owner(
    owner: &SubjectSoulOwnerV1,
    snapshot: &SubjectSoulVerifiedSnapshotV1,
) -> SubjectSoulContractResult<()> {
    if snapshot.head.memory_space_id != owner.memory_space_id
        || snapshot.head.subject_id != owner.subject_id
        || snapshot.head.soul_id != owner.soul_id
    {
        return Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::TargetNotMounted,
            reason: "verified Soul snapshot belongs to another owner".to_string(),
        });
    }
    Ok(())
}

pub(super) fn validate_subject_soul_snapshot_documents(
    snapshot: &SubjectSoulVerifiedSnapshotV1,
) -> SubjectSoulContractResult<()> {
    match snapshot.head.state {
        SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Archived => {
            let core = snapshot.current_core.as_ref().ok_or_else(|| {
                SubjectSoulContractError::repair("verified snapshot is missing current Core")
            })?;
            let ledger = snapshot.current_revision_ledger.as_ref().ok_or_else(|| {
                SubjectSoulContractError::repair("verified snapshot is missing revision ledger")
            })?;
            let core_document = snapshot.current_core_document.as_ref().ok_or_else(|| {
                SubjectSoulContractError::repair("verified snapshot is missing Core envelope")
            })?;
            let ledger_document = snapshot
                .current_revision_ledger_document
                .as_ref()
                .ok_or_else(|| {
                    SubjectSoulContractError::repair(
                        "verified snapshot is missing revision-ledger envelope",
                    )
                })?;
            if snapshot
                .current_material
                .as_ref()
                .is_none_or(|material| material.source_lineage != core_document.source_lineage)
            {
                return Err(SubjectSoulContractError::repair(
                    "current Core envelope must retain the exact material source lineage",
                ));
            }
            for document in [core_document, ledger_document] {
                document.validate_contract()?;
                if document.memory_space_id != snapshot.head.memory_space_id
                    || document.subject_id != snapshot.head.subject_id
                    || document.soul_id != snapshot.head.soul_id
                    || document.generation != snapshot.head.generation
                    || document.revision != snapshot.head.current_revision
                {
                    return Err(SubjectSoulContractError::repair(
                        "verified snapshot envelope owner/revision mismatch",
                    ));
                }
            }
            if core_document.body
                != crate::compact_runtime::json::to_value(core).map_err(|_| {
                    SubjectSoulContractError::repair("current Core is not serializable")
                })?
                || ledger_document.body
                    != crate::compact_runtime::json::to_value(ledger).map_err(|_| {
                        SubjectSoulContractError::repair("revision ledger is not serializable")
                    })?
                || snapshot.head.current_ledger_digest.as_deref()
                    != Some(ledger_document.content_digest.as_str())
            {
                return Err(SubjectSoulContractError::repair(
                    "verified snapshot body/envelope binding mismatch",
                ));
            }
        }
        SubjectSoulLifecycleStateV1::Unseeded | SubjectSoulLifecycleStateV1::Deleted => {
            if snapshot.current_core_document.is_some()
                || snapshot.current_revision_ledger_document.is_some()
            {
                return Err(SubjectSoulContractError::repair(
                    "unseeded/deleted snapshot cannot carry current envelopes",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn validate_subject_soul_expected_snapshot(
    expected: &SubjectSoulExpectedStateV1,
    snapshot: &SubjectSoulVerifiedSnapshotV1,
) -> SubjectSoulContractResult<()> {
    match expected {
        SubjectSoulExpectedStateV1::Exact {
            generation,
            revision,
            lifecycle_state,
            head_digest,
            manifest_digest,
        } if *generation == snapshot.head.generation
            && *revision == snapshot.head.current_revision
            && *lifecycle_state == snapshot.head.state
            && head_digest == &snapshot.head.head_digest
            && manifest_digest == &snapshot.manifest.closure_digest =>
        {
            Ok(())
        }
        _ => Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::GenerationConflict,
            reason: "Soul lifecycle expected state does not match the verified snapshot"
                .to_string(),
        }),
    }
}

pub(super) fn ensure_no_lifecycle_allocation(
    revision_addresses: Option<&SubjectSoulRevisionAddressBindingsV1>,
    tombstone_physical_ref: Option<&str>,
) -> SubjectSoulContractResult<()> {
    if revision_addresses.is_some() || tombstone_physical_ref.is_some() {
        return Err(SubjectSoulContractError::repair(
            "non-destructive lifecycle transition cannot allocate artifacts",
        ));
    }
    Ok(())
}

pub(super) fn required_tombstone_ref(value: Option<&str>) -> SubjectSoulContractResult<&str> {
    let value = value.ok_or_else(|| {
        SubjectSoulContractError::repair("destructive lifecycle requires a tombstone address")
    })?;
    validate_component(value, "tombstone_physical_ref")?;
    Ok(value)
}

pub(super) fn destructive_system_actor(
    authority: &SubjectSoulLifecycleAuthorityV1,
) -> SubjectSoulContractResult<&str> {
    match authority {
        SubjectSoulLifecycleAuthorityV1::Destructive {
            system_actor_subject_id,
            ..
        } => Ok(system_actor_subject_id),
        _ => Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
            reason: "destructive lifecycle requires destructive authority".to_string(),
        }),
    }
}

pub(super) fn destructive_human_actor(
    authority: &SubjectSoulLifecycleAuthorityV1,
) -> SubjectSoulContractResult<&str> {
    match authority {
        SubjectSoulLifecycleAuthorityV1::Destructive {
            human_confirmation, ..
        } => Ok(&human_confirmation.human_subject_id),
        _ => Err(SubjectSoulContractError {
            key: SubjectSoulLifecycleErrorKey::AuthorityDenied,
            reason: "reseed requires exact human confirmation".to_string(),
        }),
    }
}

pub(super) fn build_subject_soul_tombstone(
    owner: &SubjectSoulOwnerV1,
    previous: &SubjectSoulVerifiedSnapshotV1,
    terminal_action: SubjectSoulTerminalActionV1,
    actor_subject_id: &str,
    reason_code: &str,
    recorded_at: u64,
    next_generation: Option<u64>,
) -> SubjectSoulContractResult<SubjectSoulGenerationTombstoneV1> {
    let mut tombstone = SubjectSoulGenerationTombstoneV1 {
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: owner.memory_space_id.clone(),
        subject_id: owner.subject_id.clone(),
        soul_id: owner.soul_id.clone(),
        generation: previous.head.generation,
        terminal_action,
        terminal_revision: previous.head.current_revision,
        terminal_material_digest: previous.head.current_material_digest.clone(),
        actor_subject_id: actor_subject_id.to_string(),
        reason_code: reason_code.to_string(),
        terminated_at: recorded_at,
        prior_head_digest: previous.head.head_digest.clone(),
        next_generation,
        tombstone_digest: String::new(),
    };
    tombstone.refresh_digest()?;
    tombstone.validate_contract()?;
    Ok(tombstone)
}

pub(super) fn empty_subject_soul_manifest(
    owner: &SubjectSoulOwnerV1,
    generation: u64,
    manifest_revision: u64,
) -> SubjectSoulContractResult<SubjectSoulScopeManifestV1> {
    let mut manifest = SubjectSoulScopeManifestV1 {
        source_review: SubjectSoulSourceReviewStateV1::empty(),
        schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: owner.memory_space_id.clone(),
        subject_id: owner.subject_id.clone(),
        soul_id: owner.soul_id.clone(),
        generation,
        manifest_revision,
        entries: Vec::new(),
        closure_digest: String::new(),
    };
    manifest.refresh_digest()?;
    Ok(manifest)
}

pub(super) fn clear_subject_soul_current(head: &mut SubjectSoulLifecycleHeadV1) {
    head.current_revision = None;
    head.current_material_digest = None;
    head.current_ledger_digest = None;
}

pub(super) fn next_subject_soul_generation(current: u64) -> SubjectSoulContractResult<u64> {
    current
        .checked_add(1)
        .ok_or_else(|| SubjectSoulContractError::repair("Soul generation overflow"))
}

pub(super) fn next_subject_soul_manifest_revision(current: u64) -> SubjectSoulContractResult<u64> {
    current
        .checked_add(1)
        .ok_or_else(|| SubjectSoulContractError::repair("Soul manifest revision overflow"))
}

pub(super) fn retain_subject_soul_tombstone_only(
    head: &mut SubjectSoulLifecycleHeadV1,
    previous: &SubjectSoulVerifiedSnapshotV1,
    tombstone_ref: &str,
) {
    head.retained_revision_refs.clear();
    head.retained_tombstone_refs = union_sorted(
        &previous.head.retained_tombstone_refs,
        &[tombstone_ref.to_string()],
    );
}

pub(super) fn subject_soul_destructive_purge_set(
    previous: &SubjectSoulVerifiedSnapshotV1,
) -> (Vec<SubjectSoulManifestAddressV1>, Vec<String>) {
    let mut addresses = previous
        .manifest
        .entries
        .iter()
        .map(|entry| SubjectSoulManifestAddressV1 {
            namespace: entry.namespace.clone(),
            physical_key: entry.physical_key.clone(),
        })
        .collect::<Vec<_>>();
    addresses.compact_sort_by(|left, right| {
        (&left.namespace, &left.physical_key).cmp(&(&right.namespace, &right.physical_key))
    });
    addresses.dedup();
    (addresses, previous.head.retained_revision_refs.clone())
}

pub(super) fn validate_existing_projection_binding(
    snapshot: &SubjectSoulVerifiedSnapshotV1,
    existing_projection: Option<&SubjectSoulRelationshipProjectionV1>,
    address: &SubjectSoulManifestAddressV1,
) -> SubjectSoulContractResult<()> {
    let manifest_entry = snapshot.manifest.entries.iter().find(|entry| {
        entry.namespace == address.namespace && entry.physical_key == address.physical_key
    });
    match (existing_projection, manifest_entry) {
        (None, None) => Ok(()),
        (Some(projection), Some(entry)) => {
            validate_digest(&projection.content_digest, "projection.content_digest")?;
            let mut canonical = projection.clone();
            canonical.content_digest.clear();
            if canonical_digest("subject_soul_relationship_projection_v1", &canonical)?
                != projection.content_digest
                || projection.memory_space_id != snapshot.head.memory_space_id
                || projection.subject_id != snapshot.head.subject_id
                || projection.soul_id != snapshot.head.soul_id
                || projection.generation != snapshot.head.generation
                || entry.owner_role != SubjectSoulManifestOwnerRoleV1::RelationshipProjection
                || entry.content_digest != projection.content_digest
            {
                return Err(SubjectSoulContractError::repair(
                    "existing relationship projection/manifest binding is invalid",
                ));
            }
            Ok(())
        }
        _ => Err(SubjectSoulContractError::repair(
            "relationship projection and manifest membership must be exact",
        )),
    }
}

pub(super) fn update_subject_soul_projection_manifest(
    snapshot: &SubjectSoulVerifiedSnapshotV1,
    address: &SubjectSoulManifestAddressV1,
    projection: Option<&SubjectSoulRelationshipProjectionV1>,
    recorded_at: u64,
) -> SubjectSoulContractResult<(SubjectSoulLifecycleHeadV1, SubjectSoulScopeManifestV1)> {
    let mut manifest = snapshot.manifest.clone();
    manifest.manifest_revision = manifest
        .manifest_revision
        .checked_add(1)
        .ok_or_else(|| SubjectSoulContractError::repair("manifest revision overflow"))?;
    manifest.entries.retain(|entry| {
        entry.namespace != address.namespace || entry.physical_key != address.physical_key
    });
    if let Some(projection) = projection {
        manifest.entries.push(SubjectSoulScopeManifestEntryV1 {
            source_lineage: Vec::new(),
            namespace: address.namespace.clone(),
            physical_key: address.physical_key.clone(),
            owner_role: SubjectSoulManifestOwnerRoleV1::RelationshipProjection,
            generation: snapshot.head.generation,
            revision: Some(projection.soul_revision),
            content_digest: projection.content_digest.clone(),
        });
    }
    manifest.entries.compact_sort();
    manifest.refresh_digest()?;
    let mut head = snapshot.head.clone();
    head.scope_manifest_digest = manifest.closure_digest.clone();
    head.updated_at = recorded_at;
    head.refresh_digest()?;
    let ledger_digest = snapshot
        .current_revision_ledger_document
        .as_ref()
        .map(|document| document.content_digest.as_str());
    validate_subject_soul_post_image(
        &head,
        &manifest,
        snapshot.current_material.as_ref(),
        snapshot.current_core.as_ref(),
        ledger_digest,
    )?;
    Ok((head, manifest))
}
