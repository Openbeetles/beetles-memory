//! Shared helpers, CAS index/root transitions, reconciliation intent planning,
//! and canonical transcript source fencing for `procedural_store` over `MemoryStorage`.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    monotonic_job_ts, post_turn_governance_turn_header_digest, ConversationKey,
    MemoryMutationReceipt, PostTurnGovernanceJob, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackErrorClassV1, ProceduralFeedbackJobRefV2, ProceduralFeedbackJobStatusV1,
    ProceduralFeedbackJobV2, ProceduralFeedbackMethodDispositionV1, ProceduralFeedbackScopeIndexV2,
    ProceduralLearningReceiptV1, ProceduralLearningWorkV1, ProceduralReconciliationBlockV1,
    ProceduralReconciliationTriggerV1, ProceduralReconciliationWorkV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, ProceduralSubjectValidityStateV1, TranscriptTurnHeader,
    MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS, MAX_PROCEDURAL_SUBJECT_SCOPES,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::governance_store::digest::hash_mutations_and_preconditions;
use crate::runtime::recall_store::procedural_receipts::validate_reconciliation_checkpoint_commitment;
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition, StoreEventScope};

use super::{
    decode, digest_serialized, encode, json_exact_or_absent, put_json,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

pub(crate) const PROCEDURAL_RECONCILIATION_MAX_ATTEMPTS: u32 = 5;

pub(crate) fn is_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn checked_increment(
    value: u64,
    stage: &'static str,
    message: &'static str,
) -> Result<u64> {
    value
        .checked_add(1)
        .ok_or_else(|| Error::config(stage, message))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn procedural_feedback_plan_digest(
    job_id: &str,
    leased_state_revision: u64,
    experience_mutations: &[Mutation],
    experience_preconditions: &[Precondition],
    applied_owner_bindings: &[ProceduralAppliedOwnerBindingV1],
    accepted_count: u32,
    partially_accepted_count: u32,
    method_dispositions: &[ProceduralFeedbackMethodDispositionV1],
    deferred_count: u32,
    rejected_count: u32,
    changed_count: u32,
) -> Result<String> {
    let stage = "procedural_feedback_complete";
    let mutation_plan_digest =
        hash_mutations_and_preconditions(experience_mutations, experience_preconditions, stage)?;
    digest_serialized(
        "procedural_feedback_plan_digest_v2",
        &(
            job_id,
            leased_state_revision,
            mutation_plan_digest,
            applied_owner_bindings,
            accepted_count,
            partially_accepted_count,
            method_dispositions,
            deferred_count,
            rejected_count,
            changed_count,
        ),
        stage,
    )
}

pub(crate) fn reconciliation_block_reason(
    job: &ProceduralFeedbackJobV2,
) -> ProceduralReconciliationBlockV1 {
    match job.last_error_class {
        Some(ProceduralFeedbackErrorClassV1::BudgetExceeded) => {
            ProceduralReconciliationBlockV1::Capacity
        }
        Some(
            ProceduralFeedbackErrorClassV1::EvidenceUnavailable
            | ProceduralFeedbackErrorClassV1::RegistryUnavailable,
        ) => ProceduralReconciliationBlockV1::SourceUnavailable,
        _ => ProceduralReconciliationBlockV1::RepairRequired,
    }
}

/// Validates exact closure between a subject validity root and its durable reconciliation job.
pub(crate) fn validate_subject_reconciliation_job(
    root: &ProceduralSubjectValidityRootV1,
    job: &ProceduralFeedbackJobV2,
) -> Result<()> {
    let stage = "procedural_reconciliation_status";
    let invalid = || Error::config(stage, "subject validity and exact durable job differ");
    job.validate()?;
    let ProceduralLearningWorkV1::Reconcile { source } = &job.work else {
        return Err(invalid());
    };
    let reference = source.reference()?;
    if source.scope != root.scope
        || job.discovery_root_key != root.physical_key
        || reference.target_epoch != root.validity_epoch
        || !root.retained_work.contains(&reference)
    {
        return Err(invalid());
    }
    let closes = match (&root.state, &job.receipt) {
        (
            ProceduralSubjectValidityStateV1::Ready {
                completion: Some(completion),
            },
            Some(ProceduralLearningReceiptV1::Reconcile { receipt }),
        ) => {
            job.status == ProceduralFeedbackJobStatusV1::Succeeded
                && completion.work == reference
                && completion.receipt_digest == receipt.canonical_digest()?
        }
        (ProceduralSubjectValidityStateV1::Reconciling { work }, None) => {
            work == &reference && job.status.is_active()
        }
        (ProceduralSubjectValidityStateV1::Blocked { work, reason }, None) => {
            work == &reference
                && matches!(
                    job.status,
                    ProceduralFeedbackJobStatusV1::RepairRequired
                        | ProceduralFeedbackJobStatusV1::DeadLetter
                        | ProceduralFeedbackJobStatusV1::BlockedCapacity
                )
                && *reason == reconciliation_block_reason(job)
        }
        _ => false,
    };
    if !closes {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_scope(
    scope: &StoreEventScope,
    job: &ProceduralFeedbackJobV2,
    stage: &'static str,
) -> Result<()> {
    let subject = job.work.subject_scope();
    if scope.memory_space_id != subject.memory_space_id
        || scope.subject_id != subject.mounted_subject_id
        || matches!(
            &job.work,
            ProceduralLearningWorkV1::Feedback { source }
                if scope.channel != source.identity.channel_id
                    || scope.chat_id != source.identity.chat_id
        )
    {
        return Err(Error::invalid_input(
            stage,
            "Store event scope differs from procedural job identity",
        ));
    }
    Ok(())
}

pub(crate) fn validate_active_lease(
    job: &ProceduralFeedbackJobV2,
    lease_owner: &str,
    lease_epoch: u64,
    now_secs: u64,
    stage: &'static str,
) -> Result<()> {
    if job.status != ProceduralFeedbackJobStatusV1::Leased
        || job.lease_owner.as_deref() != Some(lease_owner)
        || job.lease_epoch != lease_epoch
        || job.lease_until.is_none_or(|deadline| deadline <= now_secs)
    {
        return Err(Error::conflict(
            stage,
            "operation authority differs from the active unexpired procedural lease",
        ));
    }
    Ok(())
}

pub(crate) fn same_intent(left: &ProceduralFeedbackJobV2, right: &ProceduralFeedbackJobV2) -> bool {
    left.work == right.work
}

pub(crate) fn sort_job_refs(values: &mut [ProceduralFeedbackJobRefV2]) {
    values.compact_sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.job_id.cmp(&right.job_id))
    });
}

pub(crate) fn validate_persisted_reconciliation_checkpoint_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &ProceduralFeedbackJobV2,
) -> Result<()> {
    let stage = "procedural_reconciliation_checkpoint_proof";
    job.validate()?;
    if let Some(authority) = &job.checkpoint_authority {
        let receipt_value = snap
            .get_json(
                MEMORY_MUTATION_RECEIPT_NAMESPACE,
                &authority.operation.storage_key(),
            )?
            .ok_or_else(|| Error::config(stage, "checkpoint mutation proof is missing"))?;
        let receipt: MemoryMutationReceipt = decode(&receipt_value, stage)?;
        receipt.validate_contract()?;
        receipt.business_result_digest()?;
        validate_reconciliation_checkpoint_commitment(job, &receipt)?;
    }
    Ok(())
}

pub(crate) fn read_job_in_snapshot(
    snap: &dyn StorageSnapshot,
    job_id: &str,
) -> Result<Option<ProceduralFeedbackJobV2>> {
    let stage = "procedural_feedback_read";
    let Some(value) = snap.get_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, job_id)? else {
        return Ok(None);
    };
    let job: ProceduralFeedbackJobV2 = decode(&value, stage)?;
    validate_persisted_reconciliation_checkpoint_in_snapshot(snap, &job)?;
    Ok(Some(job))
}

pub(crate) fn read_scope_index_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope_index_key: &str,
) -> Result<Option<ProceduralFeedbackScopeIndexV2>> {
    let stage = "procedural_feedback_read";
    let Some(value) = snap.get_json(PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, scope_index_key)?
    else {
        return Ok(None);
    };
    let index: ProceduralFeedbackScopeIndexV2 = decode(&value, stage)?;
    index.validate()?;
    Ok(Some(index))
}

pub(crate) fn read_required_scope_index_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &ProceduralFeedbackJobV2,
    stage: &'static str,
) -> Result<ProceduralFeedbackScopeIndexV2> {
    read_scope_index_in_snapshot(snap, &job.discovery_root_key)?.ok_or_else(|| {
        Error::config(
            stage,
            "procedural feedback job is missing its exact scope index",
        )
    })
}

pub(crate) fn read_required_subject_root_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &str,
    stage: &'static str,
) -> Result<ProceduralSubjectValidityRootV1> {
    let value = snap
        .get_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, key)?
        .ok_or_else(|| Error::config(stage, "procedural subject validity root is missing"))?;
    let root: ProceduralSubjectValidityRootV1 = decode(&value, stage)?;
    root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    if root.physical_key != key {
        return Err(Error::config(
            stage,
            "procedural subject validity physical key differs",
        ));
    }
    Ok(root)
}

pub(crate) fn updated_active_index(
    before: &ProceduralFeedbackScopeIndexV2,
    before_job: &ProceduralFeedbackJobV2,
    after_job: &ProceduralFeedbackJobV2,
    now_secs: u64,
    stage: &'static str,
) -> Result<ProceduralFeedbackScopeIndexV2> {
    let mut after = before.clone();
    let reference = after
        .active_jobs
        .iter_mut()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the active job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    *reference = ProceduralFeedbackJobRefV2::from_job(after_job);
    sort_job_refs(&mut after.active_jobs);
    after.index_revision =
        checked_increment(after.index_revision, stage, "scope index revision overflow")?;
    after.updated_at = monotonic_job_ts(now_secs, before.updated_at);
    after.validate()?;
    Ok(after)
}

pub(crate) fn outside_recent_procedural_terminal_window(
    job: &ProceduralFeedbackJobV2,
    index: &ProceduralFeedbackScopeIndexV2,
) -> bool {
    if !job.status.is_terminal()
        || index.recent_terminal_jobs.len() != MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS
    {
        return false;
    }
    let Some(oldest) = index.recent_terminal_jobs.first() else {
        return false;
    };
    (job.created_at, job.job_id.as_str()) < (oldest.created_at, oldest.job_id.as_str())
}

pub(crate) fn moved_to_terminal_index(
    before: &ProceduralFeedbackScopeIndexV2,
    before_job: &ProceduralFeedbackJobV2,
    after_job: &ProceduralFeedbackJobV2,
    now_secs: u64,
    stage: &'static str,
) -> Result<ProceduralFeedbackScopeIndexV2> {
    let mut after = before.clone();
    let reference = after
        .active_jobs
        .iter()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the active job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    after
        .active_jobs
        .retain(|reference| reference.job_id != before_job.job_id);
    if after
        .recent_terminal_jobs
        .iter()
        .any(|reference| reference.job_id == after_job.job_id)
    {
        return Err(Error::conflict(
            stage,
            "scope index already contains the terminal procedural job ref",
        ));
    }
    after
        .recent_terminal_jobs
        .push(ProceduralFeedbackJobRefV2::from_job(after_job));
    sort_job_refs(&mut after.recent_terminal_jobs);
    if after.recent_terminal_jobs.len() > MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS {
        let excess =
            after.recent_terminal_jobs.len() - MAX_PROCEDURAL_FEEDBACK_RECENT_TERMINAL_JOBS;
        after.recent_terminal_jobs.drain(..excess);
    }
    after.index_revision =
        checked_increment(after.index_revision, stage, "scope index revision overflow")?;
    after.updated_at = monotonic_job_ts(now_secs, before.updated_at);
    after.validate()?;
    Ok(after)
}

/// Plans a new reconciliation epoch for the subject's single lane and supersedes
/// any previous active reconciliation job within the same atomic `WriteBatch`.
pub(crate) fn plan_subject_reconciliation_in_snapshot(
    snap: &dyn StorageSnapshot,
    before: &ProceduralSubjectValidityRootV1,
    trigger: ProceduralReconciliationTriggerV1,
    now_secs: u64,
) -> Result<(
    ProceduralSubjectValidityRootV1,
    Vec<Mutation>,
    Vec<Precondition>,
)> {
    let stage = "procedural_reconciliation_intent";
    before.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    let work = ProceduralReconciliationWorkV1 {
        scope: before.scope.clone(),
        target_epoch: checked_increment(before.validity_epoch, stage, "validity epoch overflow")?,
        trigger,
    };
    let job = ProceduralFeedbackJobV2::pending_work(
        ProceduralLearningWorkV1::Reconcile {
            source: work.clone(),
        },
        PROCEDURAL_RECONCILIATION_MAX_ATTEMPTS,
        now_secs,
    )?;
    let after = before.begin(&work, MAX_PROCEDURAL_SUBJECT_SCOPES)?;
    let mut mutations = vec![put_json(
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        &job.job_id,
        encode(&job, stage)?,
    )];
    let mut preconditions = vec![Precondition::JsonAbsent {
        namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
        key: job.job_id.clone(),
    }];
    if let Some(previous) = before.retained_work.last() {
        let previous_job = read_job_in_snapshot(snap, &previous.job_id)?
            .ok_or_else(|| Error::config(stage, "previous reconciliation job is missing"))?;
        if previous_job.work.identity()? != (previous.job_id.clone(), before.physical_key.clone()) {
            return Err(Error::config(
                stage,
                "previous reconciliation job differs from its retained identity",
            ));
        }
        preconditions.push(json_exact_or_absent(
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &previous.job_id,
            Some(&previous_job),
            stage,
        )?);
        let mut cancelled = previous_job.clone();
        if cancelled.apply_cancel(now_secs, stage)? {
            mutations.push(put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &cancelled.job_id,
                encode(&cancelled, stage)?,
            ));
        }
    }
    Ok((after, mutations, preconditions))
}

pub(crate) struct TranscriptLearningSource<'a> {
    pub(crate) key: ConversationKey,
    pub(crate) subject_id: &'a str,
    pub(crate) turn_id: &'a str,
    pub(crate) sequence: u64,
    transcript_digest: &'a str,
    learning_evidence_digest: Option<&'a str>,
}

impl<'a> TranscriptLearningSource<'a> {
    pub(crate) fn procedural(job: &'a ProceduralFeedbackJobV2) -> Result<Self> {
        let source = job.feedback_source()?;
        Ok(Self {
            key: ConversationKey::new(
                &source.identity.memory_space_id,
                &source.identity.channel_id,
                &source.identity.conversation_id,
            )?,
            subject_id: &source.identity.mounted_subject_id,
            turn_id: &source.identity.turn_id,
            sequence: source.transcript_sequence,
            transcript_digest: &source.transcript_digest,
            learning_evidence_digest: Some(&source.learning_evidence_digest),
        })
    }

    pub(crate) fn semantic(job: &'a PostTurnGovernanceJob) -> Result<Self> {
        Ok(Self {
            key: ConversationKey::new(
                &job.identity.memory_space_id,
                &job.identity.channel_id,
                &job.identity.conversation_id,
            )?,
            subject_id: &job.identity.mounted_subject_id,
            turn_id: &job.identity.turn_id,
            sequence: job.transcript_sequence,
            transcript_digest: &job.transcript_digest,
            learning_evidence_digest: None,
        })
    }

    pub(crate) fn storage_key(&self) -> String {
        TranscriptTurnHeader::storage_key_for(&self.key, self.subject_id, self.turn_id)
    }

    pub(crate) fn validate_record(&self, value: &Value) -> Result<TranscriptTurnHeader> {
        let stage = "post_turn_learning_source_fence";
        let header: TranscriptTurnHeader = decode(value, stage)?;
        if !header.turn_phase.is_settled()
            || header.key != self.key
            || header.mounted_subject_id != self.subject_id
            || header.turn_id != self.turn_id
            || header.turn_seq != self.sequence
            || !header.permits_post_turn_learning()
            || post_turn_governance_turn_header_digest(&header)? != self.transcript_digest
            || self.learning_evidence_digest.is_some_and(|expected| {
                header.learning_evidence.as_deref().is_none_or(|evidence| {
                    evidence.learning_evidence_digest != expected
                        || evidence.memory_space_id != self.key.memory_space_id
                        || evidence.mounted_subject_id != self.subject_id
                        || evidence.conversation_id != self.key.conversation_id
                        || evidence.turn_id != self.turn_id
                })
            })
        {
            return Err(Error::conflict(
                stage,
                "canonical source no longer authorizes the exact learning intent",
            ));
        }
        Ok(header)
    }

    pub(crate) fn read_document_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
    ) -> Result<(String, Value)> {
        let key = self.storage_key();
        let value = snap
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &key)?
            .ok_or_else(|| {
                Error::conflict(
                    "post_turn_learning_source_fence",
                    "canonical learning source is missing",
                )
            })?;
        Ok((key, value))
    }

    pub(crate) fn read_precondition_in_snapshot(
        &self,
        snap: &dyn StorageSnapshot,
    ) -> Result<Precondition> {
        let (key, value) = self.read_document_in_snapshot(snap)?;
        self.validate_record(&value)?;
        Ok(Precondition::JsonExact {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key,
            expected: value,
        })
    }

    pub(crate) fn require_precondition(&self, preconditions: &[Precondition]) -> Result<()> {
        let key = self.storage_key();
        let value = preconditions
            .iter()
            .find_map(|condition| match condition {
                Precondition::JsonExact {
                    namespace,
                    key: candidate,
                    expected,
                } if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE && candidate == &key => {
                    Some(expected)
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::conflict(
                    "post_turn_learning_source_fence",
                    "learning completion requires exact source CAS",
                )
            })?;
        self.validate_record(value).map(|_| ())
    }
}

#[allow(dead_code)]
pub(crate) fn semantic_learning_transcript_precondition_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &PostTurnGovernanceJob,
) -> Result<Precondition> {
    TranscriptLearningSource::semantic(job)?.read_precondition_in_snapshot(snap)
}

#[allow(dead_code)]
pub(crate) fn procedural_feedback_mounted_relationship_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &ProceduralFeedbackJobV2,
) -> Result<Option<String>> {
    let source = TranscriptLearningSource::procedural(job)?;
    let (_, value) = source.read_document_in_snapshot(snap)?;
    let record = source.validate_record(&value)?;
    if record.session_chat_id() != job.feedback_source()?.identity.chat_id {
        return Err(Error::conflict(
            "post_turn_learning_source_fence",
            "canonical source chat differs from the procedural learning intent",
        ));
    }
    Ok(record.mounted_relationship_id)
}

#[allow(dead_code)]
pub(crate) fn subject_scope_root_key(scope: &ProceduralSubjectScopeV1) -> Result<String> {
    scope.root_key()
}
