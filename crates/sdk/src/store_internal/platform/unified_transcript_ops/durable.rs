//! Atomic durable mutation-receipt helpers for unified v32 transcript writes.

use super::*;
use crate::ops::V32DurableMutationExecution;
use bm_core::memory::{
    MemoryMutationAuditRecord, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationReceipt, MEMORY_MUTATION_AUDIT_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};

pub(super) struct V32DurableOp<'a> {
    pub identity: &'a MemoryMutationOperationIdentity,
    pub intent_digest: &'a str,
}

impl StorePlatform {
    pub(super) fn check_v32_durable_receipt(
        &self,
        op: &V32DurableOp<'_>,
    ) -> Result<Option<MemoryMutationReceipt>> {
        let key = op.identity.storage_key();
        let Some(raw) = self
            .engine
            .get_json_value(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?
        else {
            return Ok(None);
        };
        let receipt: MemoryMutationReceipt = decode_json_value(raw)?;
        receipt.classify_replay(op.identity, op.intent_digest)?;
        Ok(Some(receipt))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn stage_v32_durable_receipt(
        op: &V32DurableOp<'_>,
        tx_seed: &str,
        effect: MemoryMutationEffect,
        changed_count: usize,
        now_secs: u64,
        preconditions: &mut Vec<StoreJsonPrecondition>,
        mutations: &mut Vec<StoreEngineMutation>,
    ) -> Result<MemoryMutationReceipt> {
        let key = op.identity.storage_key();
        let tx_digest = hash_serializable("v32_durable_tx_v1", &(tx_seed, &key))?;
        let effect_digest =
            hash_serializable("v32_durable_effect_v1", &(tx_seed, effect, changed_count))?;
        let receipt = MemoryMutationReceipt::new(
            op.identity.clone(),
            op.intent_digest,
            effect_digest.clone(),
            tx_digest.clone(),
            effect,
            changed_count,
            now_secs.max(1),
        )?;
        let audit = MemoryMutationAuditRecord::new(
            op.identity.clone(),
            op.intent_digest,
            effect_digest,
            tx_digest,
            effect,
            changed_count,
            op.identity.actor_subject_id(),
            now_secs.max(1),
        )?;
        preconditions.push(StoreJsonPrecondition::Absent {
            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
            key: key.clone(),
        });
        preconditions.push(StoreJsonPrecondition::Absent {
            namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
            key: key.clone(),
        });
        mutations.push(StoreEngineMutation::PutJson {
            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
            key: key.clone(),
            value: to_json_value(&receipt)?,
        });
        mutations.push(StoreEngineMutation::PutJson {
            namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
            key,
            value: to_json_value(&audit)?,
        });
        Ok(receipt)
    }

    pub(super) fn commit_v32_noop_durable_receipt(
        &self,
        op: &V32DurableOp<'_>,
        tx_seed: &str,
        now_secs: u64,
    ) -> Result<MemoryMutationReceipt> {
        let mut preconditions = Vec::new();
        let mut mutations = Vec::new();
        let receipt = Self::stage_v32_durable_receipt(
            op,
            tx_seed,
            MemoryMutationEffect::Noop,
            0,
            now_secs,
            &mut preconditions,
            &mut mutations,
        )?;
        let tx = StoreTransactionRequest::new(
            format!("v32-noop-receipt:{}", op.identity.storage_key()),
            preconditions,
            mutations,
            None,
        );
        let admission = self.current_store_transaction_admission()?;
        self.engine.commit_transaction_admitted(&tx, &admission)?;
        Ok(receipt)
    }

    pub fn v32_create_conversation_durable(
        &self,
        subject_id: &str,
        intent: &CreateConversationIntent,
        caller: &bm_core::memory::PrivateFactScope,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<V32DurableMutationExecution<ConversationMeta>> {
        let (report, receipt, replayed) = self.v32_create_conversation_inner(
            subject_id,
            intent,
            Some(caller),
            Some(V32DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok(V32DurableMutationExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    pub fn v32_update_conversation_meta_durable(
        &self,
        subject_id: &str,
        intent: &UpdateConversationMetaIntent,
        caller: &bm_core::memory::PrivateFactScope,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<V32DurableMutationExecution<ConversationMeta>> {
        let (report, receipt, replayed) = self.v32_update_conversation_meta_inner(
            subject_id,
            intent,
            Some(caller),
            Some(V32DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok(V32DurableMutationExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    #[cfg_attr(not(feature = "nonproduction-replay-harness"), allow(dead_code))]
    pub fn v32_begin_turn_durable(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<V32DurableMutationExecution<V32BeginTurnReport>> {
        self.v32_begin_turn_durable_with_scope(
            subject_id,
            intent,
            budget,
            None,
            None,
            identity,
            intent_digest,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn v32_begin_turn_durable_with_scope(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
        source_scope: Option<Box<bm_core::memory::PrivateFactScope>>,
        learning_ceiling: Option<bm_core::memory::authorization::LearningControls>,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<V32DurableMutationExecution<V32BeginTurnReport>> {
        let (report, receipt, replayed) = self.v32_begin_turn_inner(
            subject_id,
            intent,
            budget,
            source_scope,
            learning_ceiling,
            Some(V32DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok(V32DurableMutationExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    pub fn v32_append_turn_items_durable(
        &self,
        subject_id: &str,
        intent: &AppendTurnItemsIntent,
        budget: &TranscriptGovernanceBudget,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<V32DurableMutationExecution<V32AppendTurnItemsReport>> {
        let (report, receipt, replayed) = self.v32_append_turn_items_inner(
            subject_id,
            intent,
            budget,
            Some(V32DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok(V32DurableMutationExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    #[cfg_attr(not(feature = "nonproduction-replay-harness"), allow(dead_code))]
    pub fn v32_finish_turn_durable(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<V32DurableMutationExecution<V32FinishTurnReport>> {
        self.v32_finish_turn_durable_with_chat_id(
            subject_id,
            intent,
            budget,
            identity,
            intent_digest,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn v32_finish_turn_durable_with_chat_id(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
        fallback_chat_id: Option<&str>,
        admit_learning: Option<super::finish::V32LearningAdmitter<'_>>,
    ) -> Result<V32DurableMutationExecution<V32FinishTurnReport>> {
        let (report, receipt, replayed) = self.v32_finish_turn_inner(
            subject_id,
            intent,
            budget,
            Some(V32DurableOp {
                identity,
                intent_digest,
            }),
            fallback_chat_id,
            admit_learning,
        )?;
        Ok(V32DurableMutationExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }
}
