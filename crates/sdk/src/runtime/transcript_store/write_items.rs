//! Streaming turn-item append (`append_turn_items` & dual-receipt `append_turn_items_durable`).

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    admit_turn_items_batch, AppendTurnItemsIntent, ConversationMeta, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryMutationReceipt,
    TranscriptItemPayload, TranscriptRedactionState, TranscriptTurnHeader,
    MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::write_turn::{build_idempotency_spec, check_durable_receipt_in_snapshot, DurableOp};
use super::{
    count_batch_changes, decode_json_value, to_json_value, TranscriptAppendTurnItemsReport,
    TranscriptBatchCommitReport, TranscriptDurableExecution, TranscriptStore, OPS_STAGE,
};

impl TranscriptStore {
    pub(crate) fn append_turn_items(
        &self,
        subject_id: &str,
        intent: &AppendTurnItemsIntent,
        budget: &TranscriptGovernanceBudget,
    ) -> Result<TranscriptAppendTurnItemsReport> {
        let (report, _, _) = self.append_turn_items_inner(subject_id, intent, budget, None)?;
        Ok(report.expect("non-replayed append_turn_items"))
    }

    pub(crate) fn append_turn_items_durable(
        &self,
        subject_id: &str,
        intent: &AppendTurnItemsIntent,
        budget: &TranscriptGovernanceBudget,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<TranscriptDurableExecution<TranscriptAppendTurnItemsReport>> {
        let (report, receipt, replayed) = self.append_turn_items_inner(
            subject_id,
            intent,
            budget,
            Some(DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok(TranscriptDurableExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    fn append_turn_items_inner(
        &self,
        subject_id: &str,
        intent: &AppendTurnItemsIntent,
        budget: &TranscriptGovernanceBudget,
        durable: Option<DurableOp<'_>>,
    ) -> Result<(
        Option<TranscriptAppendTurnItemsReport>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_write()?;
        let now_secs = intent.now_secs.max(1);
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&intent.key, subject_id, &intent.turn_id);

        enum AppendPlan {
            Replayed(MemoryMutationReceipt),
            InnerAlreadyApplied(TranscriptTurnHeader),
            Commit {
                batch: WriteBatch,
                report: TranscriptAppendTurnItemsReport,
                staged_receipt: Option<MemoryMutationReceipt>,
            },
        }

        let plan = self.storage().with_snapshot(|snap| {
            if let Some(op) = &durable {
                if let Some(receipt) = check_durable_receipt_in_snapshot(snap, op)? {
                    return Ok(AppendPlan::Replayed(receipt));
                }
            }
            let raw_header = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
            let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
            let (op_key, body_hash) = intent.append_commitment(header.source_scope.as_deref())?;
            let actor = header
                .source_scope
                .as_deref()
                .map_or(subject_id, |s| s.actor().subject_id.as_str())
                .to_owned();
            let op_identity = match header.source_scope.as_deref() {
                Some(scope) => MemoryMutationOperationIdentity::for_subjects(
                    format!("append:{op_key}"),
                    scope.mounted(),
                    scope.actor(),
                    MemoryMutationOperationKind::Write,
                )?,
                None => MemoryMutationOperationIdentity::new(
                    format!("append:{op_key}"),
                    &intent.key.memory_space_id,
                    subject_id,
                    &actor,
                    MemoryMutationOperationKind::Write,
                )?,
            };
            let inner_receipt_key = op_identity.storage_key();
            let inner_intent_digest = format!("sha256:{body_hash}");
            let inner_op = DurableOp {
                identity: &op_identity,
                intent_digest: &inner_intent_digest,
            };
            if check_durable_receipt_in_snapshot(snap, &inner_op)?.is_some() {
                if header.redaction_state != TranscriptRedactionState::RawAvailable {
                    return Err(Error::not_found(OPS_STAGE, "turn not found"));
                }
                return Ok(AppendPlan::InnerAlreadyApplied(header));
            }

            let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
            let raw_meta = snap
                .get_json(CONVERSATION_META_NAMESPACE, &meta_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "conversation_meta_not_found"))?;
            let mut meta: ConversationMeta = decode_json_value(raw_meta.clone())?;
            if !header.turn_phase.is_open() {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "cannot_append_items_to_settled_turn",
                ));
            }
            let next_item_seq = meta.last_item_seq.saturating_add(1);
            let admitted = admit_turn_items_batch(
                &mut header,
                &intent.items,
                next_item_seq,
                &[],
                &[],
                budget,
                now_secs,
            )?;
            if !intent.perception_source_uses.is_empty() {
                let anchor_seq = admitted
                    .items
                    .iter()
                    .find(|item| matches!(item.payload, TranscriptItemPayload::AssistantMessage(_)))
                    .or_else(|| admitted.items.first())
                    .map(|item| item.item_seq)
                    .unwrap_or_else(|| header.last_item_seq.max(next_item_seq));
                for usage in &intent.perception_source_uses {
                    let mut anchored = usage.clone();
                    if anchored.first_affected_item_seq == 0 {
                        anchored.first_affected_item_seq = anchor_seq;
                    }
                    if !header.perception_source_uses.iter().any(|existing| {
                        existing.source == anchored.source && existing.delivery == anchored.delivery
                    }) {
                        header.perception_source_uses.push(anchored);
                    }
                }
                header.external_content_used = true;
            }
            if let Some(manifest) = &intent.external_content_manifest {
                header.external_content_manifest = Some(manifest.clone());
                header.external_content_used = true;
            }
            header.validate_header()?;

            meta.last_item_seq = meta.last_item_seq.max(header.last_item_seq);
            meta.revision = meta.revision.saturating_add(1);
            meta.updated_at = meta.updated_at.max(now_secs);
            meta.validate()?;

            let tx_id = format!("sha256:{op_key}");
            let inner_receipt = MemoryMutationReceipt::new(
                op_identity,
                inner_intent_digest.clone(),
                inner_intent_digest,
                tx_id.clone(),
                if admitted.items.is_empty() {
                    MemoryMutationEffect::Noop
                } else {
                    MemoryMutationEffect::Changed
                },
                admitted.items.len(),
                now_secs,
            )?;
            inner_receipt.validate_contract()?;
            inner_receipt.business_result_digest()?;

            let mut mutations = Vec::new();
            for blob in &admitted.blobs {
                mutations.push(Mutation::PutBlob {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                    key: blob.blob_key.clone(),
                    bytes: blob.bytes.clone(),
                });
            }
            for item in &admitted.items {
                mutations.push(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item.storage_key(),
                    value: to_json_value(item)?,
                });
            }
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key.clone(),
                value: to_json_value(&header)?,
            });
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                value: to_json_value(&meta)?,
            });
            // Dual-receipt: stage inner `append:{op_key}` receipt via Precondition+Mutation,
            // and place optional outer caller receipt in `batch.idempotency`.
            mutations.push(Mutation::PutJson {
                namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                key: inner_receipt_key.clone(),
                value: to_json_value(&inner_receipt)?,
            });
            let preconditions = vec![
                Precondition::JsonExact {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key,
                    expected: raw_meta,
                },
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key,
                    expected: raw_header,
                },
                Precondition::JsonAbsent {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: inner_receipt_key,
                },
            ];
            let mut batch = WriteBatch::new(tx_id.clone());
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            let mut staged_receipt = None;
            if let Some(op) = &durable {
                let spec = build_idempotency_spec(
                    op,
                    &tx_id,
                    MemoryMutationEffect::Changed,
                    batch.mutations.len(),
                    now_secs,
                )?;
                staged_receipt = Some(spec.receipt.clone());
                batch = batch.with_idempotency(spec);
            }
            super::append_transcript_write_events(
                snap,
                &intent.key,
                subject_id,
                "transcript.append_items",
                now_secs,
                &mut batch,
            )?;
            let report = TranscriptAppendTurnItemsReport {
                header,
                items: admitted.items,
                skipped_duplicate_tool_results: admitted.skipped_duplicate_tool_results,
                already_applied: false,
                mutation_report: None,
            };
            Ok(AppendPlan::Commit {
                batch,
                report,
                staged_receipt,
            })
        })?;

        match plan {
            AppendPlan::Replayed(receipt) => Ok((None, Some(receipt), true)),
            AppendPlan::InnerAlreadyApplied(header) => {
                let durable_receipt = match &durable {
                    Some(op) => Some(self.commit_noop_durable_receipt(
                        op,
                        &format!("v32-append-noop:{}:{}", intent.turn_id, intent.append_op_id),
                        now_secs,
                    )?),
                    None => None,
                };
                Ok((
                    Some(TranscriptAppendTurnItemsReport {
                        header,
                        items: Vec::new(),
                        skipped_duplicate_tool_results: 0,
                        already_applied: true,
                        mutation_report: None,
                    }),
                    durable_receipt,
                    false,
                ))
            }
            AppendPlan::Commit {
                batch,
                mut report,
                staged_receipt,
            } => {
                let mut_count = batch.mutations.len();
                let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
                let commit_rep = self.storage().commit(batch)?;
                let receipt = commit_rep.replayed_receipt.clone().or(staged_receipt);
                report.mutation_report = Some(TranscriptBatchCommitReport::from_commit(
                    commit_rep, mut_count, ev, json, blobs, ev_ids,
                ));
                Ok((Some(report), receipt, false))
            }
        }
    }
}
