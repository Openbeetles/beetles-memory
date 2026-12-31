//! Extended governed post-image validators: explicit long-term control authorization,
//! procedural selection authority immutability, tool-experience/skill transitions, and
//! incremental perception graph closure.

use std::collections::BTreeSet;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    LongTermMemoryControlRevision, LongTermTransitionBasis, LONG_TERM_CONTROL_REVISION_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::runtime::perception_store::tx_validator::validate_perception_post_image_in_snapshot;
use crate::runtime::procedural_store::experience::AgentToolExperienceStoreBudget;
use crate::runtime::procedural_store::experience_graph::{
    validate_agent_tool_experience_post_image_in_snapshot,
    validate_runtime_skill_owner_transitions_in_snapshot,
};
use crate::runtime::procedural_store::selection::assert_selection_authority_immutable_in_batch;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{Mutation, StoreEventScope, WriteBatch};

/// Authorizes explicit `LongTermTransitionBasis::ExplicitControl` revisions inside a governed batch.
#[derive(Clone, Debug)]
pub(crate) struct LongTermControlRevisionAuthorizer {
    pub(crate) memory_space_id: String,
    pub(crate) actor_subject_id: String,
    pub(crate) revision_digests: BTreeSet<String>,
}

impl LongTermControlRevisionAuthorizer {
    pub(crate) fn from_mutations(space: &str, actor: &str, mutations: &[Mutation]) -> Result<Self> {
        let mut revision_digests = BTreeSet::new();
        for m in mutations {
            if let Mutation::PutJson {
                namespace, value, ..
            } = m
            {
                if namespace == LONG_TERM_CONTROL_REVISION_NAMESPACE {
                    let rev: LongTermMemoryControlRevision =
                        bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                            Error::config("long_term_control_authority", e.to_string())
                        })?;
                    rev.validate_contract()?;
                    if rev.memory_space_id != space
                        || rev.actor_subject_id.as_deref() != Some(actor)
                        || !matches!(rev.basis, LongTermTransitionBasis::ExplicitControl)
                    {
                        return Err(Error::config_code(
                            "long_term_control_authority",
                            "revision_owner_mismatch",
                        ));
                    }
                    revision_digests.insert(rev.content_digest);
                }
            }
        }
        Ok(Self {
            memory_space_id: space.to_string(),
            actor_subject_id: actor.to_string(),
            revision_digests,
        })
    }

    pub(crate) fn authorizes(&self, revision: &LongTermMemoryControlRevision) -> bool {
        revision.memory_space_id == self.memory_space_id
            && revision.actor_subject_id.as_deref() == Some(self.actor_subject_id.as_str())
            && self.revision_digests.contains(&revision.content_digest)
    }
}

/// Validates explicit long-term control authority, selection authority immutability,
/// procedural experience/skill transitions, and incremental perception closure on a governed batch.
/// Pins row-level CAS preconditions for every consulted row without full-namespace scans.
pub(crate) fn validate_extended_governed_post_image_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    runtime_budget: &RuntimeBudgetReport,
    authorizer: Option<&LongTermControlRevisionAuthorizer>,
) -> Result<()> {
    super::evidence_validators::validate_explicit_long_term_control_authorization(
        snap, batch, authorizer,
    )?;
    validate_extended_governed_post_image_with_intake_in_snapshot(
        snap,
        scope,
        batch,
        runtime_budget,
        None,
    )
}

pub(crate) fn validate_extended_governed_post_image_with_intake_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    runtime_budget: &RuntimeBudgetReport,
    intake_proof: Option<&crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
) -> Result<()> {
    let exp_budget = AgentToolExperienceStoreBudget::from_runtime_budget(runtime_budget);
    assert_selection_authority_immutable_in_batch(batch, false)?;
    validate_agent_tool_experience_post_image_in_snapshot(snap, scope, batch, exp_budget)?;
    validate_runtime_skill_owner_transitions_in_snapshot(snap, &batch.mutations)?;
    super::commit_validators::validate_governed_turn_intakes_in_snapshot(
        snap,
        batch,
        intake_proof,
    )?;
    let max_entries =
        StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget).kv_max_entries;
    validate_perception_post_image_in_snapshot(snap, scope, batch, max_entries)
}
