//! Single-snapshot procedural feedback intent creation, reconciliation cursor ingestion,
//! and job lease/retry/termination transitions over `MemoryStorage`.

use bm_core::budget::RuntimeBudgetReport;
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    monotonic_job_ts, PostTurnGovernanceJob, PostTurnGovernanceJobRefV2,
    PostTurnGovernanceScopeIndexV4, ProceduralFeedbackErrorClassV1, ProceduralFeedbackIdentityV1,
    ProceduralFeedbackJobRefV2, ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2,
    ProceduralFeedbackReconciliationCursorV1, ProceduralFeedbackScopeIndexV2,
    ProceduralLearningWorkV1, MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS,
    MAX_PROCEDURAL_FEEDBACK_ACTIVE_JOBS, MAX_PROCEDURAL_SUBJECT_SCOPES,
    POST_TURN_GOVERNANCE_JOB_NAMESPACE, POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::runtime::governance_store::binding_and_index::{
    append_binding_reference_mutation, read_job_in_snapshot as read_semantic_job_in_snapshot,
    read_scope_index_in_snapshot as read_semantic_scope_index_in_snapshot,
};
use crate::runtime::governance_store::GovernanceIntentEnsureOutcome;
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;

use super::experience::verify_json_preconditions_in_snapshot;
use super::feedback_common::{
    checked_increment, moved_to_terminal_index, read_job_in_snapshot,
    read_required_scope_index_in_snapshot, read_required_subject_root_in_snapshot,
    read_scope_index_in_snapshot, reconciliation_block_reason, same_intent, sort_job_refs,
    updated_active_index, validate_scope, TranscriptLearningSource,
};
use super::{
    encode, json_exact_or_absent, merge_preconditions_with_stage, put_json,
    PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProceduralIntentEnsureOutcome {
    Created,
    AlreadyPresent,
}

#[allow(dead_code)]
pub(crate) fn plan_compaction_governance_job_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &PostTurnGovernanceJob,
    now_secs: u64,
    mutations: &mut Vec<Mutation>,
    preconditions: &mut Vec<Precondition>,
) -> Result<()> {
    let stage = "post_turn_learning_intents";
    job.validate()?;
    let transcript_pre =
        TranscriptLearningSource::semantic(job)?.read_precondition_in_snapshot(snap)?;
    merge_preconditions_with_stage(preconditions, [transcript_pre], stage)?;
    if let Some(existing) = read_semantic_job_in_snapshot(snap, &job.job_id)? {
        if existing.identity != job.identity
            || existing.transcript_sequence != job.transcript_sequence
            || existing.transcript_digest != job.transcript_digest
        {
            return Err(Error::conflict(
                stage,
                "governance job has divergent source authority",
            ));
        }
        merge_preconditions_with_stage(
            preconditions,
            [json_exact_or_absent(
                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                &job.job_id,
                Some(&existing),
                stage,
            )?],
            stage,
        )?;
        return Ok(());
    }
    plan_missing_semantic_job_in_snapshot(snap, job, now_secs, mutations, preconditions)
}

pub(crate) fn plan_missing_semantic_job_in_snapshot(
    snap: &dyn StorageSnapshot,
    semantic_job: &PostTurnGovernanceJob,
    now_secs: u64,
    mutations: &mut Vec<Mutation>,
    preconditions: &mut Vec<Precondition>,
) -> Result<()> {
    let stage = "post_turn_learning_intents";
    let before_index = read_semantic_scope_index_in_snapshot(snap, &semantic_job.scope_index_key)?;
    let mut after_index = before_index
        .clone()
        .unwrap_or_else(|| PostTurnGovernanceScopeIndexV4::empty(&semantic_job.identity, now_secs));
    if after_index.active_jobs.len() >= MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS {
        return Err(Error::config(
            stage,
            "semantic active job scope capacity is exhausted",
        ));
    }
    after_index
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(semantic_job));
    after_index.active_jobs.compact_sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.job_id.cmp(&right.job_id))
    });
    if before_index.is_some() {
        after_index.index_revision = checked_increment(
            after_index.index_revision,
            stage,
            "semantic scope index revision overflow",
        )?;
    }
    after_index.updated_at = monotonic_job_ts(now_secs, after_index.updated_at);
    after_index.validate()?;
    merge_preconditions_with_stage(
        preconditions,
        [
            Precondition::JsonAbsent {
                namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                key: semantic_job.job_id.clone(),
            },
            json_exact_or_absent(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &semantic_job.scope_index_key,
                before_index.as_ref(),
                stage,
            )?,
        ],
        stage,
    )?;
    mutations.extend([
        put_json(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &semantic_job.job_id,
            encode(semantic_job, stage)?,
        ),
        put_json(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &semantic_job.scope_index_key,
            encode(&after_index, stage)?,
        ),
    ]);
    append_binding_reference_mutation(
        snap,
        &semantic_job.execution_binding,
        now_secs,
        mutations,
        preconditions,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_post_turn_learning_intents(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    semantic_job: &PostTurnGovernanceJob,
    procedural_job: Option<&ProceduralFeedbackJobV2>,
    now_secs: u64,
    additional_preconditions: &[Precondition],
) -> Result<(
    GovernanceIntentEnsureOutcome,
    Option<ProceduralIntentEnsureOutcome>,
)> {
    let stage = "post_turn_learning_intents";
    runtime_budget.validate_for_admission(super::current_unix_secs())?;
    semantic_job.validate()?;
    if let Some(job) = procedural_job {
        job.validate()?;
        validate_scope(scope, job, stage)?;
        let source = job.feedback_source()?;
        if source.identity.memory_space_id != semantic_job.identity.memory_space_id
            || source.identity.mounted_subject_id != semantic_job.identity.mounted_subject_id
            || source.identity.channel_id != semantic_job.identity.channel_id
            || source.identity.chat_id != semantic_job.identity.chat_id
            || source.identity.conversation_id != semantic_job.identity.conversation_id
            || source.identity.turn_id != semantic_job.identity.turn_id
            || source.transcript_sequence != semantic_job.transcript_sequence
            || source.transcript_digest != semantic_job.transcript_digest
        {
            return Err(Error::invalid_input(
                stage,
                "semantic and procedural intents must bind the same canonical transcript",
            ));
        }
    }

    enum Plan {
        Present(
            GovernanceIntentEnsureOutcome,
            Option<ProceduralIntentEnsureOutcome>,
        ),
        Commit {
            batch: WriteBatch,
            semantic_outcome: GovernanceIntentEnsureOutcome,
            procedural_outcome: Option<ProceduralIntentEnsureOutcome>,
        },
    }

    let plan = storage.with_snapshot(|snap| {
        let semantic_existing = read_semantic_job_in_snapshot(snap, &semantic_job.job_id)?;
        if semantic_existing.as_ref().is_some_and(|existing| {
            existing.identity != semantic_job.identity
                || existing.transcript_sequence != semantic_job.transcript_sequence
                || existing.transcript_digest != semantic_job.transcript_digest
        }) {
            return Err(Error::conflict(
                stage,
                "semantic job identity has divergent transcript authority",
            ));
        }
        let procedural_existing = procedural_job
            .map(|job| read_job_in_snapshot(snap, &job.job_id))
            .transpose()?
            .flatten();
        if let (Some(existing), Some(job)) = (procedural_existing.as_ref(), procedural_job) {
            if !same_intent(existing, job) {
                return Err(Error::conflict(
                    stage,
                    "procedural job identity has divergent learning evidence",
                ));
            }
        }
        let semantic_outcome = if semantic_existing.is_some() {
            GovernanceIntentEnsureOutcome::AlreadyPresent
        } else {
            GovernanceIntentEnsureOutcome::Created
        };
        let procedural_outcome = procedural_job.map(|_| {
            if procedural_existing.is_some() {
                ProceduralIntentEnsureOutcome::AlreadyPresent
            } else {
                ProceduralIntentEnsureOutcome::Created
            }
        });
        if semantic_existing.is_some()
            && (procedural_job.is_none() || procedural_existing.is_some())
        {
            return Ok(Plan::Present(semantic_outcome, procedural_outcome));
        }

        let mut mutations = Vec::new();
        let mut preconditions = vec![TranscriptLearningSource::semantic(semantic_job)?
            .read_precondition_in_snapshot(snap)?];
        merge_preconditions_with_stage(
            &mut preconditions,
            additional_preconditions.iter().cloned(),
            stage,
        )?;
        if let Some(job) = procedural_job {
            TranscriptLearningSource::procedural(job)?.require_precondition(&preconditions)?;
        }
        if semantic_existing.is_none() {
            plan_missing_semantic_job_in_snapshot(
                snap,
                semantic_job,
                now_secs,
                &mut mutations,
                &mut preconditions,
            )?;
        }
        if let Some(job) = procedural_job.filter(|_| procedural_existing.is_none()) {
            let before_index = read_scope_index_in_snapshot(snap, &job.discovery_root_key)?;
            let mut after_index = match before_index.clone() {
                Some(index) => index,
                None => ProceduralFeedbackScopeIndexV2::empty(
                    &job.feedback_source()?.identity.producer_scope(),
                    now_secs,
                )?,
            };
            if after_index.active_jobs.len() >= MAX_PROCEDURAL_FEEDBACK_ACTIVE_JOBS {
                return Err(Error::config(
                    stage,
                    "procedural job scope active capacity is exhausted",
                ));
            }
            after_index
                .active_jobs
                .push(ProceduralFeedbackJobRefV2::from_job(job));
            sort_job_refs(&mut after_index.active_jobs);
            if before_index.is_some() {
                after_index.index_revision = checked_increment(
                    after_index.index_revision,
                    stage,
                    "procedural scope index revision overflow",
                )?;
            }
            after_index.updated_at = monotonic_job_ts(now_secs, after_index.updated_at);
            after_index.validate()?;
            merge_preconditions_with_stage(
                &mut preconditions,
                [
                    Precondition::JsonAbsent {
                        namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
                        key: job.job_id.clone(),
                    },
                    json_exact_or_absent(
                        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                        &job.discovery_root_key,
                        before_index.as_ref(),
                        stage,
                    )?,
                ],
                stage,
            )?;
            mutations.extend([
                put_json(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &job.job_id,
                    encode(job, stage)?,
                ),
                put_json(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &job.discovery_root_key,
                    encode(&after_index, stage)?,
                ),
            ]);
        }
        verify_json_preconditions_in_snapshot(snap, &preconditions)?;
        let mut batch = WriteBatch::new(format!(
            "post_turn_learning_intents_{}",
            semantic_job.identity.turn_id
        ));
        batch.preconditions = preconditions;
        batch.mutations = mutations;
        let tx_id = batch.transaction_id.clone();
        crate::runtime::scoped_adapters::commit_validators::append_governed_write_events_for_mutations(
            snap,
            scope,
            "post_turn.learning.enqueue",
            &tx_id,
            now_secs,
            &mut batch,
        )?;
        Ok(Plan::Commit {
            batch,
            semantic_outcome,
            procedural_outcome,
        })
    })?;

    match plan {
        Plan::Present(semantic_outcome, procedural_outcome) => {
            Ok((semantic_outcome, procedural_outcome))
        }
        Plan::Commit {
            batch,
            semantic_outcome,
            procedural_outcome,
        } => match storage.commit(batch) {
            Ok(_) => Ok((semantic_outcome, procedural_outcome)),
            Err(conflict @ Error::Conflict { .. }) => {
                let both_present = storage.with_snapshot(|snap| {
                    let semantic_now = read_semantic_job_in_snapshot(snap, &semantic_job.job_id)?;
                    let procedural_now = procedural_job
                        .map(|job| read_job_in_snapshot(snap, &job.job_id))
                        .transpose()?
                        .flatten();
                    Ok(semantic_now.as_ref().is_some_and(|existing| {
                        existing.identity == semantic_job.identity
                            && existing.transcript_sequence == semantic_job.transcript_sequence
                            && existing.transcript_digest == semantic_job.transcript_digest
                    }) && procedural_job.is_none_or(|job| {
                        procedural_now
                            .as_ref()
                            .is_some_and(|existing| same_intent(existing, job))
                    }))
                })?;
                if both_present {
                    Ok((
                        GovernanceIntentEnsureOutcome::AlreadyPresent,
                        procedural_job.map(|_| ProceduralIntentEnsureOutcome::AlreadyPresent),
                    ))
                } else {
                    Err(conflict)
                }
            }
            Err(other) => Err(other),
        },
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_procedural_feedback_intents(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    identity: &ProceduralFeedbackIdentityV1,
    jobs: &[ProceduralFeedbackJobV2],
    cursor_sequence: u64,
    cursor_turn_id: &str,
    now_secs: u64,
) -> Result<usize> {
    let stage = "procedural_feedback_reconcile";
    runtime_budget.validate_for_admission(super::current_unix_secs())?;
    identity.validate()?;
    if scope.memory_space_id != identity.memory_space_id
        || scope.subject_id != identity.mounted_subject_id
        || scope.channel != identity.channel_id
        || scope.chat_id != identity.chat_id
        || cursor_sequence == 0
        || cursor_turn_id.trim().is_empty()
        || cursor_turn_id.trim() != cursor_turn_id
    {
        return Err(Error::invalid_input(
            stage,
            "scope and transcript cursor must bind one canonical procedural scope",
        ));
    }

    let (batch, created) = storage.with_snapshot(|snap| {
        let scope_index_key = identity.scope_id();
        let before_index = read_scope_index_in_snapshot(snap, &scope_index_key)?;
        let mut after_index = match before_index.clone() {
            Some(index) => index,
            None => ProceduralFeedbackScopeIndexV2::empty(&identity.producer_scope(), now_secs)?,
        };
        if after_index
            .reconciliation_cursor(&identity.conversation_id)
            .is_some_and(|cursor| cursor_sequence <= cursor.sequence)
        {
            return Err(Error::conflict(
                stage,
                "reconciliation cursor must advance monotonically",
            ));
        }
        let mut preconditions = vec![json_exact_or_absent(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &scope_index_key,
            before_index.as_ref(),
            stage,
        )?];
        let mut mutations = Vec::new();
        let mut created = 0usize;
        for job in jobs {
            job.validate()?;
            validate_scope(scope, job, stage)?;
            let source = job.feedback_source()?;
            if job.discovery_root_key != scope_index_key
                || source.identity.conversation_id != identity.conversation_id
                || source.transcript_sequence > cursor_sequence
            {
                return Err(Error::invalid_input(
                    stage,
                    "reconciliation jobs cross their exact scope or cursor page",
                ));
            }
            match read_job_in_snapshot(snap, &job.job_id)? {
                Some(existing) if same_intent(&existing, job) => {
                    merge_preconditions_with_stage(
                        &mut preconditions,
                        [json_exact_or_absent(
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                            &job.job_id,
                            Some(&existing),
                            stage,
                        )?],
                        stage,
                    )?;
                }
                Some(_) => {
                    return Err(Error::conflict(
                        stage,
                        "deterministic procedural job identity has divergent evidence authority",
                    ));
                }
                None => {
                    let transcript_pre = TranscriptLearningSource::procedural(job)?
                        .read_precondition_in_snapshot(snap)?;
                    if after_index.active_jobs.len() >= MAX_PROCEDURAL_FEEDBACK_ACTIVE_JOBS {
                        return Err(Error::config(
                            stage,
                            "exact procedural scope active-job capacity is exhausted",
                        ));
                    }
                    merge_preconditions_with_stage(
                        &mut preconditions,
                        [
                            transcript_pre,
                            Precondition::JsonAbsent {
                                namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
                                key: job.job_id.clone(),
                            },
                        ],
                        stage,
                    )?;
                    mutations.push(put_json(
                        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                        &job.job_id,
                        encode(job, stage)?,
                    ));
                    after_index
                        .active_jobs
                        .push(ProceduralFeedbackJobRefV2::from_job(job));
                    created = created.saturating_add(1);
                }
            }
        }
        sort_job_refs(&mut after_index.active_jobs);
        let monotonic_now = monotonic_job_ts(now_secs, after_index.updated_at);
        after_index.set_reconciliation_cursor(ProceduralFeedbackReconciliationCursorV1 {
            conversation_id: identity.conversation_id.clone(),
            sequence: cursor_sequence,
            turn_id: cursor_turn_id.to_string(),
            updated_at: monotonic_now,
        })?;
        if before_index.is_some() {
            after_index.index_revision = checked_increment(
                after_index.index_revision,
                stage,
                "scope index revision overflow",
            )?;
        }
        after_index.updated_at = monotonic_now;
        after_index.validate()?;
        mutations.push(put_json(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &scope_index_key,
            encode(&after_index, stage)?,
        ));
        let mut batch = WriteBatch::new(format!(
            "procedural_feedback_reconcile_{}_{}",
            scope_index_key, cursor_sequence
        ));
        batch.preconditions = preconditions;
        batch.mutations = mutations;
        Ok((batch, created))
    })?;

    storage.commit(batch)?;
    Ok(created)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn claim_procedural_feedback_job(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_until: u64,
    now_secs: u64,
) -> Result<ProceduralFeedbackJobV2> {
    let stage = "procedural_feedback_claim";
    runtime_budget.validate_for_admission(super::current_unix_secs())?;
    if lease_owner.trim().is_empty() || lease_owner.trim() != lease_owner || lease_until <= now_secs
    {
        return Err(Error::invalid_input(
            stage,
            "canonical lease owner and future deadline are required",
        ));
    }
    let (batch, after_job) = storage.with_snapshot(|snap| {
        let before_job = read_job_in_snapshot(snap, job_id)?
            .ok_or_else(|| Error::not_found(stage, "procedural feedback job not found"))?;
        validate_scope(scope, &before_job, stage)?;
        let after_job = before_job.claim(lease_owner, lease_until, now_secs)?;
        let batch = build_job_state_transition_batch_in_snapshot(
            snap,
            "post_turn.procedural.claim",
            &before_job,
            &after_job,
            now_secs,
        )?;
        Ok((batch, after_job))
    })?;
    storage.commit(batch)?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn retry_procedural_feedback_job(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    error_class: ProceduralFeedbackErrorClassV1,
    now_secs: u64,
) -> Result<ProceduralFeedbackJobV2> {
    let stage = "procedural_feedback_retry";
    runtime_budget.validate_for_admission(super::current_unix_secs())?;
    if !error_class.retryable() {
        return Err(Error::invalid_input(
            stage,
            "non-retryable error must use repair-required transition",
        ));
    }
    let (batch, after_job) = storage.with_snapshot(|snap| {
        let before_job = read_job_in_snapshot(snap, job_id)?
            .ok_or_else(|| Error::not_found(stage, "procedural feedback job not found"))?;
        validate_scope(scope, &before_job, stage)?;
        let mut after_job = before_job.clone();
        after_job.apply_retry(lease_owner, lease_epoch, error_class, now_secs)?;
        let batch = build_job_state_transition_batch_in_snapshot(
            snap,
            "post_turn.procedural.retry",
            &before_job,
            &after_job,
            now_secs,
        )?;
        Ok((batch, after_job))
    })?;
    storage.commit(batch)?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn terminate_procedural_feedback_job(
    storage: &MemoryStorage,
    scope: &StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    error_class: ProceduralFeedbackErrorClassV1,
    now_secs: u64,
) -> Result<ProceduralFeedbackJobV2> {
    let stage = "procedural_feedback_repair_required";
    runtime_budget.validate_for_admission(super::current_unix_secs())?;
    let (batch, after_job) = storage.with_snapshot(|snap| {
        let before_job = read_job_in_snapshot(snap, job_id)?
            .ok_or_else(|| Error::not_found(stage, "procedural feedback job not found"))?;
        validate_scope(scope, &before_job, stage)?;
        let mut after_job = before_job.clone();
        after_job.apply_terminate(lease_owner, lease_epoch, error_class, now_secs)?;
        let operation = if after_job.status == ProceduralFeedbackJobStatusV1::Cancelled {
            "post_turn.procedural.authority_denied"
        } else {
            "post_turn.procedural.repair_required"
        };
        let batch = build_job_state_transition_batch_in_snapshot(
            snap,
            operation,
            &before_job,
            &after_job,
            now_secs,
        )?;
        Ok((batch, after_job))
    })?;
    storage.commit(batch)?;
    Ok(after_job)
}

fn build_job_state_transition_batch_in_snapshot(
    snap: &dyn StorageSnapshot,
    operation: &str,
    before_job: &ProceduralFeedbackJobV2,
    after_job: &ProceduralFeedbackJobV2,
    now_secs: u64,
) -> Result<WriteBatch> {
    let stage = "procedural_feedback_transition";
    let tx_id = format!(
        "{}_{}_{}",
        operation.replace('.', "_"),
        after_job.job_id,
        after_job.state_revision
    );
    match &before_job.work {
        ProceduralLearningWorkV1::Feedback { .. } => {
            let before_index = read_required_scope_index_in_snapshot(snap, before_job, stage)?;
            let after_index = if after_job.status.is_terminal() {
                moved_to_terminal_index(&before_index, before_job, after_job, now_secs, stage)?
            } else {
                updated_active_index(&before_index, before_job, after_job, now_secs, stage)?
            };
            let mut batch = WriteBatch::new(tx_id);
            batch.preconditions = vec![
                json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &before_job.job_id,
                    Some(before_job),
                    stage,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &before_job.discovery_root_key,
                    Some(&before_index),
                    stage,
                )?,
            ];
            batch.mutations = vec![
                put_json(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &after_job.job_id,
                    encode(after_job, stage)?,
                ),
                put_json(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &before_job.discovery_root_key,
                    encode(&after_index, stage)?,
                ),
            ];
            Ok(batch)
        }
        ProceduralLearningWorkV1::Reconcile { source } => {
            let before_root = read_required_subject_root_in_snapshot(
                snap,
                &before_job.discovery_root_key,
                stage,
            )?;
            if before_root.retained_work.last() != Some(&source.reference()?) {
                return Err(Error::conflict(
                    stage,
                    "reconciliation was superseded by a newer epoch",
                ));
            }
            let mut mutations = vec![put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &after_job.job_id,
                encode(after_job, stage)?,
            )];
            if after_job.status.is_terminal()
                || after_job.status == ProceduralFeedbackJobStatusV1::BlockedCapacity
            {
                let reason = reconciliation_block_reason(after_job);
                let after_root =
                    before_root.block(source, reason, MAX_PROCEDURAL_SUBJECT_SCOPES)?;
                mutations.push(put_json(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    &after_root.physical_key,
                    encode(&after_root, stage)?,
                ));
            }
            let mut batch = WriteBatch::new(tx_id);
            batch.preconditions = vec![
                json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &before_job.job_id,
                    Some(before_job),
                    stage,
                )?,
                json_exact_or_absent(
                    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                    &before_root.physical_key,
                    Some(&before_root),
                    stage,
                )?,
            ];
            batch.mutations = mutations;
            Ok(batch)
        }
    }
}
