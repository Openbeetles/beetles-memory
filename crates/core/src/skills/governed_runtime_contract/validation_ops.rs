#![allow(unused_imports)]
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeSkillProjectionRenderOutcome {
    NotRequested,
    Rendered,
    DroppedBudget,
    DroppedDuplicate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillProjectionRenderReceipt {
    pub(super) outcome: RuntimeSkillProjectionRenderOutcome,
    pub(super) candidate_ref: Option<String>,
    pub(super) content_digest: Option<String>,
}

impl RuntimeSkillProjectionRenderReceipt {
    pub const fn not_requested() -> Self {
        Self {
            outcome: RuntimeSkillProjectionRenderOutcome::NotRequested,
            candidate_ref: None,
            content_digest: None,
        }
    }

    pub fn try_rendered(
        candidate_ref: impl Into<String>,
        content_digest: impl Into<String>,
    ) -> crate::error::Result<Self> {
        Self::try_for_material(
            RuntimeSkillProjectionRenderOutcome::Rendered,
            candidate_ref.into(),
            content_digest.into(),
        )
    }

    pub fn try_dropped_budget(
        candidate_ref: impl Into<String>,
        content_digest: impl Into<String>,
    ) -> crate::error::Result<Self> {
        Self::try_for_material(
            RuntimeSkillProjectionRenderOutcome::DroppedBudget,
            candidate_ref.into(),
            content_digest.into(),
        )
    }

    pub fn try_dropped_duplicate(
        candidate_ref: impl Into<String>,
        content_digest: impl Into<String>,
    ) -> crate::error::Result<Self> {
        Self::try_for_material(
            RuntimeSkillProjectionRenderOutcome::DroppedDuplicate,
            candidate_ref.into(),
            content_digest.into(),
        )
    }

    pub const fn outcome(&self) -> RuntimeSkillProjectionRenderOutcome {
        self.outcome
    }

    pub fn candidate_ref(&self) -> Option<&str> {
        self.candidate_ref.as_deref()
    }

    pub fn content_digest(&self) -> Option<&str> {
        self.content_digest.as_deref()
    }

    pub(crate) fn matches_material(&self, material: &RuntimeSkillProjectionMaterial) -> bool {
        self.candidate_ref() == Some(material.candidate_ref())
            && self.content_digest() == Some(material.content_digest())
    }

    pub(super) fn try_for_material(
        outcome: RuntimeSkillProjectionRenderOutcome,
        candidate_ref: String,
        content_digest: String,
    ) -> crate::error::Result<Self> {
        if outcome == RuntimeSkillProjectionRenderOutcome::NotRequested
            || !is_runtime_skill_projection_candidate_ref(&candidate_ref)
            || !is_sha256_digest(&content_digest)
        {
            return Err(crate::error::Error::config(
                "runtime_skill_projection_render_receipt",
                "render receipt must bind a canonical projection candidate and content digest",
            ));
        }
        Ok(Self {
            outcome,
            candidate_ref: Some(candidate_ref),
            content_digest: Some(content_digest),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeSkillRecallPlan {
    pub(super) schema_version: u32,
    pub(super) memory_space_id: String,
    pub(super) owning_scope: RuntimeSkillOwningScope,
    pub(super) manifest_revision: u64,
    pub(super) owner_binding: RuntimeSkillOwnerBinding,
    pub(super) operation_authority_ref: RuntimeSkillOperationAuthorityRef,
    pub(super) materialized_view_ref: RuntimeSkillMaterializedViewRef,
    pub(super) query_time: u64,
    pub(super) query: RuntimeSkillRecallQuery,
    pub(super) applicability_context: RuntimeSkillApplicabilityContext,
    pub(super) premise_observations: Vec<RuntimeSkillPremiseObservation>,
    pub(super) authority: RuntimeSkillRecallAuthority,
    pub(super) budget: RuntimeSkillRecallBudgetAuthority,
    pub(super) materialized_lineage_depth: usize,
    pub(super) projection_policy: RuntimeSkillProjectionPolicy,
    pub(super) evidence_bindings: Vec<RuntimeSkillEvidenceBinding>,
    pub(super) premise_report: PremiseEvaluationReport,
    pub(super) matched: bool,
    pub(super) selected: bool,
    pub(super) drop_reasons: Vec<RuntimeSkillDeliveryDropReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillRecallPlanFailure {
    SchemaMismatch,
    ApplicabilityInvalid,
    ScopeInvalid,
    ExactOwnerMismatch,
    MaterializedViewMismatch,
    QueryInvalid,
    BudgetExceeded,
    PremiseBudgetExceeded,
    PremiseValidityInvalid,
    PremiseReportMismatch,
    SafeReferenceInvalid,
    CapabilityAffinityDuplicate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSkillRecallPlanValidation {
    pub accepted: bool,
    pub failures: Vec<RuntimeSkillRecallPlanFailure>,
}

impl RuntimeSkillRecallPlan {
    pub fn locator(&self) -> RuntimeSkillOwnerLocator {
        RuntimeSkillOwnerLocator {
            owning_scope: self.owning_scope.clone(),
            owner_revision_ref: GovernedOwnerRevisionRef {
                owner_ref: self.owner_binding.owner_ref.clone(),
                owner_revision: self.owner_binding.owner_revision,
            },
        }
    }

    pub fn premise_report(&self) -> &PremiseEvaluationReport {
        &self.premise_report
    }

    pub const fn matched(&self) -> bool {
        self.matched
    }

    pub const fn selected(&self) -> bool {
        self.selected
    }

    pub fn drop_reasons(&self) -> &[RuntimeSkillDeliveryDropReason] {
        &self.drop_reasons
    }

    pub(crate) fn memory_space_id(&self) -> &str {
        &self.memory_space_id
    }

    pub(crate) fn owning_scope(&self) -> &RuntimeSkillOwningScope {
        &self.owning_scope
    }

    pub(crate) const fn manifest_revision(&self) -> u64 {
        self.manifest_revision
    }

    pub fn owner_binding(&self) -> &RuntimeSkillOwnerBinding {
        &self.owner_binding
    }

    pub(crate) const fn query_time(&self) -> u64 {
        self.query_time
    }

    pub(crate) fn projection_policy(&self) -> &RuntimeSkillProjectionPolicy {
        &self.projection_policy
    }

    pub(crate) fn evidence_bindings(&self) -> &[RuntimeSkillEvidenceBinding] {
        &self.evidence_bindings
    }

    pub fn validate_for(
        &self,
        owner: &RuntimeSkillOwnerRecord,
        manifest: &RuntimeSkillScopeManifest,
    ) -> RuntimeSkillRecallPlanValidation {
        let expected = build_runtime_skill_recall_plan_boxed(
            owner,
            manifest,
            self.operation_authority_ref.clone(),
            self.query_time,
            self.query.clone(),
            self.applicability_context.clone(),
            self.premise_observations.clone(),
            self.authority.clone(),
            self.budget,
        );
        match expected {
            Ok(expected) if self == expected.as_ref() => validation_from_failures(Vec::new()),
            Ok(expected) => {
                let mut failures = Vec::new();
                if self.owner_binding != expected.owner_binding
                    || self.memory_space_id != expected.memory_space_id
                    || self.owning_scope != expected.owning_scope
                    || self.manifest_revision != expected.manifest_revision
                {
                    failures.push(RuntimeSkillRecallPlanFailure::ExactOwnerMismatch);
                }
                if self.materialized_view_ref != expected.materialized_view_ref {
                    failures.push(RuntimeSkillRecallPlanFailure::MaterializedViewMismatch);
                }
                if self.premise_report != expected.premise_report {
                    failures.push(RuntimeSkillRecallPlanFailure::PremiseReportMismatch);
                }
                if failures.is_empty() {
                    failures.push(RuntimeSkillRecallPlanFailure::ExactOwnerMismatch);
                }
                validation_from_failures(failures)
            }
            Err(_) => {
                validation_from_failures(vec![RuntimeSkillRecallPlanFailure::ExactOwnerMismatch])
            }
        }
    }
}

pub fn build_runtime_skill_projection_material(
    owner: &RuntimeSkillOwnerRecord,
    manifest: &RuntimeSkillScopeManifest,
    plan: &RuntimeSkillRecallPlan,
) -> crate::error::Result<Option<RuntimeSkillProjectionMaterial>> {
    if !plan.validate_for(owner, manifest).accepted {
        return Err(crate::error::Error::config(
            "runtime_skill_projection_material",
            "projection material requires the exact canonical owner, manifest, and recall plan",
        ));
    }
    if !plan.selected() {
        return Ok(None);
    }
    let owner_binding = RuntimeSkillOwnerBinding::from_record(owner)?;
    let content_digest = owner.content_digest.clone();
    let candidate_ref =
        derive_runtime_skill_projection_candidate_ref(plan, &owner_binding, &content_digest)?;
    Ok(Some(RuntimeSkillProjectionMaterial {
        candidate_ref,
        provider_content: owner.procedural_content.clone(),
        content_digest,
        owner_binding,
        materialized_view_ref: plan.materialized_view_ref.clone(),
    }))
}

#[inline(never)]
pub fn runtime_skill_projection_candidate_ref(
    plan: &RuntimeSkillRecallPlan,
) -> crate::error::Result<String> {
    derive_runtime_skill_projection_candidate_ref(
        plan,
        &plan.owner_binding,
        &plan.owner_binding.content_digest,
    )
}

#[inline(never)]
fn validate_recall_plan_inputs(
    owner: &RuntimeSkillOwnerRecord,
    manifest: &RuntimeSkillScopeManifest,
    query_time: u64,
    query: &RuntimeSkillRecallQuery,
    applicability_context: &RuntimeSkillApplicabilityContext,
    budget: RuntimeSkillRecallBudgetAuthority,
) -> crate::error::Result<(usize, RuntimeSkillOwnerBinding)> {
    let materialized_lineage_depth = usize::try_from(owner.owner_revision).map_err(|_| {
        crate::error::Error::config(
            "runtime_skill_recall_plan",
            "owner revision exceeds the host lineage range",
        )
    })?;
    if !owner.validate_contract().accepted
        || !budget.validate_contract()
        || query_time == 0
        || !query.validate_contract()
        || !applicability_context.validate_contract()
        || materialized_lineage_depth == 0
        || materialized_lineage_depth > budget.max_runtime_skill_lineage_depth
        || owner.intrinsic_contract.premises.len() > budget.max_premises_per_skill
        || manifest.owner_count > budget.max_procedural_candidates
        || manifest
            .validate_exact(
                &owner.memory_space_id,
                &owner.owning_scope,
                manifest.owner_bindings.clone(),
                budget.max_retained_runtime_skill_owners_per_scope,
            )
            .is_err()
    {
        return Err(crate::error::Error::config(
            "runtime_skill_recall_plan",
            "owner closure, query, applicability, lineage, or budget authority is invalid",
        ));
    }
    let owner_binding = RuntimeSkillOwnerBinding::from_validated_record(owner);
    if manifest.memory_space_id != owner.memory_space_id
        || manifest.owning_scope != owner.owning_scope
        || manifest
            .owner_bindings
            .iter()
            .filter(|binding| *binding == &owner_binding)
            .count()
            != 1
    {
        return Err(crate::error::Error::config(
            "runtime_skill_recall_plan",
            "manifest does not contain the exact owner binding",
        ));
    }
    Ok((materialized_lineage_depth, owner_binding))
}

#[inline(never)]
fn normalize_and_validate_premise_observations(
    premise_observations: &mut Vec<RuntimeSkillPremiseObservation>,
    authority: &RuntimeSkillRecallAuthority,
    budget: RuntimeSkillRecallBudgetAuthority,
) -> crate::error::Result<()> {
    premise_observations.compact_sort_by_key(RuntimeSkillPremiseObservation::canonical_identity);
    if premise_observations
        .windows(2)
        .any(|pair| pair[0].canonical_identity() == pair[1].canonical_identity())
        || premise_observations.len() > budget.max_premise_evidence_reads
        || !authority.governed_environment_evidence_allowed()
            && premise_observations.iter().any(|observation| {
                matches!(
                    observation,
                    RuntimeSkillPremiseObservation::GovernedEnvironmentEvidence { .. }
                )
            })
        || !authority.task_evidence_allowed()
            && premise_observations.iter().any(|observation| {
                matches!(
                    observation,
                    RuntimeSkillPremiseObservation::TaskEvidence { .. }
                )
            })
    {
        return Err(crate::error::Error::config(
            "runtime_skill_recall_plan",
            "premise observations are duplicate, forbidden, or over budget",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn build_runtime_skill_recall_plan(
    owner: &RuntimeSkillOwnerRecord,
    manifest: &RuntimeSkillScopeManifest,
    operation_authority_ref: RuntimeSkillOperationAuthorityRef,
    query_time: u64,
    query: RuntimeSkillRecallQuery,
    applicability_context: RuntimeSkillApplicabilityContext,
    premise_observations: Vec<RuntimeSkillPremiseObservation>,
    authority: RuntimeSkillRecallAuthority,
    budget: RuntimeSkillRecallBudgetAuthority,
) -> crate::error::Result<RuntimeSkillRecallPlan> {
    Ok(*build_runtime_skill_recall_plan_boxed(
        owner,
        manifest,
        operation_authority_ref,
        query_time,
        query,
        applicability_context,
        premise_observations,
        authority,
        budget,
    )?)
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn build_runtime_skill_recall_plan_boxed(
    owner: &RuntimeSkillOwnerRecord,
    manifest: &RuntimeSkillScopeManifest,
    operation_authority_ref: RuntimeSkillOperationAuthorityRef,
    query_time: u64,
    query: RuntimeSkillRecallQuery,
    applicability_context: RuntimeSkillApplicabilityContext,
    mut premise_observations: Vec<RuntimeSkillPremiseObservation>,
    authority: RuntimeSkillRecallAuthority,
    budget: RuntimeSkillRecallBudgetAuthority,
) -> crate::error::Result<Box<RuntimeSkillRecallPlan>> {
    let (materialized_lineage_depth, owner_binding) = validate_recall_plan_inputs(
        owner,
        manifest,
        query_time,
        &query,
        &applicability_context,
        budget,
    )?;
    normalize_and_validate_premise_observations(&mut premise_observations, &authority, budget)?;

    let premise_report = build_runtime_skill_premise_evaluation_report(
        &owner.intrinsic_contract.premises,
        &premise_observations,
        &owner.owning_scope,
        &authority,
        query_time,
        budget.max_premise_evidence_reads,
    )?;
    let matched = runtime_skill_query_matches(owner, &query);
    let applicability_matches =
        applicability_context.satisfies(&owner.intrinsic_contract.applicability);
    let lifecycle_allows = owner.lifecycle.availability == RuntimeSkillAvailability::Enabled
        && owner.lifecycle.state == RuntimeSkillLifecycleState::Active;
    let privacy_allows = authority.privacy_allows(&owner.owning_scope, owner.privacy_class);
    let projection_allows = owner
        .intrinsic_contract
        .projection_policy
        .model_projection_allowed
        && (!owner
            .intrinsic_contract
            .premises
            .iter()
            .any(|premise| premise.required)
            || owner
                .intrinsic_contract
                .projection_policy
                .require_all_mandatory_premises);

    let mut drop_reasons = Vec::new();
    if !matched {
        drop_reasons.push(RuntimeSkillDeliveryDropReason::QueryUnmatched);
    }
    if !lifecycle_allows {
        drop_reasons.push(RuntimeSkillDeliveryDropReason::LifecycleBlocked);
    }
    if !applicability_matches {
        drop_reasons.push(RuntimeSkillDeliveryDropReason::ApplicabilityBlocked);
    }
    if !authority.procedural_recall_allowed {
        drop_reasons.push(RuntimeSkillDeliveryDropReason::ProfileBlocked);
    }
    if !privacy_allows {
        drop_reasons.push(RuntimeSkillDeliveryDropReason::PrivacyBlocked);
    }
    if premise_report.required_failure_count > 0 {
        drop_reasons.push(RuntimeSkillDeliveryDropReason::RequiredPremiseBlocked);
    }
    if !projection_allows {
        drop_reasons.push(RuntimeSkillDeliveryDropReason::ProjectionBlocked);
    }
    drop_reasons.compact_sort();
    drop_reasons.dedup();

    let materialized_view_ref = derive_runtime_skill_materialized_view_ref(
        &operation_authority_ref,
        manifest,
        &owner_binding,
        query_time,
        &query,
    )?;
    let selected = drop_reasons.is_empty();
    Ok(Box::new(RuntimeSkillRecallPlan {
        schema_version: RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION,
        memory_space_id: owner.memory_space_id.clone(),
        owning_scope: owner.owning_scope.clone(),
        manifest_revision: manifest.revision,
        owner_binding,
        operation_authority_ref,
        materialized_view_ref,
        query_time,
        query,
        applicability_context,
        premise_observations,
        authority,
        budget,
        materialized_lineage_depth,
        projection_policy: owner.intrinsic_contract.projection_policy.clone(),
        evidence_bindings: owner.intrinsic_contract.evidence_bindings.clone(),
        premise_report,
        matched,
        selected,
        drop_reasons,
    }))
}

pub(super) fn validate_intrinsic_contract_fields(
    schema_version: u32,
    applicability: Option<&RuntimeSkillApplicability>,
    triggers: &[RuntimeSkillTrigger],
    constraints: &[RuntimeSkillConstraint],
    premises: &[RuntimeSkillPremiseRequirement],
    evidence_bindings: &[RuntimeSkillEvidenceBinding],
    capability_affinities: &[RuntimeSkillCapabilityAffinity],
) -> Vec<RuntimeSkillRecallPlanFailure> {
    let mut failures = Vec::new();
    if schema_version != RUNTIME_SKILL_GOVERNED_CONTRACT_SCHEMA_VERSION {
        failures.push(RuntimeSkillRecallPlanFailure::SchemaMismatch);
    }
    if applicability.is_some_and(|value| !value.validate_contract()) {
        failures.push(RuntimeSkillRecallPlanFailure::ApplicabilityInvalid);
    }
    if premises.iter().any(|requirement| {
        requirement
            .valid_until
            .is_some_and(|valid_until| valid_until <= requirement.valid_from)
    }) {
        failures.push(RuntimeSkillRecallPlanFailure::PremiseValidityInvalid);
    }
    if triggers
        .iter()
        .any(|value| !is_canonical(&value.canonical_ref))
        || constraints
            .iter()
            .any(|value| !is_canonical(&value.policy_safe_ref))
        || evidence_bindings
            .iter()
            .any(|value| !is_canonical(&value.safe_ref) || !is_sha256_digest(&value.source_digest))
        || premises.iter().any(|requirement| {
            requirement.governed_evidence_refs.iter().any(|evidence| {
                !evidence.is_valid()
                    || evidence.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
            }) || match &requirement.premise {
                RuntimeSkillPremise::RegisteredCapability {
                    capability_id,
                    version_constraint,
                } => {
                    !is_canonical(capability_id)
                        || matches!(
                            (version_constraint.min_inclusive, version_constraint.max_exclusive),
                            (Some(min), Some(max)) if max <= min
                        )
                }
                RuntimeSkillPremise::GovernedEnvironmentEvidence {
                    evidence_revision_ref,
                } => {
                    !evidence_revision_ref.is_valid()
                        || evidence_revision_ref.owner_ref.owner_plane
                            != GovernedMemoryOwnerPlane::EvidenceDocument
                }
                RuntimeSkillPremise::OpaquePresenceAttestation { handle_ref } => {
                    !is_canonical(handle_ref)
                }
                RuntimeSkillPremise::TaskEvidence {
                    source,
                    evidence_kind,
                    safe_ref,
                } => {
                    !task_evidence_source_matches(*source, *evidence_kind)
                        || !is_canonical(safe_ref)
                }
            }
        })
    {
        failures.push(RuntimeSkillRecallPlanFailure::SafeReferenceInvalid);
    }
    let affinities = capability_affinities.iter().collect_btree_set();
    if affinities.len() != capability_affinities.len() {
        failures.push(RuntimeSkillRecallPlanFailure::CapabilityAffinityDuplicate);
    }
    failures
}

pub(super) fn validation_from_failures(
    mut failures: Vec<RuntimeSkillRecallPlanFailure>,
) -> RuntimeSkillRecallPlanValidation {
    failures.compact_sort();
    failures.dedup();
    RuntimeSkillRecallPlanValidation {
        accepted: failures.is_empty(),
        failures,
    }
}

pub(super) fn canonicalize_intrinsic_contract(
    contract: &mut RuntimeSkillIntrinsicContract,
) -> crate::error::Result<()> {
    contract.triggers.compact_sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.canonical_ref.cmp(&right.canonical_ref))
    });
    if contract.triggers.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(crate::error::Error::config(
            "runtime_skill_intrinsic_contract",
            "triggers must be unique",
        ));
    }

    contract.constraints.compact_sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.policy_safe_ref.cmp(&right.policy_safe_ref))
    });
    if contract
        .constraints
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(crate::error::Error::config(
            "runtime_skill_intrinsic_contract",
            "constraints must be unique",
        ));
    }

    let mut premise_keys = contract
        .premises
        .drain(..)
        .map(|premise| {
            crate::compact_runtime::json::to_vec(&premise)
                .map(|key| (key, premise))
                .map_err(|error| {
                    crate::error::Error::config(
                        "runtime_skill_intrinsic_contract",
                        error.to_string(),
                    )
                })
        })
        .collect::<crate::error::Result<Vec<_>>>()?;
    premise_keys.compact_sort_by(|left, right| left.0.cmp(&right.0));
    if premise_keys.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(crate::error::Error::config(
            "runtime_skill_intrinsic_contract",
            "premises must be unique",
        ));
    }
    contract.premises = premise_keys
        .into_iter()
        .map(|(_, premise)| premise)
        .collect();

    contract.failure_modes.compact_sort();
    if contract
        .failure_modes
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(crate::error::Error::config(
            "runtime_skill_intrinsic_contract",
            "failure modes must be unique",
        ));
    }
    contract.evidence_bindings.compact_sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.safe_ref.cmp(&right.safe_ref))
            .then_with(|| left.source_digest.cmp(&right.source_digest))
    });
    if contract
        .evidence_bindings
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(crate::error::Error::config(
            "runtime_skill_intrinsic_contract",
            "evidence bindings must be unique",
        ));
    }
    contract.capability_affinities.compact_sort();
    if contract
        .capability_affinities
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(crate::error::Error::config(
            "runtime_skill_intrinsic_contract",
            "capability affinities must be unique",
        ));
    }
    Ok(())
}

#[inline(never)]
pub(super) fn runtime_skill_scope_bindings_digest(
    revision: u64,
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    bindings: &[RuntimeSkillOwnerBinding],
) -> crate::error::Result<String> {
    let encoded = crate::compact_runtime::json::to_vec(bindings).map_err(|error| {
        crate::error::Error::config("runtime_skill_scope_manifest", error.to_string())
    })?;
    let mut hasher = Sha256::new();
    hash_field(
        &mut hasher,
        RUNTIME_SKILL_SCOPE_BINDINGS_DIGEST_DOMAIN.as_bytes(),
    );
    hash_field(&mut hasher, &revision.to_be_bytes());
    hash_field(&mut hasher, memory_space_id.as_bytes());
    hash_owning_scope(&mut hasher, owning_scope);
    hash_field(&mut hasher, &encoded);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

#[inline(never)]
pub(super) fn derive_runtime_skill_projection_candidate_ref(
    plan: &RuntimeSkillRecallPlan,
    owner_binding: &RuntimeSkillOwnerBinding,
    content_digest: &str,
) -> crate::error::Result<String> {
    if owner_binding != &plan.owner_binding
        || content_digest != plan.owner_binding.content_digest
        || !is_sha256_digest(content_digest)
    {
        return Err(crate::error::Error::config(
            "runtime_skill_projection_candidate_ref",
            "projection candidate must bind the canonical plan and owner content",
        ));
    }
    let encoded_owner_binding =
        crate::compact_runtime::json::to_vec(owner_binding).map_err(|error| {
            crate::error::Error::config("runtime_skill_projection_candidate_ref", error.to_string())
        })?;
    let digest = domain_separated_sha256(
        RUNTIME_SKILL_PROJECTION_CANDIDATE_REF_DOMAIN,
        &[
            plan.operation_authority_ref.value.as_bytes(),
            plan.materialized_view_ref.value.as_bytes(),
            &encoded_owner_binding,
            content_digest.as_bytes(),
        ],
    );
    Ok(format!("runtime_skill_projection_candidate:{digest}"))
}

pub(super) fn validate_physical_scope(
    memory_space_id: &str,
    owning_scope: &RuntimeSkillOwningScope,
    stage: &'static str,
) -> crate::error::Result<()> {
    if !is_canonical(memory_space_id)
        || owning_scope
            .canonical_subject_id()
            .is_some_and(|subject_id| !is_canonical(subject_id))
    {
        return Err(crate::error::Error::config(
            stage,
            "memory space and physical owning scope must be canonical",
        ));
    }
    Ok(())
}

pub(super) fn hash_owning_scope(hasher: &mut Sha256, owning_scope: &RuntimeSkillOwningScope) {
    match owning_scope {
        RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
            hash_field(hasher, b"subject");
            hash_field(hasher, mounted_subject_id.as_bytes());
        }
        RuntimeSkillOwningScope::SharedProgram => hash_field(hasher, b"shared_program"),
    }
}

#[inline(never)]
pub(super) fn domain_separated_sha256(domain: &str, fields: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, domain.as_bytes());
    for field in fields {
        hash_field(&mut hasher, field);
    }
    format!("sha256:{:x}", hasher.finalize())
}

#[inline(never)]
pub(super) fn derive_runtime_skill_materialized_view_ref(
    operation_authority_ref: &RuntimeSkillOperationAuthorityRef,
    manifest: &RuntimeSkillScopeManifest,
    owner_binding: &RuntimeSkillOwnerBinding,
    query_time: u64,
    query: &RuntimeSkillRecallQuery,
) -> crate::error::Result<RuntimeSkillMaterializedViewRef> {
    let encoded = crate::compact_runtime::json::to_vec(&(
        operation_authority_ref,
        manifest,
        owner_binding,
        query_time,
        query,
    ))
    .map_err(|error| {
        crate::error::Error::config("runtime_skill_materialized_view_ref", error.to_string())
    })?;
    let digest = domain_separated_sha256(RUNTIME_SKILL_MATERIALIZED_VIEW_REF_DOMAIN, &[&encoded]);
    RuntimeSkillMaterializedViewRef::try_new(format!("runtime_skill_view:{digest}"))
}

#[inline(never)]
pub(super) fn runtime_skill_query_matches(
    owner: &RuntimeSkillOwnerRecord,
    query: &RuntimeSkillRecallQuery,
) -> bool {
    let mut searchable = canonical_runtime_skill_terms(&format!(
        "{} {} {} {}",
        owner.procedural_content.title,
        owner.procedural_content.topic,
        owner.procedural_content.summary,
        owner.procedural_content.procedure
    ));
    searchable.extend(
        owner
            .intrinsic_contract
            .triggers
            .iter()
            .flat_map(|trigger| canonical_runtime_skill_terms(&trigger.canonical_ref)),
    );
    searchable.compact_sort();
    searchable.dedup();
    query
        .terms
        .iter()
        .any(|term| searchable.binary_search(term).is_ok())
}

pub(super) fn canonical_runtime_skill_terms(text: &str) -> Vec<String> {
    let mut terms = text
        .split(|character: char| !character.is_alphanumeric())
        .filter_map(|term| {
            let normalized = term.to_lowercase();
            (!normalized.is_empty() && normalized.len() <= MAX_RUNTIME_SKILL_QUERY_TERM_BYTES)
                .then_some(normalized)
        })
        .collect::<Vec<_>>();
    terms.compact_sort();
    terms.dedup();
    terms.truncate(MAX_RUNTIME_SKILL_QUERY_TERMS);
    terms
}

pub(super) const fn task_evidence_source_matches(
    source: PremiseTypedSource,
    evidence_kind: RuntimeSkillEvidenceKind,
) -> bool {
    matches!(
        (source, evidence_kind),
        (
            PremiseTypedSource::TaskLearning,
            RuntimeSkillEvidenceKind::TaskLearning
        ) | (
            PremiseTypedSource::TaskRun,
            RuntimeSkillEvidenceKind::TaskRun
        ) | (
            PremiseTypedSource::TaskArtifact,
            RuntimeSkillEvidenceKind::TaskArtifact
        )
    )
}

pub(super) fn is_prefixed_sha256(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(is_lower_hex_sha256)
}

pub(super) fn is_canonical(value: &str) -> bool {
    !value.trim().is_empty() && value == value.trim()
}

pub(super) fn is_runtime_skill_owner_id(value: &str) -> bool {
    value
        .strip_prefix("runtime_skill:sha256:")
        .is_some_and(is_lower_hex_sha256)
}

pub(super) fn is_runtime_skill_projection_candidate_ref(value: &str) -> bool {
    value
        .strip_prefix("runtime_skill_projection_candidate:sha256:")
        .is_some_and(is_lower_hex_sha256)
}

pub(super) fn is_sha256_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(is_lower_hex_sha256)
}

pub(super) fn is_lower_hex_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}
