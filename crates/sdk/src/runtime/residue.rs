//! A maintenance call operates through an already authenticated runtime and the
//! same Store engine. Owner discovery yields a CAS plan, never a raw key API.
use super::*;
use crate::erasure::*;
use crate::runtime::recall_store::{
    RUNTIME_SKILL_RECORD_NAMESPACE, RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::MemoryStoreHandle;
use bm_core::memory::{
    authorization::{SubjectAuthorityRoot, SubjectRef},
    subject_working_continuity_key, MemoryMutationBusinessResult, SubjectRelationshipEdge,
    SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};

mod retired;
mod terminal;

const STAGE: &str = "subject_erasure";

fn rejected(reason: &'static str) -> Error {
    Error::config_code(STAGE, reason)
}
fn digest<T: Serialize>(value: &T) -> Result<String> {
    Ok(format!(
        "sha256:{}",
        bm_core::compact_runtime::digest::digest_json_parts_hex(&[&"bm/erase/1", value])
            .map_err(|err| Error::config(STAGE, err.to_string()))?
    ))
}
fn canonical_precondition_json(pre: &Precondition) -> serde_json::Value {
    match pre {
        Precondition::JsonAbsent { namespace, key } => {
            serde_json::json!(["json_absent", namespace, key])
        }
        Precondition::JsonExact {
            namespace,
            key,
            expected,
        } => serde_json::json!(["json_exact", namespace, key, expected]),
        Precondition::JsonPrefixCount {
            namespace,
            prefix,
            expected_count,
        } => serde_json::json!(["json_prefix_count", namespace, prefix, expected_count]),
        Precondition::BlobAbsent { namespace, key } => {
            serde_json::json!(["blob_absent", namespace, key])
        }
        Precondition::BlobExactSha256 {
            namespace,
            key,
            expected_sha256,
        } => serde_json::json!([
            "blob_exact_sha256",
            namespace,
            key,
            expected_sha256.as_slice()
        ]),
    }
}
fn canonical_mutation_json(mutation: &Mutation) -> serde_json::Value {
    match mutation {
        Mutation::PutJson {
            namespace,
            key,
            value,
        } => serde_json::json!(["put_json", namespace, key, value]),
        Mutation::DeleteJson { namespace, key } => {
            serde_json::json!(["delete_json", namespace, key])
        }
        Mutation::DeleteJsonIfPresent { namespace, key } => {
            serde_json::json!(["delete_json_if_present", namespace, key])
        }
        Mutation::PutBlob {
            namespace,
            key,
            bytes,
        } => serde_json::json!([
            "put_blob",
            namespace,
            key,
            bytes.len(),
            crate::storage::backend::sha256_bytes(bytes).as_slice()
        ]),
        Mutation::DeleteBlob { namespace, key } => {
            serde_json::json!(["delete_blob", namespace, key])
        }
        Mutation::DeleteBlobIfPresent { namespace, key } => {
            serde_json::json!(["delete_blob_if_present", namespace, key])
        }
        Mutation::AppendEvent(ev) => serde_json::json!(["append_event", ev.event_id]),
        Mutation::DeleteEventIfPresent { event_id } => {
            serde_json::json!(["delete_event_if_present", event_id])
        }
    }
}
fn canonical_preconditions_json(preconditions: &[Precondition]) -> Vec<serde_json::Value> {
    preconditions
        .iter()
        .map(canonical_precondition_json)
        .collect()
}
fn canonical_mutations_json(mutations: &[Mutation]) -> Vec<serde_json::Value> {
    mutations.iter().map(canonical_mutation_json).collect()
}
fn remove(ns: &str, key: String) -> Mutation {
    Mutation::DeleteJson {
        namespace: ns.into(),
        key,
    }
}
fn merge(plan: &mut MemoryStoreMutationPlan, extra: MemoryStoreMutationPlan) -> Result<()> {
    plan.merge(extra)
}
fn skill_removals(
    store: &StorePlatform,
    space: &str,
    subject: &str,
    limit: usize,
    only: Option<&RuntimeSkillOwnerLocator>,
) -> Result<(u64, u64, MemoryStoreMutationPlan)> {
    let scope = RuntimeSkillOwningScope::Subject {
        mounted_subject_id: subject.to_owned(),
    };
    let snapshot = read_runtime_skill_scope_snapshot(store, space, &scope, limit)?;
    if let Some(locator) = only {
        let record = runtime_skill_record_for_locator(&snapshot, locator, STAGE)?;
        if record.lifecycle.state != RuntimeSkillLifecycleState::Retired {
            return Err(rejected("skill_not_retired"));
        }
    }
    let mut plan = MemoryStoreMutationPlan::default();
    let mut kept = Vec::new();
    for record in &snapshot.records {
        if only.is_some_and(|id| id.owner_id() != record.owner_ref.owner_id) {
            kept.push(RuntimeSkillOwnerBinding::from_record(record)?);
        } else {
            plan.mutations.push(remove(
                RUNTIME_SKILL_RECORD_NAMESPACE,
                record.physical_key.clone(),
            ));
        }
    }
    let removed = plan.mutations.len() as u64;
    let remaining = kept.len() as u64;
    for (key, value) in snapshot.owner_values {
        plan.preconditions.push(json_precondition(
            RUNTIME_SKILL_RECORD_NAMESPACE,
            &key,
            Some(value),
        ));
    }
    let key = snapshot.manifest_key;
    plan.preconditions.push(json_precondition(
        RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
        &key,
        snapshot.manifest_value,
    ));
    if let Some(old) = snapshot.manifest {
        if kept.is_empty() {
            plan.mutations
                .push(remove(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE, key));
        } else {
            let revision = checked_next_persisted_revision(old.revision, STAGE)?;
            let next = RuntimeSkillScopeManifest::build(revision, space, scope, kept, limit)?;
            plan.mutations.push(planned_json_put(
                RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE,
                key.clone(),
                key,
                &next,
                MemoryStoreEventKind::MemoryControl,
            )?);
        }
    }
    Ok((removed, remaining, plan))
}
fn capsule_removals(store: &StorePlatform) -> Result<(u64, MemoryStoreMutationPlan)> {
    let (n, changes) = store.plan_erase_capsules()?;
    let (mutations, preconditions) = changes.into_parts();
    Ok((
        n as u64,
        MemoryStoreMutationPlan {
            mutations,
            preconditions,
        },
    ))
}

struct Operation {
    identity: MemoryMutationOperationIdentity,
    intent: String,
}
impl Operation {
    fn existing(&self, store: &StorePlatform) -> Result<Option<SubjectErasureReport>> {
        store
            .preflight_governed_operation(&self.identity, Some(&self.intent))?
            .map(|receipt| Self::report(receipt, true))
            .transpose()
    }

    fn report(receipt: MemoryMutationReceipt, replayed: bool) -> Result<SubjectErasureReport> {
        let Some(MemoryMutationBusinessResult::Erasure {
            planes,
            erased,
            remaining,
            ..
        }) = &receipt.business_result
        else {
            return Err(rejected("missing_erasure_result"));
        };
        Ok(SubjectErasureReport {
            planes: *planes,
            erased_counts: *erased,
            remaining_counts: *remaining,
            receipt,
            replayed,
        })
    }

    fn plan(
        &self,
        planes: ResidueSelection,
        erased: ResidueCounts,
        remaining: ResidueCounts,
        now: u64,
    ) -> Result<GovernedOperationSpec> {
        let count = erased
            .total()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| rejected("count_overflow"))?;
        let effect = if count == 0 {
            MemoryMutationEffect::Noop
        } else {
            MemoryMutationEffect::Changed
        };
        let mut h = bm_core::compact_runtime::digest::DeterministicSha256::with_domain(
            "memory_mutation_operation_tx_v1",
        );
        h.write_str(&self.identity.storage_key());
        h.write_str(&self.intent);
        h.write_str(self.identity.actor_subject_id());
        Ok(GovernedOperationSpec {
            identity: self.identity.clone(),
            intent_digest: self.intent.clone(),
            effect_plan_digest: None,
            transaction_id: format!("sha256:{}", h.finish_hex64()),
            effect,
            committed_at_unix_secs: now,
            business_result: Some(MemoryMutationBusinessResult::Erasure {
                planes,
                erased,
                remaining,
                soul_result_digest: None,
            }),
            quota: None,
            max_receipts: None,
            changed_count_override: Some(count as u64),
        })
    }
    fn commit(
        &self,
        store: &StorePlatform,
        scope: StoreEventScope,
        plan: MemoryStoreMutationPlan,
        operation: GovernedOperationSpec,
        budget: &RuntimeBudgetReport,
    ) -> Result<SubjectErasureReport> {
        let mut gplan = GovernedMutationPlan::new(operation.transaction_id.clone(), STAGE, scope);
        gplan.preconditions = plan.preconditions;
        gplan.mutations = plan.mutations;
        gplan.timestamp_unix_secs = Some(operation.committed_at_unix_secs);
        gplan.idempotency_operation = Some(operation);
        gplan.runtime_budget = Some(budget.clone());
        let outcome = store.commit_governed_mutation_plan(gplan)?;
        match outcome {
            GovernedCommitOutcome::Committed { receipt, .. } => {
                let receipt = receipt.ok_or_else(|| rejected("missing_erasure_receipt"))?;
                Self::report(receipt, false)
            }
            GovernedCommitOutcome::Replayed { receipt } => Self::report(receipt, true),
        }
    }
}
impl MemoryRuntime {
    fn erasure_store(&self, write: bool) -> Result<&StorePlatform> {
        self.ensure_visible(STAGE, self.capabilities.inspection)?;
        if write {
            self.ensure_visible(STAGE, self.capabilities.subject_erasure)?;
        }
        Ok(&self.config.store_platform)
    }
    fn self_maintenance_scope(&self) -> Result<bm_core::memory::PrivateFactScope> {
        let scope = self.transcript_access_scope()?;
        if scope.mounted() != scope.actor() || scope.relationship().is_some() {
            return Err(rejected("self_maintenance_requires_private_mount"));
        }
        Ok(scope)
    }
    fn active_erasure(
        &self,
        id: &str,
        kind: MemoryMutationOperationKind,
        intent: String,
    ) -> Result<Operation> {
        let scope = self.self_maintenance_scope()?;
        Ok(Operation {
            identity: MemoryMutationOperationIdentity::for_subjects(
                id,
                scope.mounted(),
                scope.actor(),
                kind,
            )?,
            intent,
        })
    }

    pub fn erase_retired_runtime_skill(
        &self,
        locator: &RuntimeSkillOwnerLocator,
        operation_id: &str,
    ) -> Result<SubjectErasureReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let store = self.erasure_store(true)?;
        let operation = self.active_erasure(
            operation_id,
            MemoryMutationOperationKind::RuntimeSkillErase,
            digest(locator)?,
        )?;
        let scope = self.runtime_skill_transaction_scope(locator.owning_scope())?;
        if matches!(
            locator.owning_scope(),
            RuntimeSkillOwningScope::SharedProgram
        ) {
            return Err(rejected("shared_program_not_subject_owned"));
        }
        let budget = self.runtime_budget();
        let now = self.config.clock.now_secs();
        store.with_atomic_write(STAGE, |writer| {
            writer.check_mounted_authority()?;
            if let Some(previous) = operation.existing(&writer)? {
                return Ok(previous);
            }
            let (removed, kept, plan) = skill_removals(
                &writer,
                &scope.memory_space_id,
                &scope.subject_id,
                budget
                    .governed_state_budget
                    .max_retained_runtime_skill_owners_per_scope,
                Some(locator),
            )?;
            let mor = operation.plan(
                ResidueSelection {
                    runtime_skills: true,
                    ..Default::default()
                },
                ResidueCounts {
                    runtime_skills: removed,
                    ..Default::default()
                },
                ResidueCounts {
                    runtime_skills: kept,
                    ..Default::default()
                },
                now,
            )?;
            operation.commit(&writer, scope, plan, mor, &budget)
        })
    }
    pub fn continuity_capsule_set_digest(&self) -> Result<String> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let store = self.erasure_store(false)?;
        self.self_maintenance_scope()?;
        store.with_atomic_write(STAGE, |view| {
            view.check_mounted_authority()?;
            let (_, plan) = capsule_removals(&view)?;
            digest(&canonical_preconditions_json(&plan.preconditions))
        })
    }
    pub fn erase_continuity_capsules(
        &self,
        expected_set_digest: &str,
        operation_id: &str,
    ) -> Result<SubjectErasureReport> {
        let _lease = self.ensure_active_runtime_budget_lease()?;
        let store = self.erasure_store(true)?;
        let operation = self.active_erasure(
            operation_id,
            MemoryMutationOperationKind::ContinuityCapsuleErase,
            digest(&expected_set_digest)?,
        )?;
        let budget = self.runtime_budget();
        let scope = self.memory_write_transaction_scope();
        let now = self.config.clock.now_secs();
        store.with_atomic_write(STAGE, |writer| {
            writer.check_mounted_authority()?;
            if let Some(previous) = operation.existing(&writer)? {
                return Ok(previous);
            }
            let (removed, plan) = capsule_removals(&writer)?;
            if digest(&canonical_preconditions_json(&plan.preconditions))? != expected_set_digest {
                return Err(Error::conflict(STAGE, "capsule_set_changed"));
            }
            let mor = operation.plan(
                ResidueSelection {
                    continuity_capsules: true,
                    ..Default::default()
                },
                ResidueCounts {
                    continuity_capsules: removed,
                    ..Default::default()
                },
                ResidueCounts::default(),
                now,
            )?;
            operation.commit(&writer, scope, plan, mor, &budget)
        })
    }
}
