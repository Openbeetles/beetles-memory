//! Atomic paged subject reconciliation commits and response-loss replay over
//! `MemoryStorage` using single `MemoryMutationReceipt` proofs.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    MemoryMutationEffect, MemoryMutationReceipt, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralLearningReceiptV1,
    ProceduralLearningWorkV1, ProceduralReconciliationCheckpointV1,
    ProceduralReconciliationCursorV1, ProceduralReconciliationPageAuthorityV1,
    ProceduralReconciliationReceiptV1, MAX_PROCEDURAL_SUBJECT_SCOPES,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::skills::{RuntimeSkillOwnerBinding, RuntimeSkillOwnerRecord};
use bm_core::{Error, Result};

use crate::runtime::governance_store::digest::hash_mutations_and_preconditions;
use crate::runtime::recall_store::procedural_receipts::{
    validate_reconciliation_checkpoint_commitment,
    validate_reconciliation_completion_single_receipt,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::budget_error;
use crate::storage::types::{IdempotencySpec, Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::control_cascades::plan_runtime_skill_control_in_snapshot;
use super::experience::verify_json_preconditions_in_snapshot;
use super::feedback_common::{
    checked_increment, read_job_in_snapshot, read_required_subject_root_in_snapshot,
    validate_persisted_reconciliation_checkpoint_in_snapshot, validate_scope,
};
use super::method_reconciliation::reconciliation_method_preconditions_in_snapshot;
use super::reconciliation_support::{
    manifest_pins_in_snapshot, validate_output_inventory_in_snapshot,
    validate_procedural_caller_mutations, validate_procedural_commit_post_images_in_snapshot,
};
use super::source_dependents::append_source_dependents_in_snapshot;
use super::{
    build_json_overlay, decode, digest_serialized, encode, json_exact_or_absent,
    merge_preconditions_with_stage, put_json, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
};

#[allow(unused_imports)]
pub(crate) use super::reconciliation_support::resume_reconciliation_capacity;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProceduralReconciliationPageAction {
    Advance,
    Publish,
    RestartSnapshot,
}

#[derive(Clone, Debug)]
pub(crate) struct ProceduralReconciliationPageInput {
    pub(crate) claimed_job: ProceduralFeedbackJobV2,
    pub(crate) lease_owner: String,
    pub(crate) actor_subject_id: String,
    pub(crate) checkpoint: ProceduralReconciliationCheckpointV1,
    pub(crate) mutations: Vec<Mutation>,
    pub(crate) preconditions: Vec<Precondition>,
    pub(crate) action: ProceduralReconciliationPageAction,
    pub(crate) now: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct ProceduralReconciliationCommit {
    pub(crate) job: ProceduralFeedbackJobV2,
    pub(crate) receipt: MemoryMutationReceipt,
    pub(crate) completed: bool,
    pub(crate) replayed: bool,
}

fn page_identity(
    scope: &StoreEventScope,
    before: &ProceduralFeedbackJobV2,
    lease_owner: &str,
    actor_subject_id: &str,
) -> Result<ProceduralReconciliationPageAuthorityV1> {
    let stage = "procedural_reconciliation_page";
    before.validate()?;
    validate_scope(scope, before, stage)?;
    if !matches!(before.work, ProceduralLearningWorkV1::Reconcile { .. })
        || before.status != ProceduralFeedbackJobStatusV1::Leased
        || before.lease_owner.as_deref() != Some(lease_owner)
    {
        return Err(Error::conflict(
            stage,
            "page requires its exact claimed reconciliation lease",
        ));
    }
    ProceduralReconciliationPageAuthorityV1::for_claim(before, actor_subject_id)
}

fn read_page_replay_in_snapshot(
    snap: &dyn StorageSnapshot,
    before: &ProceduralFeedbackJobV2,
    receipt: MemoryMutationReceipt,
) -> Result<ProceduralReconciliationCommit> {
    let stage = "procedural_reconciliation_page_replay";
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    let job = read_job_in_snapshot(snap, &before.job_id)?
        .ok_or_else(|| Error::config(stage, "committed page has no durable job"))?;
    job.validate()?;
    let root = read_required_subject_root_in_snapshot(snap, &before.discovery_root_key, stage)?;
    let ProceduralLearningWorkV1::Reconcile { source } = &before.work else {
        return Err(Error::config(stage, "committed page has incompatible work"));
    };
    let reference = source.reference()?;
    let recognized_work = root.retained_work.contains(&reference)
        || (root.is_rotated_reconciliation_epoch(source.target_epoch)
            && job.status.is_terminal()
            && source.scope == root.scope
            && job.discovery_root_key == root.physical_key);
    if job.work != before.work
        || job.state_revision <= before.state_revision
        || !recognized_work
        || receipt.effect != MemoryMutationEffect::Changed
    {
        return Err(Error::config(
            stage,
            "committed page differs from durable progress",
        ));
    }
    let completed = matches!(
        &job.receipt,
        Some(ProceduralLearningReceiptV1::Reconcile { receipt: proof })
            if proof.mutation_receipt_key == receipt.identity.storage_key()
                || proof.transaction_id == receipt.transaction_id
    );
    if completed {
        validate_reconciliation_completion_single_receipt(&job, &receipt)?;
    }
    Ok(ProceduralReconciliationCommit {
        job,
        receipt,
        completed,
        replayed: true,
    })
}

/// Queries whether an already-claimed reconciliation page has durably committed.
pub(crate) fn replay_reconciliation_page(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    before: &ProceduralFeedbackJobV2,
    lease_owner: &str,
    actor_subject_id: &str,
) -> Result<Option<ProceduralReconciliationCommit>> {
    let stage = "procedural_reconciliation_page_replay";
    let authority = page_identity(scope, before, lease_owner, actor_subject_id)?;
    storage.with_snapshot(|snap| {
        validate_persisted_reconciliation_checkpoint_in_snapshot(snap, before)?;
        if let Some(receipt_value) = snap.get_json(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            &authority.operation.storage_key(),
        )? {
            let receipt: MemoryMutationReceipt = decode(&receipt_value, stage)?;
            receipt.validate_contract()?;
            receipt.business_result_digest()?;
            if receipt.identity != authority.operation {
                return Err(Error::conflict(
                    stage,
                    "reconciliation page receipt identity differs from claim authority",
                ));
            }
            return read_page_replay_in_snapshot(snap, before, receipt).map(Some);
        }
        if read_job_in_snapshot(snap, &before.job_id)?.as_ref() != Some(before) {
            return Err(Error::conflict(
                stage,
                "uncommitted page requires the exact current claim",
            ));
        }
        Ok(None)
    })
}

pub(crate) fn commit_reconciliation_page(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    budget: &RuntimeBudgetReport,
    input: ProceduralReconciliationPageInput,
) -> Result<ProceduralReconciliationCommit> {
    let stage = "procedural_reconciliation_page";
    budget.validate_for_admission(super::current_unix_secs())?;
    validate_procedural_caller_mutations(&input.mutations, stage)?;
    let before = input.claimed_job;
    let finish = input.action == ProceduralReconciliationPageAction::Publish;
    let restart = input.action == ProceduralReconciliationPageAction::RestartSnapshot;
    let authority = page_identity(scope, &before, &input.lease_owner, &input.actor_subject_id)?;
    let identity = authority.operation.clone();
    let intent = authority.intent_digest(&input.checkpoint)?;
    let receipt_storage_key = identity.storage_key();
    let capacity = storage.capacity();

    enum PagePlan {
        Replay(Box<ProceduralReconciliationCommit>),
        Commit {
            batch: WriteBatch,
            after_job: Box<ProceduralFeedbackJobV2>,
            receipt: Box<MemoryMutationReceipt>,
        },
    }

    let plan = storage.with_snapshot(|snap| {
        validate_persisted_reconciliation_checkpoint_in_snapshot(snap, &before)?;
        if let Some(existing_value) =
            snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_storage_key)?
        {
            let existing: MemoryMutationReceipt = decode(&existing_value, stage)?;
            existing.validate_contract()?;
            existing.business_result_digest()?;
            if existing.identity != identity
                || existing.intent_digest != intent
                || existing.effect != MemoryMutationEffect::Changed
            {
                return Err(Error::conflict(
                    stage,
                    "reconciliation page idempotency conflict with existing receipt",
                ));
            }
            return Ok(PagePlan::Replay(Box::new(read_page_replay_in_snapshot(
                snap, &before, existing,
            )?)));
        }
        if read_job_in_snapshot(snap, &before.job_id)?.as_ref() != Some(&before) {
            return Err(Error::conflict(
                stage,
                "uncommitted page requires the exact current claim",
            ));
        }

        let ProceduralLearningWorkV1::Reconcile { source } = &before.work else {
            return Err(Error::invalid_input(
                stage,
                "page requires causal reconciliation work",
            ));
        };
        let root = read_required_subject_root_in_snapshot(snap, &before.discovery_root_key, stage)?;
        input.checkpoint.validate_for(source)?;
        if root.retained_work.last() != Some(&source.reference()?)
            || input.checkpoint.root_revision != root.revision
            || input.checkpoint.root_digest != root.content_digest
            || before.status != ProceduralFeedbackJobStatusV1::Leased
            || before.lease_owner.as_deref() != Some(input.lease_owner.as_str())
            || before.lease_until.is_none_or(|until| until <= input.now)
            || input.now < before.updated_at
        {
            return Err(Error::conflict(
                stage,
                "reconciliation lease or validity root changed",
            ));
        }

        let max_outputs = budget
            .governed_state_budget
            .max_agent_tool_experience_owners_per_subject
            .checked_mul(
                budget
                    .governed_state_budget
                    .max_agent_tool_experience_revisions_per_owner,
            )
            .and_then(|value| {
                value.checked_add(
                    budget
                        .governed_state_budget
                        .max_retained_runtime_skill_owners_per_scope,
                )
            })
            .ok_or_else(|| budget_error("reconciliation proof bound overflow"))?;
        if input.checkpoint.verified_owners.len() > max_outputs
            || input.checkpoint.dependencies.len() > budget.store_budget.kv_max_entries
        {
            return Err(budget_error("reconciliation proof capacity exhausted"));
        }

        let mut preconditions = input.preconditions;
        let empty_overlay = BTreeMap::new();
        let observed = manifest_pins_in_snapshot(
            snap,
            &source.scope,
            &empty_overlay,
            budget,
            &mut preconditions,
        )?;
        let expected_before = before
            .checkpoint
            .as_ref()
            .map(|checkpoint| &checkpoint.current_manifests)
            .unwrap_or(&input.checkpoint.original_manifests);
        if restart {
            if !input.mutations.is_empty()
                || input.checkpoint
                    != ProceduralReconciliationCheckpointV1::begin(
                        source, &root, observed, input.now,
                    )?
            {
                return Err(Error::config(
                    stage,
                    "restart must bind an empty exact current snapshot",
                ));
            }
        } else if observed != *expected_before {
            return Err(Error::conflict(
                stage,
                "reconciliation manifest changed outside this work",
            ));
        }

        let post_overlay = build_json_overlay(&input.mutations);
        let mut ignored_post_pre = Vec::new();
        let post = manifest_pins_in_snapshot(
            snap,
            &source.scope,
            &post_overlay,
            budget,
            &mut ignored_post_pre,
        )?;
        if post != input.checkpoint.current_manifests {
            return Err(Error::config(
                stage,
                "checkpoint does not bind exact manifest post-images",
            ));
        }

        validate_output_inventory_in_snapshot(
            snap,
            &source.scope,
            &input.checkpoint,
            &post_overlay,
            budget,
            finish,
        )?;
        if !restart {
            let method_preconditions = reconciliation_method_preconditions_in_snapshot(
                snap,
                &source.scope,
                &input.checkpoint,
                &input.mutations,
                &preconditions,
                capacity,
            )?;
            preconditions.extend(method_preconditions);
        }

        let tx_id = digest_serialized(
            "procedural_reconciliation_page_tx_v1",
            &(&identity, &intent),
            stage,
        )?;
        let operation_id = authority.operation_id();
        let mut after_root = None;
        let after = if finish {
            if before.checkpoint.as_ref() != Some(&input.checkpoint)
                || !matches!(
                    input.checkpoint.cursor,
                    ProceduralReconciliationCursorV1::Complete
                )
                || !input.mutations.is_empty()
            {
                return Err(Error::conflict(
                    stage,
                    "final publication requires the exact completed checkpoint",
                ));
            }
            let rec_receipt = ProceduralReconciliationReceiptV1 {
                schema_version: 1,
                work: source.reference()?,
                operation_id,
                transaction_id: tx_id.clone(),
                mutation_receipt_key: receipt_storage_key.clone(),
                plan_digest: intent.clone(),
                post_image_digest: digest_serialized(
                    "procedural_reconciliation_post_image_v1",
                    &(
                        &input.checkpoint.content_digest,
                        &input.checkpoint.current_manifests,
                    ),
                    stage,
                )?,
                checkpoint_digest: input.checkpoint.content_digest.clone(),
                completed_at: input.now,
            };
            let mut after = before.clone();
            after.state_revision =
                checked_increment(before.state_revision, stage, "job revision overflow")?;
            after.status = ProceduralFeedbackJobStatusV1::Succeeded;
            after.lease_owner = None;
            after.lease_until = None;
            after.next_attempt_at = None;
            after.last_error_class = None;
            after.updated_at = input.now;
            after.terminal_at = Some(input.now);
            after.receipt = Some(ProceduralLearningReceiptV1::Reconcile {
                receipt: rec_receipt.clone(),
            });
            after.validate()?;
            after_root = Some(root.complete(
                source,
                rec_receipt.canonical_digest()?,
                MAX_PROCEDURAL_SUBJECT_SCOPES,
            )?);
            after
        } else if restart {
            before.restart_reconciliation_snapshot(
                input.checkpoint,
                &input.lease_owner,
                before.lease_epoch,
                input.now,
            )?
        } else {
            before.continue_reconciliation(
                input.checkpoint,
                authority,
                &input.lease_owner,
                before.lease_epoch,
                input.now,
            )?
        };

        let mut merged_preconditions = Vec::new();
        merge_preconditions_with_stage(&mut merged_preconditions, preconditions, stage)?;
        merge_preconditions_with_stage(
            &mut merged_preconditions,
            [
                json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &before.job_id,
                    Some(&before),
                    stage,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    &root.physical_key,
                    Some(&root),
                    stage,
                )?,
            ],
            stage,
        )?;

        let mut reconciliation_owned_keys = BTreeSet::new();
        for mutation in &input.mutations {
            let Mutation::PutJson {
                namespace,
                key,
                value,
            } = mutation
            else {
                continue;
            };
            if namespace != RUNTIME_SKILL_RECORD_NAMESPACE {
                continue;
            }
            let record: RuntimeSkillOwnerRecord = decode(value, stage)?;
            let binding = RuntimeSkillOwnerBinding::from_record(&record)?;
            let proof = ProceduralAppliedOwnerBindingV1::RuntimeSkill {
                binding: binding.clone(),
            };
            if !after.checkpoint.as_ref().is_some_and(|checkpoint| {
                checkpoint
                    .verified_owners
                    .iter()
                    .any(|output| output.binding == proof)
            }) || before.checkpoint.as_ref().is_some_and(|checkpoint| {
                checkpoint
                    .verified_owners
                    .iter()
                    .any(|output| output.binding == proof)
            }) {
                return Err(Error::config(
                    stage,
                    "runtime mutation requires this page's new exact output",
                ));
            }
            let has_exact_pre = merged_preconditions.iter().any(|condition| {
                matches!(
                    condition,
                    Precondition::JsonExact {
                        namespace: ns,
                        key: k,
                        ..
                    } if ns == namespace && k == key
                )
            });
            if !has_exact_pre {
                return Err(Error::config(
                    stage,
                    "runtime page output requires its exact owner pre-image",
                ));
            }
            reconciliation_owned_keys.insert(key.clone());
        }

        let mut mutations = input.mutations;
        mutations.push(put_json(
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &after.job_id,
            encode(&after, stage)?,
        ));
        if let Some(completed_root) = &after_root {
            mutations.push(put_json(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                &completed_root.physical_key,
                encode(completed_root, stage)?,
            ));
        }

        let mut batch = WriteBatch::new(tx_id.clone());
        batch.preconditions = merged_preconditions;
        batch.mutations = mutations;

        verify_json_preconditions_in_snapshot(snap, &batch.preconditions)?;
        plan_runtime_skill_control_in_snapshot(
            snap,
            scope,
            &mut batch,
            Some(&identity),
            &reconciliation_owned_keys,
            input.now,
            capacity,
        )?;
        append_source_dependents_in_snapshot(
            snap,
            scope,
            &mut batch,
            Some(&identity),
            input.now,
            capacity,
        )?;

        let effect_digest =
            hash_mutations_and_preconditions(&batch.mutations, &batch.preconditions, stage)?;
        let receipt = MemoryMutationReceipt::new(
            identity.clone(),
            intent.clone(),
            effect_digest,
            tx_id,
            MemoryMutationEffect::Changed,
            batch.mutations.len(),
            input.now,
        )?;
        receipt.validate_contract()?;
        receipt.business_result_digest()?;
        if finish {
            validate_reconciliation_completion_single_receipt(&after, &receipt)?;
        } else if !restart {
            validate_reconciliation_checkpoint_commitment(&after, &receipt)?;
        }

        let quota = budget.retention_quota_report().mutation_operation_receipts;
        batch.idempotency = Some(IdempotencySpec {
            receipt_storage_key: receipt_storage_key.clone(),
            intent_digest: intent.clone(),
            receipt: receipt.clone(),
            quota: Some(quota),
            max_receipts: None,
        });
        validate_procedural_commit_post_images_in_snapshot(snap, scope, &batch, budget)?;

        Ok(PagePlan::Commit {
            batch,
            after_job: Box::new(after),
            receipt: Box::new(receipt),
        })
    })?;

    match plan {
        PagePlan::Replay(commit) => Ok(*commit),
        PagePlan::Commit {
            batch,
            after_job,
            receipt,
        } => {
            let report = storage
                .commit(batch)
                .map_err(super::map_sqlite_busy_error)?;
            if let Some(replayed_receipt) = report.replayed_receipt {
                if replayed_receipt.identity != identity || replayed_receipt.intent_digest != intent
                {
                    return Err(Error::conflict(
                        stage,
                        "reconciliation page idempotency conflict with existing receipt",
                    ));
                }
                return storage.with_snapshot(|snap| {
                    read_page_replay_in_snapshot(snap, &before, replayed_receipt)
                });
            }
            Ok(ProceduralReconciliationCommit {
                job: *after_job,
                receipt: *receipt,
                completed: finish,
                replayed: false,
            })
        }
    }
}
