//! `O(1)` procedural & external-content safety fence for single-item `DeleteRaw` on a settled turn.
//!
//! - Rejects deleting any `ToolResult` covered by `learning_evidence` or `external_content_manifest`.
//! - Atomically cancels in-flight (non-terminal) `PostTurnGovernanceJob` / `ProceduralFeedbackJobV2`
//!   in the same `WriteBatch` (moving their refs from `active_jobs` to `recent_terminal_jobs`) so
//!   freshly settled turns never leave stale-digest queued jobs behind.
//! - Rejects mutating the full-turn governance digest while live `Method` experiences (including
//!   `Candidate` methods with zero task evaluations) or promoted `RuntimeSkill` witnesses depend on it.

use std::collections::BTreeMap;

use bm_core::memory::{
    monotonic_job_ts, post_turn_governance_turn_header_digest, PostTurnGovernanceIdentityV2,
    PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2, PostTurnGovernanceMethodApplicationV1,
    PostTurnGovernanceScopeIndexV4, ProceduralAppliedOwnerBindingV1,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackIdentityV1, ProceduralFeedbackJobV2,
    ProceduralFeedbackScopeIndexV2, TranscriptTurnHeader, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_head_key, canonical_runtime_skill_owner_key, AgentToolExperienceBodyV1,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRevisionMaterialV4,
    RuntimeSkillCreationRef, RuntimeSkillLifecycleState, RuntimeSkillOwnerRecord,
    RuntimeSkillOwningScope,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::governance_store::binding_and_index::append_terminal_ref;
use crate::runtime::procedural_store::feedback_common::moved_to_terminal_index;
use crate::runtime::procedural_store::{
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, RUNTIME_SKILL_RECORD_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{Mutation, Precondition};

use super::settlement::merge_preconditions;
use super::{decode_json_value, to_json_value};

const FENCE_STAGE: &str = "post_turn_learning_source_fence";

fn pin_json(
    preconditions: &mut Vec<Precondition>,
    ns: &str,
    key: &str,
    raw: Option<Value>,
) -> Result<()> {
    merge_preconditions(
        preconditions,
        [match raw {
            Some(expected) => Precondition::JsonExact {
                namespace: ns.to_string(),
                key: key.to_string(),
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: ns.to_string(),
                key: key.to_string(),
            },
        }],
    )
}

fn has_active_experience_witness(
    snap: &dyn StorageSnapshot,
    space: &str,
    exp_scope: &AgentToolExperienceOwningScopeV1,
    bindings: &[ProceduralAppliedOwnerBindingV1],
    only_method_body: bool,
    preconditions: &mut Vec<Precondition>,
) -> Result<bool> {
    for binding in bindings {
        let ProceduralAppliedOwnerBindingV1::AgentToolExperience { owner_revision, .. } = binding
        else {
            continue;
        };
        let head_key = agent_tool_experience_head_key(space, exp_scope, &owner_revision.owner_ref)?;
        let raw = snap.get_json(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &head_key)?;
        if let Some(val) = raw.as_ref() {
            let head: AgentToolExperienceOwnerHeadV3 = decode_json_value(val.clone())?;
            if head.state != AgentToolExperienceHeadStateV3::Tombstoned {
                if !only_method_body {
                    return Ok(true);
                }
                for retained in &head.retained_revisions {
                    let raw_mat = snap.get_json(
                        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                        &retained.material_key,
                    )?;
                    if let Some(mat_val) = raw_mat.as_ref() {
                        let mat: AgentToolExperienceRevisionMaterialV4 =
                            decode_json_value(mat_val.clone())?;
                        if matches!(mat.body, AgentToolExperienceBodyV1::Method { .. }) {
                            return Ok(true);
                        }
                    }
                    pin_json(
                        preconditions,
                        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                        &retained.material_key,
                        raw_mat,
                    )?;
                }
            }
        }
        pin_json(
            preconditions,
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            &head_key,
            raw,
        )?;
    }
    Ok(false)
}

fn cancel_active_governance_job_in_snapshot(
    snap: &dyn StorageSnapshot,
    gov_id: &str,
    job: &PostTurnGovernanceJob,
    raw_job: Value,
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let raw_idx = snap
        .get_json(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &job.scope_index_key,
        )?
        .ok_or_else(|| {
            Error::config(
                FENCE_STAGE,
                "governance job is missing its exact scope index",
            )
        })?;
    let mut after_idx: PostTurnGovernanceScopeIndexV4 = decode_json_value(raw_idx.clone())?;
    let active_ref = after_idx
        .active_jobs
        .iter()
        .find(|r| r.job_id == job.job_id)
        .ok_or_else(|| {
            Error::config(
                FENCE_STAGE,
                "scope index is missing the active governance job ref",
            )
        })?;
    if active_ref.state_revision != job.state_revision {
        return Err(Error::conflict(
            FENCE_STAGE,
            "scope index job revision differs from job authority",
        ));
    }
    let after_job = job.cancel("transcript_item_raw_deleted", now_secs)?;
    let prev_ts = after_idx.updated_at;
    after_idx.active_jobs.retain(|r| r.job_id != job.job_id);
    append_terminal_ref(&mut after_idx, &after_job, FENCE_STAGE)?;
    after_idx.index_revision = after_idx
        .index_revision
        .checked_add(1)
        .ok_or_else(|| Error::config(FENCE_STAGE, "governance scope index revision overflow"))?;
    after_idx.updated_at = monotonic_job_ts(now_secs, prev_ts);
    after_idx.validate()?;
    pin_json(
        preconditions,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        gov_id,
        Some(raw_job),
    )?;
    pin_json(
        preconditions,
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        &job.scope_index_key,
        Some(raw_idx),
    )?;
    mutations.push(Mutation::PutJson {
        namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
        key: gov_id.to_string(),
        value: to_json_value(&after_job)?,
    });
    mutations.push(Mutation::PutJson {
        namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
        key: job.scope_index_key.clone(),
        value: to_json_value(&after_idx)?,
    });
    Ok(())
}

fn cancel_active_procedural_job_in_snapshot(
    snap: &dyn StorageSnapshot,
    proc_id: &str,
    job: &ProceduralFeedbackJobV2,
    raw_job: Value,
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let raw_idx = snap
        .get_json(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &job.discovery_root_key,
        )?
        .ok_or_else(|| {
            Error::config(
                FENCE_STAGE,
                "procedural job is missing its exact scope index",
            )
        })?;
    let before_idx: ProceduralFeedbackScopeIndexV2 = decode_json_value(raw_idx.clone())?;
    let mut after_job = job.clone();
    after_job.apply_cancel(now_secs, "transcript_item_raw_deleted")?;
    let after_idx = moved_to_terminal_index(&before_idx, job, &after_job, now_secs, FENCE_STAGE)?;
    pin_json(
        preconditions,
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        proc_id,
        Some(raw_job),
    )?;
    pin_json(
        preconditions,
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        &job.discovery_root_key,
        Some(raw_idx),
    )?;
    mutations.push(Mutation::PutJson {
        namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
        key: proc_id.to_string(),
        value: to_json_value(&after_job)?,
    });
    mutations.push(Mutation::PutJson {
        namespace: PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE.to_string(),
        key: job.discovery_root_key.clone(),
        value: to_json_value(&after_idx)?,
    });
    Ok(())
}

pub(super) fn plan_single_item_delete_raw_procedural_fence_in_snapshot(
    snap: &dyn StorageSnapshot,
    before_header: &TranscriptTurnHeader,
    after_header: &TranscriptTurnHeader,
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let empty = BTreeMap::new();
    crate::runtime::procedural_store::selection::validate_turn_selection_evidence_with_overlay(
        snap,
        &empty,
        after_header,
    )?;
    if let Some(manifest) = &after_header.external_content_manifest {
        manifest
            .validate_against_header(after_header)
            .map_err(|_| {
                Error::conflict(
                    "transcript_external_content",
                    "item is covered by external_content_manifest; withdraw at turn granularity",
                )
            })?;
    }
    if after_header.turn_phase.is_open()
        || !after_header.permits_post_turn_learning()
        || post_turn_governance_turn_header_digest(before_header)?
            == post_turn_governance_turn_header_digest(after_header)?
    {
        return Ok(());
    }

    let space = &after_header.key.memory_space_id;
    let subject = &after_header.mounted_subject_id;
    let exp_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: subject.clone(),
    };

    let gov_id = PostTurnGovernanceIdentityV2::new(
        space,
        subject,
        &after_header.key.channel_id,
        after_header.session_chat_id(),
        &after_header.key.conversation_id,
        &after_header.turn_id,
    )?
    .job_id();
    let raw_gov = snap.get_json(POST_TURN_GOVERNANCE_JOB_NAMESPACE, &gov_id)?;
    if let Some(val) = raw_gov {
        let job: PostTurnGovernanceJob = decode_json_value(val.clone())?;
        if !job.status.is_terminal() {
            cancel_active_governance_job_in_snapshot(
                snap,
                &gov_id,
                &job,
                val,
                now_secs,
                preconditions,
                mutations,
            )?;
        } else {
            if job.status == PostTurnGovernanceJobStatusV2::Succeeded {
                if let Some(PostTurnGovernanceMethodApplicationV1::Applied {
                    owner_bindings, ..
                }) = job.receipt.as_ref().map(|r| &r.method_application)
                {
                    if has_active_experience_witness(
                        snap,
                        space,
                        &exp_scope,
                        owner_bindings,
                        false,
                        preconditions,
                    )? {
                        return Err(Error::conflict(
                            FENCE_STAGE,
                            "turn owns live semantic method learning material; withdraw at turn granularity",
                        ));
                    }
                }
            }
            pin_json(
                preconditions,
                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                &gov_id,
                Some(val),
            )?;
        }
    } else {
        pin_json(
            preconditions,
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &gov_id,
            None,
        )?;
    }

    if let Some(ev) = after_header.learning_evidence.as_deref() {
        let proc_id = ProceduralFeedbackIdentityV1::new(
            space,
            subject,
            &after_header.key.channel_id,
            after_header.session_chat_id(),
            &after_header.key.conversation_id,
            &after_header.turn_id,
        )?
        .job_id(&ev.learning_evidence_digest)?;
        let raw_proc = snap.get_json(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &proc_id)?;
        if let Some(val) = raw_proc {
            let job: ProceduralFeedbackJobV2 = decode_json_value(val.clone())?;
            if !job.status.is_terminal() {
                cancel_active_procedural_job_in_snapshot(
                    snap,
                    &proc_id,
                    &job,
                    val,
                    now_secs,
                    preconditions,
                    mutations,
                )?;
            } else {
                pin_json(
                    preconditions,
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &proc_id,
                    Some(val),
                )?;
            }
        } else {
            pin_json(
                preconditions,
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &proc_id,
                None,
            )?;
        }

        let raw_ledger =
            snap.get_json(PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, &proc_id)?;
        if let Some(val) = raw_ledger.as_ref() {
            let ledger: ProceduralFeedbackApplicationLedgerV3 = decode_json_value(val.clone())?;
            if has_active_experience_witness(
                snap,
                space,
                &exp_scope,
                &ledger.applied_owner_bindings,
                ledger.method_task_contributions.is_empty(),
                preconditions,
            )? {
                return Err(Error::conflict(
                    FENCE_STAGE,
                    "turn owns live procedural method witness; withdraw at turn granularity",
                ));
            }
            let skill_scope = RuntimeSkillOwningScope::Subject {
                mounted_subject_id: subject.clone(),
            };
            for binding in &ledger.applied_owner_bindings {
                let ProceduralAppliedOwnerBindingV1::RuntimeSkill { binding } = binding else {
                    continue;
                };
                let key = canonical_runtime_skill_owner_key(
                    space,
                    &skill_scope,
                    &binding.owner_ref.owner_id,
                )?;
                let raw_owner = snap.get_json(RUNTIME_SKILL_RECORD_NAMESPACE, &key)?;
                if let Some(owner_val) = raw_owner.as_ref() {
                    let owner: RuntimeSkillOwnerRecord = decode_json_value(owner_val.clone())?;
                    if matches!(
                        owner.creation_ref,
                        RuntimeSkillCreationRef::AgentToolExperiencePromotion { .. }
                    ) && !matches!(
                        owner.lifecycle.state,
                        RuntimeSkillLifecycleState::Retired
                            | RuntimeSkillLifecycleState::Superseded
                    ) {
                        return Err(Error::conflict(
                            FENCE_STAGE,
                            "turn owns live promoted skill witness; withdraw at turn granularity",
                        ));
                    }
                }
                pin_json(
                    preconditions,
                    RUNTIME_SKILL_RECORD_NAMESPACE,
                    &key,
                    raw_owner,
                )?;
            }
        }
        pin_json(
            preconditions,
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &proc_id,
            raw_ledger,
        )?;
    }
    Ok(())
}
