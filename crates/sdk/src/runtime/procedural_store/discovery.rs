//! Single-snapshot procedural feedback and reconciliation job discovery over `MemoryStorage`.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    ProceduralFeedbackJobStatusV1, ProceduralFeedbackJobV2, ProceduralFeedbackScopeIndexV2,
    ProceduralProducerScopeV1, ProceduralSubjectScopeV1, ProceduralSubjectValidityRootV1,
    ProceduralSubjectValidityStateV1, MAX_PROCEDURAL_SUBJECT_SCOPES,
};
use bm_core::{Error, Result};

use crate::learning::LearningQueueDiscovery;
use crate::storage::backend::StorageSnapshot;
use crate::storage::MemoryStorage;

use super::feedback_common::validate_subject_reconciliation_job;
use super::{
    decode, PROCEDURAL_FEEDBACK_JOB_NAMESPACE, PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
    PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

const STAGE: &str = "procedural_feedback_discover";

#[allow(dead_code)]
pub(crate) fn discover_procedural_feedback_jobs(
    storage: &MemoryStorage,
    exact_scope: Option<&ProceduralProducerScopeV1>,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
) -> Result<LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>> {
    storage.with_snapshot(|snap| {
        discover_procedural_feedback_jobs_in_snapshot(snap, exact_scope, subject, now_secs)
    })
}

pub(crate) fn discover_procedural_feedback_jobs_in_snapshot(
    snap: &dyn StorageSnapshot,
    exact_scope: Option<&ProceduralProducerScopeV1>,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
) -> Result<LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>> {
    let mut discovery = LearningQueueDiscovery::default();
    if let Some(scope) = exact_scope {
        let (subject_key, subject_root) = read_validated_subject_root_in_snapshot(snap, subject)?;
        observe_producer_scope_in_snapshot(snap, scope, subject, now_secs, &mut discovery)?;
        observe_reconciling_work_in_snapshot(
            snap,
            &subject_key,
            subject_root.as_ref(),
            subject,
            now_secs,
            &mut discovery,
        )?;
        return Ok(discovery);
    }
    let mut cursor = String::new();
    let _ = discover_subject_procedural_feedback_step_in_snapshot(
        snap,
        subject,
        &mut cursor,
        usize::MAX,
        now_secs,
        &mut discovery,
    )?;
    Ok(discovery)
}

#[allow(dead_code)]
pub(crate) fn discover_subject_procedural_feedback_step(
    storage: &MemoryStorage,
    subject: &ProceduralSubjectScopeV1,
    after_scope_key: &mut String,
    max_scopes: usize,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<bool> {
    storage.with_snapshot(|snap| {
        discover_subject_procedural_feedback_step_in_snapshot(
            snap,
            subject,
            after_scope_key,
            max_scopes,
            now_secs,
            discovery,
        )
    })
}

pub(crate) fn discover_subject_procedural_feedback_step_in_snapshot(
    snap: &dyn StorageSnapshot,
    subject: &ProceduralSubjectScopeV1,
    after_scope_key: &mut String,
    max_scopes: usize,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<bool> {
    let (subject_key, subject_root) = read_validated_subject_root_in_snapshot(snap, subject)?;
    let Some(root) = subject_root else {
        return Ok(false);
    };
    let mut remaining = Vec::new();
    for scope in &root.producer_scopes {
        let key = scope.scope_index_key()?;
        if key.as_str() > after_scope_key.as_str() {
            remaining.push((key, scope));
        }
    }
    remaining.compact_sort_by(|left, right| left.0.cmp(&right.0));
    let has_more = remaining.len() > max_scopes;
    for (key, scope) in remaining.into_iter().take(max_scopes) {
        observe_producer_scope_in_snapshot(snap, scope, subject, now_secs, discovery)?;
        *after_scope_key = key;
    }
    if !has_more {
        observe_reconciling_work_in_snapshot(
            snap,
            &subject_key,
            Some(&root),
            subject,
            now_secs,
            discovery,
        )?;
    }
    Ok(has_more)
}

fn read_validated_subject_root_in_snapshot(
    snap: &dyn StorageSnapshot,
    subject: &ProceduralSubjectScopeV1,
) -> Result<(String, Option<ProceduralSubjectValidityRootV1>)> {
    let subject_key = subject.root_key()?;
    let subject_root = snap
        .get_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &subject_key)?
        .map(|value| decode::<ProceduralSubjectValidityRootV1>(&value, STAGE))
        .transpose()?;
    if let Some(root) = subject_root.as_ref() {
        root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
        if root.scope != *subject {
            return Err(Error::config(STAGE, "subject reconciliation scope differs"));
        }
    }
    Ok((subject_key, subject_root))
}

fn observe_reconciling_work_in_snapshot(
    snap: &dyn StorageSnapshot,
    subject_key: &str,
    subject_root: Option<&ProceduralSubjectValidityRootV1>,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<()> {
    let Some(root) = subject_root else {
        return Ok(());
    };
    if let ProceduralSubjectValidityStateV1::Reconciling { work } = &root.state {
        if let Some(value) = snap.get_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &work.job_id)? {
            let job: ProceduralFeedbackJobV2 = decode(&value, STAGE)?;
            validate_subject_reconciliation_job(root, &job)?;
            observe_job(job, subject_key, subject, now_secs, discovery)?;
        }
    }
    Ok(())
}

fn observe_producer_scope_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &ProceduralProducerScopeV1,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<()> {
    let scope_key = scope.scope_index_key()?;
    let Some(value) = snap.get_json(PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, &scope_key)? else {
        return Ok(());
    };
    let index: ProceduralFeedbackScopeIndexV2 = decode(&value, STAGE)?;
    if index.producer_scope() != *scope {
        return Err(Error::config(
            STAGE,
            "procedural feedback producer scope differs",
        ));
    }
    for reference in index.active_jobs {
        if let Some(job_value) =
            snap.get_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &reference.job_id)?
        {
            let job: ProceduralFeedbackJobV2 = decode(&job_value, STAGE)?;
            observe_job(job, &scope_key, subject, now_secs, discovery)?;
        }
    }
    Ok(())
}

fn observe_job(
    job: ProceduralFeedbackJobV2,
    root_key: &str,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<()> {
    if job.discovery_root_key != root_key || job.work.subject_scope() != *subject {
        return Err(Error::config(
            STAGE,
            "procedural feedback reference leaves its scope",
        ));
    }
    let deadline = match job.status {
        ProceduralFeedbackJobStatusV1::Pending
        | ProceduralFeedbackJobStatusV1::ReadyToContinue
        | ProceduralFeedbackJobStatusV1::RetryWaiting => job.next_attempt_at,
        ProceduralFeedbackJobStatusV1::Leased => job.lease_until,
        ProceduralFeedbackJobStatusV1::BlockedCapacity
        | ProceduralFeedbackJobStatusV1::Succeeded
        | ProceduralFeedbackJobStatusV1::Cancelled
        | ProceduralFeedbackJobStatusV1::RepairRequired
        | ProceduralFeedbackJobStatusV1::DeadLetter => None,
    };
    let Some(deadline) = deadline else {
        return Ok(());
    };
    if deadline > now_secs {
        discovery.next_due_at = Some(
            discovery
                .next_due_at
                .map_or(deadline, |old| old.min(deadline)),
        );
    } else {
        discovery.has_more_due |= discovery.due.is_some();
        if discovery
            .due
            .as_ref()
            .is_none_or(|old| (job.created_at, &job.job_id) < (old.created_at, &old.job_id))
        {
            discovery.due = Some(Box::new(job));
        }
    }
    Ok(())
}
