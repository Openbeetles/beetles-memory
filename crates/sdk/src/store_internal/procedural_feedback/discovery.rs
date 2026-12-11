use super::*;
use crate::learning::LearningQueueDiscovery;
use bm_core::memory::{ProceduralProducerScopeV1, ProceduralSubjectValidityStateV1};

const STAGE: &str = "procedural_feedback_discover";

pub(crate) fn discover_procedural_feedback_jobs(
    platform: &StorePlatform,
    exact_scope: Option<&ProceduralProducerScopeV1>,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
) -> Result<LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>> {
    let mut discovery = LearningQueueDiscovery::default();
    if let Some(scope) = exact_scope {
        let (subject_key, subject_root) = read_validated_subject_root(platform, subject)?;
        observe_producer_scope(platform, scope, subject, now_secs, &mut discovery)?;
        observe_reconciling_work(
            platform,
            &subject_key,
            subject_root,
            subject,
            now_secs,
            &mut discovery,
        )?;
        return Ok(discovery);
    }
    let mut cursor = String::new();
    let _ = discover_subject_procedural_feedback_step(
        platform,
        subject,
        &mut cursor,
        usize::MAX,
        now_secs,
        &mut discovery,
    )?;
    Ok(discovery)
}

pub(crate) fn discover_subject_procedural_feedback_step(
    platform: &StorePlatform,
    subject: &ProceduralSubjectScopeV1,
    after_scope_key: &mut String,
    max_scopes: usize,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<bool> {
    let (subject_key, subject_root) = read_validated_subject_root(platform, subject)?;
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
    let has_more = remaining.len() > max_scopes;
    for (key, scope) in remaining.into_iter().take(max_scopes) {
        observe_producer_scope(platform, scope, subject, now_secs, discovery)?;
        *after_scope_key = key;
    }
    if !has_more {
        observe_reconciling_work(
            platform,
            &subject_key,
            Some(root),
            subject,
            now_secs,
            discovery,
        )?;
    }
    Ok(has_more)
}

fn read_validated_subject_root(
    platform: &StorePlatform,
    subject: &ProceduralSubjectScopeV1,
) -> Result<(String, Option<ProceduralSubjectValidityRootV1>)> {
    let subject_key = subject.root_key()?;
    let subject_root = platform
        .read_json_docs_by_keys(
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
            std::slice::from_ref(&subject_key),
        )?
        .pop()
        .map(|doc| decode::<ProceduralSubjectValidityRootV1>(doc.value, STAGE))
        .transpose()?;
    if let Some(root) = subject_root.as_ref() {
        root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
        if root.scope != *subject {
            return Err(Error::config(STAGE, "subject reconciliation scope differs"));
        }
    }
    Ok((subject_key, subject_root))
}

fn observe_reconciling_work(
    platform: &StorePlatform,
    subject_key: &str,
    subject_root: Option<ProceduralSubjectValidityRootV1>,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<()> {
    if let Some(ProceduralSubjectValidityStateV1::Reconciling { work }) =
        subject_root.map(|root| root.state)
    {
        observe_jobs(
            platform,
            &[work.job_id],
            subject_key,
            subject,
            now_secs,
            discovery,
        )?;
    }
    Ok(())
}

fn observe_producer_scope(
    platform: &StorePlatform,
    scope: &ProceduralProducerScopeV1,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<()> {
    let scope_key = scope.scope_index_key()?;
    let Some(doc) = platform
        .read_json_docs_by_keys(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            std::slice::from_ref(&scope_key),
        )?
        .pop()
    else {
        return Ok(());
    };
    let index: ProceduralFeedbackScopeIndexV2 = decode(doc.value, STAGE)?;
    if index.producer_scope() != *scope {
        return Err(Error::config(
            STAGE,
            "procedural feedback producer scope differs",
        ));
    }
    let keys: Vec<_> = index
        .active_jobs
        .into_iter()
        .map(|reference| reference.job_id)
        .collect();
    observe_jobs(platform, &keys, &scope_key, subject, now_secs, discovery)
}

fn observe_jobs(
    platform: &StorePlatform,
    keys: &[String],
    root_key: &str,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
    discovery: &mut LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>,
) -> Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    for doc in platform.read_json_docs_by_keys(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, keys)? {
        let job: ProceduralFeedbackJobV2 = decode(doc.value, STAGE)?;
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
        let Some(deadline) = deadline else { continue };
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
    }
    Ok(())
}
