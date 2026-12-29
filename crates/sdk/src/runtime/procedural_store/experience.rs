//! Clean `AgentToolExperience` mutation plans, batch combining, transition precondition checks,
//! post-image verification, and single-receipt commits over `MemoryStorage`.

use std::collections::BTreeSet;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    GovernedOwnerRevisionRef, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, MemoryMutationReceipt, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::skills::{
    AgentToolExperienceHeadBindingV1, AgentToolExperienceHeadStateV3,
    AgentToolExperienceOwnerHeadV3, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRetainedRevisionDigestV3, AgentToolExperienceRevisionMaterialV4,
    AgentToolExperienceScopeManifestV1,
};
use bm_core::{Error, Result};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::storage::backend::{evaluate_existing_idempotency, StorageSnapshot, STORAGE_TX_STAGE};
use crate::storage::types::{
    IdempotencySpec, Mutation, Precondition, StoreEventScope, StorePhysicalOwningScope, WriteBatch,
};

pub(crate) use super::experience_graph::validate_agent_tool_experience_post_image_in_snapshot;
use super::{
    current_unix_secs, decode, digest_serialized, encode, json_exact_or_absent, put_json,
    ProceduralStore, AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AgentToolExperienceStoreBudget {
    pub(crate) max_owners_per_subject: usize,
    pub(crate) max_revisions_per_owner: usize,
    pub(crate) max_evidence_refs_per_owner: usize,
}

impl AgentToolExperienceStoreBudget {
    pub(crate) fn from_runtime_budget(runtime_budget: &RuntimeBudgetReport) -> Self {
        Self {
            max_owners_per_subject: runtime_budget
                .governed_state_budget
                .max_agent_tool_experience_owners_per_subject,
            max_revisions_per_owner: runtime_budget
                .governed_state_budget
                .max_agent_tool_experience_revisions_per_owner,
            max_evidence_refs_per_owner: runtime_budget
                .governed_state_budget
                .max_agent_tool_experience_evidence_refs_per_owner,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(feature = "nonproduction-replay-harness")]
pub struct AgentToolExperienceStoreLimitsV1 {
    pub max_owners_per_subject: usize,
    pub max_revisions_per_owner: usize,
    pub max_evidence_refs_per_owner: usize,
}

#[cfg(feature = "nonproduction-replay-harness")]
impl From<AgentToolExperienceStoreBudget> for AgentToolExperienceStoreLimitsV1 {
    fn from(value: AgentToolExperienceStoreBudget) -> Self {
        Self {
            max_owners_per_subject: value.max_owners_per_subject,
            max_revisions_per_owner: value.max_revisions_per_owner,
            max_evidence_refs_per_owner: value.max_evidence_refs_per_owner,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AgentToolExperienceStoreMutationPlanV1 {
    operation_id: String,
    actor_subject_id: String,
    scope: StoreEventScope,
    previous_head: Option<AgentToolExperienceOwnerHeadV3>,
    previous_manifest: Option<AgentToolExperienceScopeManifestV1>,
    material: AgentToolExperienceRevisionMaterialV4,
    head: AgentToolExperienceOwnerHeadV3,
    manifest: AgentToolExperienceScopeManifestV1,
    committed_at_unix_secs: u64,
}

impl AgentToolExperienceStoreMutationPlanV1 {
    #[allow(clippy::too_many_arguments)]
    pub fn try_new(
        operation_id: impl Into<String>,
        actor_subject_id: impl Into<String>,
        scope: StoreEventScope,
        previous_head: Option<AgentToolExperienceOwnerHeadV3>,
        previous_manifest: Option<AgentToolExperienceScopeManifestV1>,
        material: AgentToolExperienceRevisionMaterialV4,
        head: AgentToolExperienceOwnerHeadV3,
        manifest: AgentToolExperienceScopeManifestV1,
        committed_at_unix_secs: u64,
    ) -> Result<Self> {
        let plan = Self {
            operation_id: operation_id.into(),
            actor_subject_id: actor_subject_id.into(),
            scope,
            previous_head,
            previous_manifest,
            material,
            head,
            manifest,
            committed_at_unix_secs,
        };
        plan.validate_contract(usize::MAX)?;
        Ok(plan)
    }

    pub(crate) fn validate_contract(&self, max_owners: usize) -> Result<()> {
        let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
            mounted_subject_id: self.scope.subject_id.clone(),
        };
        if self.operation_id.trim().is_empty()
            || self.operation_id.trim() != self.operation_id
            || self.actor_subject_id.trim().is_empty()
            || self.actor_subject_id.trim() != self.actor_subject_id
            || self.committed_at_unix_secs == 0
            || self.scope.memory_space_id != self.material.memory_space_id
            || self.scope.subject_id != self.material.owning_scope.mounted_subject_id()
            || self.scope.physical_owning_scope
                != (StorePhysicalOwningScope::Subject {
                    mounted_subject_id: self.scope.subject_id.clone(),
                })
            || self.material.owning_scope != owning_scope
            || self.head.memory_space_id != self.material.memory_space_id
            || self.head.owning_scope != self.material.owning_scope
            || self.head.owner_ref != self.material.owner_ref
            || self.head.current_revision != self.material.owner_revision
            || self.manifest.memory_space_id != self.material.memory_space_id
            || self.manifest.owning_scope != self.material.owning_scope
            || !self.material.validate_contract().accepted
            || !self.head.validate_contract().accepted
            || self.manifest.bindings.is_empty()
        {
            return Err(Error::invalid_input(
                "agent_tool_experience_store_plan",
                "operation, scope, material, head, and manifest must form one canonical subject owner",
            ));
        }

        let current_binding =
            AgentToolExperienceHeadBindingV1::from_head_and_material(&self.head, &self.material)?;
        let expected_manifest_revision = self
            .previous_manifest
            .as_ref()
            .map_or(1, |manifest| manifest.revision.saturating_add(1));
        let mut expected_bindings = self
            .previous_manifest
            .as_ref()
            .map(|manifest| manifest.bindings.clone())
            .unwrap_or_default();
        expected_bindings.retain(|binding| binding.owner_ref != self.head.owner_ref);
        expected_bindings.push(current_binding);
        let expected_manifest = AgentToolExperienceScopeManifestV1::build(
            expected_manifest_revision,
            &self.material.memory_space_id,
            self.material.owning_scope.clone(),
            expected_bindings,
            max_owners,
        )?;
        if expected_manifest != self.manifest {
            return Err(Error::invalid_input(
                "agent_tool_experience_store_plan",
                "scope manifest must exactly replace or add the committed owner head",
            ));
        }

        if self
            .previous_head
            .as_ref()
            .is_some_and(|head| head.state == AgentToolExperienceHeadStateV3::Tombstoned)
        {
            return Err(Error::invalid_input(
                "agent_tool_experience_store_plan",
                "tombstoned experience cannot be recreated",
            ));
        }
        match (&self.previous_head, &self.previous_manifest) {
            (None, None) => {
                if self.material.owner_revision != 1 || self.head.current_revision != 1 {
                    return Err(Error::invalid_input(
                        "agent_tool_experience_store_plan",
                        "a new owner must begin at revision one",
                    ));
                }
            }
            (None, Some(previous_manifest)) => {
                if previous_manifest.memory_space_id != self.material.memory_space_id
                    || previous_manifest.owning_scope != self.material.owning_scope
                    || previous_manifest
                        .bindings
                        .iter()
                        .any(|binding| binding.owner_ref == self.material.owner_ref)
                    || self.material.owner_revision != 1
                {
                    return Err(Error::invalid_input(
                        "agent_tool_experience_store_plan",
                        "new owner insertion conflicts with the previous scope closure",
                    ));
                }
            }
            (Some(_), None) => {
                return Err(Error::invalid_input(
                    "agent_tool_experience_store_plan",
                    "an existing owner requires its previous scope manifest",
                ));
            }
            (Some(previous_head), Some(previous_manifest)) => {
                if !previous_head.validate_contract().accepted
                    || previous_head.memory_space_id != self.material.memory_space_id
                    || previous_head.owning_scope != self.material.owning_scope
                    || previous_head.owner_ref != self.material.owner_ref
                    || previous_manifest.memory_space_id != self.material.memory_space_id
                    || previous_manifest.owning_scope != self.material.owning_scope
                    || self.material.owner_revision
                        != previous_head.current_revision.saturating_add(1)
                    || self.head.retained_revisions.len()
                        != previous_head.retained_revisions.len().saturating_add(1)
                    || !self
                        .head
                        .retained_revisions
                        .starts_with(&previous_head.retained_revisions)
                {
                    return Err(Error::invalid_input(
                        "agent_tool_experience_store_plan",
                        "owner update must append exactly one revision to the previous closure",
                    ));
                }
                let previous_binding = previous_manifest
                    .bindings
                    .iter()
                    .find(|binding| binding.owner_ref == previous_head.owner_ref)
                    .ok_or_else(|| {
                        Error::invalid_input(
                            "agent_tool_experience_store_plan",
                            "previous manifest does not bind the expected owner head",
                        )
                    })?;
                if previous_binding.head_key != previous_head.physical_key
                    || previous_binding.head_digest != previous_head.content_digest
                    || previous_binding.current_revision != previous_head.current_revision
                {
                    return Err(Error::invalid_input(
                        "agent_tool_experience_store_plan",
                        "previous manifest binding differs from the expected owner head",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn intent_digest(&self) -> Result<String> {
        #[derive(Serialize)]
        struct Intent<'a> {
            actor_subject_id: &'a str,
            scope: &'a StoreEventScope,
            previous_head: &'a Option<AgentToolExperienceOwnerHeadV3>,
            previous_manifest: &'a Option<AgentToolExperienceScopeManifestV1>,
            material: &'a AgentToolExperienceRevisionMaterialV4,
            head: &'a AgentToolExperienceOwnerHeadV3,
            manifest: &'a AgentToolExperienceScopeManifestV1,
        }
        let bytes = bm_core::compact_runtime::json::to_vec(&Intent {
            actor_subject_id: &self.actor_subject_id,
            scope: &self.scope,
            previous_head: &self.previous_head,
            previous_manifest: &self.previous_manifest,
            material: &self.material,
            head: &self.head,
            manifest: &self.manifest,
        })
        .map_err(|error| Error::config("agent_tool_experience_intent", error.to_string()))?;
        let mut hasher = Sha256::new();
        hasher.update(b"agent_tool_experience_store_intent_v1");
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
        Ok(format!("sha256:{:x}", hasher.finalize()))
    }

    pub(crate) fn store_parts(
        &self,
        max_owners: usize,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>, GovernedOwnerRevisionRef)> {
        self.validate_contract(max_owners)?;
        let material_value = encode(&self.material, "agent_tool_experience_material")?;
        let head_value = encode(&self.head, "agent_tool_experience_head")?;
        let manifest_value = encode(&self.manifest, "agent_tool_experience_manifest")?;
        let preconditions = vec![
            Precondition::JsonAbsent {
                namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
                key: self.material.physical_key.clone(),
            },
            json_exact_or_absent(
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                &self.head.physical_key,
                self.previous_head.as_ref(),
                "agent_tool_experience_precondition",
            )?,
            json_exact_or_absent(
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                &self.manifest.physical_key,
                self.previous_manifest.as_ref(),
                "agent_tool_experience_precondition",
            )?,
        ];
        let mutations = vec![
            put_json(
                AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                &self.material.physical_key,
                material_value,
            ),
            put_json(
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                &self.head.physical_key,
                head_value,
            ),
            put_json(
                AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
                &self.manifest.physical_key,
                manifest_value,
            ),
        ];
        Ok((mutations, preconditions, self.material.owner_revision_ref()))
    }
}

pub(crate) fn combine_agent_tool_experience_plans(
    plans: &[AgentToolExperienceStoreMutationPlanV1],
    max_owners: usize,
) -> Result<(
    Vec<Mutation>,
    Vec<Precondition>,
    Vec<GovernedOwnerRevisionRef>,
)> {
    let Some(first) = plans.first() else {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    };
    let final_manifest = plans
        .last()
        .expect("non-empty procedural experience plans")
        .manifest
        .clone();
    let mut mutations = Vec::new();
    let mut preconditions = Vec::new();
    let mut owner_revisions = Vec::new();
    for (index, plan) in plans.iter().enumerate() {
        if plan.scope != first.scope
            || plan.operation_id != first.operation_id
            || plan.actor_subject_id != first.actor_subject_id
            || plan.committed_at_unix_secs != first.committed_at_unix_secs
            || (index > 0 && plan.previous_manifest.as_ref() != Some(&plans[index - 1].manifest))
        {
            return Err(Error::invalid_input(
                "agent_tool_experience_store_batch_plan",
                "batched experience plans must form one exact sequential scope manifest",
            ));
        }
        let (plan_mutations, plan_preconditions, owner_revision) = plan.store_parts(max_owners)?;
        mutations.extend(plan_mutations.into_iter().filter(|mutation| {
            !matches!(mutation, Mutation::PutJson { namespace, .. }
                if namespace == AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE)
        }));
        preconditions.extend(plan_preconditions.into_iter().filter(|precondition| {
            !matches!(
                precondition,
                Precondition::JsonAbsent { namespace, .. }
                    | Precondition::JsonExact { namespace, .. }
                    if namespace == AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE
            )
        }));
        owner_revisions.push(owner_revision);
    }
    preconditions.push(json_exact_or_absent(
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        &first.manifest.physical_key,
        first.previous_manifest.as_ref(),
        "agent_tool_experience_precondition",
    )?);
    mutations.push(put_json(
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
        &final_manifest.physical_key,
        encode(&final_manifest, "agent_tool_experience_manifest")?,
    ));
    Ok((mutations, preconditions, owner_revisions))
}

#[derive(Clone, Debug)]
pub enum AgentToolExperienceStoreMutationOutcomeV1 {
    Committed {
        receipt: MemoryMutationReceipt,
        report: crate::storage::error::StoreMutationBatchReport,
    },
    Replayed {
        receipt: MemoryMutationReceipt,
    },
}

impl ProceduralStore {
    pub(crate) fn commit_agent_tool_experience_mutation_with_runtime_budget(
        &self,
        plan: AgentToolExperienceStoreMutationPlanV1,
        runtime_budget: &RuntimeBudgetReport,
    ) -> Result<AgentToolExperienceStoreMutationOutcomeV1> {
        runtime_budget.validate_for_admission(current_unix_secs())?;
        let budget = AgentToolExperienceStoreBudget::from_runtime_budget(runtime_budget);
        plan.validate_contract(budget.max_owners_per_subject)?;
        let identity = MemoryMutationOperationIdentity::new(
            &plan.operation_id,
            &plan.scope.memory_space_id,
            &plan.scope.subject_id,
            &plan.actor_subject_id,
            MemoryMutationOperationKind::ProceduralLearning,
        )?;
        let intent_digest = plan.intent_digest()?;
        let receipt_storage_key = identity.storage_key();
        let tx_id = digest_serialized(
            "agent_tool_experience_tx_v1",
            &(&identity, &intent_digest),
            "agent_tool_experience_commit",
        )?;
        let effect_digest = digest_serialized(
            "agent_tool_experience_effect_v1",
            &(
                &plan.material.content_digest,
                &plan.head.content_digest,
                &plan.manifest.bindings_digest,
            ),
            "agent_tool_experience_commit",
        )?;
        let receipt = MemoryMutationReceipt::new(
            identity,
            intent_digest.clone(),
            effect_digest,
            tx_id.clone(),
            MemoryMutationEffect::Changed,
            3,
            plan.committed_at_unix_secs,
        )?;
        receipt.validate_contract()?;
        receipt.business_result_digest()?;

        let (mutations, preconditions, _) = plan.store_parts(budget.max_owners_per_subject)?;
        let quota = runtime_budget
            .retention_quota_report()
            .mutation_operation_receipts;
        let idem = IdempotencySpec {
            receipt_storage_key: receipt_storage_key.clone(),
            intent_digest,
            receipt: receipt.clone(),
            quota: Some(quota),
            max_receipts: None,
        };
        let mut batch = WriteBatch::new(tx_id.clone()).with_idempotency(idem);
        batch.mutations = mutations;
        batch.preconditions = preconditions;

        let mut event_ids = Vec::with_capacity(4);
        let mut append_ev = |ns: &str, key: &str, value: &Value| -> Result<Mutation> {
            let bytes = bm_core::compact_runtime::json::to_vec(value)
                .map_err(|e| Error::config("agent_tool_experience_commit", e.to_string()))?;
            let hash = format!("sha256:{:x}", Sha256::digest(&bytes));
            let ev_id = crate::runtime::scoped_adapters::next_event_id("ate-write");
            event_ids.push(ev_id.clone());
            Ok(Mutation::AppendEvent(
                crate::storage::types::MemoryStoreEvent::new(
                    ev_id,
                    crate::storage::types::MemoryStoreEventKind::MemoryWrite,
                    plan.scope.clone(),
                    plan.committed_at_unix_secs,
                )
                .with_plane(ns)
                .with_record_key(key)
                .with_content_hash(hash)
                .with_payload("operation", "agent_tool_experience.commit")
                .with_payload("transaction_id", &tx_id),
            ))
        };
        let mut write_events = Vec::with_capacity(4);
        for m in &batch.mutations {
            if let Mutation::PutJson {
                namespace,
                key,
                value,
            } = m
            {
                write_events.push(append_ev(namespace, key, value)?);
            }
        }
        let receipt_value = encode(&receipt, "agent_tool_experience_receipt")?;
        write_events.push(append_ev(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            &receipt_storage_key,
            &receipt_value,
        )?);
        let changed_json = write_events.len();
        batch.mutations.extend(write_events);

        let replayed = self.storage().with_snapshot(|snap| {
            let existing =
                snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_storage_key)?;
            if let Some(existing_receipt) = evaluate_existing_idempotency(
                existing.as_ref(),
                batch.idempotency.as_ref().expect("idempotency spec set"),
            )? {
                return Ok(Some(existing_receipt));
            }
            validate_agent_tool_experience_transition_preconditions(
                &plan.scope,
                &batch.mutations,
                &batch.preconditions,
            )?;
            verify_json_preconditions_in_snapshot(snap, &batch.preconditions)?;
            validate_agent_tool_experience_post_image_in_snapshot(
                snap,
                &plan.scope,
                &batch,
                budget,
            )?;
            Ok(None)
        })?;
        if let Some(existing_receipt) = replayed {
            return Ok(AgentToolExperienceStoreMutationOutcomeV1::Replayed {
                receipt: existing_receipt,
            });
        }

        let commit_report = self.storage().commit(batch)?;
        if let Some(replayed_receipt) = commit_report.replayed_receipt {
            return Ok(AgentToolExperienceStoreMutationOutcomeV1::Replayed {
                receipt: replayed_receipt,
            });
        }
        let applied = commit_report.applied_mutations;
        let report = crate::storage::error::StoreMutationBatchReport::from_commit(
            commit_report,
            applied,
            event_ids.len(),
            changed_json,
            0,
            event_ids,
        );
        Ok(AgentToolExperienceStoreMutationOutcomeV1::Committed { receipt, report })
    }
}

pub(super) fn verify_json_preconditions_in_snapshot(
    snap: &dyn StorageSnapshot,
    preconditions: &[Precondition],
) -> Result<()> {
    for pre in preconditions {
        match pre {
            Precondition::JsonAbsent { namespace, key } => {
                if snap.get_json(namespace, key)?.is_some() {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_json_not_absent",
                    ));
                }
            }
            Precondition::JsonExact {
                namespace,
                key,
                expected,
            } => {
                if snap.get_json(namespace, key)?.as_ref() != Some(expected) {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_json_mismatch",
                    ));
                }
            }
            Precondition::JsonPrefixCount {
                namespace,
                prefix,
                expected_count,
            } => {
                if snap.list_json_prefix(namespace, prefix)?.len() != *expected_count {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_prefix_count_mismatch",
                    ));
                }
            }
            Precondition::BlobAbsent { namespace, key } => {
                if snap.get_blob(namespace, key)?.is_some() {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_blob_not_absent",
                    ));
                }
            }
            Precondition::BlobExactSha256 {
                namespace,
                key,
                expected_sha256,
            } => {
                let actual = snap
                    .get_blob(namespace, key)?
                    .map(|bytes| crate::storage::backend::sha256_bytes(&bytes));
                if actual.as_ref() != Some(expected_sha256) {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "precondition_blob_digest_mismatch",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn find_json_precondition<'a>(
    preconditions: &'a [Precondition],
    namespace: &str,
    key: &str,
) -> Option<&'a Precondition> {
    preconditions.iter().find(|pre| match pre {
        Precondition::JsonAbsent {
            namespace: ns,
            key: k,
        }
        | Precondition::JsonExact {
            namespace: ns,
            key: k,
            ..
        } => ns == namespace && k == key,
        _ => false,
    })
}

fn find_exact_json_precondition<'a>(
    preconditions: &'a [Precondition],
    namespace: &str,
    key: &str,
) -> Option<&'a Value> {
    preconditions.iter().find_map(|pre| match pre {
        Precondition::JsonExact {
            namespace: ns,
            key: k,
            expected,
        } if ns == namespace && k == key => Some(expected),
        _ => None,
    })
}

pub(crate) fn validate_agent_tool_experience_transition_preconditions(
    scope: &StoreEventScope,
    mutations: &[Mutation],
    preconditions: &[Precondition],
) -> Result<()> {
    let stage = "agent_tool_experience_transition";
    let deleted_materials: BTreeSet<&str> = mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::DeleteJson { namespace, key }
                if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE =>
            {
                Some(key.as_str())
            }
            _ => None,
        })
        .collect();
    for mutation in mutations {
        match mutation {
            Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                    || namespace == AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE
                    || namespace == AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE =>
            {
                return Err(Error::config(
                    stage,
                    "experience deletion must be unconditional with exact prior CAS",
                ));
            }
            Mutation::DeleteJson { namespace, key } => {
                if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE {
                    let before = find_exact_json_precondition(preconditions, namespace, key)
                        .ok_or_else(|| {
                            Error::config(
                                stage,
                                "material deletion requires exact prior material CAS",
                            )
                        })?;
                    let before: AgentToolExperienceRevisionMaterialV4 = decode(before, stage)?;
                    if before.physical_key != *key
                        || before.memory_space_id != scope.memory_space_id
                        || before.owning_scope.mounted_subject_id() != scope.subject_id
                    {
                        return Err(Error::config(
                            stage,
                            "material deletion crosses exact operation scope",
                        ));
                    }
                }
                continue;
            }
            Mutation::PutJson {
                namespace,
                key,
                value,
            } if namespace == AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE => {
                let after: AgentToolExperienceOwnerHeadV3 = decode(value, stage)?;
                let before = find_json_precondition(preconditions, namespace, key);
                match before {
                    Some(Precondition::JsonAbsent { .. })
                        if after.current_revision == 1
                            && after.state == AgentToolExperienceHeadStateV3::Active => {}
                    Some(Precondition::JsonExact { expected, .. }) => {
                        let before: AgentToolExperienceOwnerHeadV3 = decode(expected, stage)?;
                        if before.state == AgentToolExperienceHeadStateV3::Tombstoned {
                            return Err(Error::config(
                                stage,
                                "tombstoned owner commitment cannot be rewritten or resurrected",
                            ));
                        }
                        if after.state == AgentToolExperienceHeadStateV3::Tombstoned {
                            let mut materials = Vec::with_capacity(before.retained_revisions.len());
                            for retained in &before.retained_revisions {
                                let mat_val = find_exact_json_precondition(
                                    preconditions,
                                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                                    &retained.material_key,
                                )
                                .ok_or_else(|| {
                                    Error::config(
                                        stage,
                                        "tombstone transition requires exact retained material preconditions",
                                    )
                                })?;
                                if !deleted_materials.contains(retained.material_key.as_str()) {
                                    return Err(Error::config(
                                        stage,
                                        "tombstone transition must atomically delete every retained material",
                                    ));
                                }
                                let material: AgentToolExperienceRevisionMaterialV4 =
                                    decode(mat_val, stage)?;
                                if AgentToolExperienceRetainedRevisionDigestV3::from_material(
                                    &material,
                                )? != *retained
                                {
                                    return Err(Error::config(
                                        stage,
                                        "tombstone material differs from historical owner commitment",
                                    ));
                                }
                                materials.push(material);
                            }
                            if after != before.tombstone_from_materials(&materials)? {
                                return Err(Error::config(
                                    stage,
                                    "terminal head must retain exact historical commitments",
                                ));
                            }
                        } else if before.current_revision.checked_add(1)
                            != Some(after.current_revision)
                            || !after
                                .retained_revisions
                                .starts_with(&before.retained_revisions)
                            || before.owner_ref != after.owner_ref
                            || before.memory_space_id != after.memory_space_id
                            || before.owning_scope != after.owning_scope
                        {
                            return Err(Error::config(
                                stage,
                                "owner advance must preserve the exact prior head history",
                            ));
                        }
                    }
                    _ => {
                        return Err(Error::config(
                            stage,
                            "owner transition requires exact prior head CAS",
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}
