//! Atomic procedural feedback job completion and response-loss idempotent replay
//! over `MemoryStorage` using single `MemoryMutationReceipt` proofs.

use std::collections::BTreeSet;

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, ProceduralAppliedOwnerBindingV1, ProceduralFeedbackApplicationLedgerV3,
    ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralFeedbackMethodDispositionV1,
    ProceduralFeedbackReceiptV2, ProceduralLearningReceiptV1, ProceduralProducerScopeV1,
    TranscriptTurnHeader, MAX_PROCEDURAL_SUBJECT_SCOPES, MEMORY_MUTATION_RECEIPT_NAMESPACE,
    PROCEDURAL_FEEDBACK_RECEIPT_SCHEMA_VERSION,
};
use bm_core::skills::{
    agent_tool_experience_material_key, AgentToolExperienceOwningScopeV1,
    AgentToolExperienceRevisionMaterialV4,
};
use bm_core::{Error, Result};

use crate::runtime::governance_store::digest::hash_mutations_and_preconditions;
use crate::runtime::recall_store::procedural_receipts::validate_feedback_application_completion_single_receipt;
use crate::storage::types::{IdempotencySpec, Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::control_cascades::plan_runtime_skill_control_in_snapshot;
use super::experience::verify_json_preconditions_in_snapshot;
use super::feedback_common::{
    checked_increment, is_sha256_digest, moved_to_terminal_index, procedural_feedback_plan_digest,
    read_job_in_snapshot, read_required_scope_index_in_snapshot,
    read_required_subject_root_in_snapshot, validate_active_lease, validate_scope,
    TranscriptLearningSource,
};
use super::method_state::{
    validate_method_application_state, validate_new_applied_post_images,
    validate_runtime_skill_promotion_sources,
};
use super::producer::read_authorized_procedural_evidence_in_snapshot;
use super::reconciliation_support::{
    validate_procedural_caller_mutations, validate_procedural_commit_post_images_in_snapshot,
};
use super::source_dependents::append_source_dependents_in_snapshot;
use super::{
    decode, digest_serialized, encode, json_exact_or_absent, merge_preconditions_with_stage,
    put_json, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

const STAGE: &str = "procedural_feedback_complete";

#[derive(Clone, Debug)]
pub(crate) struct ProceduralFeedbackCompletionInput {
    pub(crate) job_id: String,
    pub(crate) lease_owner: String,
    pub(crate) lease_epoch: u64,
    pub(crate) operation_id: String,
    pub(crate) actor_subject_id: String,
    pub(crate) experience_mutations: Vec<Mutation>,
    pub(crate) experience_preconditions: Vec<Precondition>,
    pub(crate) applied_owner_bindings: Vec<ProceduralAppliedOwnerBindingV1>,
    pub(crate) accepted_count: u32,
    pub(crate) partially_accepted_count: u32,
    pub(crate) method_dispositions: Vec<ProceduralFeedbackMethodDispositionV1>,
    pub(crate) deferred_count: u32,
    pub(crate) rejected_count: u32,
    pub(crate) changed_count: u32,
    pub(crate) reason_digest: String,
    pub(crate) completed_at: u64,
}

#[derive(Clone, Debug)]
pub(crate) enum ProceduralFeedbackCompletionOutcome {
    Committed {
        job: ProceduralFeedbackJobV2,
        receipt: ProceduralFeedbackReceiptV2,
    },
    Replayed {
        job: ProceduralFeedbackJobV2,
        receipt: ProceduralFeedbackReceiptV2,
    },
}

pub(crate) fn complete_procedural_feedback_job(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    input: ProceduralFeedbackCompletionInput,
) -> Result<ProceduralFeedbackCompletionOutcome> {
    runtime_budget.validate_for_admission(super::current_unix_secs())?;
    validate_procedural_caller_mutations(&input.experience_mutations, STAGE)?;
    let identity = MemoryMutationOperationIdentity::new(
        &input.operation_id,
        &scope.memory_space_id,
        &scope.subject_id,
        &input.actor_subject_id,
        MemoryMutationOperationKind::ProceduralLearning,
    )?;
    let receipt_storage_key = identity.storage_key();
    let capacity = storage.capacity();

    enum CompletePlan {
        Replayed(
            Box<ProceduralFeedbackJobV2>,
            Box<ProceduralFeedbackReceiptV2>,
        ),
        Commit {
            batch: WriteBatch,
            after_job: Box<ProceduralFeedbackJobV2>,
            receipt: Box<ProceduralFeedbackReceiptV2>,
        },
    }

    let replay_reason_digest = input.reason_digest.clone();
    let replay_completed_at = input.completed_at;
    let replay_operation_id = input.operation_id.clone();

    let plan = storage.with_snapshot(|snap| {
        let before_job = read_job_in_snapshot(snap, &input.job_id)?
            .ok_or_else(|| Error::not_found(STAGE, "procedural feedback job not found"))?;
        validate_scope(scope, &before_job, STAGE)?;
        TranscriptLearningSource::procedural(&before_job)?
            .require_precondition(&input.experience_preconditions)?;

        if before_job.status == ProceduralFeedbackJobStatusV1::Succeeded {
            let receipt = before_job
                .receipt
                .clone()
                .ok_or_else(|| {
                    Error::config(STAGE, "succeeded procedural job is missing its receipt")
                })?
                .feedback()?
                .clone();
            let completed_lease_revision =
                before_job.state_revision.checked_sub(1).ok_or_else(|| {
                    Error::config(
                        STAGE,
                        "succeeded procedural job has no leased predecessor revision",
                    )
                })?;
            if receipt.operation_id != input.operation_id {
                return Err(Error::conflict(
                    STAGE,
                    "response-loss replay uses a different operation identity",
                ));
            }
            let replay_plan_digest = procedural_feedback_plan_digest(
                &before_job.job_id,
                completed_lease_revision,
                &input.experience_mutations,
                &input.experience_preconditions,
                &input.applied_owner_bindings,
                input.accepted_count,
                input.partially_accepted_count,
                &input.method_dispositions,
                input.deferred_count,
                input.rejected_count,
                input.changed_count,
            )?;
            let generic_value = snap
                .get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &receipt_storage_key)?
                .ok_or_else(|| {
                    Error::conflict(
                        STAGE,
                        "response-loss replay does not match the committed actor identity",
                    )
                })?;
            let generic_receipt: MemoryMutationReceipt = decode(&generic_value, STAGE)?;
            generic_receipt.validate_contract()?;
            generic_receipt.business_result_digest()?;
            let ledger_value = snap
                .get_json(
                    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                    &before_job.job_id,
                )?
                .ok_or_else(|| {
                    Error::config(
                        STAGE,
                        "succeeded procedural job is missing its application ledger",
                    )
                })?;
            let before_ledger: ProceduralFeedbackApplicationLedgerV3 =
                decode(&ledger_value, STAGE)?;
            validate_feedback_application_completion_single_receipt(
                &before_job,
                &before_ledger,
                &generic_receipt,
            )?;
            if generic_receipt.identity != identity
                || generic_receipt.intent_digest != replay_plan_digest
                || generic_receipt.effect != MemoryMutationEffect::Changed
                || generic_receipt.committed_at_unix_secs != receipt.completed_at
                || receipt.operation_id != input.operation_id
                || receipt.mutation_receipt_key != receipt_storage_key
                || receipt.transaction_id != generic_receipt.transaction_id
                || receipt.plan_digest != replay_plan_digest
                || receipt.accepted_count != input.accepted_count
                || receipt.partially_accepted_count != input.partially_accepted_count
                || receipt.method_dispositions != input.method_dispositions
                || receipt.deferred_count != input.deferred_count
                || receipt.rejected_count != input.rejected_count
                || receipt.changed_count != input.changed_count
                || receipt.reason_digest != input.reason_digest
                || receipt.completed_at != input.completed_at
            {
                return Err(Error::conflict(
                    STAGE,
                    "response-loss replay differs from the committed procedural operation",
                ));
            }
            return Ok(CompletePlan::Replayed(
                Box::new(before_job),
                Box::new(receipt),
            ));
        }

        validate_active_lease(
            &before_job,
            &input.lease_owner,
            input.lease_epoch,
            input.completed_at,
            STAGE,
        )?;
        let accounted = input
            .accepted_count
            .checked_add(input.partially_accepted_count)
            .and_then(|value| value.checked_add(input.deferred_count))
            .and_then(|value| value.checked_add(input.rejected_count));
        let unique_owners: BTreeSet<_> = input
            .applied_owner_bindings
            .iter()
            .map(|binding| binding.owner_revision_ref().owner_ref)
            .collect();
        if accounted != Some(before_job.feedback_source()?.submitted_count)
            || usize::try_from(input.changed_count).ok() != Some(input.applied_owner_bindings.len())
            || unique_owners.len() != input.applied_owner_bindings.len()
            || !is_sha256_digest(&input.reason_digest)
        {
            return Err(Error::invalid_input(
                STAGE,
                "completion counts or safe reason digest are invalid",
            ));
        }

        let before_index = read_required_scope_index_in_snapshot(snap, &before_job, STAGE)?;
        let plan_digest = procedural_feedback_plan_digest(
            &before_job.job_id,
            before_job.state_revision,
            &input.experience_mutations,
            &input.experience_preconditions,
            &input.applied_owner_bindings,
            input.accepted_count,
            input.partially_accepted_count,
            &input.method_dispositions,
            input.deferred_count,
            input.rejected_count,
            input.changed_count,
        )?;
        validate_runtime_skill_promotion_sources(
            &before_job,
            &input.experience_mutations,
            &input.experience_preconditions,
        )?;

        let source_key = TranscriptLearningSource::procedural(&before_job)?.storage_key();
        let source_value = input
            .experience_preconditions
            .iter()
            .find_map(|condition| match condition {
                Precondition::JsonExact {
                    namespace,
                    key,
                    expected,
                } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && key == &source_key => {
                    Some(expected)
                }
                _ => None,
            })
            .ok_or_else(|| Error::conflict(STAGE, "exact source precondition is missing"))?;
        let source: TranscriptTurnHeader = decode(source_value, STAGE)?;
        let evidence = source
            .learning_evidence
            .as_deref()
            .ok_or_else(|| Error::conflict(STAGE, "source evidence is missing"))?;
        let feedback_identity = &before_job.feedback_source()?.identity;
        let producer = read_authorized_procedural_evidence_in_snapshot(
            snap,
            evidence,
            &ProceduralProducerScopeV1 {
                memory_space_id: feedback_identity.memory_space_id.clone(),
                mounted_subject_id: feedback_identity.mounted_subject_id.clone(),
                channel_id: feedback_identity.channel_id.clone(),
                chat_id: feedback_identity.chat_id.clone(),
            },
        )?;
        let head_value = encode(&producer.head, STAGE)?;
        if !input.experience_preconditions.iter().any(|condition| {
            matches!(
                condition,
                Precondition::JsonExact {
                    namespace,
                    key,
                    expected,
                } if namespace == PROCEDURAL_PRODUCER_HEAD_NAMESPACE
                    && key == &producer.head.binding_key
                    && expected == &head_value
            )
        }) {
            return Err(Error::conflict(
                STAGE,
                "current producer head requires an exact commit fence",
            ));
        }

        let contributions = evidence.execution_contributions_for_job(&before_job)?;
        let method_contributions = evidence.method_task_contributions_for_job_header(
            &before_job,
            &source,
            |reference| {
                let key = agent_tool_experience_material_key(
                    &reference.memory_space_id,
                    &AgentToolExperienceOwningScopeV1::Subject {
                        mounted_subject_id: reference.mounted_subject_id.clone(),
                    },
                    &reference.owner_revision.owner_ref,
                    reference.owner_revision.owner_revision,
                )?;
                let value = input
                    .experience_preconditions
                    .iter()
                    .find_map(|condition| match condition {
                        Precondition::JsonExact {
                            namespace,
                            key: actual,
                            expected,
                        } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                            && actual == &key =>
                        {
                            Some(expected)
                        }
                        _ => None,
                    })
                    .ok_or_else(|| {
                        Error::conflict(
                            STAGE,
                            "adopted method requires an exact prior material fence",
                        )
                    })?;
                decode(value, STAGE)
            },
        )?;
        let validity = read_required_subject_root_in_snapshot(
            snap,
            &before_job.work.subject_scope().root_key()?,
            STAGE,
        )?;
        if !validity.permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)? {
            return Err(Error::conflict(
                STAGE,
                "subject learning reconciliation must finish before feedback publication",
            ));
        }

        let ledger = ProceduralFeedbackApplicationLedgerV3::build(
            &before_job,
            input.applied_owner_bindings,
            contributions,
            evidence.runtime_skill_contributions_for_job(&before_job, source.created_at)?,
            method_contributions,
            validity.validity_epoch,
            validity.completion_job_id().map(str::to_owned),
            input.completed_at,
        )?;
        validate_new_applied_post_images(&ledger, &input.experience_mutations)?;
        for mutation in &input.experience_mutations {
            if let Mutation::PutJson {
                namespace, value, ..
            } = mutation
            {
                if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE {
                    let material: AgentToolExperienceRevisionMaterialV4 =
                        decode(value, "method_application_reduction")?;
                    validate_method_application_state(
                        &material,
                        &ledger,
                        &before_job,
                        |namespace, key| {
                            input
                                .experience_preconditions
                                .iter()
                                .find_map(|condition| match condition {
                                    Precondition::JsonExact {
                                        namespace: ns,
                                        key: k,
                                        expected,
                                    } if ns == namespace && k == key => Some(expected.clone()),
                                    _ => None,
                                })
                                .ok_or_else(|| {
                                    Error::conflict(
                                        "method_application_reduction",
                                        format!("exact source fence missing: {namespace}/{key}"),
                                    )
                                })
                        },
                    )?;
                }
            }
        }

        let tx_id = digest_serialized(
            "procedural_feedback_complete_tx_v1",
            &(&identity, &plan_digest),
            STAGE,
        )?;
        let post_image_digest = digest_serialized(
            "procedural_feedback_post_image_digest_v1",
            &(
                &ledger.application_digest,
                &plan_digest,
                ProceduralFeedbackJobStatusV1::Succeeded,
            ),
            STAGE,
        )?;
        let receipt = ProceduralFeedbackReceiptV2 {
            mutation_receipt_key: receipt_storage_key.clone(),
            schema_version: PROCEDURAL_FEEDBACK_RECEIPT_SCHEMA_VERSION,
            job_id: before_job.job_id.clone(),
            operation_id: input.operation_id,
            transaction_id: tx_id.clone(),
            transcript_digest: before_job.feedback_source()?.transcript_digest.clone(),
            learning_evidence_digest: before_job
                .feedback_source()?
                .learning_evidence_digest
                .clone(),
            plan_digest: plan_digest.clone(),
            post_image_digest,
            submitted_count: before_job.feedback_source()?.submitted_count,
            accepted_count: input.accepted_count,
            partially_accepted_count: input.partially_accepted_count,
            method_dispositions: input.method_dispositions,
            deferred_count: input.deferred_count,
            rejected_count: input.rejected_count,
            changed_count: input.changed_count,
            reason_digest: input.reason_digest,
            completed_at: input.completed_at,
        };
        if !source
            .learning_evidence
            .as_ref()
            .is_some_and(|ev| receipt.validates_evidence(ev))
        {
            return Err(Error::config(
                STAGE,
                "procedural feedback receipt failed canonical validation",
            ));
        }

        let mut after_job = before_job.clone();
        after_job.status = ProceduralFeedbackJobStatusV1::Succeeded;
        after_job.state_revision = checked_increment(
            after_job.state_revision,
            STAGE,
            "job state revision overflow",
        )?;
        after_job.next_attempt_at = None;
        after_job.lease_owner = None;
        after_job.lease_until = None;
        after_job.last_error_class = None;
        after_job.receipt = Some(ProceduralLearningReceiptV1::Feedback {
            receipt: receipt.clone(),
        });
        after_job.updated_at = input.completed_at;
        after_job.terminal_at = Some(input.completed_at);
        after_job.validate()?;

        let after_index = moved_to_terminal_index(
            &before_index,
            &before_job,
            &after_job,
            input.completed_at,
            STAGE,
        )?;
        let mut mutations = input.experience_mutations;
        mutations.extend([
            put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &after_job.job_id,
                encode(&after_job, STAGE)?,
            ),
            put_json(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &after_job.discovery_root_key,
                encode(&after_index, STAGE)?,
            ),
            put_json(
                PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                &ledger.job_id,
                encode(&ledger, STAGE)?,
            ),
        ]);

        let mut preconditions = Vec::new();
        merge_preconditions_with_stage(&mut preconditions, input.experience_preconditions, STAGE)?;
        merge_preconditions_with_stage(
            &mut preconditions,
            [
                json_exact_or_absent(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    &validity.physical_key,
                    Some(&validity),
                    STAGE,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &before_job.job_id,
                    Some(&before_job),
                    STAGE,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &before_job.discovery_root_key,
                    Some(&before_index),
                    STAGE,
                )?,
                Precondition::JsonAbsent {
                    namespace: PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.to_string(),
                    key: ledger.job_id.clone(),
                },
            ],
            STAGE,
        )?;

        let mut batch = WriteBatch::new(tx_id.clone());
        batch.preconditions = preconditions;
        batch.mutations = mutations;

        verify_json_preconditions_in_snapshot(snap, &batch.preconditions)?;
        let empty_reconcile_keys = BTreeSet::new();
        plan_runtime_skill_control_in_snapshot(
            snap,
            scope,
            &mut batch,
            Some(&identity),
            &empty_reconcile_keys,
            input.completed_at,
            capacity,
        )?;
        append_source_dependents_in_snapshot(
            snap,
            scope,
            &mut batch,
            Some(&identity),
            input.completed_at,
            capacity,
        )?;

        let effect_digest =
            hash_mutations_and_preconditions(&batch.mutations, &batch.preconditions, STAGE)?;
        let mutation_receipt = MemoryMutationReceipt::new(
            identity.clone(),
            plan_digest.clone(),
            effect_digest,
            tx_id,
            MemoryMutationEffect::Changed,
            batch.mutations.len(),
            input.completed_at,
        )?;
        mutation_receipt.validate_contract()?;
        mutation_receipt.business_result_digest()?;
        validate_feedback_application_completion_single_receipt(
            &after_job,
            &ledger,
            &mutation_receipt,
        )?;

        let quota = runtime_budget
            .retention_quota_report()
            .mutation_operation_receipts;
        batch.idempotency = Some(IdempotencySpec {
            receipt_storage_key: receipt_storage_key.clone(),
            intent_digest: plan_digest,
            receipt: mutation_receipt,
            quota: Some(quota),
            max_receipts: None,
        });
        validate_procedural_commit_post_images_in_snapshot(snap, scope, &batch, runtime_budget)?;

        Ok(CompletePlan::Commit {
            batch,
            after_job: Box::new(after_job),
            receipt: Box::new(receipt),
        })
    })?;

    match plan {
        CompletePlan::Replayed(job, receipt) => Ok(ProceduralFeedbackCompletionOutcome::Replayed {
            job: *job,
            receipt: *receipt,
        }),
        CompletePlan::Commit {
            batch,
            after_job,
            receipt,
        } => {
            let report = storage
                .commit(batch)
                .map_err(super::map_sqlite_busy_error)?;
            if let Some(generic_receipt) = report.replayed_receipt {
                generic_receipt.validate_contract()?;
                generic_receipt.business_result_digest()?;
                let (replayed_job, replayed_receipt) = storage.with_snapshot(|snap| {
                    let replayed =
                        read_job_in_snapshot(snap, &after_job.job_id)?.ok_or_else(|| {
                            Error::config(
                                STAGE,
                                "replayed completion is missing its procedural job",
                            )
                        })?;
                    let replayed_receipt = replayed
                        .receipt
                        .clone()
                        .ok_or_else(|| {
                            Error::config(
                                STAGE,
                                "replayed completion is missing its procedural receipt",
                            )
                        })?
                        .feedback()?
                        .clone();
                    let replayed_ledger_val = snap
                        .get_json(
                            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
                            &replayed.job_id,
                        )?
                        .ok_or_else(|| {
                            Error::config(
                                STAGE,
                                "replayed completion is missing its procedural application ledger",
                            )
                        })?;
                    let replayed_ledger: ProceduralFeedbackApplicationLedgerV3 =
                        decode(&replayed_ledger_val, STAGE)?;
                    validate_feedback_application_completion_single_receipt(
                        &replayed,
                        &replayed_ledger,
                        &generic_receipt,
                    )?;
                    if replayed.status != ProceduralFeedbackJobStatusV1::Succeeded
                        || generic_receipt.identity != identity
                        || generic_receipt.effect != MemoryMutationEffect::Changed
                        || generic_receipt.committed_at_unix_secs != replayed_receipt.completed_at
                        || replayed_receipt.plan_digest != generic_receipt.intent_digest
                        || replayed_receipt.operation_id != replay_operation_id
                        || replayed_receipt.mutation_receipt_key != receipt_storage_key
                        || replayed_receipt.transaction_id != generic_receipt.transaction_id
                        || replayed_receipt.reason_digest != replay_reason_digest
                        || replayed_receipt.completed_at != replay_completed_at
                    {
                        return Err(Error::conflict(
                            STAGE,
                            "response-loss replay differs from the committed procedural operation",
                        ));
                    }
                    Ok((replayed, replayed_receipt))
                })?;
                return Ok(ProceduralFeedbackCompletionOutcome::Replayed {
                    job: replayed_job,
                    receipt: replayed_receipt,
                });
            }
            Ok(ProceduralFeedbackCompletionOutcome::Committed {
                job: *after_job,
                receipt: *receipt,
            })
        }
    }
}
