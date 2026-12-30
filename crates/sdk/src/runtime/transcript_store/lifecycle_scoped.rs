//! Scoped transcript lifecycle orchestration (`apply_scoped_transcript_lifecycle`).
//!
//! Delegates base transcript lifecycle planning (open-turn redact-before-settle,
//! `ConversationMeta` CAS, `last_execution_observation_turn_id` recomputation,
//! index/compaction updates) to single-source `lifecycle_plan::plan_transcript_lifecycle_in_snapshot`,
//! then composes cross-plane withdrawal hooks, scope binding closure, and idempotent commit.

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    MemoryMutationEffect, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    PrivateFactScope, TranscriptLifecycleReport, TranscriptLifecycleRequest,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::storage::types::WriteBatch;

use super::keys::hash_serializable;
use super::lifecycle::TranscriptLifecycleHooks;
use super::lifecycle_plan::{
    plan_transcript_lifecycle_in_snapshot, TranscriptLifecyclePlanOptions,
};
use super::write_turn::{build_idempotency_spec, DurableOp};
use super::{TranscriptBatchCommitReport, TranscriptStore};

impl TranscriptStore {
    pub(crate) fn apply_scoped_transcript_lifecycle(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        budget: &TranscriptGovernanceBudget,
        access: Option<&PrivateFactScope>,
        hooks: &dyn TranscriptLifecycleHooks,
    ) -> Result<(
        TranscriptLifecycleReport,
        usize,
        bool,
        Option<TranscriptBatchCommitReport>,
    )> {
        request.key.validate()?;
        let _guard = self.lock_write()?;
        let now_secs = request.requested_at.max(1);
        let key = &request.key;

        let planned = self.storage().with_snapshot(|snap| {
            let planned_change = plan_transcript_lifecycle_in_snapshot(
                snap,
                mounted_subject_id,
                request,
                budget,
                TranscriptLifecyclePlanOptions::default(),
                access,
            )?;
            let Some(owner_plan) = planned_change.owner_plan else {
                return Ok((
                    planned_change.report,
                    planned_change.affected_items,
                    planned_change.compaction_invalidated,
                    None,
                ));
            };

            let intent_bytes = bm_core::compact_runtime::json::to_vec(&(
                request,
                &planned_change.report.affected_turn_ids,
                now_secs,
            ))
            .map_err(|e| Error::config("transcript_lifecycle_plan", e.to_string()))?;
            let intent_digest = format!("sha256:{:x}", Sha256::digest(&intent_bytes));
            let op_id = format!("transcript-lifecycle-{intent_digest}");
            let identity = match access {
                Some(src) => MemoryMutationOperationIdentity::for_subjects(
                    op_id,
                    src.mounted(),
                    src.actor(),
                    MemoryMutationOperationKind::ProceduralLifecycle,
                )?,
                None => MemoryMutationOperationIdentity::new(
                    op_id,
                    &key.memory_space_id,
                    mounted_subject_id,
                    &request.requested_by,
                    MemoryMutationOperationKind::ProceduralLifecycle,
                )?,
            };
            let op = DurableOp {
                identity: &identity,
                intent_digest: &intent_digest,
            };
            let tx_seed = format!("transcript-lifecycle:{}:{now_secs}", key.conversation_id);
            let tx_id = hash_serializable("v32_durable_tx_v1", &(&tx_seed, identity.storage_key()))?;
            let mut batch = WriteBatch::new(tx_id);
            batch.preconditions = owner_plan.preconditions;
            batch.mutations = owner_plan.mutations;
            hooks.plan_cross_plane_withdrawal(
                snap,
                request,
                mounted_subject_id,
                &owner_plan.changed_records,
                &owner_plan.changed_headers,
                &identity,
                &mut batch,
            )?;
            crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                snap,
                &key.memory_space_id,
                mounted_subject_id,
                &mut batch,
            )?;
            let spec = build_idempotency_spec(
                &op,
                &tx_seed,
                MemoryMutationEffect::Changed,
                batch.mutations.len(),
                now_secs,
            )?;
            debug_assert_eq!(batch.transaction_id, spec.receipt.transaction_id);
            batch = batch.with_idempotency(spec);
            super::append_transcript_write_events(
                snap,
                key,
                mounted_subject_id,
                "conversation_transcript_lifecycle",
                now_secs,
                &mut batch,
            )?;

            Ok((
                planned_change.report,
                planned_change.affected_items,
                planned_change.compaction_invalidated,
                Some(batch),
            ))
        })?;

        let (mut report, affected_items, invalidated, batch_opt) = planned;
        let batch_report = match batch_opt {
            Some(batch) => Some(self.commit_transcript_batch(batch)?),
            None => None,
        };
        for turn_id in &report.affected_turn_ids {
            report
                .derived_memory_refs
                .extend(self.list_derived_memory_refs(key, mounted_subject_id, Some(turn_id))?);
        }
        Ok((report, affected_items, invalidated, batch_report))
    }
}
