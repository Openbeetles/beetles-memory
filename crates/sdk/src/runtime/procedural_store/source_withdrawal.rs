//! Transcript lifecycle source withdrawal planner over `MemoryStorage`.
//!
//! Cancels active semantic and procedural jobs, retracts working continuity turns,
//! retires or erases derived runtime skills, and tombstones derived Agent Tool
//! experience owners inside a single snapshot view.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::RuntimeBudgetReport;
use bm_core::memory::{
    monotonic_job_ts, subject_working_continuity_key, GovernedMemoryOwnerPlane,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJob, PostTurnGovernanceJobStatusV2,
    PostTurnGovernanceMethodApplicationV1, PostTurnGovernanceScopeIndexV4,
    ProceduralFeedbackApplicationLedgerV3, ProceduralFeedbackAuthorityV2,
    ProceduralFeedbackIdentityV1, ProceduralFeedbackJobStatusV1, ProceduralFeedbackScopeIndexV2,
    ProceduralLearningWorkV1, ProceduralProducerScopeV1, ProceduralSubjectScopeV1,
    ProceduralSubjectValidityRootV1, SubjectWorkingContinuityV1, TranscriptLifecycleTransition,
    TranscriptTurnRecord, MAX_PROCEDURAL_SUBJECT_SCOPES, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE, SUBJECT_WORKING_CONTINUITY_NAMESPACE,
};
use bm_core::skills::{
    agent_tool_experience_scope_manifest_key, AgentToolExperienceHeadBindingV1,
    AgentToolExperienceHeadStateV3, AgentToolExperienceOwnerHeadV3,
    AgentToolExperienceOwningScopeV1, AgentToolExperienceRetainedRevisionDigestV3,
    AgentToolExperienceRevisionMaterialV4, AgentToolExperienceScopeManifestV1,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::governance_store::binding_and_index::{
    append_terminal_ref, read_job_in_snapshot as read_governance_job_in_snapshot,
};
use crate::runtime::recall_store::procedural_semantic::verify_semantic_method_application_in_snapshot;
use crate::runtime::transcript_store::lifecycle::LifecycleCascadeDelta;
use crate::storage::backend::StorageSnapshot;
use crate::storage::config::StoreCapacityBudget;
use crate::storage::types::{Mutation, Precondition, StoreEventScope, WritePrivilege};

use super::control_cascades::BoundedSnapshotReader;
use super::feedback_common::{checked_increment, moved_to_terminal_index, read_job_in_snapshot};
use super::producer::read_verified_producer_in_snapshot;
use super::runtime_skill_withdrawal::plan_runtime_skill_source_withdrawal_in_snapshot;
use super::{
    decode, encode, json_exact_or_absent, merge_preconditions_with_stage, put_json,
    AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
    AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE, PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
};

const STAGE: &str = "post_turn_learning_lifecycle";
const SCOPE_PAGE_LIMIT: usize = 32;

fn semantic_read_error() -> Error {
    Error::config(
        STAGE,
        "semantic source withdrawal read exceeded bounded budget or precondition fence",
    )
}

/// Plans working-continuity retraction, active semantic/procedural job cancellation,
/// runtime-skill retirement/erasure, and Agent Tool experience tombstoning for a
/// transcript `Mask` or `DeleteRaw` lifecycle transition inside one snapshot.
#[allow(dead_code)]
pub(crate) fn plan_transcript_learning_lifecycle_in_snapshot(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    budget: &RuntimeBudgetReport,
    records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    transition: TranscriptLifecycleTransition,
    now_secs: u64,
) -> Result<LifecycleCascadeDelta> {
    let reason = match transition {
        TranscriptLifecycleTransition::Mask => "transcript_masked",
        TranscriptLifecycleTransition::DeleteRaw => "transcript_raw_deleted",
        TranscriptLifecycleTransition::Archive | TranscriptLifecycleTransition::Restore => {
            return Ok(LifecycleCascadeDelta::default());
        }
    };
    let targets: BTreeSet<(&str, &str, &str, &str, &str)> = records
        .iter()
        .map(|(record, _)| {
            (
                record.key.memory_space_id.as_str(),
                record.subject.as_str(),
                record.key.channel_id.as_str(),
                record.key.conversation_id.as_str(),
                record.turn_id.as_str(),
            )
        })
        .collect();

    let mut preconditions = Vec::new();
    let mut mutations = Vec::new();

    plan_working_continuity_withdrawal(
        snap,
        scope,
        records,
        now_secs,
        &mut preconditions,
        &mut mutations,
    )?;
    plan_semantic_job_cancellations(
        snap,
        scope,
        &targets,
        reason,
        now_secs,
        &mut preconditions,
        &mut mutations,
    )?;
    plan_procedural_job_cancellations(
        snap,
        scope,
        records,
        &targets,
        now_secs,
        &mut preconditions,
        &mut mutations,
    )?;

    let mut affected_owners = BTreeSet::new();
    let mut withdrawn_sources = BTreeMap::new();
    collect_historical_application_sources(
        snap,
        scope,
        budget,
        records,
        &targets,
        &mut preconditions,
        &mut affected_owners,
        &mut withdrawn_sources,
    )?;

    plan_runtime_skill_source_withdrawal_in_snapshot(
        snap,
        scope,
        budget,
        &affected_owners,
        &withdrawn_sources,
        transition == TranscriptLifecycleTransition::DeleteRaw,
        now_secs,
        &mut preconditions,
        &mut mutations,
    )?;

    plan_experience_owner_tombstoning(
        snap,
        scope,
        budget,
        &affected_owners,
        &mut preconditions,
        &mut mutations,
    )?;

    let mut merged = Vec::new();
    merge_preconditions_with_stage(&mut merged, preconditions, STAGE)?;
    Ok(LifecycleCascadeDelta {
        privilege: WritePrivilege::Standard,
        preconditions: merged,
        mutations,
    })
}

fn plan_working_continuity_withdrawal(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let swc_key = subject_working_continuity_key(&scope.memory_space_id, &scope.subject_id);
    let Some(swc_val) = snap.get_json(SUBJECT_WORKING_CONTINUITY_NAMESPACE, &swc_key)? else {
        return Ok(());
    };
    let before_swc: SubjectWorkingContinuityV1 = decode(&swc_val, STAGE)?;
    let mut after_swc = before_swc.clone();
    let swc_targets: Vec<(&str, &str, &str)> = records
        .iter()
        .filter(|(r, _)| {
            r.key.memory_space_id == scope.memory_space_id && r.subject == scope.subject_id
        })
        .map(|(r, _)| {
            (
                r.key.channel_id.as_str(),
                r.key.conversation_id.as_str(),
                r.turn_id.as_str(),
            )
        })
        .collect();
    if after_swc.withdraw_turns(&swc_targets, now_secs) {
        after_swc.validate_contract()?;
        preconditions.push(json_exact_or_absent(
            SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            &swc_key,
            Some(&before_swc),
            STAGE,
        )?);
        mutations.push(put_json(
            SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            &swc_key,
            encode(&after_swc, STAGE)?,
        ));
    }
    Ok(())
}

fn plan_semantic_job_cancellations(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    targets: &BTreeSet<(&str, &str, &str, &str, &str)>,
    reason: &'static str,
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let semantic_prefix = PostTurnGovernanceIdentityV2::subject_scope_prefix(
        &scope.memory_space_id,
        &scope.subject_id,
    );
    let mut semantic_after: Option<String> = None;
    loop {
        let keys = snap.list_json_keys_prefix_window(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &semantic_prefix,
            semantic_after.as_deref(),
            SCOPE_PAGE_LIMIT,
        )?;
        if keys.is_empty() {
            break;
        }
        let page_len = keys.len();
        semantic_after = keys.last().cloned();
        let docs = snap.get_json_batch(POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE, &keys)?;
        for value in docs.into_values() {
            let before: PostTurnGovernanceScopeIndexV4 = decode(&value, STAGE)?;
            if before.memory_space_id != scope.memory_space_id
                || before.mounted_subject_id != scope.subject_id
            {
                continue;
            }
            let mut after = before.clone();
            for reference in &before.active_jobs {
                let job =
                    read_governance_job_in_snapshot(snap, &reference.job_id)?.ok_or_else(|| {
                        Error::config(STAGE, "semantic scope references a missing job")
                    })?;
                if !targets.contains(&(
                    job.identity.memory_space_id.as_str(),
                    job.identity.mounted_subject_id.as_str(),
                    job.identity.channel_id.as_str(),
                    job.identity.conversation_id.as_str(),
                    job.identity.turn_id.as_str(),
                )) {
                    continue;
                }
                let cancelled = job.cancel(reason, now_secs)?;
                after.active_jobs.retain(|r| r.job_id != job.job_id);
                append_terminal_ref(&mut after, &cancelled, STAGE)?;
                preconditions.push(json_exact_or_absent(
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                    &job.job_id,
                    Some(&job),
                    STAGE,
                )?);
                mutations.push(put_json(
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                    &job.job_id,
                    encode(&cancelled, STAGE)?,
                ));
            }
            if after != before {
                after.index_revision =
                    checked_increment(before.index_revision, STAGE, "index revision overflow")?;
                after.updated_at = monotonic_job_ts(now_secs, before.updated_at);
                after.validate()?;
                preconditions.push(json_exact_or_absent(
                    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    Some(&before),
                    STAGE,
                )?);
                mutations.push(put_json(
                    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    encode(&after, STAGE)?,
                ));
            }
        }
        if page_len < SCOPE_PAGE_LIMIT {
            break;
        }
    }
    Ok(())
}

fn plan_procedural_job_cancellations(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    targets: &BTreeSet<(&str, &str, &str, &str, &str)>,
    now_secs: u64,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let mut procedural_scope_keys = BTreeSet::new();
    let subject_scope = ProceduralSubjectScopeV1 {
        memory_space_id: scope.memory_space_id.clone(),
        mounted_subject_id: scope.subject_id.clone(),
    };
    if let Ok(root_key) = subject_scope.root_key() {
        if let Some(root_val) = snap.get_json(PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE, &root_key)? {
            let root: ProceduralSubjectValidityRootV1 = decode(&root_val, STAGE)?;
            root.validate(MAX_PROCEDURAL_SUBJECT_SCOPES)?;
            if root.physical_key != root_key || root.scope != subject_scope {
                return Err(Error::config(
                    STAGE,
                    "procedural subject validity root differs from exact subject scope",
                ));
            }
            for producer_scope in &root.producer_scopes {
                procedural_scope_keys.insert(producer_scope.scope_index_key()?);
            }
        }
    }
    for (record, _) in records {
        if record.key.memory_space_id != scope.memory_space_id || record.subject != scope.subject_id
        {
            continue;
        }
        let rec_scope = ProceduralProducerScopeV1 {
            memory_space_id: record.key.memory_space_id.clone(),
            mounted_subject_id: record.subject.clone(),
            channel_id: record.key.channel_id.clone(),
            chat_id: record.session_chat_id.clone(),
        };
        if let Ok(key) = rec_scope.scope_index_key() {
            procedural_scope_keys.insert(key);
        }
    }
    let mounted_scope = ProceduralProducerScopeV1 {
        memory_space_id: scope.memory_space_id.clone(),
        mounted_subject_id: scope.subject_id.clone(),
        channel_id: scope.channel.clone(),
        chat_id: scope.chat_id.clone(),
    };
    if let Ok(key) = mounted_scope.scope_index_key() {
        procedural_scope_keys.insert(key);
    }
    let procedural_scope_keys: Vec<String> = procedural_scope_keys.into_iter().collect();
    for key_chunk in procedural_scope_keys.chunks(SCOPE_PAGE_LIMIT) {
        let docs = snap.get_json_batch(PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, key_chunk)?;
        for value in docs.into_values() {
            let before: ProceduralFeedbackScopeIndexV2 = decode(&value, STAGE)?;
            if before.memory_space_id != scope.memory_space_id
                || before.mounted_subject_id != scope.subject_id
            {
                continue;
            }
            let mut after = before.clone();
            for reference in &before.active_jobs {
                let job = read_job_in_snapshot(snap, &reference.job_id)?.ok_or_else(|| {
                    Error::config(STAGE, "procedural scope references a missing job")
                })?;
                if !matches!(job.work, ProceduralLearningWorkV1::Feedback { .. }) {
                    continue;
                }
                let src = job.feedback_source()?;
                if !targets.contains(&(
                    src.identity.memory_space_id.as_str(),
                    src.identity.mounted_subject_id.as_str(),
                    src.identity.channel_id.as_str(),
                    src.identity.conversation_id.as_str(),
                    src.identity.turn_id.as_str(),
                )) {
                    continue;
                }
                if job.status.is_active() {
                    let mut cancelled = job.clone();
                    if cancelled.apply_cancel(now_secs, STAGE)? {
                        after = moved_to_terminal_index(&after, &job, &cancelled, now_secs, STAGE)?;
                        preconditions.push(json_exact_or_absent(
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                            &job.job_id,
                            Some(&job),
                            STAGE,
                        )?);
                        mutations.push(put_json(
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                            &job.job_id,
                            encode(&cancelled, STAGE)?,
                        ));
                    }
                }
            }
            if after != before {
                preconditions.push(json_exact_or_absent(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    Some(&before),
                    STAGE,
                )?);
                mutations.push(put_json(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    encode(&after, STAGE)?,
                ));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn collect_historical_application_sources(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    budget: &RuntimeBudgetReport,
    records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
    targets: &BTreeSet<(&str, &str, &str, &str, &str)>,
    preconditions: &mut Vec<Precondition>,
    affected_owners: &mut BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>,
    withdrawn_sources: &mut BTreeMap<String, String>,
) -> Result<()> {
    let mut source_jobs = BTreeSet::new();
    let semantic_expected = preconditions.clone();
    let capacity = StoreCapacityBudget::from_runtime_budget(budget.store_budget);
    let mut semantic_reads =
        BoundedSnapshotReader::new(snap, &semantic_expected, capacity, semantic_read_error);

    for (record, _) in records {
        let Some(evidence) = &record.learning_evidence else {
            continue;
        };
        let ProceduralFeedbackAuthorityV2::Producer {
            producer_revision, ..
        } = &evidence.authority
        else {
            continue;
        };
        let producer = read_verified_producer_in_snapshot(snap, producer_revision)?;
        let producer_scope = &producer.historical.spec.scope;
        if producer_scope.memory_space_id != record.key.memory_space_id
            || producer_scope.mounted_subject_id != record.subject
            || producer_scope.channel_id != record.key.channel_id
            || producer_scope.memory_space_id != scope.memory_space_id
            || producer_scope.mounted_subject_id != scope.subject_id
        {
            return Err(Error::config(STAGE, "transcript producer scope differs"));
        }
        let identity = ProceduralFeedbackIdentityV1::new(
            &record.key.memory_space_id,
            &record.subject,
            &record.key.channel_id,
            &producer_scope.chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        let semantic_identity = PostTurnGovernanceIdentityV2::new(
            &record.key.memory_space_id,
            &record.subject,
            &record.key.channel_id,
            &producer_scope.chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        if let Some(value) = semantic_reads.before(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &semantic_identity.job_id(),
        )? {
            let semantic: PostTurnGovernanceJob = decode(&value, STAGE)?;
            semantic.validate()?;
            if semantic.identity != semantic_identity
                || semantic.transcript_sequence != record.sequence
            {
                return Err(Error::config(
                    STAGE,
                    "semantic creation source differs from exact transcript",
                ));
            }
            if semantic.status == PostTurnGovernanceJobStatusV2::Succeeded
                && semantic.receipt.as_ref().is_some_and(|receipt| {
                    matches!(
                        receipt.method_application,
                        PostTurnGovernanceMethodApplicationV1::Applied { .. }
                    )
                })
            {
                let bindings =
                    verify_semantic_method_application_in_snapshot(&semantic, |ns, k| {
                        Ok(semantic_reads.before(ns, k)?.unwrap_or(Value::Null))
                    })?;
                affected_owners.extend(
                    bindings
                        .iter()
                        .map(|binding| binding.owner_revision_ref().owner_ref),
                );
            }
        }
        let job_id = identity.job_id(&evidence.learning_evidence_digest)?;
        if let Some(job) = read_job_in_snapshot(snap, &job_id)? {
            if job.feedback_source()?.identity != identity {
                return Err(Error::config(STAGE, "exact source job identity differs"));
            }
            if job.status == ProceduralFeedbackJobStatusV1::Succeeded {
                source_jobs.insert(job_id);
            }
        }
    }
    merge_preconditions_with_stage(
        preconditions,
        semantic_reads.observed_preconditions(),
        STAGE,
    )?;

    if source_jobs.is_empty() {
        return Ok(());
    }
    let source_jobs: Vec<String> = source_jobs.into_iter().collect();
    let source_ledgers = snap.get_json_batch(
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
        &source_jobs,
    )?;
    if source_ledgers.len() != source_jobs.len() {
        return Err(Error::config(
            STAGE,
            "succeeded source application ledger is missing",
        ));
    }
    for (ledger_key, value) in source_ledgers {
        let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(&value, STAGE)?;
        ledger.validate()?;
        if ledger.job_id != ledger_key {
            return Err(Error::config(
                STAGE,
                "application ledger key differs from job identity",
            ));
        }
        if !targets.contains(&(
            ledger.identity.memory_space_id.as_str(),
            ledger.identity.mounted_subject_id.as_str(),
            ledger.identity.channel_id.as_str(),
            ledger.identity.conversation_id.as_str(),
            ledger.identity.turn_id.as_str(),
        )) {
            continue;
        }
        let job = read_job_in_snapshot(snap, &ledger.job_id)?
            .ok_or_else(|| Error::config(STAGE, "application ledger job is missing"))?;
        if job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || ledger.identity != job.feedback_source()?.identity
            || ledger.learning_evidence_digest != job.feedback_source()?.learning_evidence_digest
        {
            return Err(Error::config(
                STAGE,
                "application ledger identity differs from succeeded job",
            ));
        }
        preconditions.push(json_exact_or_absent(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &ledger.job_id,
            Some(&ledger),
            STAGE,
        )?);
        preconditions.push(json_exact_or_absent(
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &job.job_id,
            Some(&job),
            STAGE,
        )?);
        withdrawn_sources.insert(
            ledger.job_id.clone(),
            ledger.learning_evidence_digest.clone(),
        );
        affected_owners.extend(
            ledger
                .applied_owner_bindings
                .iter()
                .map(|binding| binding.owner_revision_ref().owner_ref),
        );
    }
    Ok(())
}

fn plan_experience_owner_tombstoning(
    snap: &dyn StorageSnapshot,
    scope: &StoreEventScope,
    budget: &RuntimeBudgetReport,
    affected_owners: &BTreeSet<bm_core::memory::GovernedMemoryOwnerRef>,
    preconditions: &mut Vec<Precondition>,
    mutations: &mut Vec<Mutation>,
) -> Result<()> {
    let experience_owners: BTreeSet<&bm_core::memory::GovernedMemoryOwnerRef> = affected_owners
        .iter()
        .filter(|owner| owner.owner_plane == GovernedMemoryOwnerPlane::AgentToolExperience)
        .collect();
    if experience_owners.is_empty() {
        return Ok(());
    }
    let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: scope.subject_id.clone(),
    };
    let manifest_key =
        agent_tool_experience_scope_manifest_key(&scope.memory_space_id, &owning_scope)?;
    let raw_manifest = snap
        .get_json(
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
        )?
        .ok_or_else(|| Error::config(STAGE, "derived experience scope manifest is missing"))?;
    let before_manifest: AgentToolExperienceScopeManifestV1 = decode(&raw_manifest, STAGE)?;
    let max_owners = budget
        .governed_state_budget
        .max_agent_tool_experience_owners_per_subject;
    before_manifest.validate_exact(before_manifest.bindings.clone(), max_owners)?;
    if before_manifest.memory_space_id != scope.memory_space_id
        || before_manifest.owning_scope != owning_scope
        || before_manifest.physical_key != manifest_key
    {
        return Err(Error::config(
            STAGE,
            "derived experience scope manifest crosses subject scope",
        ));
    }
    preconditions.push(Precondition::JsonExact {
        namespace: AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.to_string(),
        key: manifest_key.clone(),
        expected: raw_manifest,
    });

    let mut bindings = before_manifest.bindings.clone();
    let mut changed = false;
    for owner in experience_owners {
        let binding = bindings
            .iter_mut()
            .find(|binding| &binding.owner_ref == owner)
            .ok_or_else(|| {
                Error::config(STAGE, "derived experience is absent from scope manifest")
            })?;
        let raw_head = snap
            .get_json(AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE, &binding.head_key)?
            .ok_or_else(|| Error::config(STAGE, "derived experience head is missing"))?;
        let head: AgentToolExperienceOwnerHeadV3 = decode(&raw_head, STAGE)?;
        if head.memory_space_id != scope.memory_space_id
            || head.owning_scope != owning_scope
            || *binding != AgentToolExperienceHeadBindingV1::from_head(&head)?
        {
            return Err(Error::config(
                STAGE,
                "derived experience head differs from exact scope binding",
            ));
        }
        if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
            preconditions.push(Precondition::JsonExact {
                namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_string(),
                key: head.physical_key.clone(),
                expected: raw_head,
            });
            continue;
        }
        let mut typed_materials = Vec::with_capacity(head.retained_revisions.len());
        let mut material_deletes = Vec::with_capacity(head.retained_revisions.len());
        for retained in &head.retained_revisions {
            let raw_material = snap
                .get_json(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    &retained.material_key,
                )?
                .ok_or_else(|| Error::config(STAGE, "retained experience material is missing"))?;
            let typed_material: AgentToolExperienceRevisionMaterialV4 =
                decode(&raw_material, STAGE)?;
            if AgentToolExperienceRetainedRevisionDigestV3::from_material(&typed_material)?
                != *retained
                || typed_material.memory_space_id != scope.memory_space_id
                || typed_material.owning_scope != owning_scope
            {
                return Err(Error::config(
                    STAGE,
                    "retained material differs from historical owner commitment",
                ));
            }
            typed_materials.push(typed_material);
            material_deletes.push((retained.material_key.clone(), raw_material));
        }
        let tombstone = head.tombstone_from_materials(&typed_materials)?;
        preconditions.push(Precondition::JsonExact {
            namespace: AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE.to_string(),
            key: head.physical_key.clone(),
            expected: raw_head,
        });
        mutations.push(put_json(
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            &head.physical_key,
            encode(&tombstone, STAGE)?,
        ));
        for (material_key, raw_material) in material_deletes {
            preconditions.push(Precondition::JsonExact {
                namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
                key: material_key.clone(),
                expected: raw_material,
            });
            mutations.push(Mutation::DeleteJson {
                namespace: AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE.to_string(),
                key: material_key,
            });
        }
        *binding = AgentToolExperienceHeadBindingV1::from_head(&tombstone)?;
        changed = true;
    }

    if changed {
        let after_manifest = AgentToolExperienceScopeManifestV1::build(
            checked_increment(
                before_manifest.revision,
                STAGE,
                "experience manifest revision overflow",
            )?,
            &scope.memory_space_id,
            owning_scope,
            bindings,
            max_owners,
        )?;
        mutations.push(put_json(
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
            encode(&after_manifest, STAGE)?,
        ));
    }
    Ok(())
}
