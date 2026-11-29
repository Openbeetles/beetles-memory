#![allow(unused_imports)]
use super::*;

#[cfg(not(feature = "sqlite-store"))]
pub(super) fn sqlite_engine(
    _config: &StoreBackendConfig,
    _capacity: StoreCapacityBudget,
    _admission_authority: StoreAdmissionAuthority,
    _open_preflight: &StoreOpenPreflight,
) -> Result<(Arc<dyn StoreEngine>, StoreSchemaManifest)> {
    Err(Error::config(
        "store_platform_open",
        "sqlite store backend requires sqlite-store feature",
    ))
}

pub(super) fn next_event_id() -> String {
    let mut counter = EVENT_SEQUENCE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let sequence = *counter;
    *counter = counter.wrapping_add(1);
    drop(counter);
    format!(
        "evt_{:032x}_{:08x}_{sequence:016x}",
        current_unix_nanos(),
        std::process::id()
    )
}

pub(super) fn stable_hash_json(value: &serde_json::Value) -> Result<String> {
    let bytes = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|error| Error::config("store_json_hash", error.to_string()))?;
    Ok(stable_hash_hex(bytes.as_slice()))
}

pub(super) fn stable_hash_hex<T: Hash + ?Sized>(value: &T) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

pub(super) fn stable_hash_id<T: Hash>(prefix: &str, value: &T) -> String {
    format!("{prefix}_{}", stable_hash_hex(value))
}

pub(super) fn validate_transcript_query_engine_open_closure(
    engine: &dyn StoreEngine,
) -> Result<()> {
    let mut json = BTreeMap::new();
    for &namespace in TRANSCRIPT_OPEN_CLOSURE_NAMESPACES {
        for key in engine.list_json_keys(namespace)? {
            let value = engine.get_json_value(namespace, &key)?.ok_or_else(|| {
                Error::config(
                    "conversation_transcript_query_open_closure",
                    "listed query owner disappeared during open closure read",
                )
            })?;
            json.insert((namespace.to_string(), key), value);
        }
    }
    validate_transcript_query_snapshot_closure(&json)
}

pub(super) fn validate_post_turn_governance_engine_open_closure(
    engine: &dyn StoreEngine,
) -> Result<()> {
    let mut json = BTreeMap::new();
    for namespace in [
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE,
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
    ] {
        for key in engine.list_json_keys(namespace)? {
            let value = engine.get_json_value(namespace, &key)?.ok_or_else(|| {
                Error::config(
                    "post_turn_governance_open_closure",
                    "listed governance owner disappeared during open closure read",
                )
            })?;
            json.insert((namespace.to_string(), key), value);
        }
    }
    validate_post_turn_governance_snapshot_closure(&json)
}

pub(super) fn validate_procedural_feedback_engine_open_closure(
    engine: &dyn StoreEngine,
) -> Result<()> {
    let mut state = BackendTransactionState::default();
    for namespace in [
        super::super::procedural_selection::NAMESPACE,
        "conversation_transcript",
        PROCEDURAL_FEEDBACK_JOB_NAMESPACE,
        super::super::schema::PROCEDURAL_PRODUCER_BINDING_NAMESPACE,
        super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE,
        super::super::schema::PROCEDURAL_SUBJECT_VALIDITY_NAMESPACE,
        super::super::schema::PROCEDURAL_SUBJECT_INITIALIZATION_NAMESPACE,
        super::super::schema::PROCEDURAL_SOURCE_DEPENDENTS_NAMESPACE,
        super::super::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
        super::super::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
        super::super::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
        LONG_TERM_CONTROL_REVISION_NAMESPACE,
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
        PROCEDURAL_FEEDBACK_SCOPE_INDEX_NAMESPACE,
        PROCEDURAL_FEEDBACK_APPLICATION_LEDGER_NAMESPACE,
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        crate::store_internal::schema::AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        super::super::schema::RUNTIME_SKILL_RECORD_NAMESPACE,
        MEMORY_MUTATION_RECEIPT_NAMESPACE,
        MEMORY_MUTATION_AUDIT_NAMESPACE,
    ] {
        for key in engine.list_json_keys(namespace)? {
            let value = engine.get_json_value(namespace, &key)?.ok_or_else(|| {
                Error::config(
                    "procedural_feedback_open_closure",
                    "listed procedural owner disappeared during open closure read",
                )
            })?;
            state.json.insert((namespace.to_string(), key), value);
        }
    }
    super::super::procedural_feedback::source_dependents::validate_image(
        &state.json,
        super::super::procedural_feedback::source_dependents::SourceValidationScope::StoreOpen,
    )?;
    super::super::procedural_selection::validate_store_image(&state.json)?;
    crate::store_internal::procedural_feedback::validate_procedural_feedback_store_image(
        &state,
        "procedural_feedback_open_closure",
    )
}

pub(super) fn validate_post_turn_governance_transaction_closure(
    before: &BTreeMap<(String, String), serde_json::Value>,
    after: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    let stage = "post_turn_governance_closure";
    let changed_keys = before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
        .cloned()
        .collect_btree_set();

    for (namespace, key) in &changed_keys {
        if namespace == POST_TURN_GOVERNANCE_JOB_NAMESPACE {
            let before_job = before
                .get(&(namespace.clone(), key.clone()))
                .map(|value| {
                    bm_core::compact_runtime::json::from_value::<PostTurnGovernanceJob>(
                        value.clone(),
                    )
                })
                .transpose()
                .map_err(|error| Error::config(stage, error.to_string()))?;
            let after_job = after
                .get(&(namespace.clone(), key.clone()))
                .map(|value| {
                    bm_core::compact_runtime::json::from_value::<PostTurnGovernanceJob>(
                        value.clone(),
                    )
                })
                .transpose()
                .map_err(|error| Error::config(stage, error.to_string()))?;
            if let Some(job) = after_job.as_ref() {
                job.validate()?;
                let index_value = after
                    .get(&(
                        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
                        job.scope_index_key.clone(),
                    ))
                    .ok_or_else(|| {
                        Error::config(
                            stage,
                            "mutated governance job lacks its exact index post-image",
                        )
                    })?;
                let index = bm_core::compact_runtime::json::from_value::<
                    PostTurnGovernanceScopeIndexV4,
                >(index_value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
                let expected = PostTurnGovernanceJobRefV2::from_job(job);
                let refs = index
                    .active_jobs
                    .iter()
                    .chain(index.recent_terminal_jobs.iter())
                    .filter(|reference| reference.job_id == job.job_id)
                    .collect::<Vec<_>>();
                if refs.len() != 1 || refs[0] != &expected {
                    return Err(Error::config(
                        stage,
                        "mutated governance job differs from its exact index post-image",
                    ));
                }
                if before_job.as_ref().map(|job| &job.execution_binding)
                    != Some(&job.execution_binding)
                {
                    validate_touched_bound_job_authority(job, after)?;
                }
            } else if let Some(job) = before_job.as_ref() {
                let index_value = after
                    .get(&(
                        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
                        job.scope_index_key.clone(),
                    ))
                    .ok_or_else(|| {
                        Error::config(
                            stage,
                            "deleted governance job lacks its exact index post-image",
                        )
                    })?;
                let index = bm_core::compact_runtime::json::from_value::<
                    PostTurnGovernanceScopeIndexV4,
                >(index_value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
                if index
                    .active_jobs
                    .iter()
                    .chain(index.recent_terminal_jobs.iter())
                    .any(|reference| reference.job_id == job.job_id)
                {
                    return Err(Error::config(
                        stage,
                        "deleted governance job remains referenced by its index",
                    ));
                }
            }
        }
    }

    for (namespace, key) in &changed_keys {
        if namespace != POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE {
            continue;
        }
        let before_refs = before
            .get(&(namespace.clone(), key.clone()))
            .map(|value| governance_index_refs(value, stage))
            .transpose()?
            .unwrap_or_default();
        let after_refs = after
            .get(&(namespace.clone(), key.clone()))
            .map(|value| governance_index_refs(value, stage))
            .transpose()?
            .unwrap_or_default();
        for job_id in before_refs
            .keys()
            .chain(after_refs.keys())
            .collect_btree_set()
        {
            if before_refs.get(job_id) == after_refs.get(job_id) {
                continue;
            }
            match after_refs.get(job_id) {
                Some(reference) => {
                    let value = after
                        .get(&(
                            POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                            job_id.to_string(),
                        ))
                        .ok_or_else(|| {
                            Error::config(
                                stage,
                                "new or changed governance index ref points to a missing job",
                            )
                        })?;
                    let job = bm_core::compact_runtime::json::from_value::<PostTurnGovernanceJob>(
                        value.clone(),
                    )
                    .map_err(|error| Error::config(stage, error.to_string()))?;
                    if reference != &PostTurnGovernanceJobRefV2::from_job(&job) {
                        return Err(Error::config(
                            stage,
                            "new or changed governance index ref differs from its job",
                        ));
                    }
                }
                None => {
                    let job_address = (
                        POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                        job_id.to_string(),
                    );
                    if !changed_keys.contains(&job_address)
                        || !before.contains_key(&job_address)
                        || after.contains_key(&job_address)
                    {
                        return Err(Error::config(
                            stage,
                            "removed governance index ref requires the exact job deletion in the same transaction",
                        ));
                    }
                }
            }
        }
    }

    let binding_changed = changed_keys.iter().any(|(namespace, _)| {
        namespace == POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE
            || namespace == POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE
    });
    if binding_changed {
        validate_touched_binding_authority(before, after)?;
    }
    Ok(())
}

pub(super) fn governance_index_refs(
    value: &serde_json::Value,
    stage: &'static str,
) -> Result<BTreeMap<String, PostTurnGovernanceJobRefV2>> {
    let index =
        bm_core::compact_runtime::json::from_value::<PostTurnGovernanceScopeIndexV4>(value.clone())
            .map_err(|error| Error::config(stage, error.to_string()))?;
    index.validate()?;
    Ok(index
        .active_jobs
        .into_iter()
        .chain(index.recent_terminal_jobs)
        .map(|reference| (reference.job_id.clone(), reference))
        .collect_btree_map())
}

pub(super) fn validate_touched_bound_job_authority(
    job: &PostTurnGovernanceJob,
    after: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = &job.execution_binding
    else {
        return Ok(());
    };
    let stage = "post_turn_governance_closure";
    let snapshot_value = after
        .get(&(
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
            format!("{binding_id}:{binding_revision}"),
        ))
        .ok_or_else(|| Error::config(stage, "newly bound job lacks exact binding snapshot"))?;
    let snapshot =
        bm_core::compact_runtime::json::from_value::<PostTurnGovernanceBindingSnapshotV1>(
            snapshot_value.clone(),
        )
        .map_err(|error| Error::config(stage, error.to_string()))?;
    snapshot.validate()?;
    let index_value = after
        .get(&(
            POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE.to_string(),
            binding_id.clone(),
        ))
        .ok_or_else(|| Error::config(stage, "newly bound job lacks binding revision index"))?;
    let index = bm_core::compact_runtime::json::from_value::<
        PostTurnGovernanceBindingRevisionIndexV1,
    >(index_value.clone())
    .map_err(|error| Error::config(stage, error.to_string()))?;
    if !index.revisions.iter().any(|revision| {
        revision.binding_revision == *binding_revision
            && revision.canonical_digest == snapshot.canonical_digest
            && revision.referenced
    }) {
        return Err(Error::config(
            stage,
            "newly bound job differs from binding revision authority",
        ));
    }
    Ok(())
}

pub(super) fn validate_touched_binding_authority(
    before: &BTreeMap<(String, String), serde_json::Value>,
    after: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    let stage = "post_turn_governance_closure";
    let changed_keys = before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
        .cloned()
        .collect_btree_set();

    for (namespace, key) in &changed_keys {
        if namespace == POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE
            && !after.contains_key(&(namespace.clone(), key.clone()))
        {
            let before_snapshot = before
                .get(&(namespace.clone(), key.clone()))
                .ok_or_else(|| Error::config(stage, "deleted binding snapshot lacks pre-image"))?;
            let snapshot = bm_core::compact_runtime::json::from_value::<
                PostTurnGovernanceBindingSnapshotV1,
            >(before_snapshot.clone())
            .map_err(|error| Error::config(stage, error.to_string()))?;
            let index_address = (
                POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE.to_string(),
                snapshot.binding_id.clone(),
            );
            if !changed_keys.contains(&index_address) {
                return Err(Error::config(
                    stage,
                    "deleted binding snapshot requires its revision index mutation in the same transaction",
                ));
            }
            if let Some(index_value) = after.get(&index_address) {
                let index = bm_core::compact_runtime::json::from_value::<
                    PostTurnGovernanceBindingRevisionIndexV1,
                >(index_value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
                if index
                    .revisions
                    .iter()
                    .any(|revision| revision.binding_revision == snapshot.binding_revision)
                {
                    return Err(Error::config(
                        stage,
                        "deleted binding snapshot remains referenced by its revision index",
                    ));
                }
            }
        }

        if namespace == POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE
            && !after.contains_key(&(namespace.clone(), key.clone()))
        {
            let before_index = before
                .get(&(namespace.clone(), key.clone()))
                .ok_or_else(|| Error::config(stage, "deleted binding index lacks pre-image"))?;
            let index = bm_core::compact_runtime::json::from_value::<
                PostTurnGovernanceBindingRevisionIndexV1,
            >(before_index.clone())
            .map_err(|error| Error::config(stage, error.to_string()))?;
            for revision in &index.revisions {
                if revision.referenced {
                    return Err(Error::config(
                        stage,
                        "referenced binding revision index cannot be deleted",
                    ));
                }
                let snapshot_address = (
                    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
                    format!("{}:{}", index.binding_id, revision.binding_revision),
                );
                if !changed_keys.contains(&snapshot_address)
                    || !before.contains_key(&snapshot_address)
                    || after.contains_key(&snapshot_address)
                {
                    return Err(Error::config(
                        stage,
                        "deleted binding index requires every exact snapshot deletion in the same transaction",
                    ));
                }
            }
        }
    }

    for ((namespace, key), value) in after {
        if namespace != POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE {
            continue;
        }
        let index = bm_core::compact_runtime::json::from_value::<
            PostTurnGovernanceBindingRevisionIndexV1,
        >(value.clone())
        .map_err(|error| Error::config(stage, error.to_string()))?;
        index.validate()?;
        if index.binding_id != *key {
            return Err(Error::config(
                stage,
                "binding revision index key is non-canonical",
            ));
        }
        let before_index =
            before
                .get(&(namespace.clone(), key.clone()))
                .map(|value| {
                    bm_core::compact_runtime::json::from_value::<
                        PostTurnGovernanceBindingRevisionIndexV1,
                    >(value.clone())
                })
                .transpose()
                .map_err(|error| Error::config(stage, error.to_string()))?;
        for revision in &index.revisions {
            let unchanged = before_index
                .as_ref()
                .is_some_and(|before| before.revisions.iter().any(|old| old == revision));
            if unchanged {
                continue;
            }
            let snapshot_value = after
                .get(&(
                    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
                    format!("{}:{}", index.binding_id, revision.binding_revision),
                ))
                .ok_or_else(|| {
                    Error::config(stage, "binding revision index points to a missing snapshot")
                })?;
            let snapshot = bm_core::compact_runtime::json::from_value::<
                PostTurnGovernanceBindingSnapshotV1,
            >(snapshot_value.clone())
            .map_err(|error| Error::config(stage, error.to_string()))?;
            if snapshot.canonical_digest != revision.canonical_digest {
                return Err(Error::config(
                    stage,
                    "binding revision index digest differs from snapshot",
                ));
            }
            if before_index.as_ref().is_some_and(|before| {
                before.revisions.iter().any(|old| {
                    old.binding_revision == revision.binding_revision
                        && old.referenced
                        && !revision.referenced
                })
            }) {
                return Err(Error::config(
                    stage,
                    "referenced binding revision cannot be downgraded",
                ));
            }
        }
        if let Some(before_index) = before_index.as_ref() {
            for old in &before_index.revisions {
                if index
                    .revisions
                    .iter()
                    .any(|revision| revision.binding_revision == old.binding_revision)
                {
                    continue;
                }
                if old.referenced {
                    return Err(Error::config(
                        stage,
                        "referenced binding revision cannot be removed",
                    ));
                }
                let address = (
                    POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
                    format!("{}:{}", index.binding_id, old.binding_revision),
                );
                let before_snapshot = before.get(&address).ok_or_else(|| {
                    Error::config(
                        stage,
                        "removed binding revision lacks its exact snapshot pre-image",
                    )
                })?;
                let before_snapshot = bm_core::compact_runtime::json::from_value::<
                    PostTurnGovernanceBindingSnapshotV1,
                >(before_snapshot.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
                if before_snapshot.canonical_digest != old.canonical_digest
                    || after.contains_key(&address)
                {
                    return Err(Error::config(
                        stage,
                        "removed binding revision differs from its deleted snapshot",
                    ));
                }
            }
        }
    }
    for ((namespace, key), value) in after {
        if namespace != POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE {
            continue;
        }
        let snapshot = bm_core::compact_runtime::json::from_value::<
            PostTurnGovernanceBindingSnapshotV1,
        >(value.clone())
        .map_err(|error| Error::config(stage, error.to_string()))?;
        if snapshot.storage_key() != *key {
            return Err(Error::config(
                stage,
                "binding snapshot key is non-canonical",
            ));
        }
        let index_value = after
            .get(&(
                POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE.to_string(),
                snapshot.binding_id.clone(),
            ))
            .ok_or_else(|| Error::config(stage, "binding snapshot lacks revision index"))?;
        let index = bm_core::compact_runtime::json::from_value::<
            PostTurnGovernanceBindingRevisionIndexV1,
        >(index_value.clone())
        .map_err(|error| Error::config(stage, error.to_string()))?;
        if !index.revisions.iter().any(|revision| {
            revision.binding_revision == snapshot.binding_revision
                && revision.canonical_digest == snapshot.canonical_digest
        }) {
            return Err(Error::config(
                stage,
                "binding snapshot differs from revision index",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_post_turn_governance_snapshot_closure(
    json: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    let mut jobs = BTreeMap::<String, PostTurnGovernanceJob>::new();
    let mut indexes = BTreeMap::<String, PostTurnGovernanceScopeIndexV4>::new();
    let mut snapshots = BTreeMap::<(String, u64), PostTurnGovernanceBindingSnapshotV1>::new();
    let mut binding_indexes = BTreeMap::<String, PostTurnGovernanceBindingRevisionIndexV1>::new();
    for ((namespace, key), value) in json {
        match namespace.as_str() {
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE => {
                let snapshot = bm_core::compact_runtime::json::from_value::<
                    PostTurnGovernanceBindingSnapshotV1,
                >(value.clone())
                .map_err(|error| {
                    Error::config("post_turn_governance_closure", error.to_string())
                })?;
                snapshot.validate()?;
                if snapshot.storage_key() != *key
                    || snapshots
                        .insert(
                            (snapshot.binding_id.clone(), snapshot.binding_revision),
                            snapshot,
                        )
                        .is_some()
                {
                    return Err(Error::config(
                        "post_turn_governance_closure",
                        "binding snapshot key is non-canonical or duplicated",
                    ));
                }
            }
            POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE => {
                let index = bm_core::compact_runtime::json::from_value::<
                    PostTurnGovernanceBindingRevisionIndexV1,
                >(value.clone())
                .map_err(|error| {
                    Error::config("post_turn_governance_closure", error.to_string())
                })?;
                index.validate()?;
                if index.binding_id != *key || binding_indexes.insert(key.clone(), index).is_some()
                {
                    return Err(Error::config(
                        "post_turn_governance_closure",
                        "binding revision index key is non-canonical or duplicated",
                    ));
                }
            }
            POST_TURN_GOVERNANCE_JOB_NAMESPACE => {
                let job = bm_core::compact_runtime::json::from_value::<PostTurnGovernanceJob>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config("post_turn_governance_closure", error.to_string())
                })?;
                job.validate()?;
                if job.job_id != *key || jobs.insert(key.clone(), job).is_some() {
                    return Err(Error::config(
                        "post_turn_governance_closure",
                        "governance job key is non-canonical or duplicated",
                    ));
                }
            }
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE => {
                let index = bm_core::compact_runtime::json::from_value::<
                    PostTurnGovernanceScopeIndexV4,
                >(value.clone())
                .map_err(|error| {
                    Error::config("post_turn_governance_closure", error.to_string())
                })?;
                index.validate()?;
                if index.scope_index_key != *key || indexes.insert(key.clone(), index).is_some() {
                    return Err(Error::config(
                        "post_turn_governance_closure",
                        "governance scope index key is non-canonical or duplicated",
                    ));
                }
            }
            _ => {}
        }
    }
    for job in jobs.values() {
        let index = indexes.get(&job.scope_index_key).ok_or_else(|| {
            Error::config(
                "post_turn_governance_closure",
                "governance job is missing its authoritative scope index",
            )
        })?;
        let expected = PostTurnGovernanceJobRefV2::from_job(job);
        let references = index
            .active_jobs
            .iter()
            .chain(index.recent_terminal_jobs.iter())
            .filter(|reference| reference.job_id == job.job_id)
            .collect::<Vec<_>>();
        if references.len() != 1 || references[0] != &expected {
            return Err(Error::config(
                "post_turn_governance_closure",
                "governance job and scope index reference differ",
            ));
        }
        if let PostTurnGovernanceExecutionBindingV1::Bound {
            binding_id,
            binding_revision,
        } = &job.execution_binding
        {
            let snapshot = snapshots
                .get(&(binding_id.clone(), *binding_revision))
                .ok_or_else(|| {
                    Error::config(
                        "post_turn_governance_closure",
                        "bound governance job is missing its immutable binding snapshot",
                    )
                })?;
            let binding_index = binding_indexes.get(binding_id).ok_or_else(|| {
                Error::config(
                    "post_turn_governance_closure",
                    "bound governance job is missing its binding revision index",
                )
            })?;
            if !binding_index.revisions.iter().any(|revision| {
                revision.binding_revision == *binding_revision
                    && revision.canonical_digest == snapshot.canonical_digest
                    && revision.referenced
            }) {
                return Err(Error::config(
                    "post_turn_governance_closure",
                    "bound governance job differs from binding revision authority",
                ));
            }
        }
    }
    for index in indexes.values() {
        for reference in index
            .active_jobs
            .iter()
            .chain(index.recent_terminal_jobs.iter())
        {
            let Some(job) = jobs.get(&reference.job_id) else {
                return Err(Error::config(
                    "post_turn_governance_closure",
                    "governance scope index references a missing job",
                ));
            };
            if job.scope_index_key != index.scope_index_key
                || reference != &PostTurnGovernanceJobRefV2::from_job(job)
            {
                return Err(Error::config(
                    "post_turn_governance_closure",
                    "governance scope index references a divergent job authority",
                ));
            }
        }
    }
    for ((binding_id, binding_revision), snapshot) in &snapshots {
        let index = binding_indexes.get(binding_id).ok_or_else(|| {
            Error::config(
                "post_turn_governance_closure",
                "binding snapshot is missing its revision index",
            )
        })?;
        if !index.revisions.iter().any(|revision| {
            revision.binding_revision == *binding_revision
                && revision.canonical_digest == snapshot.canonical_digest
        }) {
            return Err(Error::config(
                "post_turn_governance_closure",
                "binding snapshot differs from its revision index",
            ));
        }
    }
    for index in binding_indexes.values() {
        for revision in &index.revisions {
            if !snapshots.contains_key(&(index.binding_id.clone(), revision.binding_revision)) {
                return Err(Error::config(
                    "post_turn_governance_closure",
                    "binding revision index references a missing snapshot",
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_transcript_query_snapshot_closure(
    json: &BTreeMap<(String, String), serde_json::Value>,
) -> Result<()> {
    validate_transcript_query_snapshot_closure_with_keyring(json, true)
}

pub(super) fn validate_raw_deleted_snapshot_closure(
    json: &BTreeMap<(String, String), serde_json::Value>,
    record: &TranscriptTurnRecord,
    attr_owners: &HashSet<(String, String)>,
) -> Result<()> {
    if record.lifecycle_state != TranscriptLifecycleState::RawDeleted {
        return Ok(());
    }
    let message_ids = record
        .input_messages
        .iter()
        .chain(record.assistant_messages.iter().map(|item| &item.message))
        .map(|message| message.message_id.as_str())
        .collect::<HashSet<_>>();
    if let Some(value) = json.get(&("session".to_string(), record.session_chat_id.clone())) {
        let session =
            bm_core::compact_runtime::json::from_value::<Vec<SessionMessage>>(value.clone())
                .map_err(|error| {
                    Error::config(
                        "conversation_transcript_raw_deleted_closure",
                        error.to_string(),
                    )
                })?;
        if session.iter().any(|message| {
            message_ids.contains(message.message_id.as_str()) && !message.content.is_empty()
        }) {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still has session text",
            ));
        }
    }
    let aux_key = ConversationTranscriptAuxManifest::build(
        1,
        &record.key.memory_space_id,
        &record.subject,
        &record.key.channel_id,
        &record.key.conversation_id,
        &record.turn_id,
        std::iter::empty(),
    )?
    .physical_key;
    if let Some(value) = json.get(&(
        ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
        aux_key,
    )) {
        let aux = bm_core::compact_runtime::json::from_value::<ConversationTranscriptAuxManifest>(
            value.clone(),
        )
        .map_err(|error| {
            Error::config(
                "conversation_transcript_raw_deleted_closure",
                error.to_string(),
            )
        })?;
        if aux
            .entries
            .iter()
            .any(|entry| entry.namespace == "conversation_transcript_attr")
        {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still indexes attrs",
            ));
        }
    }
    let attr_prefix = transcript_attr_storage_key_prefix(&record.key, &record.subject);
    if attr_owners.contains(&(attr_prefix, record.turn_id.clone())) {
        return Err(Error::config(
            "conversation_transcript_raw_deleted_closure",
            "raw-deleted transcript still owns attr text",
        ));
    }
    let swc_key = bm_core::memory::subject_working_continuity_key(
        &record.key.memory_space_id,
        &record.subject,
    );
    if let Some(swc_val) = json.get(&(
        bm_core::memory::SUBJECT_WORKING_CONTINUITY_NAMESPACE.to_string(),
        swc_key,
    )) {
        let swc = bm_core::compact_runtime::json::from_value::<
            bm_core::memory::SubjectWorkingContinuityV1,
        >(swc_val.clone())
        .map_err(|e| Error::config("conversation_transcript_raw_deleted_closure", e.to_string()))?;
        if swc.pulses.iter().any(|p| {
            p.source_channel_id == record.key.channel_id
                && p.source_conversation_id == record.key.conversation_id
                && p.source_turn_id == record.turn_id
        }) {
            return Err(Error::config(
                "conversation_transcript_raw_deleted_closure",
                "raw-deleted transcript still has subject working continuity pulse",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_transcript_query_snapshot_closure_with_keyring(
    json: &BTreeMap<(String, String), serde_json::Value>,
    require_keyring: bool,
) -> Result<()> {
    let stage = "conversation_transcript_query_closure";
    let mut transcript_subjects = BTreeMap::<(String, String, String, String), Vec<String>>::new();
    for ((namespace, physical_key), value) in json {
        if namespace != "conversation_transcript" {
            continue;
        }
        let record =
            bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
        if transcript_turn_storage_key(&record.key, &record.subject, &record.turn_id)
            != *physical_key
        {
            return Err(Error::config(
                stage,
                "transcript owner has a non-canonical storage key",
            ));
        }
        transcript_subjects
            .entry((
                record.key.memory_space_id,
                record.key.channel_id,
                record.key.conversation_id,
                record.turn_id,
            ))
            .or_default()
            .push(record.subject);
    }
    let mut attr_owners = HashSet::new();
    for ((namespace, key), value) in json {
        if namespace != "conversation_transcript_attr" {
            continue;
        }
        let attr =
            bm_core::compact_runtime::json::from_value::<TranscriptAttrEnvelope>(value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
        attr.validate()?;
        let target = (&attr.target.key, &attr.target.turn_id);
        let subjects = transcript_subjects.get(&(
            target.0.memory_space_id.clone(),
            target.0.channel_id.clone(),
            target.0.conversation_id.clone(),
            target.1.clone(),
        ));
        let owners = subjects
            .into_iter()
            .flatten()
            .filter(|subject| transcript_attr_storage_key(target.0, subject, &attr) == *key)
            .collect::<Vec<_>>();
        if owners.len() != 1 {
            return Err(Error::config(
                stage,
                "transcript attr storage key or aux membership is invalid",
            ));
        }
        let subject = owners[0];
        let aux_key = ConversationTranscriptAuxManifest::build(
            1,
            &target.0.memory_space_id,
            subject,
            &target.0.channel_id,
            &target.0.conversation_id,
            target.1,
            std::iter::empty(),
        )?
        .physical_key;
        let aux = json
            .get(&(
                ConversationTranscriptAuxManifest::NAMESPACE.to_string(),
                aux_key,
            ))
            .ok_or_else(|| {
                Error::config(
                    stage,
                    "transcript attr storage key or aux membership is invalid",
                )
            })?;
        let aux = bm_core::compact_runtime::json::from_value::<ConversationTranscriptAuxManifest>(
            aux.clone(),
        )
        .map_err(|error| Error::config(stage, error.to_string()))?;
        let digest = RecallIndexAddress::json(
            "conversation_transcript_attr",
            key,
            1,
            attr.updated_at,
            value,
        )?
        .content_sha256;
        let bindings = aux
            .entries
            .iter()
            .filter(|entry| {
                entry.kind == RecallIndexAddressKind::Json
                    && entry.namespace == "conversation_transcript_attr"
                    && entry.key == *key
            })
            .collect::<Vec<_>>();
        if bindings.len() != 1 || bindings[0].content_sha256 != digest {
            return Err(Error::config(
                stage,
                "transcript attr storage key or aux membership is invalid",
            ));
        }
        attr_owners.insert((
            transcript_attr_storage_key_prefix(target.0, subject),
            target.1.clone(),
        ));
    }
    let mut expected_query_message_keys = HashSet::new();
    for ((namespace, _), value) in json {
        if namespace == TRANSCRIPT_QUERY_KEYRING_NAMESPACE {
            let keyring = bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(
                value.clone(),
            )
            .map_err(|error| Error::config(stage, error.to_string()))?;
            keyring
                .validate_for_memory_space(&keyring.memory_space_id)
                .map_err(|error| Error::config(stage, error.to_string()))?;
            if !json.contains_key(&(
                TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                keyring_key(&keyring.memory_space_id),
            )) {
                return Err(Error::config(
                    stage,
                    "query keyring is stored under a non-canonical key",
                ));
            }
        }
        if namespace != "conversation_transcript" {
            continue;
        }
        let record =
            bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
        record.validate_canonical_intake()?;
        validate_raw_deleted_snapshot_closure(json, &record, &attr_owners)?;
        expected_query_message_keys.extend(
            message_locators(&record)
                .into_iter()
                .map(|(locator, _, _)| search_message_manifest_key(&locator)),
        );
    }
    let mut catalog_heads =
        BTreeMap::<(String, String, String, String), ConversationCatalogHead>::new();
    for ((namespace, _), value) in json {
        if namespace == TRANSCRIPT_CATALOG_PAGE_NAMESPACE {
            let page = bm_core::compact_runtime::json::from_value::<TranscriptCatalogPageV1>(
                value.clone(),
            )
            .map_err(|error| Error::config(stage, error.to_string()))?;
            page.validate()?;
            for head in page.heads {
                catalog_heads.insert(
                    (
                        head.key.memory_space_id.clone(),
                        head.mounted_subject_id.clone(),
                        head.key.channel_id.clone(),
                        head.key.conversation_id.clone(),
                    ),
                    head,
                );
            }
        }
    }
    for ((namespace, _), value) in json {
        if namespace == "conversation_transcript" {
            let record =
                bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value.clone())
                    .map_err(|error| Error::config(stage, error.to_string()))?;
            record.validate_canonical_intake()?;
            for (locator, _content, message_sequence) in message_locators(&record) {
                let day = locator.observed_at / 86_400;
                let time_root_value = json
                    .get(&(
                        TRANSCRIPT_TIME_ROOT_NAMESPACE.to_string(),
                        time_root_key(&record.key, &record.subject, day),
                    ))
                    .ok_or_else(|| Error::config(stage, "message has no time root"))?;
                let time_root = bm_core::compact_runtime::json::from_value::<
                    TranscriptTimePostingRootV1,
                >(time_root_value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
                let mut time_bound = false;
                for page_id in 0..time_root.page_count {
                    let page_value = json
                        .get(&(
                            TRANSCRIPT_TIME_POSTING_NAMESPACE.to_string(),
                            time_posting_key(&record.key, &record.subject, day, page_id),
                        ))
                        .ok_or_else(|| Error::config(stage, "time root page is missing"))?;
                    let page = bm_core::compact_runtime::json::from_value::<
                        TranscriptTimePostingPageV1,
                    >(page_value.clone())
                    .map_err(|error| Error::config(stage, error.to_string()))?;
                    time_bound |= page.locators.iter().any(|entry| {
                        entry.locator == locator
                            && entry.message_sequence == message_sequence
                            && entry.lifecycle_state == record.lifecycle_state
                            && entry.redaction_state == record.redaction_state
                    });
                }
                if !time_bound {
                    return Err(Error::config(
                        stage,
                        "message is absent from its exact time posting",
                    ));
                }
            }
        }
        if namespace == CONVERSATION_RECALL_MANIFEST_NAMESPACE {
            let head = bm_core::compact_runtime::json::from_value::<ConversationRecallManifest>(
                value.clone(),
            )
            .map_err(|error| Error::config(stage, error.to_string()))?;
            let identity = (
                head.memory_space_id.clone(),
                head.mounted_subject_id.clone(),
                head.channel_id.clone(),
                head.conversation_id.clone(),
            );
            let catalog = catalog_heads.get(&identity).ok_or_else(|| {
                Error::config(
                    "conversation_transcript_query_migration_required",
                    "transcript head has no current catalog closure",
                )
            })?;
            if catalog.revision != head.revision || catalog.head_digest != head.head_digest {
                return Err(Error::config(
                    stage,
                    "catalog and transcript head identity differ",
                ));
            }
            if require_keyring
                && !json.contains_key(&(
                    TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                    keyring_key(&head.memory_space_id),
                ))
            {
                return Err(Error::config(
                    stage,
                    "transcript memory space has no private query keyring",
                ));
            }
        }
        if namespace == TRANSCRIPT_CATALOG_ROOT_NAMESPACE {
            let root = bm_core::compact_runtime::json::from_value::<TranscriptCatalogRootV1>(
                value.clone(),
            )
            .map_err(|error| Error::config(stage, error.to_string()))?;
            let mut entries = 0u64;
            for page_id in 0..root.page_count {
                let key = catalog_page_key(
                    &root.memory_space_id,
                    &root.mounted_subject_id,
                    root.channel_id.as_deref(),
                    page_id,
                );
                let page = json
                    .get(&(TRANSCRIPT_CATALOG_PAGE_NAMESPACE.to_string(), key))
                    .ok_or_else(|| {
                        Error::config(stage, "catalog root references a missing page")
                    })?;
                let page = bm_core::compact_runtime::json::from_value::<TranscriptCatalogPageV1>(
                    page.clone(),
                )
                .map_err(|error| Error::config(stage, error.to_string()))?;
                entries =
                    entries.saturating_add(u64::try_from(page.heads.len()).unwrap_or(u64::MAX));
            }
            if entries != root.entry_count {
                return Err(Error::config(
                    stage,
                    "catalog root entry count differs from pages",
                ));
            }
        }
        if namespace == TRANSCRIPT_TIME_ROOT_NAMESPACE {
            let root = bm_core::compact_runtime::json::from_value::<TranscriptTimePostingRootV1>(
                value.clone(),
            )
            .map_err(|error| Error::config(stage, error.to_string()))?;
            root.validate()?;
            let mut entries = 0u64;
            for page_id in 0..root.page_count {
                let key =
                    time_posting_key(&root.key, &root.mounted_subject_id, root.utc_day, page_id);
                let page = json
                    .get(&(TRANSCRIPT_TIME_POSTING_NAMESPACE.to_string(), key))
                    .ok_or_else(|| Error::config(stage, "time root references a missing page"))?;
                let page =
                    bm_core::compact_runtime::json::from_value::<TranscriptTimePostingPageV1>(
                        page.clone(),
                    )
                    .map_err(|error| Error::config(stage, error.to_string()))?;
                page.validate_for_root(&root)?;
                if page.locators.iter().any(|entry| {
                    !expected_query_message_keys
                        .contains(&search_message_manifest_key(&entry.locator))
                }) {
                    return Err(Error::config(
                        stage,
                        "time posting contains a non-indexable transcript message",
                    ));
                }
                entries =
                    entries.saturating_add(u64::try_from(page.locators.len()).unwrap_or(u64::MAX));
            }
            if entries != root.entry_count {
                return Err(Error::config(
                    stage,
                    "time root entry count differs from pages",
                ));
            }
        }
    }
    for ((memory_space_id, subject, channel, conversation), catalog) in catalog_heads {
        let key = ConversationKey::new(memory_space_id, channel, conversation)?;
        let physical_key = StorePlatform::conversation_head_physical_key(&key, &subject)?;
        let value = json
            .get(&(
                CONVERSATION_RECALL_MANIFEST_NAMESPACE.to_string(),
                physical_key,
            ))
            .ok_or_else(|| Error::config(stage, "catalog head has no transcript owner head"))?;
        let head =
            bm_core::compact_runtime::json::from_value::<ConversationRecallManifest>(value.clone())
                .map_err(|error| Error::config(stage, error.to_string()))?;
        if catalog.revision != head.revision || catalog.head_digest != head.head_digest {
            return Err(Error::config(
                stage,
                "catalog reverse closure identity differs",
            ));
        }
    }
    validate_transcript_search_snapshot_closure(json, &expected_query_message_keys)
}

pub(super) fn validate_snapshot_import_contract(
    snapshot: &StoreSnapshot,
    governed_state_budget: &GovernedStateRuntimeBudget,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    if snapshot.schema_id != STORE_SCHEMA_ID {
        return Err(Error::config(
            "store_snapshot_import",
            format!("unsupported schema {}", snapshot.schema_id),
        ));
    }
    if snapshot.schema_manifest.schema_id != STORE_SCHEMA_ID {
        return Err(Error::config(
            "store_snapshot_import",
            format!(
                "unsupported manifest schema {}",
                snapshot.schema_manifest.schema_id
            ),
        ));
    }
    if snapshot.schema_manifest.schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config(
            "store_snapshot_import",
            format!(
                "unsupported manifest schema version {}",
                snapshot.schema_manifest.schema_version
            ),
        ));
    }

    let mut json_keys = HashSet::new();
    let mut snapshot_json = BTreeMap::new();
    for doc in &snapshot.json_docs {
        admit_store_json_document(
            &doc.namespace,
            &doc.key,
            &doc.value,
            "store_snapshot_import",
        )?;
        if !json_keys.insert((doc.namespace.clone(), doc.key.clone())) {
            return Err(Error::config(
                "store_snapshot_import",
                format!("duplicate json doc {}:{}", doc.namespace, doc.key),
            ));
        }
        snapshot_json.insert((doc.namespace.clone(), doc.key.clone()), doc.value.clone());
        match doc.namespace.as_str() {
            CONVERSATION_RECALL_MANIFEST_NAMESPACE => {
                decode_typed_recall_index::<ConversationRecallManifest>(
                    &doc.key,
                    doc.value.clone(),
                )?;
            }
            ARCHIVE_RECALL_MANIFEST_NAMESPACE => {
                decode_typed_recall_index::<ArchiveRecallManifest>(&doc.key, doc.value.clone())?;
            }
            CONTINUITY_CAPSULE_SCOPE_INDEX_NAMESPACE => {
                decode_typed_recall_index::<ContinuityCapsuleScopeIndex>(
                    &doc.key,
                    doc.value.clone(),
                )?;
            }
            ACTIVE_TASK_RUN_BY_CHAT_INDEX_NAMESPACE => {
                decode_typed_recall_index::<ActiveTaskRunByChatIndex>(&doc.key, doc.value.clone())?;
            }
            TASK_LEARNING_BY_CHAT_INDEX_NAMESPACE => {
                decode_typed_recall_index::<TaskLearningByChatIndex>(&doc.key, doc.value.clone())?;
            }
            RECALL_OWNER_SCOPE_BINDING_NAMESPACE => {
                let binding =
                    bm_core::compact_runtime::json::from_value::<RecallOwnerScopeBinding>(
                        doc.value.clone(),
                    )
                    .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
                binding.validate()?;
                if binding.physical_key != doc.key {
                    return Err(Error::config(
                        "store_snapshot_import",
                        "recall owner scope binding snapshot key mismatch",
                    ));
                }
            }
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE => {
                let manifest = bm_core::compact_runtime::json::from_value::<
                    ControlPlaneScopeManifest,
                >(doc.value.clone())
                .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?;
                manifest.validate(capacity.kv_max_entries)?;
                if manifest.physical_key != doc.key {
                    return Err(Error::config(
                        "store_snapshot_import",
                        "control-plane scope manifest snapshot key mismatch",
                    ));
                }
            }
            _ => {}
        }
    }
    validate_transcript_query_snapshot_closure(&snapshot_json)?;
    validate_post_turn_governance_snapshot_closure(&snapshot_json)?;
    let typed_state = BackendTransactionState {
        json: snapshot_json.clone(),
        blobs: BTreeMap::new(),
        events: Vec::new(),
    };
    validate_long_term_version_store_image(
        &typed_state,
        governed_state_budget.max_retained_long_term_revisions_per_owner,
        "store_snapshot_import",
    )?;
    validate_runtime_skill_store_image(
        &typed_state,
        governed_state_budget.max_retained_runtime_skill_owners_per_scope,
        "store_snapshot_import",
    )?;
    crate::store_internal::agent_tool_experience::validate_agent_tool_experience_store_image(
        &typed_state,
        crate::store_internal::agent_tool_experience::AgentToolExperienceStoreBudget {
            max_owners_per_subject: governed_state_budget
                .max_agent_tool_experience_owners_per_subject,
            max_revisions_per_owner: governed_state_budget
                .max_agent_tool_experience_revisions_per_owner,
            max_evidence_refs_per_owner: governed_state_budget
                .max_agent_tool_experience_evidence_refs_per_owner,
        },
        "store_snapshot_import",
    )?;
    crate::store_internal::procedural_feedback::validate_procedural_feedback_store_image(
        &typed_state,
        "store_snapshot_import",
    )?;
    super::super::procedural_selection::validate_store_image(&typed_state.json)?;
    crate::store_internal::transaction::validate_control_plane_manifest_set(
        &snapshot_json,
        capacity.kv_max_entries,
    )?;
    validate_snapshot_evidence_documents(snapshot, capacity)?;

    validate_complete_snapshot_facet_graph_closure(&snapshot_json)?;

    let mut blob_keys = HashSet::new();
    let mut snapshot_blobs = BTreeMap::new();
    for blob in &snapshot.blobs {
        ensure_snapshot_blob_address(&blob.namespace, &blob.key, Some(&blob.value))?;
        if !blob_keys.insert((blob.namespace.clone(), blob.key.clone())) {
            return Err(Error::config(
                "store_snapshot_import",
                format!("duplicate blob {}:{}", blob.namespace, blob.key),
            ));
        }
        snapshot_blobs.insert(
            (blob.namespace.clone(), blob.key.clone()),
            blob.value.clone(),
        );
    }
    crate::store_internal::perception::validate_perception_store_image(&BackendTransactionState {
        json: snapshot_json.clone(),
        blobs: snapshot_blobs.clone(),
        events: Vec::new(),
    })?;
    crate::store_internal::transaction::validate_snapshot_recall_manifest_documents(
        &snapshot_json,
        &snapshot_blobs,
    )?;

    let mut event_ids = HashSet::new();
    for event in &snapshot.events {
        event.validate_current_schema("store_snapshot_import")?;
        if !event_ids.insert(event.event_id.clone()) {
            return Err(Error::config(
                "store_snapshot_import",
                format!("duplicate event id {}", event.event_id),
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_scoped_projection_governed_closure(
    snapshot: &StoreSnapshot,
    projection_scope: &StoreScopedProjectionScope,
) -> Result<()> {
    let after = BackendTransactionState {
        json: snapshot
            .json_docs
            .iter()
            .map(|doc| ((doc.namespace.clone(), doc.key.clone()), doc.value.clone()))
            .collect(),
        blobs: snapshot
            .blobs
            .iter()
            .map(|blob| {
                (
                    (blob.namespace.clone(), blob.key.clone()),
                    blob.value.clone(),
                )
            })
            .collect(),
        events: snapshot.events.clone(),
    };
    crate::store_internal::perception::validate_perception_store_image(&after)?;
    crate::store_internal::transaction::validate_scoped_recall_manifest_documents(
        &after.json,
        &after.blobs,
        projection_scope,
    )?;
    crate::store_internal::transaction::validate_scoped_control_plane_documents(
        &after.json,
        projection_scope,
        snapshot.json_docs.len().max(1),
    )?;
    validate_complete_snapshot_facet_graph_closure(&after.json)?;
    if after.json.keys().any(|(namespace, _)| {
        namespace == CONVERSATION_RECALL_MANIFEST_NAMESPACE
            || transcript_query_namespace_is_derived(namespace)
    }) {
        let has_keyring = after
            .json
            .keys()
            .any(|(namespace, _)| namespace == TRANSCRIPT_QUERY_KEYRING_NAMESPACE);
        validate_transcript_query_snapshot_closure_with_keyring(&after.json, has_keyring)?;
    }
    Ok(())
}

pub(super) fn enforce_snapshot_logical_budget(
    capacity: StoreCapacityBudget,
    snapshot: &StoreSnapshot,
) -> Result<()> {
    let entry_count = snapshot
        .json_docs
        .len()
        .checked_add(snapshot.blobs.len())
        .ok_or_else(|| store_budget_error("snapshot entry count overflow"))?;
    if entry_count > capacity.kv_max_entries {
        return Err(store_budget_error(format!(
            "snapshot entries {entry_count} exceed {}",
            capacity.kv_max_entries
        )));
    }
    if snapshot.events.len() > capacity.event_log_max_items {
        return Err(store_budget_error(format!(
            "snapshot event lineage items {} exceed {}",
            snapshot.events.len(),
            capacity.event_log_max_items
        )));
    }

    let mut json_event_bytes = 0_usize;
    for doc in &snapshot.json_docs {
        enforce_logical_key_budget(capacity, &doc.namespace, &doc.key, "store_snapshot_import")?;
        json_event_bytes = json_event_bytes
            .checked_add(
                bm_core::compact_runtime::json::to_vec(&doc.value)
                    .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?
                    .len(),
            )
            .ok_or_else(|| store_budget_error("snapshot JSON byte count overflow"))?;
    }
    let mut blob_bytes = 0_usize;
    for blob in &snapshot.blobs {
        enforce_logical_key_budget(
            capacity,
            &blob.namespace,
            &blob.key,
            "store_snapshot_import",
        )?;
        blob_bytes = blob_bytes
            .checked_add(blob.value.len())
            .ok_or_else(|| store_budget_error("snapshot blob byte count overflow"))?;
    }
    for event in &snapshot.events {
        enforce_event_key_budget(capacity, event, "store_snapshot_import")?;
        json_event_bytes = json_event_bytes
            .checked_add(
                bm_core::compact_runtime::json::to_vec(event)
                    .map_err(|error| Error::config("store_snapshot_import", error.to_string()))?
                    .len()
                    .saturating_add(1),
            )
            .ok_or_else(|| store_budget_error("snapshot event byte count overflow"))?;
    }
    if json_event_bytes > capacity.snapshot_max_bytes {
        return Err(store_budget_error(format!(
            "snapshot JSON and event bytes {json_event_bytes} exceed {}",
            capacity.snapshot_max_bytes
        )));
    }
    if blob_bytes > capacity.blob_max_bytes {
        return Err(store_budget_error(format!(
            "snapshot blob bytes {blob_bytes} exceed {}",
            capacity.blob_max_bytes
        )));
    }
    Ok(())
}

pub(super) fn build_runtime_event(
    config: &StoreBackendConfig,
    operation: &str,
    timestamp_unix_secs: u64,
) -> MemoryStoreEvent {
    MemoryStoreEvent::new(
        next_event_id(),
        MemoryStoreEventKind::RuntimeLifecycle,
        StoreEventScope::system(operation),
        timestamp_unix_secs,
    )
    .with_payload("backend", config.backend.as_str())
    .with_payload("profile", config.profile.as_str())
    .with_payload("success", "true")
    .with_payload("result", "ok")
}

pub(super) fn tail<T>(mut values: Vec<T>, limit: usize) -> Vec<T> {
    if values.len() <= limit {
        return values;
    }
    let remove_count = values.len() - limit;
    values.drain(0..remove_count);
    values
}

pub(super) fn private_garden_key_prefix(mounted_subject_id: &str) -> String {
    format!("{mounted_subject_id}::")
}

pub(super) fn private_garden_key(mounted_subject_id: &str, doc_path: &str) -> String {
    format!(
        "{}{doc_path}",
        private_garden_key_prefix(mounted_subject_id)
    )
}

pub(super) fn private_garden_record(doc: &PrivateGardenDoc) -> PrivateGardenDocRecord {
    PrivateGardenDocRecord {
        path: doc.path.clone(),
        updated_at: doc.updated_at,
        revision: doc.revision,
        bytes: doc.content.len(),
        preview: doc.content.chars().take(160).collect(),
    }
}

pub(super) fn triple_key(a: &str, b: &str, c: &str) -> String {
    format!("{a}::{b}::{c}")
}

pub(super) fn _dedupe_strings(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(value.clone()))
        .collect()
}
