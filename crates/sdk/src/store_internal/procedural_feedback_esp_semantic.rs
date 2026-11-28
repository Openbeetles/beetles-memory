#[allow(unused_imports)]
use bm_core::compact_runtime::{CompactBTreeExt, CompactSortExt};
use bm_core::memory::{
    ConversationKey, PostTurnGovernanceJob, PostTurnGovernanceJobRefV2,
    PostTurnGovernanceJobStatusV2, PostTurnGovernanceScopeIndexV4, ProceduralFeedbackJobV2,
    TranscriptLifecycleTransition, TranscriptTurnRecord, MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS,
    MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};
use bm_core::{Error, Result};
use serde::{de::DeserializeOwned, Serialize};

use super::super::platform::{transcript_turn_storage_key, StoreOwnerMutationPlan};
use super::super::post_turn_governance::{
    append_binding_reference_mutation, GovernanceIntentEnsureOutcome,
};
use crate::{
    MemoryStoreEventKind, RuntimeBudgetReport, StoreEventScope, StoreJsonPrecondition,
    StoreMutation, StoreMutationBatch, StorePlatform,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProceduralIntentEnsureOutcome {
    #[allow(dead_code)]
    Created,
    #[allow(dead_code)]
    AlreadyPresent,
}

fn encode<T: Serialize>(value: &T, stage: &'static str) -> Result<serde_json::Value> {
    bm_core::compact_runtime::json::to_value(value).map_err(|e| Error::config(stage, e.to_string()))
}

fn decode<T: DeserializeOwned>(value: serde_json::Value, stage: &'static str) -> Result<T> {
    bm_core::compact_runtime::json::from_value(value)
        .map_err(|e| Error::config(stage, e.to_string()))
}

fn put_json(namespace: &str, key: &str, value: serde_json::Value) -> StoreMutation {
    StoreMutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        record_key: key.to_string(),
        value,
        plane: "post_turn_governance".to_string(),
        event_kind: MemoryStoreEventKind::MemoryWrite,
    }
}

pub(crate) fn semantic_learning_transcript_precondition(
    platform: &StorePlatform,
    job: &PostTurnGovernanceJob,
) -> Result<StoreJsonPrecondition> {
    let stage = "post_turn_learning_source_fence";
    let key = ConversationKey::new(
        &job.identity.memory_space_id,
        &job.identity.channel_id,
        &job.identity.conversation_id,
    )?;
    let storage_key =
        transcript_turn_storage_key(&key, &job.identity.mounted_subject_id, &job.identity.turn_id);
    let doc = platform
        .read_json_docs_by_keys("conversation_transcript", std::slice::from_ref(&storage_key))?
        .into_iter()
        .next()
        .ok_or_else(|| Error::conflict_code(stage, "canonical_learning_source_missing"))?;
    let record: TranscriptTurnRecord = decode(doc.value.clone(), stage)?;
    if record.key != key
        || record.subject != job.identity.mounted_subject_id
        || record.turn_id != job.identity.turn_id
        || record.sequence != job.transcript_sequence
        || !record.permits_post_turn_learning()
        || bm_core::memory::post_turn_governance_transcript_digest(&record)?
            != job.transcript_digest
    {
        return Err(Error::conflict_code(
            stage,
            "canonical_source_no_longer_authorizes_intent",
        ));
    }
    Ok(StoreJsonPrecondition::Exact {
        namespace: "conversation_transcript".to_string(),
        key: storage_key,
        value: doc.value,
    })
}

pub(crate) fn ensure_post_turn_learning_intents(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    semantic_job: &PostTurnGovernanceJob,
    procedural_job: Option<&ProceduralFeedbackJobV2>,
    now_secs: u64,
    additional_preconditions: &[StoreJsonPrecondition],
) -> Result<(
    GovernanceIntentEnsureOutcome,
    Option<ProceduralIntentEnsureOutcome>,
)> {
    let stage = "post_turn_learning_intents";
    if procedural_job.is_some() {
        return Err(Error::config_code(stage, "unsupported_plane_on_esp"));
    }
    semantic_job.validate()?;
    let existing = super::super::post_turn_governance::read_job(platform, &semantic_job.job_id)?;
    if let Some(existing) = existing {
        if existing.identity != semantic_job.identity
            || existing.transcript_sequence != semantic_job.transcript_sequence
            || existing.transcript_digest != semantic_job.transcript_digest
        {
            return Err(Error::conflict_code(
                stage,
                "divergent_transcript_authority",
            ));
        }
        return Ok((GovernanceIntentEnsureOutcome::AlreadyPresent, None));
    }
    let mut preconditions = vec![semantic_learning_transcript_precondition(
        platform,
        semantic_job,
    )?];
    preconditions.extend_from_slice(additional_preconditions);
    let before_index = super::super::post_turn_governance::read_scope_index(
        platform,
        &semantic_job.scope_index_key,
    )?;
    let mut after_index = before_index.clone().unwrap_or_else(|| {
        PostTurnGovernanceScopeIndexV4::empty(&semantic_job.identity, now_secs)
    });
    if after_index.active_jobs.len() >= MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS
        || after_index.recent_terminal_jobs.len() >= MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS
    {
        return Err(Error::config_code(stage, "semantic_job_scope_exhausted"));
    }
    after_index
        .active_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(semantic_job));
    after_index.active_jobs.compact_sort_by(|l, r| {
        l.created_at
            .cmp(&r.created_at)
            .then_with(|| l.job_id.cmp(&r.job_id))
    });
    if before_index.is_some() {
        after_index.index_revision = after_index
            .index_revision
            .checked_add(1)
            .ok_or_else(|| Error::config_code(stage, "revision_overflow"))?;
    }
    after_index.updated_at = now_secs;
    after_index.validate()?;
    preconditions.push(StoreJsonPrecondition::Absent {
        namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
        key: semantic_job.job_id.clone(),
    });
    preconditions.push(match before_index.as_ref() {
        Some(idx) => StoreJsonPrecondition::Exact {
            namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
            key: semantic_job.scope_index_key.clone(),
            value: encode(idx, stage)?,
        },
        None => StoreJsonPrecondition::Absent {
            namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
            key: semantic_job.scope_index_key.clone(),
        },
    });
    let mut mutations = vec![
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
    ];
    append_binding_reference_mutation(
        platform,
        &semantic_job.execution_binding,
        now_secs,
        &mut mutations,
        &mut preconditions,
    )?;
    let batch = StoreMutationBatch {
        transaction_id: format!(
            "post_turn_learning_intents_{}",
            semantic_job.identity.turn_id
        ),
        operation: "post_turn.learning.enqueue".to_string(),
        scope,
        mutations,
    };
    if let Err(error) = platform.commit_governed_memory_transaction_with_runtime_budget_at(
        batch,
        &preconditions,
        runtime_budget,
        now_secs,
    ) {
        if super::super::post_turn_governance::read_job(platform, &semantic_job.job_id)?.is_some_and(
            |now| {
                now.identity == semantic_job.identity
                    && now.transcript_sequence == semantic_job.transcript_sequence
                    && now.transcript_digest == semantic_job.transcript_digest
            },
        ) {
            return Ok((GovernanceIntentEnsureOutcome::AlreadyPresent, None));
        }
        return Err(error);
    }
    Ok((GovernanceIntentEnsureOutcome::Created, None))
}

pub(crate) fn plan_transcript_learning_lifecycle(
    platform: &StorePlatform,
    scope: &StoreEventScope,
    records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    transition: TranscriptLifecycleTransition,
    now_secs: u64,
) -> Result<StoreOwnerMutationPlan> {
    let mut plan = StoreOwnerMutationPlan::default();
    let reason = match transition {
        TranscriptLifecycleTransition::Mask => "transcript_masked",
        TranscriptLifecycleTransition::DeleteRaw => "transcript_raw_deleted",
        TranscriptLifecycleTransition::Archive | TranscriptLifecycleTransition::Restore => {
            return Ok(plan)
        }
    };
    let targets = records
        .iter()
        .map(|(r, _)| {
            (
                r.key.memory_space_id.as_str(),
                r.subject.as_str(),
                r.key.channel_id.as_str(),
                r.key.conversation_id.as_str(),
                r.turn_id.as_str(),
            )
        })
        .collect_btree_set();
    let stage = "post_turn_learning_lifecycle";
    for doc in platform.read_json_namespace(POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE)? {
        let before: PostTurnGovernanceScopeIndexV4 = decode(doc.value, stage)?;
        if before.memory_space_id != scope.memory_space_id
            || before.mounted_subject_id != scope.subject_id
        {
            continue;
        }
        let mut after = before.clone();
        for reference in &before.active_jobs {
            let job = super::super::post_turn_governance::read_job(platform, &reference.job_id)?
                .ok_or_else(|| Error::config_code(stage, "missing_semantic_job"))?;
            if !targets.contains(&(
                job.identity.memory_space_id.as_str(),
                job.identity.mounted_subject_id.as_str(),
                job.identity.channel_id.as_str(),
                job.identity.conversation_id.as_str(),
                job.identity.turn_id.as_str(),
            )) {
                continue;
            }
            let mut cancelled = job.clone();
            cancelled.status = PostTurnGovernanceJobStatusV2::Cancelled;
            cancelled.state_revision = job
                .state_revision
                .checked_add(1)
                .ok_or_else(|| Error::config_code(stage, "revision_overflow"))?;
            cancelled.next_attempt_at = None;
            cancelled.lease_owner = None;
            cancelled.lease_until = None;
            cancelled.execution_block_authority = None;
            cancelled.blocking_reason = Some(reason.to_string());
            cancelled.last_error_class = None;
            cancelled.terminal_at = Some(now_secs);
            cancelled.updated_at = now_secs;
            cancelled.validate()?;
            if after.recent_terminal_jobs.len() >= MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS {
                return Err(Error::config_code(stage, "terminal_retention_exhausted"));
            }
            after.active_jobs.retain(|r| r.job_id != job.job_id);
            after
                .recent_terminal_jobs
                .push(PostTurnGovernanceJobRefV2::from_job(&cancelled));
            plan.preconditions.push(StoreJsonPrecondition::Exact {
                namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                key: job.job_id.clone(),
                value: encode(&job, stage)?,
            });
            plan.mutations.push(put_json(
                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                &job.job_id,
                encode(&cancelled, stage)?,
            ));
        }
        if after != before {
            after.recent_terminal_jobs.compact_sort_by(|l, r| {
                r.updated_at
                    .cmp(&l.updated_at)
                    .then_with(|| l.job_id.cmp(&r.job_id))
            });
            after.index_revision = before
                .index_revision
                .checked_add(1)
                .ok_or_else(|| Error::config_code(stage, "revision_overflow"))?;
            after.updated_at = now_secs;
            after.validate()?;
            plan.preconditions.push(StoreJsonPrecondition::Exact {
                namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
                key: before.scope_index_key.clone(),
                value: encode(&before, stage)?,
            });
            plan.mutations.push(put_json(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &before.scope_index_key,
                encode(&after, stage)?,
            ));
        }
    }
    Ok(plan)
}
