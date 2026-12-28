//! Clean `PostTurnGovernanceJob` repository over `MemoryStorage`.
//!
//! Zero legacy store imports. Single `MemoryMutationReceipt` proofs for recovery operations.
//! Read-side semantic method source verifiers are re-exported from `recall_store`.

pub(crate) mod binding_and_index;
pub(crate) mod completion;
pub(crate) mod digest;
pub(crate) mod lifecycle;
pub(crate) mod method_completion;

#[cfg(test)]
mod soul_completion_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    monotonic_job_ts, CanonicalTurnCommitmentV1, PostTurnGovernanceBindingRevisionIndexV1,
    PostTurnGovernanceBindingSnapshotV1, PostTurnGovernanceExecutionBindingV1,
    PostTurnGovernanceIdentityV2, PostTurnGovernanceJob, PostTurnGovernanceJobRefV2,
    PostTurnGovernanceReconciliationCursorV1, PostTurnGovernanceScopeIndexV4, TranscriptTurnHeader,
    TranscriptTurnRecord, MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS, POST_TURN_GOVERNANCE_JOB_NAMESPACE,
    POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Precondition, StoreEventScope, WriteBatch};
use crate::storage::MemoryStorage;
use bm_core::budget::RuntimeBudgetReport;

#[allow(unused_imports)]
pub(crate) use binding_and_index::{
    append_binding_reference_mutation, append_terminal_ref, governance_completion_transaction_id,
    governance_recovery_intent_digest, governance_recovery_operation_identity,
    outside_recent_terminal_window, read_binding_revision_index_in_snapshot,
    read_binding_snapshot_in_snapshot, read_job_in_snapshot, read_scope_index_in_snapshot,
};
#[allow(unused_imports)]
pub(crate) use completion::SubjectSoulGovernanceCompletionOutcome;
#[allow(unused_imports)]
pub(crate) use method_completion::{
    derive_method_application, validate_semantic_method_completion,
};

// Single semantic owner for read-side semantic method-source verification lives in `recall_store`.
#[allow(unused_imports)]
pub(crate) use crate::runtime::recall_store::procedural_semantic::{
    verify_semantic_method_application_in_snapshot as verify_semantic_method_application,
    verify_semantic_method_source_in_snapshot as verify_semantic_method_source,
};
#[allow(unused_imports)]
pub(crate) use crate::runtime::recall_store::procedural_sources::{
    verify_governed_method_material_sources, verify_governed_producer_sources,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GovernanceIntentEnsureOutcome {
    Created,
    AlreadyPresent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GovernanceRecoveryOutcome {
    pub(crate) job: PostTurnGovernanceJob,
    pub(crate) replayed: bool,
}

/// Domain repository managing durable `PostTurnGovernanceJob` lifecycles, binding snapshots,
/// scope indexes, idempotent recovery operations, and atomic memory/Soul completions.
#[derive(Clone)]
pub(crate) struct GovernanceStore {
    storage: MemoryStorage,
}

/// Checks inside an existing snapshot whether a governance recovery operation already committed.
/// Returns `Ok(true)` for exact idempotent replay, `Ok(false)` if absent, or `Err(Conflict)` on
/// mismatched identity or divergent intent.
#[allow(clippy::too_many_arguments)]
pub(crate) fn governance_recovery_operation_was_committed_in_snapshot(
    snap: &dyn StorageSnapshot,
    job: &PostTurnGovernanceJob,
    caller_operation_id: &str,
    actor_subject_id: &str,
    operation_kind: bm_core::memory::MemoryMutationOperationKind,
    recovery_authority_key: &str,
    new_generation: u64,
) -> Result<bool> {
    let identity = governance_recovery_operation_identity(
        job,
        caller_operation_id,
        actor_subject_id,
        operation_kind,
    )?;
    let intent_digest = governance_recovery_intent_digest(
        &job.job_id,
        operation_kind,
        recovery_authority_key,
        new_generation,
    )?;
    let receipt_key = identity.storage_key();
    let Some(raw) = snap.get_json(
        bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE,
        &receipt_key,
    )?
    else {
        return Ok(false);
    };
    let receipt: bm_core::memory::MemoryMutationReceipt =
        bm_core::compact_runtime::json::from_value(raw)
            .map_err(|e| Error::config("post_turn_governance_recovery_operation", e.to_string()))?;
    receipt.validate_contract()?;
    if receipt.identity != identity {
        return Err(Error::conflict(
            "post_turn_governance_recovery_operation",
            "recovery receipt identity mismatch",
        ));
    }
    if receipt.intent_digest != intent_digest {
        return Err(Error::conflict(
            "post_turn_governance_recovery_operation",
            "recovery operation id reused with divergent intent",
        ));
    }
    Ok(true)
}

impl GovernanceStore {
    pub(crate) fn new(storage: MemoryStorage) -> Self {
        Self { storage }
    }

    pub(crate) fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    pub(crate) fn read_job(&self, job_id: &str) -> Result<Option<PostTurnGovernanceJob>> {
        self.storage
            .with_snapshot(|snap| read_job_in_snapshot(snap, job_id))
    }

    pub(crate) fn read_scope_index(
        &self,
        scope_index_key: &str,
    ) -> Result<Option<PostTurnGovernanceScopeIndexV4>> {
        self.storage
            .with_snapshot(|snap| read_scope_index_in_snapshot(snap, scope_index_key))
    }

    pub(crate) fn read_binding_snapshot(
        &self,
        binding_id: &str,
        binding_revision: u64,
    ) -> Result<Option<PostTurnGovernanceBindingSnapshotV1>> {
        self.storage.with_snapshot(|snap| {
            read_binding_snapshot_in_snapshot(snap, binding_id, binding_revision)
        })
    }

    pub(crate) fn read_binding_revision_index(
        &self,
        binding_id: &str,
    ) -> Result<Option<PostTurnGovernanceBindingRevisionIndexV1>> {
        self.storage
            .with_snapshot(|snap| read_binding_revision_index_in_snapshot(snap, binding_id))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn governance_recovery_operation_was_committed(
        &self,
        job: &PostTurnGovernanceJob,
        caller_operation_id: &str,
        actor_subject_id: &str,
        operation_kind: bm_core::memory::MemoryMutationOperationKind,
        recovery_authority_key: &str,
        new_generation: u64,
    ) -> Result<bool> {
        self.storage.with_snapshot(|snap| {
            governance_recovery_operation_was_committed_in_snapshot(
                snap,
                job,
                caller_operation_id,
                actor_subject_id,
                operation_kind,
                recovery_authority_key,
                new_generation,
            )
        })
    }

    pub(crate) fn reconcile_governance_intents(
        &self,
        scope: StoreEventScope,
        runtime_budget: &RuntimeBudgetReport,
        jobs: &[PostTurnGovernanceJob],
        cursor_source: &TranscriptTurnRecord,
        now_secs: u64,
    ) -> Result<usize> {
        runtime_budget
            .validate_for_admission(crate::runtime::scoped_adapters::current_unix_secs().max(1))?;
        let identity = PostTurnGovernanceIdentityV2::new(
            &scope.memory_space_id,
            &scope.subject_id,
            &scope.channel,
            &scope.chat_id,
            &cursor_source.key.conversation_id,
            &cursor_source.turn_id,
        )?;
        if cursor_source.key.memory_space_id != scope.memory_space_id
            || cursor_source.subject != scope.subject_id
            || cursor_source.key.channel_id != scope.channel
        {
            return Err(Error::config(
                "post_turn_governance_reconcile",
                "cursor source crosses exact scope",
            ));
        }
        let cursor_sequence = cursor_source.sequence;
        let cursor_turn_id = &cursor_source.turn_id;
        let scope_index_key = identity.scope_id();
        let (batch, created) = self.storage.with_snapshot(|snap| {
            let before_index = read_scope_index_in_snapshot(snap, &scope_index_key)?;
            let mut after_index = before_index
                .clone()
                .unwrap_or_else(|| PostTurnGovernanceScopeIndexV4::empty(&identity, now_secs));
            if after_index
                .reconciliation_cursor(&identity.conversation_id)
                .is_some_and(|cursor| cursor_sequence <= cursor.sequence)
            {
                return Err(Error::conflict(
                    "post_turn_governance_reconcile",
                    "reconciliation cursor must advance monotonically",
                ));
            }
            let mut preconditions = vec![binding_and_index::json_precondition(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &scope_index_key,
                before_index.as_ref(),
            )?];
            let cursor_key = TranscriptTurnHeader::storage_key_for(
                &cursor_source.key,
                &cursor_source.subject,
                &cursor_source.turn_id,
            );
            let cursor_raw = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &cursor_key)?
                .ok_or_else(|| {
                    Error::config(
                        "post_turn_governance_reconcile",
                        "cursor transcript turn not found",
                    )
                })?;
            let cursor_header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(cursor_raw.clone())
                    .map_err(|e| Error::config("post_turn_governance_reconcile", e.to_string()))?;
            if !cursor_header.turn_phase.is_settled()
                || cursor_header.turn_seq != cursor_source.sequence
                || CanonicalTurnCommitmentV1::from_turn_header(&cursor_header)?
                    != CanonicalTurnCommitmentV1::from_turn_record(cursor_source)?
            {
                return Err(Error::conflict(
                    "post_turn_governance_reconcile",
                    "cursor source changed during reconciliation",
                ));
            }
            binding_and_index::merge_preconditions(
                &mut preconditions,
                [Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: cursor_key,
                    expected: cursor_raw,
                }],
            )?;

            let mut mutations = Vec::new();
            let mut referenced_bindings = BTreeSet::new();
            let mut created = 0usize;
            for job in jobs {
                job.validate()?;
                if job.scope_index_key != scope_index_key
                    || job.identity.memory_space_id != identity.memory_space_id
                    || job.identity.mounted_subject_id != identity.mounted_subject_id
                    || job.identity.channel_id != identity.channel_id
                    || job.identity.chat_id != identity.chat_id
                    || job.identity.conversation_id != identity.conversation_id
                {
                    return Err(Error::invalid_input(
                        "post_turn_governance_reconcile",
                        "reconciliation page crosses its exact governance scope",
                    ));
                }
                let existing = read_job_in_snapshot(snap, &job.job_id)?;
                match existing.as_ref() {
                    Some(existing)
                        if existing.identity == job.identity
                            && existing.transcript_sequence == job.transcript_sequence
                            && existing.transcript_digest == job.transcript_digest =>
                    {
                        binding_and_index::merge_preconditions(
                            &mut preconditions,
                            [binding_and_index::json_precondition(
                                POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                                &job.job_id,
                                Some(existing),
                            )?],
                        )?;
                        if existing.status.is_active() {
                            match after_index
                                .active_jobs
                                .iter()
                                .find(|r| r.job_id == existing.job_id)
                            {
                                Some(r)
                                    if r.state_revision == existing.state_revision
                                        && r.status == existing.status => {}
                                Some(_) => {
                                    return Err(Error::conflict(
                                        "post_turn_governance_reconcile",
                                        "scope index ref differs from governance job authority",
                                    ));
                                }
                                None => after_index
                                    .active_jobs
                                    .push(PostTurnGovernanceJobRefV2::from_job(existing)),
                            }
                        }
                    }
                    Some(_) => {
                        return Err(Error::conflict(
                            "post_turn_governance_reconcile",
                            "deterministic job identity has divergent transcript authority",
                        ));
                    }
                    None => {
                        let job_turn_key = TranscriptTurnHeader::storage_key_for(
                            &bm_core::memory::ConversationKey::new(
                                &job.identity.memory_space_id,
                                &job.identity.channel_id,
                                &job.identity.conversation_id,
                            )?,
                            &job.identity.mounted_subject_id,
                            &job.identity.turn_id,
                        );
                        let raw_turn = snap
                            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &job_turn_key)?
                            .ok_or_else(|| {
                                Error::config(
                                    "post_turn_governance_reconcile",
                                    "job transcript turn not found",
                                )
                            })?;
                        let turn_header: TranscriptTurnHeader =
                            bm_core::compact_runtime::json::from_value(raw_turn.clone()).map_err(
                                |e| Error::config("post_turn_governance_reconcile", e.to_string()),
                            )?;
                        if !turn_header.permits_post_turn_learning()
                            || turn_header.turn_seq != job.transcript_sequence
                        {
                            return Err(Error::conflict(
                                "post_turn_governance_reconcile",
                                "job transcript turn no longer permits post-turn learning",
                            ));
                        }
                        binding_and_index::merge_preconditions(
                            &mut preconditions,
                            [
                                Precondition::JsonExact {
                                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                                    key: job_turn_key,
                                    expected: raw_turn,
                                },
                                Precondition::JsonAbsent {
                                    namespace: POST_TURN_GOVERNANCE_JOB_NAMESPACE.to_string(),
                                    key: job.job_id.clone(),
                                },
                            ],
                        )?;
                        mutations.push(binding_and_index::put_json(
                            POST_TURN_GOVERNANCE_JOB_NAMESPACE,
                            &job.job_id,
                            bm_core::compact_runtime::json::to_value(job).map_err(|e| {
                                Error::config("post_turn_governance_reconcile", e.to_string())
                            })?,
                        ));
                        after_index
                            .active_jobs
                            .push(PostTurnGovernanceJobRefV2::from_job(job));
                        if let PostTurnGovernanceExecutionBindingV1::Bound {
                            binding_id,
                            binding_revision,
                        } = &job.execution_binding
                        {
                            referenced_bindings.insert((binding_id.clone(), *binding_revision));
                        }
                        created = created.saturating_add(1);
                    }
                }
                if after_index.active_jobs.len() > MAX_POST_TURN_GOVERNANCE_ACTIVE_JOBS {
                    return Err(Error::config(
                        "post_turn_governance_reconcile",
                        "exact governance scope active-job budget is exhausted",
                    ));
                }
            }

            after_index.active_jobs.compact_sort_by(|left, right| {
                left.created_at
                    .cmp(&right.created_at)
                    .then_with(|| left.job_id.cmp(&right.job_id))
            });
            after_index.set_reconciliation_cursor(PostTurnGovernanceReconciliationCursorV1 {
                conversation_id: identity.conversation_id.clone(),
                sequence: cursor_sequence,
                turn_id: cursor_turn_id.clone(),
            })?;
            if before_index.is_some() {
                after_index.index_revision =
                    after_index.index_revision.checked_add(1).ok_or_else(|| {
                        Error::config(
                            "post_turn_governance_reconcile",
                            "governance scope index revision overflow",
                        )
                    })?;
            }
            after_index.updated_at = monotonic_job_ts(now_secs, after_index.updated_at);
            after_index.validate()?;
            for (binding_id, binding_revision) in referenced_bindings {
                let binding = PostTurnGovernanceExecutionBindingV1::Bound {
                    binding_id,
                    binding_revision,
                };
                append_binding_reference_mutation(
                    snap,
                    &binding,
                    now_secs,
                    &mut mutations,
                    &mut preconditions,
                )?;
            }
            mutations.push(binding_and_index::put_json(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &scope_index_key,
                bm_core::compact_runtime::json::to_value(&after_index)
                    .map_err(|e| Error::config("post_turn_governance_reconcile", e.to_string()))?,
            ));
            let mut batch = WriteBatch::new(format!(
                "post_turn_governance_reconcile_{scope_index_key}_{cursor_sequence}"
            ));
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            Ok((batch, created))
        })?;
        self.storage.commit(batch)?;
        Ok(created)
    }

    pub(crate) fn governance_scope_keys_page(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let prefix =
            PostTurnGovernanceIdentityV2::subject_scope_prefix(memory_space_id, mounted_subject_id);
        self.storage.with_snapshot(|snap| {
            snap.list_json_keys_prefix_window(
                POST_TURN_GOVERNANCE_SCOPE_INDEX_NAMESPACE,
                &prefix,
                after_key,
                limit,
            )
        })
    }

    pub(crate) fn ensure_binding_snapshot(
        &self,
        runtime_budget: &bm_core::budget::RuntimeBudgetReport,
        snapshot: &bm_core::memory::PostTurnGovernanceBindingSnapshotV1,
        now_secs: u64,
    ) -> Result<bm_core::memory::PostTurnGovernanceBindingSnapshotV1> {
        binding_and_index::ensure_binding_snapshot(
            &self.storage,
            runtime_budget,
            snapshot,
            now_secs,
        )
    }
}

pub(super) fn read_json_value<T: serde::de::DeserializeOwned>(
    snap: &dyn StorageSnapshot,
    namespace: &str,
    key: &str,
    stage: &'static str,
) -> Result<Option<T>> {
    let Some(value) = snap.get_json(namespace, key)? else {
        return Ok(None);
    };
    bm_core::compact_runtime::json::from_value(value)
        .map(Some)
        .map_err(|e| Error::config(stage, e.to_string()))
}
