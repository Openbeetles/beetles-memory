//! Clean `GovernedCommitCoordinator` orchestrating single-snapshot closure appending,
//! post-image validation, single-record idempotency, and atomic `MemoryStorage::commit`.
//!
//! Zero legacy store imports and zero retired audit/certificate/receipt sidecars.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::{MutationOperationReceiptQuota, RuntimeBudgetReport};
use bm_core::memory::{
    GovernedEvidenceDocument, MemoryMutationBusinessResult, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1, SubjectSoulOwnerV1,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, ErrorClass, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::runtime::perception_store::withdrawal::append_perception_soul_source_closure_in_snapshot;
use crate::runtime::procedural_store::control_cascades::plan_transcript_control_in_snapshot;
use crate::runtime::procedural_store::runtime_skill_control::plan_runtime_skill_control_in_snapshot;
use crate::runtime::procedural_store::source_dependents::append_source_dependents_in_snapshot;
use crate::runtime::procedural_store::source_dependents_verify::validate_source_dependents_image_in_snapshot;
use crate::runtime::recall_store::evidence_and_bindings::{
    append_conversation_derived_ref_recall_index_closure, append_recall_owner_scope_binding_closure,
};
use crate::runtime::recall_store::facet_post_image::validate_governed_owner_facet_closure_in_batch;
use crate::runtime::recall_store::graph_facet::validate_graph_manifest_closure_with_repair_in_batch;
use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
};
use crate::runtime::soul_store::withdrawal::{
    append_evidence_withdrawal_in_snapshot, merge_json_preconditions,
};
use crate::runtime::subject_authority_store::{read_root_in_snapshot, subject_authority_key};
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::schema::SUBJECT_AUTHORITY_NAMESPACE;
use crate::storage::types::{
    IdempotencySpec, MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition,
    StoreEventScope, WriteBatch, WriteCommitReport, WritePrivilege,
};

use super::commit_validators::{
    append_control_plane_scope_manifest_closure_in_snapshot,
    append_governed_write_events_for_mutations, validate_compaction_checkpoint_guard,
    validate_continuity_capsule_collection_in_batch, validate_control_audit_closure_in_batch,
};
use super::evidence_validators::{
    validate_evidence_effect_address_closure_in_batch,
    validate_evidence_lifecycle_closure_in_batch, verify_preconditions_in_snapshot,
};
use super::extended_validators::{
    validate_extended_governed_post_image_with_intake_in_snapshot,
    LongTermControlRevisionAuthorizer,
};
use super::{current_unix_secs, next_event_id, stable_hash_bytes_hex, ScopedStoragePlatform};

const COMMIT_STAGE: &str = "governed_commit_coordinator";

/// Single-record idempotency specification for a governed commit operation.
#[derive(Clone, Debug)]
pub(crate) struct GovernedOperationSpec {
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) intent_digest: String,
    pub(crate) effect_plan_digest: Option<String>,
    pub(crate) transaction_id: String,
    pub(crate) effect: MemoryMutationEffect,
    pub(crate) committed_at_unix_secs: u64,
    pub(crate) business_result: Option<MemoryMutationBusinessResult>,
    pub(crate) quota: Option<MutationOperationReceiptQuota>,
    pub(crate) max_receipts: Option<usize>,
    pub(crate) changed_count_override: Option<u64>,
}

/// Complete governed mutation plan submitted to [`ScopedStoragePlatform::commit_governed_mutation_plan`].
#[derive(Clone, Debug)]
pub(crate) struct GovernedMutationPlan {
    pub(crate) transaction_id: String,
    pub(crate) operation: String,
    pub(crate) scope: StoreEventScope,
    pub(crate) preconditions: Vec<Precondition>,
    pub(crate) mutations: Vec<Mutation>,
    pub(crate) privilege: WritePrivilege,
    pub(crate) idempotency_operation: Option<GovernedOperationSpec>,
    pub(crate) runtime_budget: Option<RuntimeBudgetReport>,
    pub(crate) timestamp_unix_secs: Option<u64>,
    pub(crate) reconciliation_owned_skill_keys: BTreeSet<String>,
    pub(crate) long_term_control_authority: Option<LongTermControlRevisionAuthorizer>,
    pub(crate) graph_repair_authorized: bool,
    pub(super) method_transaction_authorized: bool,
    pub(crate) intake_proof:
        Option<crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
}

impl GovernedMutationPlan {
    pub(crate) fn new(
        transaction_id: impl Into<String>,
        operation: impl Into<String>,
        scope: StoreEventScope,
    ) -> Self {
        Self {
            transaction_id: transaction_id.into(),
            operation: operation.into(),
            scope,
            preconditions: Vec::new(),
            mutations: Vec::new(),
            privilege: WritePrivilege::Standard,
            idempotency_operation: None,
            runtime_budget: None,
            timestamp_unix_secs: None,
            reconciliation_owned_skill_keys: BTreeSet::new(),
            long_term_control_authority: None,
            graph_repair_authorized: false,
            method_transaction_authorized: false,
            intake_proof: None,
        }
    }

    pub(crate) fn with_graph_repair_authorized(mut self, authorized: bool) -> Self {
        self.graph_repair_authorized = authorized;
        self
    }

    pub(crate) fn with_intake_proof(
        mut self,
        proof: crate::runtime::procedural_store::selection::ProceduralIntakeProof,
    ) -> Self {
        self.intake_proof = Some(proof);
        self
    }
}

/// Result of a governed commit distinguishing fresh commits from exact idempotent replays.
#[derive(Clone, Debug)]
pub(crate) enum GovernedCommitOutcome {
    Committed {
        receipt: Option<MemoryMutationReceipt>,
        report: WriteCommitReport,
        batch_report: crate::storage::error::StoreMutationBatchReport,
    },
    Replayed {
        receipt: MemoryMutationReceipt,
    },
}

fn check_duplicate_caller_addresses(mutations: &[Mutation]) -> Result<()> {
    let mut json_keys = BTreeSet::new();
    let mut blob_keys = BTreeSet::new();
    for m in mutations {
        match m {
            Mutation::PutJson { namespace, key, .. }
            | Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                if !json_keys.insert((namespace.as_str(), key.as_str())) {
                    return Err(Error::invalid_input(
                        COMMIT_STAGE,
                        format!("duplicate json mutation address ({namespace}, {key})"),
                    ));
                }
            }
            Mutation::PutBlob { namespace, key, .. }
            | Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key } => {
                if !blob_keys.insert((namespace.as_str(), key.as_str())) {
                    return Err(Error::invalid_input(
                        COMMIT_STAGE,
                        format!("duplicate blob mutation address ({namespace}, {key})"),
                    ));
                }
            }
            Mutation::AppendEvent(_) | Mutation::DeleteEventIfPresent { .. } => {}
        }
    }
    Ok(())
}

fn compute_effect_plan_digest(batch: &WriteBatch) -> Result<String> {
    let mut summary: Vec<(&str, &str, &str, Option<Value>)> = Vec::new();
    for m in &batch.mutations {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => summary.push((
                "put_json",
                namespace.as_str(),
                key.as_str(),
                Some(value.clone()),
            )),
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                summary.push(("del_json", namespace.as_str(), key.as_str(), None))
            }
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } => summary.push((
                "put_blob",
                namespace.as_str(),
                key.as_str(),
                Some(Value::String(stable_hash_bytes_hex(bytes))),
            )),
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key } => {
                summary.push(("del_blob", namespace.as_str(), key.as_str(), None))
            }
            Mutation::AppendEvent(_) | Mutation::DeleteEventIfPresent { .. } => {}
        }
    }
    let bytes = bm_core::compact_runtime::json::to_vec(&summary)
        .map_err(|e| Error::config(COMMIT_STAGE, e.to_string()))?;
    Ok(format!("sha256:{:x}", Sha256::digest(&bytes)))
}

fn count_state_mutations(mutations: &[Mutation]) -> usize {
    mutations
        .iter()
        .filter(|m| !matches!(m, Mutation::AppendEvent(_)))
        .count()
}

impl ScopedStoragePlatform {
    /// Checks whether a governed operation receipt is already committed in
    /// `MEMORY_MUTATION_RECEIPT_NAMESPACE`, returning `Ok(Some(receipt))` on exact replay,
    /// `Ok(None)` if absent, or `ErrorClass::Conflict` on mismatched `intent_digest`.
    pub(crate) fn preflight_governed_operation(
        &self,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: Option<&str>,
    ) -> Result<Option<MemoryMutationReceipt>> {
        identity.validate_contract()?;
        let key = identity.storage_key();
        let Some(raw) = self
            .storage
            .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        let receipt: MemoryMutationReceipt = bm_core::compact_runtime::json::from_value(raw)
            .map_err(|error| Error::config("memory_mutation_receipt_read", error.to_string()))?;
        receipt
            .classify_replay(identity, intent_digest.unwrap_or(&receipt.intent_digest))
            .map_err(|error| {
                if error.class() == Some(ErrorClass::Conflict) {
                    error
                } else {
                    Error::config(
                        "memory_write_transaction_repair_required",
                        format!("invalid durable mutation receipt: {error}"),
                    )
                }
            })?;
        if matches!(
            identity.operation_kind(),
            MemoryMutationOperationKind::VisualMemoryWithdrawal
                | MemoryMutationOperationKind::RetiredSubjectResidueErase
        ) {
            use crate::runtime::soul_store::keys::{
                validate_composite_result, SubjectSoulDurableOperationResultV1,
                SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
            };
            let soul_result = self
                .storage
                .get_json(SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, &key)?
                .map(|val| {
                    bm_core::compact_runtime::json::from_value::<
                            SubjectSoulDurableOperationResultV1,
                        >(val)
                        .map_err(|_| {
                            Error::config_code(
                                "memory_write_transaction_repair_required",
                                "invalid_composite_owner_result",
                            )
                        })
                })
                .transpose()?;
            validate_composite_result(&receipt, soul_result.as_ref())?;
        }
        Ok(Some(receipt))
    }

    fn append_governed_evidence_soul_withdrawal_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
        scope: &StoreEventScope,
        operation: Option<&GovernedOperationSpec>,
        timestamp_unix_secs: u64,
        batch: &mut WriteBatch,
    ) -> Result<()> {
        let mut changed: BTreeMap<&str, Option<&Value>> = BTreeMap::new();
        for m in &batch.mutations {
            match m {
                Mutation::PutJson {
                    namespace,
                    key,
                    value,
                } if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
                    changed.insert(key.as_str(), Some(value));
                }
                Mutation::DeleteJson { namespace, key }
                | Mutation::DeleteJsonIfPresent { namespace, key }
                    if namespace == GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE =>
                {
                    changed.insert(key.as_str(), None);
                }
                _ => {}
            }
        }
        if changed.is_empty() {
            return Ok(());
        }

        let mut cognitive_incarnation: Option<u64> = None;
        for (&key, &after) in &changed {
            let Some(expected) = snap.get_json(GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE, key)? else {
                continue;
            };
            if after == Some(&expected) {
                continue;
            }
            let doc: GovernedEvidenceDocument =
                bm_core::compact_runtime::json::from_value_ref(&expected)
                    .map_err(|e| Error::config("subject_soul_source_withdrawal", e.to_string()))?;
            if !doc.permits_subject_cognition() {
                continue;
            }
            if cognitive_incarnation
                .replace(doc.owner_incarnation)
                .is_some_and(|prev| prev != doc.owner_incarnation)
            {
                return Err(Error::config(
                    "subject_soul_source_withdrawal",
                    "evidence owners have different incarnations",
                ));
            }
        }
        let Some(incarnation) = cognitive_incarnation else {
            return Ok(());
        };

        // Fence SubjectAuthorityRoot in batch.preconditions before reading or branching on
        // soul_id so a concurrent SubjectAuthority update binding a new Soul cannot race past.
        let auth_key = subject_authority_key(&scope.memory_space_id)?;
        let auth_fence = match snap.get_json(SUBJECT_AUTHORITY_NAMESPACE, &auth_key)? {
            Some(expected) => Precondition::JsonExact {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: auth_key,
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: SUBJECT_AUTHORITY_NAMESPACE.to_string(),
                key: auth_key,
            },
        };
        merge_json_preconditions(&mut batch.preconditions, [auth_fence])?;

        let authority = match read_root_in_snapshot(snap, &scope.memory_space_id)? {
            Some(stored) => stored,
            None => self
                .subject_authority()
                .map(|mounted| (**mounted).clone())
                .ok_or_else(|| {
                    Error::config(
                        "subject_soul_source_withdrawal",
                        "subject authority root is required to withdraw cognitive evidence",
                    )
                })?,
        };
        let registry = &authority.registry;
        let identity = registry.instance_by_owner_component(&scope.subject_id, incarnation)?;
        let soul_id = if registry.retired_through(&identity.subject_id) >= incarnation {
            registry.retired_soul_id(&identity)?
        } else {
            registry
                .subject(&identity.subject_id)
                .and_then(|s| s.soul_binding.as_ref())
                .map(|b| b.soul_id.as_str())
        };
        let Some(soul_id) = soul_id else {
            return Ok(());
        };
        let owner = SubjectSoulOwnerV1 {
            memory_space_id: scope.memory_space_id.clone(),
            subject_id: scope.subject_id.clone(),
            soul_id: soul_id.to_owned(),
        };

        // Terminal RetiredSubjectResidueErase already writes Deleted Soul head atomically.
        if let Some(op) = operation.filter(|op| {
            op.identity.operation_kind() == MemoryMutationOperationKind::RetiredSubjectResidueErase
                && batch.privilege.allows_soul_protected()
        }) {
            let head_key =
                subject_soul_scope_key(&owner.memory_space_id, &owner.subject_id, &owner.soul_id)?;
            let post_val = batch
                .mutations
                .iter()
                .find_map(|m| match m {
                    Mutation::PutJson {
                        namespace,
                        key,
                        value,
                    } if namespace == SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE && key == &head_key => {
                        Some(value)
                    }
                    _ => None,
                })
                .ok_or_else(|| {
                    Error::config(
                        "subject_soul_source_withdrawal",
                        "terminal residue erase lacks Deleted Soul head mutation",
                    )
                })?;
            let post: SubjectSoulLifecycleHeadV1 =
                bm_core::compact_runtime::json::from_value_ref(post_val)
                    .map_err(|e| Error::config("subject_soul_source_withdrawal", e.to_string()))?;
            if op.identity.mounted_subject_id() != owner.subject_id
                || op.identity.mounted_incarnation() != incarnation
                || post.state != SubjectSoulLifecycleStateV1::Deleted
                || post.soul_id != owner.soul_id
            {
                return Err(Error::config(
                    "subject_soul_source_withdrawal",
                    "terminal plan does not cover evidence dependencies",
                ));
            }
            return Ok(());
        }

        let op_id = operation
            .map(|op| {
                format!(
                    "soul-evidence-withdrawal:{}",
                    op.identity.operation_id_digest()
                )
            })
            .unwrap_or_else(|| format!("soul-evidence-withdrawal:{}", batch.transaction_id));
        append_evidence_withdrawal_in_snapshot(
            &self.storage,
            snap,
            &owner,
            op_id,
            scope.subject_id.clone(),
            batch,
            timestamp_unix_secs,
        )?;
        Ok(())
    }

    /// Executes a governed memory transaction over `MemoryStorage`:
    /// 1. Validates runtime budget freshness & idempotency contract/preflight.
    /// 2. Inside ONE consistent `StorageSnapshot`, appends all cross-domain closures
    /// Commits a governed graph-repair mutation plan (`graph_repair_authorized = true`),
    /// permitting `allow_missing_before_owners` in `validate_memory_graph_post_image`.
    pub(crate) fn commit_governed_graph_repair_plan(
        &self,
        mut plan: GovernedMutationPlan,
    ) -> Result<GovernedCommitOutcome> {
        plan.graph_repair_authorized = true;
        self.commit_governed_mutation_plan(plan)
    }

    pub(crate) fn commit_governed_mutation_plan(
        &self,
        plan: GovernedMutationPlan,
    ) -> Result<GovernedCommitOutcome> {
        if plan.transaction_id.trim().is_empty() {
            return Err(Error::config(
                "memory_write_transaction_preflight_failed",
                "transaction_id is required",
            ));
        }
        if plan.operation.trim().is_empty() {
            return Err(Error::config(
                "memory_write_transaction_preflight_failed",
                "operation is required",
            ));
        }
        let now = current_unix_secs().max(1);
        let runtime_budget = match &plan.runtime_budget {
            Some(pinned) => pinned.clone(),
            None => self.runtime_budget_authority().current_report(now),
        };
        if runtime_budget.resource_snapshot.stale
            || runtime_budget.resource_snapshot.is_expired(now)
        {
            return Err(Error::config(
                "memory_write_transaction_resource_admission",
                "store transaction requires a fresh runtime budget report",
            ));
        }
        let operation_capacity =
            StoreCapacityBudget::from_runtime_budget(runtime_budget.store_budget);

        if let Some(op) = &plan.idempotency_operation {
            op.identity.validate_contract()?;
            if plan.scope.memory_space_id != op.identity.memory_space_id()
                || plan.scope.subject_id != op.identity.mounted_subject_id()
                || plan.transaction_id != op.transaction_id
            {
                return Err(Error::invalid_input(
                    "memory_mutation_operation_scope",
                    "operation identity or transaction id differs from the governed batch scope",
                ));
            }
            if let Some(receipt) =
                self.preflight_governed_operation(&op.identity, Some(&op.intent_digest))?
            {
                return Ok(GovernedCommitOutcome::Replayed { receipt });
            }
        }

        let timestamp = plan
            .timestamp_unix_secs
            .or_else(|| {
                plan.idempotency_operation
                    .as_ref()
                    .map(|op| op.committed_at_unix_secs)
            })
            .unwrap_or(now)
            .max(1);

        check_duplicate_caller_addresses(&plan.mutations)?;
        super::evidence_validators::validate_caller_method_transaction_authority(
            &plan.mutations,
            plan.idempotency_operation.is_some() || plan.method_transaction_authorized,
        )?;

        let (
            batch,
            planned_receipt,
            event_ids,
            learning_work_enqueued,
            mutation_count,
            changed_json,
            changed_blobs,
        ) = self.storage.with_snapshot(|snap| {
            let mut batch =
                WriteBatch::new(plan.transaction_id.clone()).with_privilege(plan.privilege);
            batch.preconditions = plan.preconditions.clone();
            batch.mutations = plan.mutations.clone();
            verify_preconditions_in_snapshot(snap, &batch.preconditions)?;

            // 1. Cross-domain closure pipeline inside ONE consistent snapshot.
            let _bound_aux = append_conversation_derived_ref_recall_index_closure(
                snap,
                &plan.scope.memory_space_id,
                &plan.scope.subject_id,
                &plan.scope.channel,
                plan.scope.conversation_id.as_deref(),
                timestamp,
                &mut batch,
            )?;
            append_recall_owner_scope_binding_closure(
                snap,
                &plan.scope.memory_space_id,
                &plan.scope.subject_id,
                &mut batch,
            )?;
            append_control_plane_scope_manifest_closure_in_snapshot(
                snap,
                operation_capacity,
                &plan.scope,
                &mut batch,
            )?;
            validate_evidence_effect_address_closure_in_batch(snap, &plan.scope, &mut batch)?;
            self.append_governed_evidence_soul_withdrawal_in_snapshot(
                snap,
                &plan.scope,
                plan.idempotency_operation.as_ref(),
                timestamp,
                &mut batch,
            )?;
            append_perception_soul_source_closure_in_snapshot(
                snap,
                &mut batch.mutations,
                &mut batch.preconditions,
            )?;
            let op_identity = plan.idempotency_operation.as_ref().map(|op| &op.identity);
            append_source_dependents_in_snapshot(
                snap,
                &plan.scope,
                &mut batch,
                op_identity,
                timestamp,
                operation_capacity,
            )?;
            plan_transcript_control_in_snapshot(
                snap,
                &plan.scope,
                &mut batch,
                op_identity,
                timestamp,
                operation_capacity,
            )?;
            plan_runtime_skill_control_in_snapshot(
                snap,
                &plan.scope,
                &mut batch,
                op_identity,
                &plan.reconciliation_owned_skill_keys,
                timestamp,
                operation_capacity,
            )?;

            // 2. Single-record idempotency receipt construction (before post-image verification
            //    so procedural source_dependents verifier can inspect the planned receipt!).
            let planned_receipt = if let Some(op) = &plan.idempotency_operation {
                let effect_plan_digest = match &op.effect_plan_digest {
                    Some(d) => d.clone(),
                    None => compute_effect_plan_digest(&batch)?,
                };
                let changed_count = match op.changed_count_override {
                    Some(v) => usize::try_from(v)
                        .map_err(|_| Error::config_code(COMMIT_STAGE, "changed_count_overflow"))?,
                    None => count_state_mutations(&batch.mutations),
                };
                let mut receipt = MemoryMutationReceipt::new(
                    op.identity.clone(),
                    op.intent_digest.clone(),
                    effect_plan_digest,
                    op.transaction_id.clone(),
                    op.effect,
                    changed_count,
                    op.committed_at_unix_secs,
                )?;
                receipt.business_result = op.business_result.clone();
                receipt.validate_contract()?;
                receipt.business_result_digest()?;
                batch.idempotency = Some(IdempotencySpec {
                    receipt_storage_key: op.identity.storage_key(),
                    intent_digest: op.intent_digest.clone(),
                    receipt: receipt.clone(),
                    quota: op.quota.clone(),
                    max_receipts: op.max_receipts,
                });
                Some(receipt)
            } else {
                None
            };

            // 3. Post-image validators over the SAME snapshot.
            validate_compaction_checkpoint_guard(&batch, plan.idempotency_operation.as_ref())?;
            validate_control_audit_closure_in_batch(snap, &plan.scope, &batch)?;
            validate_evidence_lifecycle_closure_in_batch(
                &plan.operation,
                &plan.transaction_id,
                &batch,
            )?;
            validate_governed_owner_facet_closure_in_batch(
                snap,
                &plan.scope.memory_space_id,
                &plan.scope.subject_id,
                &batch,
            )?;
            validate_graph_manifest_closure_with_repair_in_batch(
                snap,
                &plan.scope.memory_space_id,
                &mut batch,
                plan.graph_repair_authorized,
            )?;
            validate_source_dependents_image_in_snapshot(
                snap,
                &batch.mutations,
                batch.idempotency.as_ref(),
            )?;
            validate_continuity_capsule_collection_in_batch(snap, &batch)?;
            validate_extended_governed_post_image_with_intake_in_snapshot(
                snap,
                &plan.scope,
                &mut batch,
                &runtime_budget,
                plan.long_term_control_authority.as_ref(),
                plan.intake_proof.as_ref(),
            )?;

            // 4. Canonical write events (skipping derived CTQ namespaces; adding receipt event).
            append_governed_write_events_for_mutations(
                snap,
                &plan.scope,
                &plan.operation,
                &plan.transaction_id,
                timestamp,
                &mut batch,
            )?;
            if let Some(receipt) = &planned_receipt {
                let receipt_val = bm_core::compact_runtime::json::to_value(receipt)
                    .map_err(|e| Error::config(COMMIT_STAGE, e.to_string()))?;
                let receipt_ev = MemoryStoreEvent::new(
                    next_event_id("gov-receipt"),
                    MemoryStoreEventKind::MemoryControl,
                    plan.scope.clone(),
                    timestamp,
                )
                .with_plane(MEMORY_MUTATION_RECEIPT_NAMESPACE)
                .with_record_key(receipt.identity.storage_key())
                .with_content_hash(super::stable_hash_json(&receipt_val)?)
                .with_payload("operation", plan.operation.as_str())
                .with_payload("transaction_id", plan.transaction_id.as_str())
                .with_payload(
                    "mutation_operation_kind",
                    receipt.identity.operation_kind().canonical_key(),
                );
                batch.mutations.push(Mutation::AppendEvent(receipt_ev));
            }
            let event_ids: Vec<String> = batch
                .mutations
                .iter()
                .filter_map(|m| match m {
                    Mutation::AppendEvent(ev) => Some(ev.event_id.clone()),
                    _ => None,
                })
                .collect();
            let learning_work_enqueued = batch.mutations.iter().any(|m| {
                matches!(
                    m,
                    Mutation::PutJson { namespace, .. }
                        if namespace == "post_turn_governance_jobs"
                            || namespace == "procedural_feedback_jobs"
                )
            });
            let mutation_count = batch.mutations.len();
            let mut changed_json = 0usize;
            let mut changed_blobs = 0usize;
            for m in &batch.mutations {
                match m {
                    Mutation::PutJson { .. }
                    | Mutation::DeleteJson { .. }
                    | Mutation::DeleteJsonIfPresent { .. } => {
                        changed_json = changed_json.saturating_add(1);
                    }
                    Mutation::PutBlob { .. }
                    | Mutation::DeleteBlob { .. }
                    | Mutation::DeleteBlobIfPresent { .. } => {
                        changed_blobs = changed_blobs.saturating_add(1);
                    }
                    Mutation::AppendEvent(_) | Mutation::DeleteEventIfPresent { .. } => {}
                }
            }
            Ok((
                batch,
                planned_receipt,
                event_ids,
                learning_work_enqueued,
                mutation_count,
                changed_json,
                changed_blobs,
            ))
        })?;

        match self.storage.commit(batch) {
            Ok(report) => {
                if let Some(replayed) = report.replayed_receipt {
                    Ok(GovernedCommitOutcome::Replayed { receipt: replayed })
                } else {
                    let batch_report = crate::storage::error::StoreMutationBatchReport {
                        transaction_id: plan.transaction_id,
                        admitted: true,
                        committed: true,
                        mutations: mutation_count,
                        events: event_ids.len(),
                        changed_json,
                        changed_blobs,
                        learning_work_enqueued,
                        budget_report: report.budget.clone(),
                        event_ids,
                    };
                    Ok(GovernedCommitOutcome::Committed {
                        receipt: planned_receipt,
                        report,
                        batch_report,
                    })
                }
            }
            Err(err) if err.class() == Some(ErrorClass::Conflict) => {
                if let Some(op) = &plan.idempotency_operation {
                    if let Some(receipt) =
                        self.preflight_governed_operation(&op.identity, Some(&op.intent_digest))?
                    {
                        return Ok(GovernedCommitOutcome::Replayed { receipt });
                    }
                }
                if err.stage() == "storage_transaction" {
                    return Err(Error::conflict(
                        "memory_write_transaction_precondition_failed",
                        err.to_string(),
                    ));
                }
                Err(err)
            }
            Err(err) => Err(err),
        }
    }
}
