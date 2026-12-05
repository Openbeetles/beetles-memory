#![allow(unused_imports)]
use super::*;

pub(super) fn completed_job_if_same_receipt(
    job: PostTurnGovernanceJob,
    expected: &PostTurnGovernanceReceiptV4,
) -> Result<PostTurnGovernanceJob> {
    let Some(actual) = job.receipt.as_ref() else {
        return Err(Error::config(
            "post_turn_governance_complete",
            "succeeded governance job is missing its receipt",
        ));
    };
    if actual.semantic_transaction_id == expected.semantic_transaction_id
        && actual.mutation_plan_digest == expected.mutation_plan_digest
        && actual.memory_post_image_digest == expected.memory_post_image_digest
        && actual.decision_summary == expected.decision_summary
        && actual.method_application == expected.method_application
    {
        return Ok(job);
    }
    Err(Error::conflict(
        "post_turn_governance_complete",
        "governance job already completed with a different semantic result",
    ))
}

pub(super) fn is_governance_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        POST_TURN_GOVERNANCE_JOB_NAMESPACE | POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE
    )
}

pub(super) fn governance_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    format!("sha256:{digest:x}")
}

pub(crate) fn governance_completion_transaction_id(
    job_id: &str,
    lease_epoch: u64,
) -> Result<String> {
    if job_id.trim().is_empty() || lease_epoch == 0 {
        return Err(Error::invalid_input(
            "post_turn_governance_complete",
            "job id and lease epoch are required for transaction identity",
        ));
    }
    let digest = governance_sha256(
        &bm_core::compact_runtime::json::to_vec(&(job_id, lease_epoch))
            .map_err(|error| Error::config("post_turn_governance_complete", error.to_string()))?,
    );
    Ok(digest)
}

pub(in super::super) fn merge_completion_preconditions(
    target: &mut Vec<StoreJsonPrecondition>,
    incoming: impl IntoIterator<Item = StoreJsonPrecondition>,
) -> Result<()> {
    let mut by_address = std::collections::BTreeMap::new();
    for precondition in target.drain(..).chain(incoming) {
        let address = match &precondition {
            StoreJsonPrecondition::Absent { namespace, key }
            | StoreJsonPrecondition::Exact { namespace, key, .. } => {
                (namespace.clone(), key.clone())
            }
        };
        if let Some(existing) = by_address.get(&address) {
            if existing != &precondition {
                return Err(Error::conflict(
                    "post_turn_governance_complete",
                    "memory plan contains conflicting JSON preconditions",
                ));
            }
        } else {
            by_address.insert(address, precondition);
        }
    }
    target.extend(by_address.into_values());
    Ok(())
}

pub(crate) fn ensure_binding_snapshot(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    snapshot: &PostTurnGovernanceBindingSnapshotV1,
    now_secs: u64,
) -> Result<PostTurnGovernanceBindingSnapshotV1> {
    snapshot.validate()?;
    let key = snapshot.storage_key();
    if let Some(existing) =
        read_binding_snapshot(platform, &snapshot.binding_id, snapshot.binding_revision)?
    {
        if binding_snapshots_share_canonical_identity(&existing, snapshot) {
            let index = read_binding_revision_index(platform, &snapshot.binding_id)?;
            if index
                .as_ref()
                .is_some_and(|index| binding_snapshot_has_exact_revision_ref(&existing, index))
            {
                return Ok(existing);
            }
            return Err(Error::config(
                "post_turn_governance_binding_revision_index",
                "binding snapshot lacks its exact revision index reference",
            ));
        }
        return Err(Error::conflict(
            "post_turn_governance_binding_snapshot",
            "immutable binding identity already has a different canonical snapshot",
        ));
    }
    let before_index = read_binding_revision_index(platform, &snapshot.binding_id)?;
    let mut after_index = before_index
        .clone()
        .unwrap_or_else(|| PostTurnGovernanceBindingRevisionIndexV1::empty(snapshot));
    if after_index.binding_id != snapshot.binding_id
        || after_index.source_owner_id != snapshot.source_owner_id
        || after_index.source_config_id != snapshot.source_config_id
    {
        return Err(Error::config(
            "post_turn_governance_binding_revision_index",
            "binding revision index owner differs from the immutable snapshot",
        ));
    }
    let mut pruned = None;
    if after_index.revisions.len() >= MAX_POST_TURN_GOVERNANCE_BINDING_REVISIONS {
        let position = after_index
            .revisions
            .iter()
            .position(|revision| !revision.referenced)
            .ok_or_else(|| {
                Error::config(
                    "post_turn_governance_binding_retention_exhausted",
                    "all retained binding revisions are referenced by durable governance jobs",
                )
            })?;
        pruned = Some(after_index.revisions.remove(position));
    }
    after_index
        .revisions
        .push(PostTurnGovernanceBindingRevisionRefV1::from_snapshot(
            snapshot,
        ));
    after_index
        .revisions
        .compact_sort_by_key(|revision| revision.binding_revision);
    if before_index.is_some() {
        after_index.index_revision =
            after_index.index_revision.checked_add(1).ok_or_else(|| {
                Error::config(
                    "post_turn_governance_binding_revision_index",
                    "binding revision index revision overflow",
                )
            })?;
    }
    after_index.updated_at = now_secs;
    after_index.validate()?;
    let value = bm_core::compact_runtime::json::to_value(snapshot).map_err(|error| {
        Error::config("post_turn_governance_binding_snapshot", error.to_string())
    })?;
    let index_value = bm_core::compact_runtime::json::to_value(&after_index).map_err(|error| {
        Error::config(
            "post_turn_governance_binding_revision_index",
            error.to_string(),
        )
    })?;
    let mut mutations = Vec::with_capacity(3);
    let mut preconditions = vec![
        StoreJsonPrecondition::Absent {
            namespace: POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
            key: key.clone(),
        },
        json_precondition(
            POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
            &snapshot.binding_id,
            before_index.as_ref(),
        )?,
    ];
    if let Some(pruned) = pruned {
        let pruned_key = format!("{}:{}", snapshot.binding_id, pruned.binding_revision);
        let before_snapshot =
            read_binding_snapshot(platform, &snapshot.binding_id, pruned.binding_revision)?
                .ok_or_else(|| {
                    Error::config(
                        "post_turn_governance_binding_revision_index",
                        "binding revision index references a missing snapshot",
                    )
                })?;
        if before_snapshot.canonical_digest != pruned.canonical_digest {
            return Err(Error::config(
                "post_turn_governance_binding_revision_index",
                "binding revision index digest differs from its snapshot",
            ));
        }
        preconditions.push(json_precondition(
            POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
            &pruned_key,
            Some(&before_snapshot),
        )?);
        mutations.push(StoreMutation::DeleteJson {
            namespace: POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE.to_string(),
            key: pruned_key.clone(),
            event_kind: MemoryStoreEventKind::MemoryMaintenance,
            plane: "post_turn_governance".to_string(),
            record_key: pruned_key,
        });
    }
    mutations.push(put_json(
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        &key,
        value,
    ));
    mutations.push(put_json(
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        &snapshot.binding_id,
        index_value,
    ));
    let commit = platform.commit_governed_memory_transaction_with_runtime_budget_at(
        StoreMutationBatch {
            transaction_id: format!("post_turn_governance_binding_{}", snapshot.canonical_digest),
            operation: "post_turn.governance.binding.ensure".to_string(),
            scope,
            mutations,
        },
        &preconditions,
        runtime_budget,
        now_secs,
    );
    match commit {
        Ok(_) => Ok(snapshot.clone()),
        Err(error) if error.stage() == "memory_write_transaction_precondition_failed" => {
            let existing =
                read_binding_snapshot(platform, &snapshot.binding_id, snapshot.binding_revision)?;
            let index = read_binding_revision_index(platform, &snapshot.binding_id)?;
            if existing.as_ref().is_some_and(|existing| {
                binding_snapshots_share_canonical_identity(existing, snapshot)
                    && index.as_ref().is_some_and(|index| {
                        binding_snapshot_has_exact_revision_ref(existing, index)
                    })
            }) {
                Ok(existing.expect("exact binding snapshot checked above"))
            } else if existing.is_some() {
                Err(Error::conflict(
                    "post_turn_governance_binding_snapshot",
                    "immutable binding identity already has a different canonical snapshot",
                ))
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

pub(super) fn binding_snapshots_share_canonical_identity(
    existing: &PostTurnGovernanceBindingSnapshotV1,
    requested: &PostTurnGovernanceBindingSnapshotV1,
) -> bool {
    existing.binding_id == requested.binding_id
        && existing.binding_revision == requested.binding_revision
        && existing.canonical_digest == requested.canonical_digest
}

pub(super) fn binding_snapshot_has_exact_revision_ref(
    snapshot: &PostTurnGovernanceBindingSnapshotV1,
    index: &PostTurnGovernanceBindingRevisionIndexV1,
) -> bool {
    index.binding_id == snapshot.binding_id
        && index.source_owner_id == snapshot.source_owner_id
        && index.source_config_id == snapshot.source_config_id
        && index.revisions.iter().any(|revision| {
            revision.binding_revision == snapshot.binding_revision
                && revision.canonical_digest == snapshot.canonical_digest
                && revision.created_at == snapshot.created_at
        })
}

pub(crate) fn read_binding_revision_index(
    platform: &StorePlatform,
    binding_id: &str,
) -> Result<Option<PostTurnGovernanceBindingRevisionIndexV1>> {
    if binding_id.trim().is_empty() || binding_id.trim() != binding_id {
        return Err(Error::invalid_input(
            "post_turn_governance_binding_revision_index",
            "canonical binding identity is required",
        ));
    }
    let mut docs = platform.read_json_docs_by_keys(
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        &[binding_id.to_string()],
    )?;
    let Some(doc) = docs.pop() else {
        return Ok(None);
    };
    let index: PostTurnGovernanceBindingRevisionIndexV1 =
        bm_core::compact_runtime::json::from_value(doc.value).map_err(|error| {
            Error::config(
                "post_turn_governance_binding_revision_index",
                error.to_string(),
            )
        })?;
    index.validate()?;
    Ok(Some(index))
}

pub(crate) fn read_binding_snapshot(
    platform: &StorePlatform,
    binding_id: &str,
    binding_revision: u64,
) -> Result<Option<PostTurnGovernanceBindingSnapshotV1>> {
    if binding_id.trim().is_empty() || binding_revision == 0 {
        return Err(Error::invalid_input(
            "post_turn_governance_binding_snapshot",
            "binding identity and revision are required",
        ));
    }
    let key = format!("{binding_id}:{binding_revision}");
    let mut docs =
        platform.read_json_docs_by_keys(POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE, &[key])?;
    let Some(doc) = docs.pop() else {
        return Ok(None);
    };
    let snapshot: PostTurnGovernanceBindingSnapshotV1 =
        bm_core::compact_runtime::json::from_value(doc.value).map_err(|error| {
            Error::config("post_turn_governance_binding_snapshot", error.to_string())
        })?;
    snapshot.validate()?;
    Ok(Some(snapshot))
}

pub(crate) fn read_job(
    platform: &StorePlatform,
    job_id: &str,
) -> Result<Option<PostTurnGovernanceJob>> {
    let mut docs = platform
        .read_json_docs_by_keys(POST_TURN_GOVERNANCE_JOB_NAMESPACE, &[job_id.to_string()])?;
    let Some(doc) = docs.pop() else {
        return Ok(None);
    };
    bm_core::compact_runtime::json::from_value(doc.value)
        .map(Some)
        .map_err(|error| Error::config("post_turn_governance_read", error.to_string()))
}

pub(crate) fn read_scope_index(
    platform: &StorePlatform,
    scope_index_key: &str,
) -> Result<Option<PostTurnGovernanceScopeIndexV4>> {
    let mut docs = platform.read_json_docs_by_keys(
        POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
        &[scope_index_key.to_string()],
    )?;
    let Some(doc) = docs.pop() else {
        return Ok(None);
    };
    bm_core::compact_runtime::json::from_value(doc.value)
        .map(Some)
        .map_err(|error| Error::config("post_turn_governance_read", error.to_string()))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_job_and_index(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    operation: &str,
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    before_index: &PostTurnGovernanceScopeIndexV4,
    after_index: &PostTurnGovernanceScopeIndexV4,
    now_secs: u64,
) -> Result<()> {
    commit_job_and_index_with_extra(
        platform,
        scope,
        runtime_budget,
        operation,
        before_job,
        after_job,
        before_index,
        after_index,
        Vec::new(),
        Vec::new(),
        now_secs,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_job_and_index_with_extra(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    operation: &str,
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    before_index: &PostTurnGovernanceScopeIndexV4,
    after_index: &PostTurnGovernanceScopeIndexV4,
    mut extra_mutations: Vec<StoreMutation>,
    mut extra_preconditions: Vec<StoreJsonPrecondition>,
    now_secs: u64,
) -> Result<()> {
    let before_job_value = bm_core::compact_runtime::json::to_value(before_job)
        .map_err(|error| Error::config("post_turn_governance_transaction", error.to_string()))?;
    let after_job_value = bm_core::compact_runtime::json::to_value(after_job)
        .map_err(|error| Error::config("post_turn_governance_transaction", error.to_string()))?;
    let before_index_value = bm_core::compact_runtime::json::to_value(before_index)
        .map_err(|error| Error::config("post_turn_governance_transaction", error.to_string()))?;
    let after_index_value = bm_core::compact_runtime::json::to_value(after_index)
        .map_err(|error| Error::config("post_turn_governance_transaction", error.to_string()))?;
    let mut mutations = vec![
        put_json(
            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
            &after_job.job_id,
            after_job_value,
        ),
        put_json(
            POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
            &after_job.scope_index_key,
            after_index_value,
        ),
    ];
    mutations.append(&mut extra_mutations);
    let mut preconditions = vec![
        StoreJsonPrecondition::Exact {
            namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
            key: before_job.job_id.clone(),
            value: before_job_value,
        },
        StoreJsonPrecondition::Exact {
            namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
            key: before_job.scope_index_key.clone(),
            value: before_index_value,
        },
    ];
    preconditions.append(&mut extra_preconditions);
    platform.commit_governed_memory_transaction_with_runtime_budget_at(
        StoreMutationBatch {
            transaction_id: format!(
                "post_turn_governance_{}_{}",
                after_job.job_id, after_job.state_revision
            ),
            operation: operation.to_string(),
            scope,
            mutations,
        },
        &preconditions,
        runtime_budget,
        now_secs,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_recovery_job_and_index(
    platform: &StorePlatform,
    scope: StoreEventScope,
    runtime_budget: &RuntimeBudgetReport,
    operation: &str,
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    before_index: &PostTurnGovernanceScopeIndexV4,
    after_index: &PostTurnGovernanceScopeIndexV4,
    caller_operation_id: &str,
    actor_subject_id: &str,
    operation_kind: MemoryMutationOperationKind,
    recovery_authority_key: &str,
    new_generation: u64,
    now_secs: u64,
) -> Result<bool> {
    let identity = governance_recovery_operation_identity(
        before_job,
        caller_operation_id,
        actor_subject_id,
        operation_kind,
    )?;
    let intent_digest = governance_recovery_intent_digest(
        &before_job.job_id,
        operation_kind,
        recovery_authority_key,
        new_generation,
    )?;
    let operation_plan = StoreMutationOperationPlan::new(
        identity.clone(),
        intent_digest,
        MemoryMutationEffect::Changed,
        2,
        actor_subject_id,
        now_secs,
    )?;
    let before_job_value =
        bm_core::compact_runtime::json::to_value(before_job).map_err(|error| {
            Error::config("post_turn_governance_recovery_operation", error.to_string())
        })?;
    let before_index_value =
        bm_core::compact_runtime::json::to_value(before_index).map_err(|error| {
            Error::config("post_turn_governance_recovery_operation", error.to_string())
        })?;
    let after_job_value = bm_core::compact_runtime::json::to_value(after_job).map_err(|error| {
        Error::config("post_turn_governance_recovery_operation", error.to_string())
    })?;
    let after_index_value =
        bm_core::compact_runtime::json::to_value(after_index).map_err(|error| {
            Error::config("post_turn_governance_recovery_operation", error.to_string())
        })?;
    let event = crate::MemoryStoreEvent::new(
        format!("post-turn-governance-recovery:{}", identity.storage_key()),
        MemoryStoreEventKind::MemoryControl,
        scope.clone(),
        now_secs,
    )
    .with_plane("post_turn_governance")
    .with_record_key(&after_job.job_id);
    let outcome = platform.commit_memory_mutation_operation_with_runtime_budget(
        StoreMutationBatch {
            transaction_id: operation_plan.transaction_id().to_string(),
            operation: operation.to_string(),
            scope,
            mutations: vec![
                put_json(
                    POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                    &after_job.job_id,
                    after_job_value,
                ),
                put_json(
                    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                    &after_job.scope_index_key,
                    after_index_value,
                ),
                StoreMutation::AppendEvent {
                    event: Box::new(event),
                },
            ],
        },
        &[
            StoreJsonPrecondition::Exact {
                namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                key: before_job.job_id.clone(),
                value: before_job_value,
            },
            StoreJsonPrecondition::Exact {
                namespace: POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE.to_string(),
                key: before_job.scope_index_key.clone(),
                value: before_index_value,
            },
        ],
        operation_plan,
        runtime_budget,
    )?;
    Ok(matches!(
        outcome,
        StoreMutationOperationOutcome::Replayed { .. }
    ))
}

pub(super) fn governance_recovery_intent_digest(
    job_id: &str,
    operation_kind: MemoryMutationOperationKind,
    recovery_authority_key: &str,
    new_generation: u64,
) -> Result<String> {
    let operation_label = match operation_kind {
        MemoryMutationOperationKind::GovernanceCredentialRecovery => "credential",
        MemoryMutationOperationKind::GovernanceProviderPermissionRecovery => "permission",
        _ => {
            return Err(Error::config(
                "post_turn_governance_recovery_operation",
                "recovery intent requires an exact governance recovery operation kind",
            ));
        }
    };
    if job_id.trim().is_empty()
        || recovery_authority_key.trim().is_empty()
        || recovery_authority_key.trim() != recovery_authority_key
        || new_generation == 0
    {
        return Err(Error::invalid_input(
            "post_turn_governance_recovery_operation",
            "canonical recovery job, authority key, and generation are required",
        ));
    }
    Ok(format!(
        "sha256:{:x}",
        Sha256::digest(
            [
                b"post-turn-governance-recovery-intent-v1\0".as_slice(),
                operation_label.as_bytes(),
                b"\0",
                job_id.as_bytes(),
                b"\0",
                recovery_authority_key.as_bytes(),
                b"\0",
                &new_generation.to_be_bytes(),
            ]
            .concat()
        )
    ))
}

pub(super) fn governance_recovery_operation_identity(
    job: &PostTurnGovernanceJob,
    caller_operation_id: &str,
    actor_subject_id: &str,
    operation_kind: MemoryMutationOperationKind,
) -> Result<MemoryMutationOperationIdentity> {
    let effective_operation_id = format!(
        "sha256:{:x}",
        Sha256::digest(
            [
                b"post-turn-governance-recovery-operation-v1\0".as_slice(),
                caller_operation_id.as_bytes(),
                b"\0",
                job.job_id.as_bytes(),
            ]
            .concat()
        )
    );
    MemoryMutationOperationIdentity::new(
        effective_operation_id,
        &job.identity.memory_space_id,
        &job.identity.mounted_subject_id,
        actor_subject_id,
        operation_kind,
    )
}

pub(crate) fn append_binding_reference_mutation(
    platform: &StorePlatform,
    execution_binding: &PostTurnGovernanceExecutionBindingV1,
    now_secs: u64,
    mutations: &mut Vec<StoreMutation>,
    preconditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<()> {
    let PostTurnGovernanceExecutionBindingV1::Bound {
        binding_id,
        binding_revision,
    } = execution_binding
    else {
        return Ok(());
    };
    let snapshot =
        read_binding_snapshot(platform, binding_id, *binding_revision)?.ok_or_else(|| {
            Error::config(
                "post_turn_governance_binding_reference",
                "bound governance job is missing its immutable binding snapshot",
            )
        })?;
    let before = read_binding_revision_index(platform, binding_id)?.ok_or_else(|| {
        Error::config(
            "post_turn_governance_binding_reference",
            "bound governance job is missing its binding revision index",
        )
    })?;
    let mut after = before.clone();
    let revision = after
        .revisions
        .iter_mut()
        .find(|revision| revision.binding_revision == *binding_revision)
        .ok_or_else(|| {
            Error::config(
                "post_turn_governance_binding_reference",
                "binding revision index is missing the bound revision",
            )
        })?;
    if revision.canonical_digest != snapshot.canonical_digest {
        return Err(Error::config(
            "post_turn_governance_binding_reference",
            "binding revision index digest differs from the immutable snapshot",
        ));
    }
    preconditions.push(json_precondition(
        POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE,
        &snapshot.storage_key(),
        Some(&snapshot),
    )?);
    preconditions.push(json_precondition(
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        binding_id,
        Some(&before),
    )?);
    if revision.referenced {
        return Ok(());
    }
    revision.referenced = true;
    after.index_revision = after.index_revision.checked_add(1).ok_or_else(|| {
        Error::config(
            "post_turn_governance_binding_reference",
            "binding revision index revision overflow",
        )
    })?;
    after.updated_at = now_secs;
    after.validate()?;
    mutations.push(put_json(
        POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE,
        binding_id,
        bm_core::compact_runtime::json::to_value(after).map_err(|error| {
            Error::config("post_turn_governance_binding_reference", error.to_string())
        })?,
    ));
    Ok(())
}

pub(super) fn replace_scope_index_ref(
    index: &mut PostTurnGovernanceScopeIndexV4,
    before_job: &PostTurnGovernanceJob,
    after_job: &PostTurnGovernanceJob,
    stage: &'static str,
) -> Result<()> {
    let reference = index
        .active_jobs
        .iter_mut()
        .find(|reference| reference.job_id == before_job.job_id)
        .ok_or_else(|| Error::config(stage, "scope index is missing the governance job ref"))?;
    if reference.state_revision != before_job.state_revision {
        return Err(Error::conflict(
            stage,
            "scope index job revision differs from job authority",
        ));
    }
    *reference = PostTurnGovernanceJobRefV2::from_job(after_job);
    Ok(())
}

fn terminal_order(
    left: &PostTurnGovernanceJobRefV2,
    right: &PostTurnGovernanceJobRefV2,
) -> std::cmp::Ordering {
    right
        .updated_at
        .cmp(&left.updated_at)
        .then_with(|| left.job_id.cmp(&right.job_id))
}

pub(crate) fn outside_recent_terminal_window<'a>(
    candidate: &PostTurnGovernanceJobRefV2,
    retained: impl Iterator<Item = &'a PostTurnGovernanceJobRefV2>,
) -> bool {
    candidate.status.is_terminal()
        && retained
            .filter(|entry| entry.status.is_terminal() && terminal_order(entry, candidate).is_lt())
            .take(MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS)
            .count()
            == MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS
}

pub(crate) fn append_terminal_ref(
    index: &mut PostTurnGovernanceScopeIndexV4,
    job: &PostTurnGovernanceJob,
    stage: &'static str,
) -> Result<()> {
    if !job.status.is_terminal() {
        return Err(Error::config(
            stage,
            "terminal index ref requires terminal job",
        ));
    }
    if index
        .recent_terminal_jobs
        .iter()
        .any(|reference| reference.job_id == job.job_id)
    {
        return Err(Error::conflict(
            stage,
            "scope index already contains the terminal governance job ref",
        ));
    }
    index
        .recent_terminal_jobs
        .push(PostTurnGovernanceJobRefV2::from_job(job));
    index.recent_terminal_jobs.compact_sort_by(terminal_order);
    // Job records retain their authoritative receipts after leaving the recent window.
    index
        .recent_terminal_jobs
        .truncate(MAX_POST_TURN_GOVERNANCE_RECENT_TERMINAL_JOBS);
    Ok(())
}

pub(super) fn json_precondition<T: serde::Serialize>(
    namespace: &str,
    key: &str,
    value: Option<&T>,
) -> Result<StoreJsonPrecondition> {
    match value {
        Some(value) => Ok(StoreJsonPrecondition::Exact {
            namespace: namespace.to_string(),
            key: key.to_string(),
            value: bm_core::compact_runtime::json::to_value(value).map_err(|error| {
                Error::config("post_turn_governance_transaction", error.to_string())
            })?,
        }),
        None => Ok(StoreJsonPrecondition::Absent {
            namespace: namespace.to_string(),
            key: key.to_string(),
        }),
    }
}

pub(super) fn put_json(namespace: &str, key: &str, value: serde_json::Value) -> StoreMutation {
    StoreMutation::PutJson {
        namespace: namespace.to_string(),
        key: key.to_string(),
        value,
        event_kind: MemoryStoreEventKind::MemoryMaintenance,
        plane: "post_turn_governance".to_string(),
        record_key: key.to_string(),
    }
}
