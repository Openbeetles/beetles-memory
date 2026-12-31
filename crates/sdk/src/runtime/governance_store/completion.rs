//! Atomic `PostTurnGovernanceJob` completions for standard memory plans and Soul plans.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    monotonic_job_ts, MemoryMutationReceipt, PostTurnGovernanceDecisionSummaryV1,
    PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2, PostTurnGovernanceReceiptV4,
    SubjectSoulMutationOutcomeV1, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    POST_TURN_GOVERNANCE_JOB_NAMESPACE, POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::runtime::soul_store::keys::{
    SubjectSoulDurableOperationResultV1, SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
};
use crate::runtime::soul_store::write::{
    SubjectSoulStoreMutationOutcome, SubjectSoulStoreMutationPlan,
};
use crate::runtime::soul_store::write_validate::canonical_sha256_tx_id;
#[cfg(test)]
use crate::runtime::soul_store::SoulStore;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::lookup_json_namespace;
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::binding_and_index::{
    append_terminal_ref, completed_job_if_same_receipt, governance_completion_transaction_id,
    is_governance_namespace, json_precondition, put_json, read_job_in_snapshot,
    read_scope_index_in_snapshot, to_value,
};
use super::digest::{
    hash_mutations, hash_mutations_and_preconditions, merge_preconditions, precondition_identity,
    precondition_namespace, PreconditionKind,
};
use super::method_completion::derive_method_application;
use super::GovernanceStore;

#[derive(Debug)]
pub(crate) struct SubjectSoulGovernanceCompletionOutcome {
    pub(crate) job: PostTurnGovernanceJob,
    pub(crate) soul: SubjectSoulStoreMutationOutcome,
}

pub(crate) enum CompletionPlan {
    AlreadyCompleted {
        job: Box<PostTurnGovernanceJob>,
        transaction_id: String,
    },
    Pending(Box<PendingCompletion>),
}

pub(crate) struct PendingCompletion {
    pub(crate) expected_receipt: PostTurnGovernanceReceiptV4,
    pub(crate) after_job: PostTurnGovernanceJob,
    pub(crate) batch: WriteBatch,
}

fn is_protected_soul_or_relationship(namespace: &str) -> bool {
    lookup_json_namespace(namespace).is_some_and(|spec| {
        matches!(
            spec.domain,
            crate::storage::schema::NamespaceOwnerDomain::SubjectGlobalSoul
                | crate::storage::schema::NamespaceOwnerDomain::SubjectSoulGovernance
                | crate::storage::schema::NamespaceOwnerDomain::RelationshipSourceGovernance
        )
    })
}

fn touches_protected_soul_or_relationship(
    mutations: &[Mutation],
    preconditions: &[Precondition],
) -> bool {
    mutations.iter().any(|m| match m {
        Mutation::PutJson { namespace, .. }
        | Mutation::DeleteJson { namespace, .. }
        | Mutation::DeleteJsonIfPresent { namespace, .. } => {
            is_protected_soul_or_relationship(namespace)
        }
        _ => false,
    }) || preconditions
        .iter()
        .any(|p| is_protected_soul_or_relationship(precondition_namespace(p)))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_completion_in_snapshot(
    snap: &dyn StorageSnapshot,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    decision_summary: PostTurnGovernanceDecisionSummaryV1,
    mut memory_mutations: Vec<Mutation>,
    mut memory_preconditions: Vec<Precondition>,
    now_secs: u64,
) -> Result<CompletionPlan> {
    let stage = "post_turn_governance_complete";
    if job_id.trim().is_empty() || lease_owner.trim().is_empty() || lease_epoch == 0 {
        return Err(Error::invalid_input(
            stage,
            "job id and active lease authority are required",
        ));
    }
    let touches_gov = memory_mutations.iter().any(|m| match m {
        Mutation::PutJson { namespace, .. }
        | Mutation::DeleteJson { namespace, .. }
        | Mutation::DeleteJsonIfPresent { namespace, .. } => is_governance_namespace(namespace),
        _ => false,
    }) || memory_preconditions
        .iter()
        .any(|p| is_governance_namespace(precondition_namespace(p)));
    if touches_gov {
        return Err(Error::invalid_input(
            stage,
            "memory plan must not mutate governance job ownership",
        ));
    }
    let before_job = read_job_in_snapshot(snap, job_id)?
        .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
    let method_application = derive_method_application(
        snap,
        &before_job,
        &memory_mutations,
        &mut memory_preconditions,
    )?;
    let mutation_plan_digest =
        hash_mutations_and_preconditions(&memory_mutations, &memory_preconditions, stage)?;
    let memory_post_image_digest = hash_mutations(&memory_mutations, stage)?;
    let transaction_id = governance_completion_transaction_id(job_id, lease_epoch)?;
    let expected_receipt = PostTurnGovernanceReceiptV4::new(
        job_id,
        transaction_id.clone(),
        mutation_plan_digest,
        memory_post_image_digest,
        monotonic_job_ts(now_secs, before_job.updated_at),
        decision_summary,
        method_application,
    )?;

    if before_job.status == PostTurnGovernanceJobStatusV2::Succeeded {
        let job = completed_job_if_same_receipt(before_job, &expected_receipt)?;
        return Ok(CompletionPlan::AlreadyCompleted {
            job: Box::new(job),
            transaction_id,
        });
    }
    let mut after_job = before_job.clone();
    after_job.apply_complete(lease_owner, lease_epoch, expected_receipt.clone(), now_secs)?;
    let before_index = read_scope_index_in_snapshot(snap, &before_job.scope_index_key)?
        .ok_or_else(|| Error::config(stage, "governance job is missing its exact scope index"))?;
    let reference = before_index
        .active_jobs
        .iter()
        .find(|r| r.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the governance job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    let mut after_index = before_index.clone();
    after_index
        .active_jobs
        .retain(|r| r.job_id != before_job.job_id);
    append_terminal_ref(&mut after_index, &after_job, stage)?;
    after_index.index_revision = after_index
        .index_revision
        .checked_add(1)
        .ok_or_else(|| Error::config(stage, "governance scope index revision overflow"))?;
    after_index.updated_at = monotonic_job_ts(now_secs, before_index.updated_at);
    after_index.validate()?;

    merge_preconditions(
        &mut memory_preconditions,
        [
            json_precondition(
                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                &before_job.job_id,
                Some(&before_job),
            )?,
            json_precondition(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &before_job.scope_index_key,
                Some(&before_index),
            )?,
        ],
    )?;
    memory_mutations.push(put_json(
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        &after_job.job_id,
        to_value(&after_job, stage)?,
    ));
    memory_mutations.push(put_json(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        &after_job.scope_index_key,
        to_value(&after_index, stage)?,
    ));
    let mut batch = WriteBatch::new(transaction_id);
    batch.preconditions = memory_preconditions;
    batch.mutations = memory_mutations;
    Ok(CompletionPlan::Pending(Box::new(PendingCompletion {
        expected_receipt,
        after_job,
        batch,
    })))
}

impl GovernanceStore {
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn complete_governance_job_with_memory_plan(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        decision_summary: PostTurnGovernanceDecisionSummaryV1,
        memory_mutations: Vec<Mutation>,
        memory_preconditions: Vec<Precondition>,
        now_secs: u64,
    ) -> Result<PostTurnGovernanceJob> {
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        let plan = self.storage().with_snapshot(|snap| {
            plan_completion_in_snapshot(
                snap,
                job_id,
                lease_owner,
                lease_epoch,
                decision_summary,
                memory_mutations,
                memory_preconditions,
                now_secs,
            )
        })?;
        let pending = match plan {
            CompletionPlan::AlreadyCompleted { job, .. } => return Ok(*job),
            CompletionPlan::Pending(pending) => *pending,
        };
        match self.storage().commit(pending.batch) {
            Ok(_) => Ok(pending.after_job),
            Err(error) => {
                if let Some(current) = self.read_job(job_id)? {
                    if current.status == PostTurnGovernanceJobStatusV2::Succeeded {
                        return completed_job_if_same_receipt(current, &pending.expected_receipt);
                    }
                }
                Err(error)
            }
        }
    }

    fn load_replayed_soul_completion(
        &self,
        soul_plan: &SubjectSoulStoreMutationPlan,
        tx_id: &str,
        stage: &'static str,
    ) -> Result<SubjectSoulStoreMutationOutcome> {
        let receipt_key = soul_plan.identity.storage_key();
        let op_result_key = crate::runtime::soul_store::keys::subject_soul_operation_result_key(
            &soul_plan.identity,
        )?;
        let canonical_tx_id = canonical_sha256_tx_id(tx_id);
        let (receipt_val, result_val) = self.storage().with_snapshot(|snap| {
            Ok((
                snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_key)?,
                snap.get_json(SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, &op_result_key)?,
            ))
        })?;
        let receipt: MemoryMutationReceipt = bm_core::compact_runtime::json::from_value(
            receipt_val.ok_or_else(|| Error::config(stage, "replayed Soul receipt is missing"))?,
        )
        .map_err(|e| Error::config(stage, e.to_string()))?;
        let stored: SubjectSoulDurableOperationResultV1 =
            bm_core::compact_runtime::json::from_value(
                result_val.ok_or_else(|| {
                    Error::config(stage, "replayed Soul durable result is missing")
                })?,
            )
            .map_err(|e| Error::config(stage, e.to_string()))?;
        receipt.validate_contract()?;
        stored.validate_contract()?;
        if receipt.identity != soul_plan.identity
            || receipt.transaction_id != canonical_tx_id
            || stored.identity != soul_plan.identity
            || stored.soul_id != soul_plan.durable_result.soul_id
            || stored.committed_report.head_digest
                != soul_plan.durable_result.committed_report.head_digest
            || stored.committed_report.state_before
                != soul_plan.durable_result.committed_report.state_before
            || stored.committed_report.state_after
                != soul_plan.durable_result.committed_report.state_after
            || stored.committed_report.generation
                != soul_plan.durable_result.committed_report.generation
            || stored.committed_report.revision
                != soul_plan.durable_result.committed_report.revision
            || stored.committed_report.transaction_id.as_deref()
                != Some(receipt.transaction_id.as_str())
            || stored.committed_report.durable_receipt_ref.as_deref()
                != Some(receipt.audit_record_id.as_str())
        {
            return Err(Error::conflict(
                stage,
                "replayed Soul completion differs from planned governance transaction",
            ));
        }
        let mut report = stored.committed_report;
        report.outcome = SubjectSoulMutationOutcomeV1::Replayed;
        report.replayed = true;
        report
            .validate_contract()
            .map_err(|e| Error::config(stage, e.reason))?;
        Ok(SubjectSoulStoreMutationOutcome {
            report,
            receipt,
            learning_work_enqueued: false,
        })
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn complete_governance_job_with_subject_soul_plan(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        decision_summary: PostTurnGovernanceDecisionSummaryV1,
        soul_plan: SubjectSoulStoreMutationPlan,
        additional_mutations: Vec<Mutation>,
        additional_preconditions: Vec<Precondition>,
        now_secs: u64,
    ) -> Result<SubjectSoulGovernanceCompletionOutcome> {
        self.complete_governance_job_with_subject_soul_plan_with(
            runtime_budget,
            job_id,
            lease_owner,
            lease_epoch,
            decision_summary,
            soul_plan,
            additional_mutations,
            additional_preconditions,
            now_secs,
            |plan, budget| {
                SoulStore::new(self.storage().clone()).commit_subject_soul_mutation(plan, budget)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn complete_governance_job_with_subject_soul_plan_with(
        &self,
        runtime_budget: &RuntimeBudgetReport,
        job_id: &str,
        lease_owner: &str,
        lease_epoch: u64,
        decision_summary: PostTurnGovernanceDecisionSummaryV1,
        mut soul_plan: SubjectSoulStoreMutationPlan,
        additional_mutations: Vec<Mutation>,
        additional_preconditions: Vec<Precondition>,
        now_secs: u64,
        commit_soul: impl FnOnce(
            SubjectSoulStoreMutationPlan,
            &RuntimeBudgetReport,
        ) -> std::result::Result<
            SubjectSoulStoreMutationOutcome,
            SubjectSoulStoreFailure,
        >,
    ) -> Result<SubjectSoulGovernanceCompletionOutcome> {
        let stage = "post_turn_governance_subject_soul_complete";
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        if touches_protected_soul_or_relationship(&additional_mutations, &additional_preconditions)
        {
            return Err(Error::invalid_input(
                stage,
                "additional governance memory plan must not contain protected Soul/Relationship addresses",
            ));
        }

        let tx_id = governance_completion_transaction_id(job_id, lease_epoch)?;
        let plan = self.storage().with_snapshot(|snap| {
            let job = read_job_in_snapshot(snap, job_id)?
                .ok_or_else(|| Error::not_found(stage, "governance job not found"))?;
            if job.identity.memory_space_id != soul_plan.identity.memory_space_id()
                || job.identity.mounted_subject_id != soul_plan.identity.mounted_subject_id()
            {
                return Err(Error::invalid_input(
                    stage,
                    "governance completion scope differs from the typed Subject Soul owner",
                ));
            }
            let mut combined_mutations = soul_plan.batch.mutations.clone();
            combined_mutations.extend(additional_mutations.clone());
            let mut combined_preconditions = soul_plan.batch.preconditions.clone();
            merge_preconditions(
                &mut combined_preconditions,
                additional_preconditions.clone(),
            )?;
            plan_completion_in_snapshot(
                snap,
                job_id,
                lease_owner,
                lease_epoch,
                decision_summary,
                combined_mutations,
                combined_preconditions,
                now_secs,
            )
        })?;

        let (expected_receipt, expected_job, extra_pre, extra_mut) = match plan {
            CompletionPlan::AlreadyCompleted {
                job,
                transaction_id,
            } => {
                if transaction_id != tx_id {
                    return Err(Error::conflict(
                        stage,
                        "completed governance transaction differs from the typed replay",
                    ));
                }
                let soul = self.load_replayed_soul_completion(&soul_plan, &tx_id, stage)?;
                return Ok(SubjectSoulGovernanceCompletionOutcome { job: *job, soul });
            }
            CompletionPlan::Pending(pending) => {
                let soul_mut_len = soul_plan.batch.mutations.len();
                let soul_pre_keys: std::collections::BTreeSet<(PreconditionKind, String, String)> =
                    soul_plan
                        .batch
                        .preconditions
                        .iter()
                        .map(|p| {
                            let (kind, ns, key) = precondition_identity(p);
                            (kind, ns.to_string(), key.to_string())
                        })
                        .collect();
                let extra_mut = pending.batch.mutations[soul_mut_len..].to_vec();
                let extra_pre = pending
                    .batch
                    .preconditions
                    .into_iter()
                    .filter(|p| {
                        let (kind, ns, key) = precondition_identity(p);
                        !soul_pre_keys.contains(&(kind, ns.to_string(), key.to_string()))
                    })
                    .collect();
                (
                    pending.expected_receipt,
                    pending.after_job,
                    extra_pre,
                    extra_mut,
                )
            }
        };

        let soul_plan_for_replay = soul_plan.clone();
        soul_plan
            .bind_governance_completion(&tx_id, extra_pre, extra_mut)
            .map_err(SubjectSoulStoreFailure::into_store_error)?;
        let soul = match commit_soul(soul_plan, runtime_budget)
            .map_err(SubjectSoulStoreFailure::into_store_error)
        {
            Ok(outcome) => outcome,
            Err(error) => {
                if let Some(current) = self.read_job(job_id)? {
                    if current.status == PostTurnGovernanceJobStatusV2::Succeeded {
                        let job = completed_job_if_same_receipt(current, &expected_receipt)?;
                        let soul = self.load_replayed_soul_completion(
                            &soul_plan_for_replay,
                            &tx_id,
                            stage,
                        )?;
                        return Ok(SubjectSoulGovernanceCompletionOutcome { job, soul });
                    }
                }
                return Err(error);
            }
        };
        let job = self.read_job(job_id)?.ok_or_else(|| {
            Error::config(stage, "governance job disappeared after Soul completion")
        })?;
        let job = completed_job_if_same_receipt(job, &expected_receipt)?;
        if job != expected_job {
            return Err(Error::conflict(
                stage,
                "persisted governance post-image differs from the planned atomic completion",
            ));
        }
        Ok(SubjectSoulGovernanceCompletionOutcome { job, soul })
    }
}
