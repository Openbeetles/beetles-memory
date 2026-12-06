use super::*;
use crate::learning::LearningQueueDiscovery;
use bm_core::memory::ProceduralSubjectValidityStateV1;

pub(crate) fn discover_procedural_feedback_jobs(
    platform: &StorePlatform,
    scope_index_key: &str,
    subject: &ProceduralSubjectScopeV1,
    now_secs: u64,
) -> Result<LearningQueueDiscovery<Box<ProceduralFeedbackJobV2>>> {
    const STAGE: &str = "procedural_feedback_discover";
    let mut keys = Vec::new();
    let roots = platform.read_json_docs_by_addresses(&[
        (
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.into(),
            scope_index_key.into(),
        ),
        (
            PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE.into(),
            subject.root_key()?,
        ),
    ])?;
    for doc in roots {
        if doc.namespace == PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE {
            let index: ProceduralFeedbackScopeIndexV2 = decode(doc.value, STAGE)?;
            keys.extend(
                index
                    .active_jobs
                    .into_iter()
                    .map(|reference| reference.job_id),
            );
        } else {
            let root: ProceduralSubjectValidityRootV1 = decode(doc.value, STAGE)?;
            root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
            if root.scope != *subject {
                return Err(Error::config(STAGE, "subject reconciliation scope differs"));
            }
            if let ProceduralSubjectValidityStateV1::Reconciling { work } = root.state {
                keys.push(work.job_id);
            }
        }
    }
    if keys.is_empty() {
        return Ok(LearningQueueDiscovery::default());
    }
    let mut due: Option<ProceduralFeedbackJobV2> = None;
    let mut next_due_at: Option<u64> = None;
    let mut has_more_due = false;
    for doc in platform.read_json_docs_by_keys(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &keys)? {
        let job: ProceduralFeedbackJobV2 = decode(doc.value, STAGE)?;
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
            next_due_at = Some(next_due_at.map_or(deadline, |old| old.min(deadline)));
        } else {
            has_more_due |= due.is_some();
            if due
                .as_ref()
                .is_none_or(|old| (job.created_at, &job.job_id) < (old.created_at, &old.job_id))
            {
                due = Some(job);
            }
        }
    }
    Ok(LearningQueueDiscovery {
        due: due.map(Box::new),
        next_due_at,
        has_more_due,
    })
}
