//! Single-snapshot cascade planner for runtime-skill control edits on feedback-derived skills.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2,
    ProceduralReconciliationTriggerV1, ProceduralRuntimeSkillTransitionV1,
    ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1,
};
use bm_core::skills::{
    runtime_skill_scope_manifest_key, RuntimeSkillCreationRef, RuntimeSkillOwnerBinding,
    RuntimeSkillOwnerRecord, RuntimeSkillOwningScope, RuntimeSkillScopeManifest,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{Mutation, StoreEventScope, StorePhysicalOwningScope, WriteBatch};

use super::control_cascades::{advance_work, parse_with, BoundedSnapshotReader, JsonMap};
use super::feedback_common::{plan_subject_reconciliation_in_snapshot, validate_scope};
use super::{
    encode, merge_preconditions_with_stage, put_json,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
    RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};

const SKILL_STAGE: &str = "procedural_runtime_skill_control";

fn skill_repair() -> Error {
    Error::config(
        SKILL_STAGE,
        "runtime skill change lacks exact causal closure",
    )
}

fn is_derived_skill(record: &RuntimeSkillOwnerRecord) -> bool {
    matches!(
        record.creation_ref,
        RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
    ) || !record
        .lifecycle
        .usage_outcome
        .retained_contributions
        .is_empty()
}

fn runtime_skill_changes(
    before: &JsonMap,
    after: &JsonMap,
) -> Result<Vec<(ProceduralSubjectScopeV1, ProceduralRuntimeSkillTransitionV1)>> {
    let mut keys = BTreeSet::new();
    for (ns, key) in before.keys().chain(after.keys()) {
        if ns == RUNTIME_SKILL_RECORD_NAMESPACE {
            keys.insert((ns.clone(), key.clone()));
        }
    }
    let mut result = Vec::new();
    for key in keys {
        if before.get(&key) == after.get(&key) {
            continue;
        }
        let old: Option<RuntimeSkillOwnerRecord> = before
            .get(&key)
            .map(|v| parse_with(v, skill_repair))
            .transpose()?;
        let new: Option<RuntimeSkillOwnerRecord> = after
            .get(&key)
            .map(|v| parse_with(v, skill_repair))
            .transpose()?;
        if !old.as_ref().is_some_and(is_derived_skill)
            && !new.as_ref().is_some_and(is_derived_skill)
        {
            continue;
        }
        let record = old.as_ref().or(new.as_ref()).ok_or_else(skill_repair)?;
        let RuntimeSkillOwningScope::Subject { mounted_subject_id } = &record.owning_scope else {
            return Err(skill_repair());
        };
        if old.as_ref().zip(new.as_ref()).is_some_and(|(o, n)| {
            o.memory_space_id != n.memory_space_id || o.owning_scope != n.owning_scope
        }) {
            return Err(skill_repair());
        }
        let scope = ProceduralSubjectScopeV1 {
            memory_space_id: record.memory_space_id.clone(),
            mounted_subject_id: mounted_subject_id.clone(),
        };
        let change = ProceduralRuntimeSkillTransitionV1 {
            before: old
                .as_ref()
                .map(RuntimeSkillOwnerBinding::from_record)
                .transpose()?,
            after: new
                .as_ref()
                .map(RuntimeSkillOwnerBinding::from_record)
                .transpose()?,
        };
        if !change.validates_for(&scope) {
            return Err(skill_repair());
        }
        result.push((scope, change));
    }
    Ok(result)
}

fn feedback_owns_runtime_skill_change(
    before: &JsonMap,
    after: &JsonMap,
    change: &ProceduralRuntimeSkillTransitionV1,
    transaction_id: &str,
    operation: Option<&MemoryMutationOperationIdentity>,
) -> Result<bool> {
    let Some(binding) = &change.after else {
        return Ok(false);
    };
    let Some(operation) = operation
        .filter(|op| op.operation_kind() == MemoryMutationOperationKind::ProceduralLearning)
    else {
        return Ok(false);
    };
    let expected = ProceduralAppliedOwnerBindingV1::RuntimeSkill {
        binding: binding.clone(),
    };
    let mut claims = 0usize;
    for (key, value) in after
        .iter()
        .filter(|((ns, _), _)| ns == PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE)
    {
        if before.contains_key(key) {
            continue;
        }
        let ledger: ProceduralFeedbackApplicationLedgerV3 = parse_with(value, skill_repair)?;
        if !ledger.applied_owner_bindings.contains(&expected) {
            continue;
        }
        ledger.validate()?;
        let job_addr = (
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
            ledger.job_id.clone(),
        );
        let old: ProceduralFeedbackJobV2 = parse_with(
            before.get(&job_addr).ok_or_else(skill_repair)?,
            skill_repair,
        )?;
        let new: ProceduralFeedbackJobV2 =
            parse_with(after.get(&job_addr).ok_or_else(skill_repair)?, skill_repair)?;
        old.validate()?;
        new.validate()?;
        let receipt = new.receipt.as_ref().ok_or_else(skill_repair)?.feedback()?;
        if old.status != ProceduralFeedbackJobStatusV1::Leased
            || new.status != ProceduralFeedbackJobStatusV1::Succeeded
            || old.work != new.work
            || old.lease_epoch != new.lease_epoch
            || old.state_revision.checked_add(1) != Some(new.state_revision)
            || old
                .lease_until
                .is_none_or(|until| until <= receipt.completed_at)
            || receipt.transaction_id != transaction_id
            || receipt.mutation_receipt_key != operation.storage_key()
            || ledger.identity != new.feedback_source()?.identity
        {
            return Err(skill_repair());
        }
        claims += 1;
    }
    if claims > 1 {
        return Err(skill_repair());
    }
    Ok(claims == 1)
}

fn proposed_put_json(mutations: &[Mutation], namespace: &str, key: &str) -> Result<Option<Value>> {
    let values: Vec<Value> = mutations
        .iter()
        .filter_map(|mutation| match mutation {
            Mutation::PutJson {
                namespace: ns,
                key: k,
                value,
            } if ns == namespace && k == key => Some(value.clone()),
            _ => None,
        })
        .collect();
    if values.len() > 1 {
        return Err(skill_repair());
    }
    Ok(values.into_iter().next())
}

/// Plans atomic subject reconciliation invalidation when a batch modifies or deletes
/// feedback-derived runtime skills outside an active same-batch feedback application
/// or reconciliation-owned key set.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_runtime_skill_control_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    batch: &mut WriteBatch,
    operation: Option<&MemoryMutationOperationIdentity>,
    reconciliation_owned_keys: &BTreeSet<String>,
    now_secs: u64,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    if !batch.mutations.iter().any(|mutation| {
        matches!(
            mutation,
            Mutation::PutJson { namespace, .. }
                | Mutation::DeleteJson { namespace, .. }
                | Mutation::DeleteJsonIfPresent { namespace, .. }
                if namespace == RUNTIME_SKILL_RECORD_NAMESPACE
        )
    }) {
        return Ok(());
    }
    let expected_preconditions = batch.preconditions.clone();
    let mut reader =
        BoundedSnapshotReader::new(snap, &expected_preconditions, capacity, skill_repair);
    let mut before = JsonMap::new();
    let mut after = JsonMap::new();

    let owning_scope = match &scope.physical_owning_scope {
        StorePhysicalOwningScope::Subject { mounted_subject_id }
            if mounted_subject_id == &scope.subject_id =>
        {
            RuntimeSkillOwningScope::Subject {
                mounted_subject_id: mounted_subject_id.clone(),
            }
        }
        StorePhysicalOwningScope::SharedProgram => RuntimeSkillOwningScope::SharedProgram,
        _ => return Err(skill_repair()),
    };
    let manifest_key = runtime_skill_scope_manifest_key(&scope.memory_space_id, &owning_scope)?;
    let manifest: Option<RuntimeSkillScopeManifest> = reader
        .before(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE, &manifest_key)?
        .as_ref()
        .map(|v| parse_with(v, skill_repair))
        .transpose()?;
    if let Some(manifest) = &manifest {
        manifest.validate_exact(
            &scope.memory_space_id,
            &owning_scope,
            manifest.owner_bindings.clone(),
            capacity.kv_max_entries,
        )?;
    }

    for mutation in &batch.mutations {
        let (namespace, key, value) = match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => (namespace, key, Some(value.clone())),
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => (namespace, key, None),
            _ => continue,
        };
        if namespace != RUNTIME_SKILL_RECORD_NAMESPACE {
            continue;
        }
        let proposed: Option<RuntimeSkillOwnerRecord> = value
            .as_ref()
            .map(|v| parse_with(v, skill_repair))
            .transpose()?;
        if let Some(record) = &proposed {
            let binding = RuntimeSkillOwnerBinding::from_record(record)?;
            if record.memory_space_id != scope.memory_space_id
                || record.owning_scope != owning_scope
                || binding.owner_physical_key != *key
            {
                return Err(skill_repair());
            }
        }
        let expected_binding = manifest.as_ref().and_then(|m| {
            m.owner_bindings
                .iter()
                .find(|binding| binding.owner_physical_key == *key)
        });
        if expected_binding.is_none()
            && proposed
                .as_ref()
                .is_none_or(|record| record.owner_revision != 1)
        {
            return Err(skill_repair());
        }
        let address = (namespace.clone(), key.clone());
        let old = reader.before(namespace, key)?;
        let actual_binding = old
            .as_ref()
            .map(|v| parse_with::<RuntimeSkillOwnerRecord>(v, skill_repair))
            .transpose()?
            .as_ref()
            .map(RuntimeSkillOwnerBinding::from_record)
            .transpose()?;
        if actual_binding.as_ref() != expected_binding {
            return Err(skill_repair());
        }
        if let Some(old_val) = old {
            before.insert(address.clone(), old_val);
        }
        if let Some(new_val) = value {
            after.insert(address, new_val);
        }
    }

    let changed = runtime_skill_changes(&before, &after)?;
    for mutation in &batch.mutations {
        let Mutation::PutJson {
            namespace,
            key,
            value,
        } = mutation
        else {
            continue;
        };
        if namespace != PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE {
            continue;
        }
        let ledger: ProceduralFeedbackApplicationLedgerV3 = parse_with(value, skill_repair)?;
        if !changed.iter().any(|(_, change)| {
            change.after.as_ref().is_some_and(|binding| {
                ledger.applied_owner_bindings.contains(
                    &ProceduralAppliedOwnerBindingV1::RuntimeSkill {
                        binding: binding.clone(),
                    },
                )
            })
        }) {
            continue;
        }
        ledger.validate()?;
        if ledger.job_id != *key
            || ledger.identity.memory_space_id != scope.memory_space_id
            || ledger.identity.mounted_subject_id != scope.subject_id
        {
            return Err(skill_repair());
        }
        let job_value = proposed_put_json(
            &batch.mutations,
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &ledger.job_id,
        )?
        .ok_or_else(skill_repair)?;
        let job: ProceduralFeedbackJobV2 = parse_with(&job_value, skill_repair)?;
        job.validate()?;
        validate_scope(scope, &job, SKILL_STAGE)?;
        if job.job_id != ledger.job_id || job.feedback_source()?.identity != ledger.identity {
            return Err(skill_repair());
        }
        for (ns, k, val) in [
            (
                PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                ledger.job_id.clone(),
                value.clone(),
            ),
            (
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                ledger.job_id.clone(),
                job_value,
            ),
        ] {
            let addr = (ns.to_owned(), k.clone());
            if let Some(old) = reader.before(ns, &k)? {
                before.insert(addr.clone(), old);
            }
            after.insert(addr, val);
        }
    }

    for (subject_scope, _) in &changed {
        if subject_scope.memory_space_id != scope.memory_space_id
            || subject_scope.mounted_subject_id != scope.subject_id
        {
            return Err(skill_repair());
        }
        let root_key = subject_scope.root_key()?;
        let address = (PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(), root_key);
        let old_val = reader
            .before(&address.0, &address.1)?
            .ok_or_else(skill_repair)?;
        before.insert(address.clone(), old_val.clone());
        let proposed =
            proposed_put_json(&batch.mutations, &address.0, &address.1)?.unwrap_or(old_val);
        let root: ProceduralSubjectValidityRootV1 = parse_with(&proposed, skill_repair)?;
        if root.scope != *subject_scope || root.physical_key != address.1 {
            return Err(skill_repair());
        }
        if before.get(&address) != Some(&proposed) {
            let old_root: ProceduralSubjectValidityRootV1 =
                parse_with(before.get(&address).ok_or_else(skill_repair)?, skill_repair)?;
            if old_root.validity_epoch != root.validity_epoch {
                let reference = root.retained_work.last().ok_or_else(skill_repair)?;
                let job_val = proposed_put_json(
                    &batch.mutations,
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &reference.job_id,
                )?
                .ok_or_else(skill_repair)?;
                let job: ProceduralFeedbackJobV2 = parse_with(&job_val, skill_repair)?;
                job.validate()?;
                validate_scope(scope, &job, SKILL_STAGE)?;
                if job.job_id != reference.job_id {
                    return Err(skill_repair());
                }
                let job_addr = (
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_owned(),
                    job.job_id.clone(),
                );
                if let Some(old_job) =
                    reader.before(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &job.job_id)?
                {
                    before.insert(job_addr.clone(), old_job);
                }
                after.insert(job_addr, job_val);
            }
        }
        after.insert(address, proposed);
    }

    let mut groups: BTreeMap<(String, String), Vec<ProceduralRuntimeSkillTransitionV1>> =
        BTreeMap::new();
    for (subject_scope, change) in changed {
        let feedback = feedback_owns_runtime_skill_change(
            &before,
            &after,
            &change,
            &batch.transaction_id,
            operation,
        )?;
        let owner_key = change
            .before
            .as_ref()
            .or(change.after.as_ref())
            .map(|b| b.owner_physical_key.as_str());
        let reconciliation = owner_key.is_some_and(|key| reconciliation_owned_keys.contains(key));
        if feedback && reconciliation {
            return Err(skill_repair());
        }
        if !feedback && !reconciliation {
            groups
                .entry((
                    subject_scope.memory_space_id,
                    subject_scope.mounted_subject_id,
                ))
                .or_default()
                .push(change);
        }
    }
    for group in groups.values_mut() {
        group.compact_sort_by(|left, right| left.owner_ref().cmp(&right.owner_ref()));
    }

    let mut additions = Vec::new();
    for ((memory_space_id, mounted_subject_id), changes) in groups {
        let subject_scope = ProceduralSubjectScopeV1 {
            memory_space_id,
            mounted_subject_id,
        };
        if advance_work(&before, &after, &subject_scope, skill_repair)?.is_some() {
            continue;
        }
        let key = subject_scope.root_key()?;
        let old_root: ProceduralSubjectValidityRootV1 = parse_with(
            before
                .get(&(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.to_owned(),
                    key.clone(),
                ))
                .ok_or_else(skill_repair)?,
            skill_repair,
        )?;
        let trigger = ProceduralReconciliationTriggerV1::RuntimeSkillControl {
            transaction_id: batch.transaction_id.clone(),
            operation: operation.cloned(),
            changes,
        };
        let (root, jobs, dependencies) =
            plan_subject_reconciliation_in_snapshot(snap, &old_root, trigger, now_secs)?;
        additions.push(put_json(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            &key,
            encode(&root, SKILL_STAGE)?,
        ));
        additions.extend(jobs);
        merge_preconditions_with_stage(&mut batch.preconditions, dependencies, SKILL_STAGE)?;
    }
    merge_preconditions_with_stage(
        &mut batch.preconditions,
        reader.observed_preconditions(),
        SKILL_STAGE,
    )?;
    batch.mutations.extend(additions);
    Ok(())
}
