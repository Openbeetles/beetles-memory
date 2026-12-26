#![allow(unused_imports)]
use super::*;

/// Builds cancellation and derived-owner erasure while the transcript lifecycle
/// caller holds the Store transaction lock. No mutation is committed here.
pub(crate) fn plan_transcript_learning_lifecycle(
    platform: &StorePlatform,
    scope: &StoreEventScope,
    records: &[(
        bm_core::memory::TranscriptTurnRecord,
        bm_core::memory::TranscriptTurnRecord,
    )],
    transition: bm_core::memory::TranscriptLifecycleTransition,
    now_secs: u64,
) -> Result<super::super::platform::StoreOwnerMutationPlan> {
    use super::super::schema::AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE;
    use bm_core::memory::{PostTurnGovernanceJobStatusV2, TranscriptLifecycleTransition};
    use bm_core::skills::{
        agent_tool_experience_scope_manifest_key, AgentToolExperienceHeadBindingV1,
        AgentToolExperienceHeadStateV3, AgentToolExperienceOwningScopeV1,
        AgentToolExperienceScopeManifestV1,
    };

    let mut plan = super::super::platform::StoreOwnerMutationPlan::default();
    let reason = match transition {
        TranscriptLifecycleTransition::Mask => "transcript_masked",
        TranscriptLifecycleTransition::DeleteRaw => "transcript_raw_deleted",
        TranscriptLifecycleTransition::Archive | TranscriptLifecycleTransition::Restore => {
            return Ok(plan)
        }
    };
    let targets = records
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
        .collect_btree_set();
    let stage = "post_turn_learning_lifecycle";
    let swc_key =
        bm_core::memory::subject_working_continuity_key(&scope.memory_space_id, &scope.subject_id);
    if let Some(swc_doc) = platform
        .read_json_docs_by_keys(
            bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
            std::slice::from_ref(&swc_key),
        )?
        .into_iter()
        .next()
    {
        let before_swc: bm_core::memory::SubjectWorkingContinuityV1 = decode(swc_doc.value, stage)?;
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
            plan.preconditions.push(exact(
                bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                &swc_key,
                &before_swc,
                stage,
            )?);
            plan.mutations.push(put_json(
                bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE,
                &swc_key,
                encode(&after_swc, stage)?,
            ));
        }
    }
    const SCOPE_PAGE_LIMIT: usize = 32;
    let semantic_prefix = bm_core::memory::PostTurnGovernanceIdentityV2::subject_scope_prefix(
        &scope.memory_space_id,
        &scope.subject_id,
    );
    let mut semantic_after: Option<String> = None;
    loop {
        let keys = platform.list_json_keys_by_prefix_window(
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
        for document in
            platform.read_json_docs_by_keys(POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE, &keys)?
        {
            let before: PostTurnGovernanceScopeIndexV4 = decode(document.value, stage)?;
            if before.memory_space_id != scope.memory_space_id
                || before.mounted_subject_id != scope.subject_id
            {
                continue;
            }
            let mut after = before.clone();
            for reference in &before.active_jobs {
                let job =
                    super::super::post_turn_governance::read_job(platform, &reference.job_id)?
                        .ok_or_else(|| {
                            Error::config(stage, "semantic scope references a missing job")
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
                after
                    .active_jobs
                    .retain(|reference| reference.job_id != job.job_id);
                append_terminal_ref(&mut after, &cancelled, stage)?;
                plan.preconditions.push(exact(
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                    &job.job_id,
                    &job,
                    stage,
                )?);
                plan.mutations.push(put_json(
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                    &job.job_id,
                    encode(&cancelled, stage)?,
                ));
            }
            if after != before {
                after.index_revision =
                    checked_increment(before.index_revision, stage, "index revision overflow")?;
                after.updated_at = bm_core::memory::monotonic_job_ts(now_secs, before.updated_at);
                after.validate()?;
                plan.preconditions.push(exact(
                    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    &before,
                    stage,
                )?);
                plan.mutations.push(put_json(
                    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    encode(&after, stage)?,
                ));
            }
        }
        if page_len < SCOPE_PAGE_LIMIT {
            break;
        }
    }

    let mut affected_owners = BTreeSet::new();
    let mut withdrawn_sources = BTreeMap::new();
    let mut procedural_scope_keys = BTreeSet::new();
    let subject_scope = ProceduralSubjectScopeV1 {
        memory_space_id: scope.memory_space_id.clone(),
        mounted_subject_id: scope.subject_id.clone(),
    };
    if let Ok(root_key) = subject_scope.root_key() {
        if let Some(root_doc) = platform
            .read_json_docs_by_keys(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                std::slice::from_ref(&root_key),
            )?
            .into_iter()
            .next()
        {
            let root: ProceduralSubjectValidityRootV1 = decode(root_doc.value, stage)?;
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
        let rec_scope = bm_core::memory::ProceduralProducerScopeV1 {
            memory_space_id: record.key.memory_space_id.clone(),
            mounted_subject_id: record.subject.clone(),
            channel_id: record.key.channel_id.clone(),
            chat_id: record.session_chat_id.clone(),
        };
        if let Ok(key) = rec_scope.scope_index_key() {
            procedural_scope_keys.insert(key);
        }
    }
    let mounted_scope = bm_core::memory::ProceduralProducerScopeV1 {
        memory_space_id: scope.memory_space_id.clone(),
        mounted_subject_id: scope.subject_id.clone(),
        channel_id: scope.channel.clone(),
        chat_id: scope.chat_id.clone(),
    };
    if let Ok(key) = mounted_scope.scope_index_key() {
        procedural_scope_keys.insert(key);
    }
    let procedural_scope_keys = procedural_scope_keys.into_iter().collect::<Vec<_>>();
    for key_chunk in procedural_scope_keys.chunks(SCOPE_PAGE_LIMIT) {
        for document in
            platform.read_json_docs_by_keys(PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE, key_chunk)?
        {
            let before: ProceduralFeedbackScopeIndexV2 = decode(document.value, stage)?;
            if before.memory_space_id != scope.memory_space_id
                || before.mounted_subject_id != scope.subject_id
            {
                continue;
            }
            let mut after = before.clone();
            for reference in &before.active_jobs {
                let job = read_job(platform, &reference.job_id)?.ok_or_else(|| {
                    Error::config(stage, "procedural scope references a missing job")
                })?;
                if !matches!(
                    job.work,
                    bm_core::memory::ProceduralLearningWorkV1::Feedback { .. }
                ) {
                    continue;
                }
                if !targets.contains(&(
                    job.feedback_source()?.identity.memory_space_id.as_str(),
                    job.feedback_source()?.identity.mounted_subject_id.as_str(),
                    job.feedback_source()?.identity.channel_id.as_str(),
                    job.feedback_source()?.identity.conversation_id.as_str(),
                    job.feedback_source()?.identity.turn_id.as_str(),
                )) {
                    continue;
                }
                if job.status.is_active() {
                    let mut cancelled = job.clone();
                    if cancelled.apply_cancel(now_secs, stage)? {
                        after = moved_to_terminal_index(&after, &job, &cancelled, now_secs, stage)?;
                        plan.preconditions.push(exact(
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                            &job.job_id,
                            &job,
                            stage,
                        )?);
                        plan.mutations.push(put_json(
                            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                            &job.job_id,
                            encode(&cancelled, stage)?,
                        ));
                    }
                }
            }
            if after != before {
                plan.preconditions.push(exact(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    &before,
                    stage,
                )?);
                plan.mutations.push(put_json(
                    PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                    &before.scope_index_key,
                    encode(&after, stage)?,
                ));
            }
        }
    }
    // Historical application authority is the durable ledger, not the bounded
    // scheduling index. Derive exact identities before the lifecycle clears
    // evidence; never read other subjects' ledgers and filter them afterwards.
    let mut source_jobs = BTreeSet::new();
    let lifecycle_budget =
        platform.current_runtime_budget(super::super::platform::current_unix_secs());
    let semantic_expected = plan.preconditions.clone();
    let mut semantic_reads = source_dependents::ReadPlan::for_conditions(
        platform,
        &semantic_expected,
        super::super::StoreCapacityBudget::from_runtime_budget(lifecycle_budget.store_budget),
    );
    for (record, _) in records {
        let Some(evidence) = &record.learning_evidence else {
            continue;
        };
        let bm_core::memory::ProceduralFeedbackAuthorityV2::Producer {
            producer_revision, ..
        } = &evidence.authority
        else {
            continue;
        };
        let producer = read_verified_procedural_producer(platform, producer_revision)?;
        let producer_scope = &producer.historical.spec.scope;
        if producer_scope.memory_space_id != record.key.memory_space_id
            || producer_scope.mounted_subject_id != record.subject
            || producer_scope.channel_id != record.key.channel_id
            || producer_scope.memory_space_id != scope.memory_space_id
            || producer_scope.mounted_subject_id != scope.subject_id
        {
            return Err(Error::config(stage, "transcript producer scope differs"));
        }
        let identity = bm_core::memory::ProceduralFeedbackIdentityV1::new(
            &record.key.memory_space_id,
            &record.subject,
            &record.key.channel_id,
            &producer_scope.chat_id,
            &record.key.conversation_id,
            &record.turn_id,
        )?;
        let semantic_identity = bm_core::memory::PostTurnGovernanceIdentityV2::new(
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
            let semantic: PostTurnGovernanceJob = decode(value, stage)?;
            semantic.validate()?;
            if semantic.identity != semantic_identity
                || semantic.transcript_sequence != record.sequence
            {
                return Err(Error::config(
                    stage,
                    "semantic creation source differs from exact transcript",
                ));
            }
            if semantic.status == PostTurnGovernanceJobStatusV2::Succeeded
                && semantic.receipt.as_ref().is_some_and(|receipt| {
                    matches!(
                        receipt.method_application,
                        bm_core::memory::PostTurnGovernanceMethodApplicationV1::Applied { .. }
                    )
                })
            {
                let bindings =
                    super::super::post_turn_governance::verify_semantic_method_application(
                        &semantic,
                        |namespace, key| {
                            Ok(semantic_reads
                                .before(namespace, key)?
                                .unwrap_or(serde_json::Value::Null))
                        },
                    )?;
                affected_owners.extend(
                    bindings
                        .iter()
                        .map(|binding| binding.owner_revision_ref().owner_ref),
                );
            }
        }
        let job_id = identity.job_id(&evidence.learning_evidence_digest)?;
        if let Some(job) = read_job(platform, &job_id)? {
            if job.feedback_source()?.identity != identity {
                return Err(Error::config(stage, "exact source job identity differs"));
            }
            if job.status == ProceduralFeedbackJobStatusV1::Succeeded {
                source_jobs.insert(job_id);
            }
        }
    }
    super::super::transaction::merge_json_preconditions(
        &mut plan.preconditions,
        semantic_reads
            .observed
            .into_iter()
            .map(|((namespace, key), value)| match value {
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace,
                    key,
                    value,
                },
                None => StoreJsonPrecondition::Absent { namespace, key },
            }),
    )?;
    let source_jobs = source_jobs.into_iter().collect::<Vec<_>>();
    let source_ledgers = platform
        .read_procedural_application_ledgers_with_runtime_budget(&lifecycle_budget, &source_jobs)?;
    if source_ledgers.len() != source_jobs.len() {
        return Err(Error::config(
            stage,
            "succeeded source application ledger is missing",
        ));
    }
    for document in source_ledgers {
        let ledger: ProceduralFeedbackApplicationLedgerV3 = decode(document.value, stage)?;
        if !targets.contains(&(
            ledger.identity.memory_space_id.as_str(),
            ledger.identity.mounted_subject_id.as_str(),
            ledger.identity.channel_id.as_str(),
            ledger.identity.conversation_id.as_str(),
            ledger.identity.turn_id.as_str(),
        )) {
            continue;
        }
        ledger.validate()?;
        let job = read_job(platform, &ledger.job_id)?
            .ok_or_else(|| Error::config(stage, "application ledger job is missing"))?;
        if job.status != ProceduralFeedbackJobStatusV1::Succeeded
            || ledger.identity != job.feedback_source()?.identity
            || ledger.learning_evidence_digest != job.feedback_source()?.learning_evidence_digest
        {
            return Err(Error::config(
                stage,
                "application ledger identity differs from succeeded job",
            ));
        }
        plan.preconditions.push(exact(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &ledger.job_id,
            &ledger,
            stage,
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
    plan_runtime_skill_source_withdrawal(
        platform,
        scope,
        &affected_owners,
        &withdrawn_sources,
        transition == TranscriptLifecycleTransition::DeleteRaw,
        now_secs,
        &mut plan,
    )?;
    affected_owners
        .retain(|owner| owner.owner_plane == GovernedMemoryOwnerPlane::AgentToolExperience);
    if affected_owners.is_empty() {
        return Ok(plan);
    }
    let owning_scope = AgentToolExperienceOwningScopeV1::Subject {
        mounted_subject_id: scope.subject_id.clone(),
    };
    let manifest_key =
        agent_tool_experience_scope_manifest_key(&scope.memory_space_id, &owning_scope)?;
    let manifest = platform
        .read_json_docs_by_keys(
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            std::slice::from_ref(&manifest_key),
        )?
        .into_iter()
        .next()
        .ok_or_else(|| Error::config(stage, "derived experience scope manifest is missing"))?;
    let before_manifest: AgentToolExperienceScopeManifestV1 = decode(manifest.value, stage)?;
    let mut bindings = before_manifest.bindings.clone();
    let mut changed = false;
    for owner in affected_owners {
        let binding = bindings
            .iter_mut()
            .find(|binding| binding.owner_ref == owner)
            .ok_or_else(|| {
                Error::config(stage, "derived experience is absent from scope manifest")
            })?;
        let doc = platform
            .read_json_docs_by_keys(
                AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
                std::slice::from_ref(&binding.head_key),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| Error::config(stage, "derived experience head is missing"))?;
        let head: AgentToolExperienceOwnerHeadV3 = decode(doc.value, stage)?;
        if head.memory_space_id != scope.memory_space_id
            || head.owning_scope != owning_scope
            || *binding != AgentToolExperienceHeadBindingV1::from_head(&head)?
        {
            return Err(Error::config(
                stage,
                "derived experience head differs from exact scope binding",
            ));
        }
        if head.state == AgentToolExperienceHeadStateV3::Tombstoned {
            continue;
        }
        let mut typed_materials = Vec::with_capacity(head.retained_revisions.len());
        let mut material_deletes = Vec::with_capacity(head.retained_revisions.len());
        for retained in &head.retained_revisions {
            let material = platform
                .read_json_docs_by_keys(
                    AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
                    std::slice::from_ref(&retained.material_key),
                )?
                .into_iter()
                .next()
                .ok_or_else(|| Error::config(stage, "retained experience material is missing"))?;
            let typed_material: AgentToolExperienceRevisionMaterialV4 =
                decode(&material.value, stage)?;
            if AgentToolExperienceRetainedRevisionDigestV3::from_material(&typed_material)?
                != *retained
                || typed_material.memory_space_id != scope.memory_space_id
                || typed_material.owning_scope != owning_scope
            {
                return Err(Error::config(
                    stage,
                    "retained material differs from historical owner commitment",
                ));
            }
            typed_materials.push(typed_material);
            material_deletes.push(material);
        }
        let tombstone = head.tombstone_from_materials(&typed_materials)?;
        plan.preconditions.push(exact(
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            &head.physical_key,
            &head,
            stage,
        )?);
        plan.mutations.push(put_json(
            AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
            &head.physical_key,
            encode(&tombstone, stage)?,
        ));
        for material in material_deletes {
            plan.preconditions.push(StoreJsonPrecondition::Exact {
                namespace: material.namespace.clone(),
                key: material.key.clone(),
                value: material.value,
            });
            plan.mutations.push(StoreMutation::delete_json(
                material.namespace,
                material.key,
                MemoryStoreEventKind::MemoryDelete,
            ));
        }
        *binding = AgentToolExperienceHeadBindingV1::from_head(&tombstone)?;
        changed = true;
    }
    if changed {
        let after_manifest = AgentToolExperienceScopeManifestV1::build(
            checked_increment(
                before_manifest.revision,
                stage,
                "experience manifest revision overflow",
            )?,
            &scope.memory_space_id,
            owning_scope,
            bindings,
            platform
                .current_runtime_budget(super::super::platform::current_unix_secs())
                .governed_state_budget
                .max_agent_tool_experience_owners_per_subject,
        )?;
        plan.preconditions.push(exact(
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
            &before_manifest,
            stage,
        )?);
        plan.mutations.push(put_json(
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
            &manifest_key,
            encode(&after_manifest, stage)?,
        ));
    }
    let preconditions = std::mem::take(&mut plan.preconditions);
    super::super::transaction::merge_json_preconditions(&mut plan.preconditions, preconditions)?;
    Ok(plan)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProceduralIntentEnsureOutcome {
    Created,
    AlreadyPresent,
}

pub(crate) fn plan_compaction_governance_job(
    platform: &StorePlatform,
    job: &PostTurnGovernanceJob,
    now_secs: u64,
    mutations: &mut Vec<StoreMutation>,
    preconditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<()> {
    job.validate()?;
    preconditions.push(TranscriptLearningSource::semantic(job)?.read_precondition(platform)?);
    if let Some(existing) = super::super::post_turn_governance::read_job(platform, &job.job_id)? {
        if existing.identity != job.identity
            || existing.transcript_sequence != job.transcript_sequence
            || existing.transcript_digest != job.transcript_digest
        {
            return Err(Error::conflict(
                "post_turn_learning_intents",
                "governance job has divergent source authority",
            ));
        }
        preconditions.push(exact_or_absent(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &job.job_id,
            Some(&existing),
            "post_turn_learning_intents",
        )?);
        return Ok(());
    }
    plan_missing_semantic_job(platform, job, now_secs, mutations, preconditions)
}

fn plan_missing_semantic_job(
    platform: &StorePlatform,
    semantic_job: &PostTurnGovernanceJob,
    now_secs: u64,
    mutations: &mut Vec<StoreMutation>,
    preconditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<()> {
    let before_index = super::super::post_turn_governance::read_scope_index(
        platform,
        &semantic_job.scope_index_key,
    )?;
    let mut after_index = before_index
        .clone()
        .unwrap_or_else(|| PostTurnGovernanceScopeIndexV4::empty(&semantic_job.identity, now_secs));
    if after_index.active_jobs.len() >= MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS {
        return Err(Error::config(
            "post_turn_learning_intents",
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
            "post_turn_learning_intents",
            "semantic scope index revision overflow",
        )?;
    }
    after_index.updated_at = bm_core::memory::monotonic_job_ts(now_secs, after_index.updated_at);
    after_index.validate()?;
    preconditions.extend([
        StoreJsonPrecondition::Absent {
            namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
            key: semantic_job.job_id.clone(),
        },
        exact_or_absent(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &semantic_job.scope_index_key,
            before_index.as_ref(),
            "post_turn_learning_intents",
        )?,
    ]);
    mutations.extend([
        put_json(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &semantic_job.job_id,
            encode(semantic_job, "post_turn_learning_intents")?,
        ),
        put_json(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &semantic_job.scope_index_key,
            encode(&after_index, "post_turn_learning_intents")?,
        ),
    ]);
    append_binding_reference_mutation(
        platform,
        &semantic_job.execution_binding,
        now_secs,
        mutations,
        preconditions,
    )?;
    Ok(())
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
    semantic_job.validate()?;
    if let Some(job) = procedural_job {
        job.validate()?;
        validate_scope(&scope, job, "post_turn_learning_intents")?;
        if job.feedback_source()?.identity.memory_space_id != semantic_job.identity.memory_space_id
            || job.feedback_source()?.identity.mounted_subject_id
                != semantic_job.identity.mounted_subject_id
            || job.feedback_source()?.identity.channel_id != semantic_job.identity.channel_id
            || job.feedback_source()?.identity.chat_id != semantic_job.identity.chat_id
            || job.feedback_source()?.identity.conversation_id
                != semantic_job.identity.conversation_id
            || job.feedback_source()?.identity.turn_id != semantic_job.identity.turn_id
            || job.feedback_source()?.transcript_sequence != semantic_job.transcript_sequence
            || job.feedback_source()?.transcript_digest != semantic_job.transcript_digest
        {
            return Err(Error::invalid_input(
                "post_turn_learning_intents",
                "semantic and procedural intents must bind the same canonical transcript",
            ));
        }
    }

    let semantic_existing =
        super::super::post_turn_governance::read_job(platform, &semantic_job.job_id)?;
    if semantic_existing.as_ref().is_some_and(|existing| {
        existing.identity != semantic_job.identity
            || existing.transcript_sequence != semantic_job.transcript_sequence
            || existing.transcript_digest != semantic_job.transcript_digest
    }) {
        return Err(Error::conflict(
            "post_turn_learning_intents",
            "semantic job identity has divergent transcript authority",
        ));
    }
    let procedural_existing = procedural_job
        .map(|job| read_job(platform, &job.job_id))
        .transpose()?
        .flatten();
    if let (Some(existing), Some(job)) = (procedural_existing.as_ref(), procedural_job) {
        if !same_intent(existing, job) {
            return Err(Error::conflict(
                "post_turn_learning_intents",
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
    if semantic_existing.is_some() && (procedural_job.is_none() || procedural_existing.is_some()) {
        return Ok((semantic_outcome, procedural_outcome));
    }

    let mut mutations = Vec::new();
    let mut preconditions =
        vec![TranscriptLearningSource::semantic(semantic_job)?.read_precondition(platform)?];
    preconditions.extend_from_slice(additional_preconditions);
    if let Some(job) = procedural_job {
        TranscriptLearningSource::procedural(job)?.require_precondition(&preconditions)?;
    }
    if semantic_existing.is_none() {
        plan_missing_semantic_job(
            platform,
            semantic_job,
            now_secs,
            &mut mutations,
            &mut preconditions,
        )?;
    }
    if let Some(job) = procedural_job.filter(|_| procedural_existing.is_none()) {
        let before_index = read_scope_index(platform, &job.discovery_root_key)?;
        let mut after_index = match before_index.clone() {
            Some(index) => index,
            None => ProceduralFeedbackScopeIndexV2::empty(
                &job.feedback_source()?.identity.producer_scope(),
                now_secs,
            )?,
        };
        if after_index.active_jobs.len() >= MAX_PROCEDURAL_FEEDBACK_ACTIVE_JOBS {
            return Err(Error::config(
                "post_turn_learning_intents",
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
                "post_turn_learning_intents",
                "procedural scope index revision overflow",
            )?;
        }
        after_index.updated_at =
            bm_core::memory::monotonic_job_ts(now_secs, after_index.updated_at);
        after_index.validate()?;
        preconditions.extend([
            StoreJsonPrecondition::Absent {
                namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
                key: job.job_id.clone(),
            },
            exact_or_absent(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &job.discovery_root_key,
                before_index.as_ref(),
                "post_turn_learning_intents",
            )?,
        ]);
        mutations.extend([
            put_json(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &job.job_id,
                encode(job, "post_turn_learning_intents")?,
            ),
            put_json(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &job.discovery_root_key,
                encode(&after_index, "post_turn_learning_intents")?,
            ),
        ]);
    }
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
        let semantic_now =
            super::super::post_turn_governance::read_job(platform, &semantic_job.job_id)?;
        let procedural_now = procedural_job
            .map(|job| read_job(platform, &job.job_id))
            .transpose()?
            .flatten();
        if semantic_now.as_ref().is_some_and(|existing| {
            existing.identity == semantic_job.identity
                && existing.transcript_sequence == semantic_job.transcript_sequence
                && existing.transcript_digest == semantic_job.transcript_digest
        }) && procedural_job.is_none_or(|job| {
            procedural_now
                .as_ref()
                .is_some_and(|existing| same_intent(existing, job))
        }) {
            return Ok((
                GovernanceIntentEnsureOutcome::AlreadyPresent,
                procedural_job.map(|_| ProceduralIntentEnsureOutcome::AlreadyPresent),
            ));
        }
        return Err(error);
    }
    Ok((semantic_outcome, procedural_outcome))
}

#[derive(Clone, Debug)]
pub(crate) struct ProceduralFeedbackCompletionInput {
    pub(crate) job_id: String,
    pub(crate) lease_owner: String,
    pub(crate) lease_epoch: u64,
    pub(crate) operation_id: String,
    pub(crate) actor_subject_id: String,
    pub(crate) experience_mutations: Vec<StoreMutation>,
    pub(crate) experience_preconditions: Vec<StoreJsonPrecondition>,
    pub(crate) applied_owner_bindings: Vec<ProceduralAppliedOwnerBindingV1>,
    pub(crate) accepted_count: u32,
    pub(crate) partially_accepted_count: u32,
    pub(crate) method_dispositions: Vec<bm_core::memory::ProceduralFeedbackMethodDispositionV1>,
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

#[cfg(any(
    all(test, feature = "sqlite-store"),
    feature = "nonproduction-replay-harness"
))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_procedural_feedback_intents(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    identity: &bm_core::memory::ProceduralFeedbackIdentityV1,
    jobs: &[ProceduralFeedbackJobV2],
    cursor_sequence: u64,
    cursor_turn_id: &str,
    now_secs: u64,
) -> Result<usize> {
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
            "procedural_feedback_reconcile",
            "scope and transcript cursor must bind one canonical procedural scope",
        ));
    }
    let scope_index_key = identity.scope_id();
    let before_index = read_scope_index(platform, &scope_index_key)?;
    let mut after_index = match before_index.clone() {
        Some(index) => index,
        None => ProceduralFeedbackScopeIndexV2::empty(&identity.producer_scope(), now_secs)?,
    };
    if after_index
        .reconciliation_cursor(&identity.conversation_id)
        .is_some_and(|cursor| cursor_sequence <= cursor.sequence)
    {
        return Err(Error::conflict(
            "procedural_feedback_reconcile",
            "reconciliation cursor must advance monotonically",
        ));
    }
    let mut preconditions = vec![exact_or_absent(
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        &scope_index_key,
        before_index.as_ref(),
        "procedural_feedback_reconcile",
    )?];
    let mut mutations = Vec::new();
    let mut created = 0usize;
    for job in jobs {
        job.validate()?;
        validate_scope(&scope, job, "procedural_feedback_reconcile")?;
        if job.discovery_root_key != scope_index_key
            || job.feedback_source()?.identity.conversation_id != identity.conversation_id
            || job.feedback_source()?.transcript_sequence > cursor_sequence
        {
            return Err(Error::invalid_input(
                "procedural_feedback_reconcile",
                "reconciliation jobs cross their exact scope or cursor page",
            ));
        }
        match read_job(platform, &job.job_id)? {
            Some(existing) if same_intent(&existing, job) => {
                preconditions.push(exact(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &job.job_id,
                    &existing,
                    "procedural_feedback_reconcile",
                )?);
            }
            Some(_) => {
                return Err(Error::conflict(
                    "procedural_feedback_reconcile",
                    "deterministic procedural job identity has divergent evidence authority",
                ));
            }
            None => {
                preconditions
                    .push(TranscriptLearningSource::procedural(job)?.read_precondition(platform)?);
                if after_index.active_jobs.len() >= MAX_PROCEDURAL_FEEDBACK_ACTIVE_JOBS {
                    return Err(Error::config(
                        "procedural_feedback_reconcile",
                        "exact procedural scope active-job capacity is exhausted",
                    ));
                }
                preconditions.push(StoreJsonPrecondition::Absent {
                    namespace: PROCEDURAL_FEEDBACK_JOB_NAMESPACE.to_string(),
                    key: job.job_id.clone(),
                });
                mutations.push(put_json(
                    PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                    &job.job_id,
                    encode(job, "procedural_feedback_reconcile")?,
                ));
                after_index
                    .active_jobs
                    .push(ProceduralFeedbackJobRefV2::from_job(job));
                created = created.saturating_add(1);
            }
        }
    }
    sort_job_refs(&mut after_index.active_jobs);
    let monotonic_now = bm_core::memory::monotonic_job_ts(now_secs, after_index.updated_at);
    after_index.set_reconciliation_cursor(ProceduralFeedbackReconciliationCursorV1 {
        conversation_id: identity.conversation_id.clone(),
        sequence: cursor_sequence,
        turn_id: cursor_turn_id.to_string(),
        updated_at: monotonic_now,
    })?;
    if before_index.is_some() {
        after_index.index_revision = checked_increment(
            after_index.index_revision,
            "procedural_feedback_reconcile",
            "scope index revision overflow",
        )?;
    }
    after_index.updated_at = monotonic_now;
    after_index.validate()?;
    mutations.push(put_json(
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        &scope_index_key,
        encode(&after_index, "procedural_feedback_reconcile")?,
    ));
    platform.commit_governed_memory_transaction_with_runtime_budget_at(
        StoreMutationBatch {
            transaction_id: format!(
                "procedural_feedback_reconcile_{}_{}",
                scope_index_key, cursor_sequence
            ),
            operation: "post_turn.procedural.reconcile".to_string(),
            scope,
            mutations,
        },
        &preconditions,
        runtime_budget,
        now_secs,
    )?;
    Ok(created)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn claim_procedural_feedback_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_until: u64,
    now_secs: u64,
) -> Result<ProceduralFeedbackJobV2> {
    if lease_owner.trim().is_empty() || lease_owner.trim() != lease_owner || lease_until <= now_secs
    {
        return Err(Error::invalid_input(
            "procedural_feedback_claim",
            "canonical lease owner and future deadline are required",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found(
            "procedural_feedback_claim",
            "procedural feedback job not found",
        )
    })?;
    validate_scope(&scope, &before_job, "procedural_feedback_claim")?;
    let after_job = before_job.claim(lease_owner, lease_until, now_secs)?;
    commit_job_state_transition(
        platform,
        scope,
        runtime_budget,
        "post_turn.procedural.claim",
        &before_job,
        &after_job,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn retry_procedural_feedback_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    error_class: ProceduralFeedbackErrorClassV1,
    now_secs: u64,
) -> Result<ProceduralFeedbackJobV2> {
    if !error_class.retryable() {
        return Err(Error::invalid_input(
            "procedural_feedback_retry",
            "non-retryable error must use repair-required transition",
        ));
    }
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found(
            "procedural_feedback_retry",
            "procedural feedback job not found",
        )
    })?;
    validate_scope(&scope, &before_job, "procedural_feedback_retry")?;
    let mut after_job = before_job.clone();
    after_job.apply_retry(lease_owner, lease_epoch, error_class, now_secs)?;
    commit_job_state_transition(
        platform,
        scope,
        runtime_budget,
        "post_turn.procedural.retry",
        &before_job,
        &after_job,
        now_secs,
    )?;
    Ok(after_job)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn terminate_procedural_feedback_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    job_id: &str,
    lease_owner: &str,
    lease_epoch: u64,
    error_class: ProceduralFeedbackErrorClassV1,
    now_secs: u64,
) -> Result<ProceduralFeedbackJobV2> {
    let before_job = read_job(platform, job_id)?.ok_or_else(|| {
        Error::not_found(
            "procedural_feedback_repair_required",
            "procedural feedback job not found",
        )
    })?;
    validate_scope(&scope, &before_job, "procedural_feedback_repair_required")?;
    let mut after_job = before_job.clone();
    after_job.apply_terminate(lease_owner, lease_epoch, error_class, now_secs)?;
    commit_job_state_transition(
        platform,
        scope,
        runtime_budget,
        if after_job.status == ProceduralFeedbackJobStatusV1::Cancelled {
            "post_turn.procedural.authority_denied"
        } else {
            "post_turn.procedural.repair_required"
        },
        &before_job,
        &after_job,
        now_secs,
    )?;
    Ok(after_job)
}

pub(crate) fn complete_procedural_feedback_job(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    input: ProceduralFeedbackCompletionInput,
) -> Result<ProceduralFeedbackCompletionOutcome> {
    let before_job = read_job(platform, &input.job_id)?.ok_or_else(|| {
        Error::not_found(
            "procedural_feedback_complete",
            "procedural feedback job not found",
        )
    })?;
    validate_scope(&scope, &before_job, "procedural_feedback_complete")?;
    TranscriptLearningSource::procedural(&before_job)?
        .require_precondition(&input.experience_preconditions)?;
    let identity = MemoryMutationOperationIdentity::new(
        &input.operation_id,
        &scope.memory_space_id,
        &scope.subject_id,
        &input.actor_subject_id,
        MemoryMutationOperationKind::ProceduralLearning,
    )?;
    if before_job.status == ProceduralFeedbackJobStatusV1::Succeeded {
        let receipt = before_job.receipt.clone().ok_or_else(|| {
            Error::config(
                "procedural_feedback_complete",
                "succeeded procedural job is missing its receipt",
            )
        })?;
        let receipt = receipt.feedback()?.clone();
        let completed_lease_revision =
            before_job.state_revision.checked_sub(1).ok_or_else(|| {
                Error::config(
                    "procedural_feedback_complete",
                    "succeeded procedural job has no leased predecessor revision",
                )
            })?;
        if receipt.operation_id != input.operation_id {
            return Err(Error::conflict(
                "procedural_feedback_complete",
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
        let generic_receipt = platform
            .load_committed_mutation_operation_parts(&identity, Some(&replay_plan_digest))?
            .ok_or_else(|| {
                Error::conflict(
                    "procedural_feedback_complete",
                    "response-loss replay does not match the committed actor identity",
                )
            })?;
        if receipt.operation_id != input.operation_id
            || receipt.mutation_receipt_key != identity.storage_key()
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
                "procedural_feedback_complete",
                "response-loss replay differs from the committed procedural operation",
            ));
        }
        return Ok(ProceduralFeedbackCompletionOutcome::Replayed {
            job: before_job,
            receipt,
        });
    }
    validate_active_lease(
        &before_job,
        &input.lease_owner,
        input.lease_epoch,
        input.completed_at,
        "procedural_feedback_complete",
    )?;
    let accounted = input
        .accepted_count
        .checked_add(input.partially_accepted_count)
        .and_then(|value| value.checked_add(input.deferred_count))
        .and_then(|value| value.checked_add(input.rejected_count));
    if accounted != Some(before_job.feedback_source()?.submitted_count)
        || usize::try_from(input.changed_count).ok() != Some(input.applied_owner_bindings.len())
        || input
            .applied_owner_bindings
            .iter()
            .map(|binding| binding.owner_revision_ref().owner_ref)
            .collect_btree_set()
            .len()
            != input.applied_owner_bindings.len()
        || !is_sha256_digest(&input.reason_digest)
    {
        return Err(Error::invalid_input(
            "procedural_feedback_complete",
            "completion counts or safe reason digest are invalid",
        ));
    }
    let before_index = required_index(platform, &before_job, "procedural_feedback_complete")?;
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
    // Derive durable contributions from the exact canonical source already in
    // the commit read-set, never from caller-supplied aggregate counters.
    let source_key = TranscriptLearningSource::procedural(&before_job)?.storage_key();
    let source_value = input
        .experience_preconditions
        .iter()
        .find_map(|condition| match condition {
            StoreJsonPrecondition::Exact {
                namespace,
                key,
                value,
            } if namespace
                == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                && key == &source_key =>
            {
                Some(value)
            }
            _ => None,
        })
        .ok_or_else(|| {
            Error::conflict(
                "procedural_feedback_complete",
                "exact source precondition is missing",
            )
        })?;
    let source: bm_core::memory::TranscriptTurnHeader =
        decode(source_value, "procedural_feedback_complete")?;
    let evidence = source.learning_evidence.as_deref().ok_or_else(|| {
        Error::conflict("procedural_feedback_complete", "source evidence is missing")
    })?;
    let producer = read_authorized_procedural_evidence(
        platform,
        evidence,
        &bm_core::memory::ProceduralProducerScopeV1 {
            memory_space_id: before_job
                .feedback_source()?
                .identity
                .memory_space_id
                .clone(),
            mounted_subject_id: before_job
                .feedback_source()?
                .identity
                .mounted_subject_id
                .clone(),
            channel_id: before_job.feedback_source()?.identity.channel_id.clone(),
            chat_id: before_job.feedback_source()?.identity.chat_id.clone(),
        },
    )?;
    let head_value = encode(&producer.head, "procedural_feedback_complete")?;
    if !input.experience_preconditions.iter().any(|condition| matches!(condition,
        StoreJsonPrecondition::Exact { namespace, key, value } if namespace == super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE
            && key == &producer.head.binding_key && value == &head_value)) {
        return Err(Error::conflict("procedural_feedback_complete", "current producer head requires an exact commit fence"));
    }
    let contributions = evidence.execution_contributions_for_job(&before_job)?;
    let method_contributions =
        evidence.method_task_contributions_for_job_header(&before_job, &source, |reference| {
            let key = bm_core::skills::agent_tool_experience_material_key(
                &reference.memory_space_id,
                &bm_core::skills::AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: reference.mounted_subject_id.clone(),
                },
                &reference.owner_revision.owner_ref,
                reference.owner_revision.owner_revision,
            )?;
            let value = input
                .experience_preconditions
                .iter()
                .find_map(|condition| match condition {
                    StoreJsonPrecondition::Exact {
                        namespace,
                        key: actual,
                        value,
                    } if namespace == AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE
                        && actual == &key =>
                    {
                        Some(value)
                    }
                    _ => None,
                })
                .ok_or_else(|| {
                    Error::conflict(
                        "procedural_feedback_complete",
                        "adopted method requires an exact prior material fence",
                    )
                })?;
            decode(value, "procedural_feedback_complete")
        })?;
    let validity = required_subject_root(
        platform,
        &before_job.work.subject_scope().root_key()?,
        "procedural_feedback_complete",
    )?;
    if !validity.permits_learning_reads(MAX_PROCEDURAL_SUBJECT_SCOPES)? {
        return Err(Error::conflict(
            "procedural_feedback_complete",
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
        if let StoreMutation::PutJson {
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
                                StoreJsonPrecondition::Exact {
                                    namespace: ns,
                                    key: k,
                                    value,
                                } if ns == namespace && k == key => Some(value.clone()),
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
    let post_image_digest = digest_serialized(
        "procedural_feedback_post_image_digest_v1",
        &(
            &ledger.application_digest,
            &plan_digest,
            ProceduralFeedbackJobStatusV1::Succeeded,
        ),
        "procedural_feedback_complete",
    )?;
    let mut receipt = ProceduralFeedbackReceiptV2 {
        mutation_receipt_key: identity.storage_key(),
        schema_version: PROCEDURAL_FEEDBACK_RECEIPT_SCHEMA_VERSION,
        job_id: before_job.job_id.clone(),
        operation_id: input.operation_id,
        transaction_id: String::new(),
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
    let operation = StoreMutationOperationPlan::new(
        identity,
        plan_digest,
        MemoryMutationEffect::Changed,
        input.experience_mutations.len().saturating_add(3),
        &input.actor_subject_id,
        input.completed_at,
    )?;
    receipt.transaction_id = operation.transaction_id().to_string();
    if !source
        .learning_evidence
        .as_ref()
        .is_some_and(|evidence| receipt.validates_evidence(evidence))
    {
        return Err(Error::config(
            "procedural_feedback_complete",
            "procedural feedback receipt failed canonical validation",
        ));
    }
    let mut after_job = before_job.clone();
    after_job.status = ProceduralFeedbackJobStatusV1::Succeeded;
    after_job.state_revision = checked_increment(
        after_job.state_revision,
        "procedural_feedback_complete",
        "job state revision overflow",
    )?;
    after_job.next_attempt_at = None;
    after_job.lease_owner = None;
    after_job.lease_until = None;
    after_job.last_error_class = None;
    after_job.receipt = Some(bm_core::memory::ProceduralLearningReceiptV1::Feedback {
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
        "procedural_feedback_complete",
    )?;
    let mut mutations = input.experience_mutations;
    mutations.extend([
        put_json(
            PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
            &after_job.job_id,
            encode(&after_job, "procedural_feedback_complete")?,
        ),
        put_json(
            PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
            &after_job.discovery_root_key,
            encode(&after_index, "procedural_feedback_complete")?,
        ),
        put_json(
            PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
            &ledger.job_id,
            encode(&ledger, "procedural_feedback_complete")?,
        ),
    ]);
    let mut preconditions = input.experience_preconditions;
    super::super::transaction::merge_json_preconditions(
        &mut preconditions,
        [
            exact(
                PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
                &validity.physical_key,
                &validity,
                "procedural_feedback_complete",
            )?,
            exact(
                PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
                &before_job.job_id,
                &before_job,
                "procedural_feedback_complete",
            )?,
            exact(
                PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
                &before_job.discovery_root_key,
                &before_index,
                "procedural_feedback_complete",
            )?,
            StoreJsonPrecondition::Absent {
                namespace: PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE.to_string(),
                key: ledger.job_id.clone(),
            },
        ],
    )?;
    let batch = StoreMutationBatch {
        transaction_id: operation.transaction_id().to_string(),
        operation: "post_turn.procedural.complete".to_string(),
        scope,
        mutations,
    };
    match platform.commit_memory_mutation_operation_with_runtime_budget(
        batch,
        &preconditions,
        operation,
        runtime_budget,
    )? {
        StoreMutationOperationOutcome::Committed { .. } => {
            Ok(ProceduralFeedbackCompletionOutcome::Committed {
                job: after_job,
                receipt,
            })
        }
        StoreMutationOperationOutcome::Replayed { .. } => {
            let replayed = read_job(platform, &before_job.job_id)?.ok_or_else(|| {
                Error::config(
                    "procedural_feedback_complete",
                    "replayed completion is missing its procedural job",
                )
            })?;
            let replayed_receipt = replayed.receipt.clone().ok_or_else(|| {
                Error::config(
                    "procedural_feedback_complete",
                    "replayed completion is missing its procedural receipt",
                )
            })?;
            Ok(ProceduralFeedbackCompletionOutcome::Replayed {
                job: replayed,
                receipt: replayed_receipt.feedback()?.clone(),
            })
        }
    }
}

pub(crate) fn read_job(
    platform: &StorePlatform,
    job_id: &str,
) -> Result<Option<ProceduralFeedbackJobV2>> {
    let mut docs = platform
        .read_json_docs_by_keys(PROCEDURAL_FEEDBACK_JOB_NAMESPACE, &[job_id.to_string()])?;
    docs.pop()
        .map(|doc| {
            let job: ProceduralFeedbackJobV2 = decode(doc.value, "procedural_feedback_job_read")?;
            validate_persisted_reconciliation_checkpoint(platform, &job)?;
            Ok(job)
        })
        .transpose()
}

pub(crate) fn validate_persisted_reconciliation_checkpoint(
    platform: &StorePlatform,
    job: &ProceduralFeedbackJobV2,
) -> Result<()> {
    job.validate()?;
    if let Some(authority) = &job.checkpoint_authority {
        let receipt = platform
            .read_reconciliation_page_operation(authority)?
            .ok_or_else(|| {
                Error::config(
                    "procedural_reconciliation_checkpoint_proof",
                    "checkpoint mutation proof is missing",
                )
            })?;
        validate_reconciliation_checkpoint_commitment(job, &receipt)?;
    }
    Ok(())
}

pub(crate) fn read_scope_index(
    platform: &StorePlatform,
    key: &str,
) -> Result<Option<ProceduralFeedbackScopeIndexV2>> {
    let mut docs = platform.read_json_docs_by_keys(
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        &[key.to_string()],
    )?;
    docs.pop()
        .map(|doc| decode(doc.value, "procedural_feedback_scope_index_read"))
        .transpose()
}
