//! Durable mutation-receipt wrappers for unified v32 transcript operations on `target-esp`.

use bm_core::memory::{
    AppendTurnItemsIntent, BeginTurnIntent, ConversationKey, ConversationMeta,
    CreateConversationIntent, FinishTurnIntent, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationReceipt, TranscriptItemInput,
    UpdateConversationMetaIntent, WorkMilestonePhase,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::ops::{
    V32AppendTurnItemsReport, V32BeginTurnReport, V32DurableMutationExecution, V32FinishTurnReport,
};

use super::store::CompactEspStore;
use super::turn_transcript_ops::proc_err;
use super::MemoryRuntime;
use crate::{ProceduralLearningErrorKeyV1, ProceduralLearningSdkOperation};

fn esp_durable_digest<T: serde::Serialize>(domain: &str, value: &T) -> Result<String> {
    let bytes = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|e| Error::config("esp_v32_durable", e.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(&bytes);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

pub(super) struct EspDurableOp<'a> {
    pub domain: &'static str,
    pub identity: &'a MemoryMutationOperationIdentity,
    pub intent_digest: &'a str,
}

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn check_esp_durable_replay(
        &self,
        op: &EspDurableOp<'_>,
    ) -> Result<Option<MemoryMutationReceipt>> {
        let Some(existing) = self.config.store.read_mor_receipt(op.identity)? else {
            return Ok(None);
        };
        existing.classify_replay(op.identity, op.intent_digest)?;
        Ok(Some(existing))
    }

    #[inline(never)]
    pub(super) fn stage_esp_durable_receipt(
        &self,
        op: &EspDurableOp<'_>,
        changed: bool,
        now_secs: u64,
        records: &mut Vec<super::store::CompactMutation>,
    ) -> Result<MemoryMutationReceipt> {
        let effect = if changed {
            MemoryMutationEffect::Changed
        } else {
            MemoryMutationEffect::Noop
        };
        let changed_count = usize::from(changed);
        let key = op.identity.storage_key();
        let effect_digest = esp_durable_digest(op.domain, &(&key, effect, changed_count))?;
        let tx_digest = esp_durable_digest("esp_v32_durable_tx_v1", &(op.domain, &key))?;
        let receipt = MemoryMutationReceipt::new(
            op.identity.clone(),
            op.intent_digest.to_owned(),
            effect_digest,
            tx_digest,
            effect,
            changed_count,
            now_secs.max(1),
        )?;
        records.push(CompactEspStore::build_mor_record(op.identity, &receipt)?);
        Ok(receipt)
    }

    #[inline(never)]
    pub fn create_conversation_durable(
        &self,
        intent: CreateConversationIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<ConversationMeta>> {
        if operation.operation_kind()
            != bm_core::memory::MemoryMutationOperationKind::CreateConversation
        {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), self.config.fact_partition.scope())?;
        let digest = esp_durable_digest(
            "v32_create_conversation_durable_v1",
            &(self.config.fact_partition.scope(), &intent),
        )?;
        let op = EspDurableOp {
            domain: "v32_create_conv",
            identity: &operation,
            intent_digest: &digest,
        };
        let (meta, receipt, replayed) = self.create_conversation_ref(&intent, Some(&op))?;
        Ok(V32DurableMutationExecution {
            report: meta.map(|m| *m),
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    #[inline(never)]
    pub fn update_conversation_meta_durable(
        &self,
        intent: UpdateConversationMetaIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<ConversationMeta>> {
        if operation.operation_kind()
            != bm_core::memory::MemoryMutationOperationKind::UpdateConversationMeta
        {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), self.config.fact_partition.scope())?;
        let digest = esp_durable_digest(
            "v32_update_conversation_meta_durable_v1",
            &(self.config.fact_partition.scope(), &intent),
        )?;
        let op = EspDurableOp {
            domain: "v32_update_conv",
            identity: &operation,
            intent_digest: &digest,
        };
        let (meta, receipt, replayed) = self.update_conversation_meta_ref(&intent, Some(&op))?;
        Ok(V32DurableMutationExecution {
            report: meta.map(|m| *m),
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    #[inline(never)]
    pub fn begin_turn_durable(
        &self,
        intent: BeginTurnIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<V32BeginTurnReport>> {
        if operation.operation_kind() != bm_core::memory::MemoryMutationOperationKind::BeginTurn {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), self.config.fact_partition.scope())?;
        let digest = esp_durable_digest(
            "v32_begin_turn_durable_v1",
            &(self.config.fact_partition.scope(), &intent),
        )?;
        let op = EspDurableOp {
            domain: "v32_begin_turn",
            identity: &operation,
            intent_digest: &digest,
        };
        let (report, receipt, replayed) = self.begin_turn_ref(&intent, Some(&op))?;
        Ok(V32DurableMutationExecution {
            report: report.map(|r| *r),
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    #[inline(never)]
    pub fn append_turn_items_durable(
        &self,
        intent: AppendTurnItemsIntent,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<V32AppendTurnItemsReport>> {
        if operation.operation_kind()
            != bm_core::memory::MemoryMutationOperationKind::AppendTurnItems
            && !(operation.operation_kind()
                == bm_core::memory::MemoryMutationOperationKind::RecordWorkMilestone
                && matches!(
                    intent.items.as_slice(),
                    [TranscriptItemInput::WorkMilestone { .. }]
                ))
        {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), self.config.fact_partition.scope())?;
        let digest = format!(
            "sha256:{}",
            intent
                .append_commitment(Some(self.config.fact_partition.scope()))?
                .1
        );
        let op = EspDurableOp {
            domain: "v32_append_items",
            identity: &operation,
            intent_digest: &digest,
        };
        let (report, receipt, replayed) = self.append_turn_items_ref(&intent, Some(&op))?;
        Ok(V32DurableMutationExecution {
            report: report.map(|r| *r),
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    #[inline(never)]
    pub fn finish_turn_durable(
        &self,
        intent: FinishTurnIntent,
        operation: MemoryMutationOperationIdentity,
        procedural_submission: Option<&crate::MemoryProceduralSubmissionCapability>,
    ) -> Result<V32DurableMutationExecution<V32FinishTurnReport>> {
        if procedural_submission.is_some()
            || intent.learning_input.as_deref().is_some_and(|input| {
                input.has_authorized_content() || !input.agent_tool_feedback.is_empty()
            })
        {
            return Err(proc_err(
                ProceduralLearningSdkOperation::FinalizeTurn,
                ProceduralLearningErrorKeyV1::CapabilityUnavailable,
            ));
        }
        if operation.operation_kind() != bm_core::memory::MemoryMutationOperationKind::FinishTurn {
            return Err(Error::invalid_input_code(
                "transcript_operation",
                "operation_kind_mismatch",
            ));
        }
        let operation = operation
            .bind_runtime_subjects(self.scoped_runtime(), self.config.fact_partition.scope())?;
        let producer_revision_ref: Option<bm_core::memory::ProceduralProducerRevisionRefV1> = None;
        let digest = esp_durable_digest(
            "v32_finish_turn_durable_v1",
            &(
                self.config.fact_partition.scope(),
                &intent,
                &producer_revision_ref,
            ),
        )?;
        let op = EspDurableOp {
            domain: "v32_finish_turn",
            identity: &operation,
            intent_digest: &digest,
        };
        let (report, receipt, replayed) = self.finish_turn_ref(&intent, Some(&op))?;
        Ok(V32DurableMutationExecution {
            report: report.map(|r| *r),
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn record_work_milestone_durable(
        &self,
        key: ConversationKey,
        turn_id: String,
        run_id: String,
        title: String,
        phase: WorkMilestonePhase,
        summary: String,
        artifact_ids: Vec<String>,
        observed_at: u64,
        operation: MemoryMutationOperationIdentity,
    ) -> Result<V32DurableMutationExecution<V32AppendTurnItemsReport>> {
        let now_secs = if observed_at == 0 {
            self.config.clock.now_secs().max(1)
        } else {
            observed_at
        };
        let intent = AppendTurnItemsIntent {
            key,
            turn_id,
            append_op_id: format!("milestone:{}", operation.storage_key()),
            items: vec![TranscriptItemInput::WorkMilestone {
                run_id,
                title,
                phase,
                summary,
                artifact_ids,
                observed_at: now_secs,
                reply_to_item_id: None,
                actor: None,
            }],
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            now_secs,
        };
        self.append_turn_items_durable(intent, operation)
    }
}
