//! Unified turn settlement (`finish_turn`, `finalize_unified_turn_atomic`, and canonical
//! `append_transcript_intake_atomic`) over `MemoryStorage`.

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::authorization::LearningControls;
use bm_core::memory::{
    admit_turn_items_batch, settle_turn_header, ActorAttribution, BeginTurnIntent,
    ConversationLifecycleState, ConversationMeta, FinishTurnIntent, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationReceipt, PostTurnLearningEvidenceV3,
    PostTurnLearningInputV3, PrivateFactScope, StaleOpenTurnPolicy, TranscriptItemInput,
    TranscriptItemRecord, TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnHeader,
    TurnExecutionObservation, TurnPhase, TurnTerminalStatus,
};
use bm_core::{Error, Result};

use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::keyring_and_pages::{
    load_conversation_recall_manifest_in_snapshot, load_turn_items_in_snapshot,
};
use super::settlement::{
    append_planned_index_updates, merge_preconditions, plan_v33_settled_closure_in_snapshot,
    stage_superseded_v32_turn_in_snapshot, SettledTurnClosureInput,
};
use super::write_turn::{
    authorize_begin_target_in_snapshot, build_idempotency_spec, check_durable_receipt_in_snapshot,
    DurableOp,
};
use super::{
    count_batch_changes, decode_json_value, to_json_value, TranscriptBatchCommitReport,
    TranscriptDurableExecution, TranscriptFinishTurnReport, TranscriptStore, OPS_STAGE,
};

/// Callback invoked under the write serialization lock to admit `PostTurnLearningEvidenceV3`,
/// extra OCC preconditions, and optional `ProceduralIntakeProof` for Producer-authority intakes.
pub(crate) type TranscriptLearningAdmitter<'a> = &'a mut dyn FnMut(
    &TranscriptTurnHeader,
    &[TranscriptItemRecord],
) -> Result<
    Option<(
        PostTurnLearningEvidenceV3,
        Vec<Precondition>,
        Option<crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
    )>,
>;

/// Optional hook for staging perception episode mutations + preconditions during canonical turn append.
pub(crate) type PerceptionIntakeHook<'a> =
    &'a mut dyn FnMut(
        &dyn StorageSnapshot,
        &bm_core::memory::TranscriptTurnRecord,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)>;

pub(super) fn bind_selection_receipt_to_header(
    header: &mut TranscriptTurnHeader,
    intent: &FinishTurnIntent,
) -> Result<()> {
    if let Some(receipt_id) = intent.selection_receipt_id.as_deref() {
        if receipt_id.trim().is_empty()
            || receipt_id.len() > 256
            || receipt_id.trim() != receipt_id
            || receipt_id.chars().any(char::is_control)
        {
            return Err(Error::config_code(
                OPS_STAGE,
                "invalid_selection_receipt_id",
            ));
        }
        if let Some(input) = intent.learning_input.as_deref() {
            if let Some(ev_receipt) = input.selection_receipt.as_ref() {
                if ev_receipt.selection_digest != receipt_id {
                    return Err(Error::conflict(
                        OPS_STAGE,
                        "selection_receipt_id_differs_from_learning_input",
                    ));
                }
            }
        }
        header.selection_receipt_id = Some(receipt_id.to_string());
    } else if let Some(input) = intent.learning_input.as_deref() {
        if let Some(ev_receipt) = input.selection_receipt.as_ref() {
            header.selection_receipt_id = Some(ev_receipt.selection_digest.clone());
        }
    }
    Ok(())
}

pub(super) fn apply_session_chat_id(header: &mut TranscriptTurnHeader, fallback: Option<&str>) {
    if let Some(chat_id) = fallback.filter(|s| !s.trim().is_empty()) {
        if let Some(summary) = header.settled_summary.as_mut() {
            if summary.session_chat_id.is_none() {
                summary.session_chat_id = Some(chat_id.to_string());
            }
        }
    }
}

pub(super) fn admit_learning_under_lock(
    header: &mut TranscriptTurnHeader,
    all_items: &[TranscriptItemRecord],
    has_learning_input: bool,
    admit: Option<TranscriptLearningAdmitter<'_>>,
) -> Result<(
    Vec<Precondition>,
    Option<crate::runtime::procedural_store::selection::ProceduralIntakeProof>,
)> {
    if !has_learning_input {
        return Ok((Vec::new(), None));
    }
    let Some(admit_fn) = admit else {
        return Err(Error::config_code(
            OPS_STAGE,
            "learning_input_requires_sdk_runtime_admission",
        ));
    };
    if let Some((evidence, extra_pre, proof)) = admit_fn(header, all_items)? {
        if let Some(ev_receipt) = evidence.selection_receipt.as_ref() {
            header.selection_receipt_id = Some(ev_receipt.selection_digest.clone());
        }
        header.learning_evidence = Some(Box::new(evidence));
        return Ok((extra_pre, proof));
    }
    Ok((Vec::new(), None))
}

impl TranscriptStore {
    pub(crate) fn finish_turn_with_chat_id(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
        fallback_chat_id: Option<&str>,
        admit_learning: Option<TranscriptLearningAdmitter<'_>>,
    ) -> Result<TranscriptFinishTurnReport> {
        let (report, _, _) = self.finish_turn_inner(
            subject_id,
            intent,
            budget,
            None,
            fallback_chat_id,
            admit_learning,
        )?;
        Ok(report.expect("non-replayed finish_turn"))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish_turn_durable_with_chat_id(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
        fallback_chat_id: Option<&str>,
        admit_learning: Option<TranscriptLearningAdmitter<'_>>,
    ) -> Result<TranscriptDurableExecution<TranscriptFinishTurnReport>> {
        let (report, receipt, replayed) = self.finish_turn_inner(
            subject_id,
            intent,
            budget,
            Some(DurableOp {
                identity,
                intent_digest,
            }),
            fallback_chat_id,
            admit_learning,
        )?;
        Ok(TranscriptDurableExecution {
            report,
            receipt: receipt.expect("durable receipt"),
            replayed,
        })
    }

    fn finish_turn_inner(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
        durable: Option<DurableOp<'_>>,
        fallback_chat_id: Option<&str>,
        mut admit_learning: Option<TranscriptLearningAdmitter<'_>>,
    ) -> Result<(
        Option<TranscriptFinishTurnReport>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_write()?;
        let now_secs = intent.now_secs.max(1);
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&intent.key, subject_id, &intent.turn_id);

        enum FinishPlan {
            Replayed(MemoryMutationReceipt),
            Commit {
                batch: WriteBatch,
                report: TranscriptFinishTurnReport,
                staged_receipt: Option<MemoryMutationReceipt>,
            },
        }

        let plan = self.storage().with_snapshot(|snap| {
            if let Some(op) = &durable {
                if let Some(receipt) = check_durable_receipt_in_snapshot(snap, op)? {
                    return Ok(FinishPlan::Replayed(receipt));
                }
            }
            let raw_meta = snap
                .get_json(CONVERSATION_META_NAMESPACE, &meta_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "conversation_meta_not_found"))?;
            let mut meta: ConversationMeta = decode_json_value(raw_meta.clone())?;
            let raw_header = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
            let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;

            bind_selection_receipt_to_header(&mut header, intent)?;
            let existing_items = load_turn_items_in_snapshot(snap, subject_id, &header)?;
            let actor = header.actor.clone();
            let synthetic_orphans = settle_turn_header(
                &mut header,
                &existing_items,
                intent.terminal_status,
                now_secs,
                &actor,
            )?;
            if let Some(obs) = &intent.execution_observation {
                header.execution_observation = Some(obs.clone());
            }
            let mut all_items = existing_items;
            all_items.extend(synthetic_orphans.iter().cloned());

            let chat_id = meta
                .external_thread_id
                .as_deref()
                .filter(|_| meta.source_scope == header.source_scope)
                .or(fallback_chat_id);
            apply_session_chat_id(&mut header, chat_id);

            let (intake_pre, intake_proof) = admit_learning_under_lock(
                &mut header,
                &all_items,
                intent.learning_input.is_some(),
                admit_learning.take(),
            )?;
            header.validate_header()?;

            let mut preconditions = vec![
                Precondition::JsonExact {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key.clone(),
                    expected: raw_meta,
                },
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                    expected: raw_header,
                },
            ];
            let mut mutations = Vec::new();
            let superseded_bundle = stage_superseded_v32_turn_in_snapshot(
                snap,
                subject_id,
                &header,
                now_secs,
                &mut preconditions,
                &mut mutations,
            )?;
            let vis_pre = super::write_intake::validate_header_external_visual_inventory_in_snapshot(
                snap, &header, &mutations,
            )?;
            merge_preconditions(&mut preconditions, vis_pre)?;
            let pfi_pre = super::write_intake::validate_settled_turn_intake_in_snapshot(
                snap,
                &turn_key,
                &header,
                intake_proof.as_ref(),
            )?;
            merge_preconditions(&mut preconditions, pfi_pre)?;
            let settlement = plan_v33_settled_closure_in_snapshot(
                snap,
                subject_id,
                &intent.key,
                &mut [SettledTurnClosureInput {
                    header: &mut header,
                    items: &all_items,
                    staged_blobs: &[],
                }],
                budget,
                superseded_bundle
                    .as_ref()
                    .map(|(h, items)| (h, items.as_slice())),
            )?;

            for orphan in &synthetic_orphans {
                mutations.push(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: orphan.storage_key(),
                    value: to_json_value(orphan)?,
                });
            }
            if meta.active_turn_id.as_deref() == Some(header.turn_id.as_str()) {
                meta.active_turn_id = None;
            }
            if header.execution_observation.is_some() {
                meta.last_execution_observation_turn_id = Some(header.turn_id.clone());
            }
            meta.last_settled_turn_seq = meta.last_settled_turn_seq.max(header.turn_seq);
            meta.last_item_seq = meta.last_item_seq.max(header.last_item_seq);
            meta.revision = meta.revision.saturating_add(1);
            meta.updated_at = meta.updated_at.max(now_secs);
            meta.validate()?;

            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key,
                value: to_json_value(&header)?,
            });
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key,
                value: to_json_value(&meta)?,
            });
            mutations.extend(settlement.owner_mutations);
            merge_preconditions(&mut preconditions, settlement.extra_preconditions)?;
            merge_preconditions(&mut preconditions, intake_pre)?;
            append_planned_index_updates(
                &mut preconditions,
                &mut mutations,
                settlement.index_plans,
            )?;

            let tx_seed = format!(
                "v32-finish-turn:{}:{}",
                intent.key.conversation_id, intent.turn_id
            );
            let mut batch = WriteBatch::new(tx_seed.clone());
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                snap,
                &intent.key.memory_space_id,
                subject_id,
                &mut batch,
            )?;
            let mut staged_receipt = None;
            if let Some(op) = &durable {
                let spec = build_idempotency_spec(
                    op,
                    &tx_seed,
                    MemoryMutationEffect::Changed,
                    batch.mutations.len(),
                    now_secs,
                )?;
                staged_receipt = Some(spec.receipt.clone());
                batch = batch.with_idempotency(spec);
            }
            super::append_transcript_write_events(snap, &intent.key, subject_id, "conversation_transcript_finish", now_secs, &mut batch)?;
            let permits_post_turn_learning = header.permits_post_turn_learning();
            let report = TranscriptFinishTurnReport {
                meta: meta.for_turn_report(&header),
                header,
                synthetic_orphan_items: synthetic_orphans,
                permits_post_turn_learning,
                mutation_report: TranscriptBatchCommitReport::empty(),
            };
            Ok(FinishPlan::Commit {
                batch,
                report,
                staged_receipt,
            })
        })?;

        match plan {
            FinishPlan::Replayed(receipt) => Ok((None, Some(receipt), true)),
            FinishPlan::Commit {
                batch,
                mut report,
                staged_receipt,
            } => {
                let mut_count = batch.mutations.len();
                let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
                let commit_rep = self.storage().commit(batch)?;
                let receipt = commit_rep.replayed_receipt.clone().or(staged_receipt);
                report.mutation_report = TranscriptBatchCommitReport::from_commit(
                    commit_rep, mut_count, ev, json, blobs, ev_ids,
                );
                Ok((Some(report), receipt, false))
            }
        }
    }

    /// Single-transaction atomic begin + chunked follow-up items + settle + optional auto-interrupt
    /// + supersession + v33 settlement closure.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finalize_unified_turn_atomic(
        &self,
        subject_id: &str,
        begin: &BeginTurnIntent,
        follow_up_items: &[TranscriptItemInput],
        terminal_status: TurnTerminalStatus,
        execution_observation: Option<Box<TurnExecutionObservation>>,
        learning_input: Option<Box<PostTurnLearningInputV3>>,
        selection_receipt_id: Option<String>,
        source_scope: Option<Box<PrivateFactScope>>,
        learning_ceiling: Option<LearningControls>,
        fallback_chat_id: Option<&str>,
        budget: &TranscriptGovernanceBudget,
        now_secs: u64,
        mut admit_learning: Option<TranscriptLearningAdmitter<'_>>,
    ) -> Result<(TranscriptFinishTurnReport, Option<(String, bool)>)> {
        begin.validate()?;
        let _guard = self.lock_write()?;
        let now_secs = now_secs.max(begin.now_secs).max(1);
        let meta_key = ConversationMeta::storage_key_for(&begin.key, subject_id);
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&begin.key, subject_id, &begin.turn_id);

        let (batch, mut report, auto_interrupted) = self.storage().with_snapshot(|snap| {
            authorize_begin_target_in_snapshot(snap, subject_id, begin, source_scope.as_deref())?;
            let raw_meta = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)?;
            let (_, manifest_head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, &begin.key, subject_id)?;
            let manifest_last_seq = manifest_head.as_ref().map_or(0, |h| h.last_sequence);

            let mut meta = match &raw_meta {
                Some(raw) => decode_json_value::<ConversationMeta>(raw.clone())?,
                None => ConversationMeta {
                    source_scope: source_scope.clone(),
                    key: begin.key.clone(),
                    mounted_subject_id: subject_id.to_string(),
                    title: None,
                    external_thread_id: None,
                    lifecycle: ConversationLifecycleState::Active,
                    active_turn_id: None,
                    last_execution_observation_turn_id: None,
                    last_turn_seq: manifest_last_seq,
                    last_settled_turn_seq: manifest_last_seq,
                    last_item_seq: 0,
                    revision: 0,
                    created_at: now_secs,
                    updated_at: now_secs,
                },
            };
            meta.check_turn_owner(source_scope.as_deref())?;
            if snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .is_some()
            {
                return Err(Error::conflict(
                    OPS_STAGE,
                    "turn_id_already_exists_in_finalize_unified_turn",
                ));
            }
            let mut preconditions = vec![
                match raw_meta {
                    Some(expected) => Precondition::JsonExact {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key.clone(),
                        expected,
                    },
                    None => Precondition::JsonAbsent {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key.clone(),
                    },
                },
                Precondition::JsonAbsent {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                },
            ];

            let mut mutations = Vec::new();
            let mut stale_settled: Option<(
                TranscriptTurnHeader,
                Vec<TranscriptItemRecord>,
                String,
            )> = None;
            if let Some(stale_turn_id) = meta.active_turn_id.clone() {
                match begin.stale_open_turn_policy {
                    StaleOpenTurnPolicy::Reject => {
                        return Err(Error::conflict(
                            OPS_STAGE,
                            "conversation_has_active_open_turn",
                        ));
                    }
                    StaleOpenTurnPolicy::AutoInterrupt => {
                        let stale_key = TranscriptTurnHeader::storage_key_for(
                            &begin.key,
                            subject_id,
                            &stale_turn_id,
                        );
                        let raw_stale = snap
                            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &stale_key)?
                            .ok_or_else(|| {
                                Error::config_code(OPS_STAGE, "missing_active_open_turn")
                            })?;
                        let mut stale_header: TranscriptTurnHeader =
                            decode_json_value(raw_stale.clone())?;
                        if stale_header.source_scope != source_scope {
                            return Err(Error::not_found(OPS_STAGE, "turn not found"));
                        }
                        merge_preconditions(
                            &mut preconditions,
                            [Precondition::JsonExact {
                                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                                key: stale_key.clone(),
                                expected: raw_stale,
                            }],
                        )?;
                        let stale_items =
                            load_turn_items_in_snapshot(snap, subject_id, &stale_header)?;
                        let stale_actor = stale_header.actor.clone();
                        let stale_orphans = settle_turn_header(
                            &mut stale_header,
                            &stale_items,
                            TurnTerminalStatus::InterruptedByCrash,
                            now_secs,
                            &stale_actor,
                        )?;
                        for orphan in &stale_orphans {
                            mutations.push(Mutation::PutJson {
                                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                                key: orphan.storage_key(),
                                value: to_json_value(orphan)?,
                            });
                        }
                        let mut all_stale_items = stale_items;
                        all_stale_items.extend(stale_orphans);
                        meta.last_settled_turn_seq =
                            meta.last_settled_turn_seq.max(stale_header.turn_seq);
                        meta.last_item_seq = meta.last_item_seq.max(stale_header.last_item_seq);
                        meta.active_turn_id = None;
                        stale_settled = Some((stale_header, all_stale_items, stale_key));
                    }
                }
            }

            let turn_seq = meta.last_turn_seq.max(manifest_last_seq).saturating_add(1);
            let actor = begin
                .actor
                .clone()
                .unwrap_or_else(|| ActorAttribution::for_subject(subject_id));
            let mut header = TranscriptTurnHeader {
                key: begin.key.clone(),
                mounted_subject_id: subject_id.to_string(),
                turn_id: begin.turn_id.clone(),
                turn_seq,
                first_item_seq: 0,
                last_item_seq: 0,
                item_count: 0,
                turn_phase: TurnPhase::Open,
                lifecycle_state: TranscriptLifecycleState::Active,
                redaction_state: TranscriptRedactionState::RawAvailable,
                parent_turn_id: begin.parent_turn_id.clone(),
                supersedes_turn_id: begin.supersedes_turn_id.clone(),
                open_tool_call_ids: Vec::new(),
                open_seen_tool_call_ids: Vec::new(),
                open_tool_result_digests: Vec::new(),
                actor: actor.clone(),
                source: begin.source.clone(),
                source_scope,
                mounted_relationship_id: begin.mounted_relationship_id.clone(),
                learning_ceiling: learning_ceiling.unwrap_or(LearningControls::STANDARD),
                factual_admission_revision: 1,
                canonical_turn_digest: None,
                external_content_used: false,
                external_content_manifest: None,
                perception_source_uses: Vec::new(),
                execution_observation: None,
                host_refs: begin.host_refs.clone(),
                learning_evidence: None,
                selection_receipt_id: None,
                created_at: now_secs,
                updated_at: now_secs,
                settled_at: None,
                settled_summary: None,
            };

            let mut all_items = Vec::new();
            let mut all_blobs = Vec::new();
            let mut next_seq = meta.last_item_seq.saturating_add(1);
            let admitted_initial = admit_turn_items_batch(
                &mut header,
                &begin.initial_items,
                next_seq,
                &[],
                &[],
                budget,
                now_secs,
            )?;
            next_seq = header.last_item_seq.saturating_add(1).max(next_seq);
            all_items.extend(admitted_initial.items);
            all_blobs.extend(admitted_initial.blobs);

            if !follow_up_items.is_empty() {
                let chunk_size = budget.max_items_per_append_batch.max(1);
                for chunk in follow_up_items.chunks(chunk_size) {
                    let admitted = admit_turn_items_batch(
                        &mut header,
                        chunk,
                        next_seq,
                        &[],
                        &[],
                        budget,
                        now_secs,
                    )?;
                    next_seq = header.last_item_seq.saturating_add(1).max(next_seq);
                    all_items.extend(admitted.items);
                    all_blobs.extend(admitted.blobs);
                }
            }

            let finish_intent = FinishTurnIntent {
                key: begin.key.clone(),
                turn_id: begin.turn_id.clone(),
                terminal_status,
                execution_observation,
                learning_input,
                selection_receipt_id,
                now_secs,
            };
            finish_intent.validate()?;
            bind_selection_receipt_to_header(&mut header, &finish_intent)?;
            let synthetic_orphans =
                settle_turn_header(&mut header, &all_items, terminal_status, now_secs, &actor)?;
            if let Some(obs) = &finish_intent.execution_observation {
                header.execution_observation = Some(obs.clone());
            }
            all_items.extend(synthetic_orphans.iter().cloned());

            let ext_thread = meta
                .external_thread_id
                .as_deref()
                .filter(|_| meta.source_scope == header.source_scope)
                .or(fallback_chat_id);
            apply_session_chat_id(&mut header, ext_thread);

            let (intake_pre, intake_proof) = admit_learning_under_lock(
                &mut header,
                &all_items,
                finish_intent.learning_input.is_some(),
                admit_learning.take(),
            )?;
            header.validate_header()?;

            let superseded_bundle = stage_superseded_v32_turn_in_snapshot(
                snap,
                subject_id,
                &header,
                now_secs,
                &mut preconditions,
                &mut mutations,
            )?;
            let vis_pre = super::write_intake::validate_header_external_visual_inventory_in_snapshot(
                snap, &header, &mutations,
            )?;
            merge_preconditions(&mut preconditions, vis_pre)?;
            let pfi_pre = super::write_intake::validate_settled_turn_intake_in_snapshot(
                snap,
                &turn_key,
                &header,
                intake_proof.as_ref(),
            )?;
            merge_preconditions(&mut preconditions, pfi_pre)?;
            let settlement = if let Some((ref mut stale_header, ref stale_items, ref stale_key)) =
                stale_settled
            {
                apply_session_chat_id(stale_header, ext_thread);
                let plan = plan_v33_settled_closure_in_snapshot(
                    snap,
                    subject_id,
                    &begin.key,
                    &mut [
                        SettledTurnClosureInput {
                            header: stale_header,
                            items: stale_items.as_slice(),
                            staged_blobs: &[],
                        },
                        SettledTurnClosureInput {
                            header: &mut header,
                            items: &all_items,
                            staged_blobs: &all_blobs,
                        },
                    ],
                    budget,
                    superseded_bundle
                        .as_ref()
                        .map(|(h, items)| (h, items.as_slice())),
                )?;
                mutations.push(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: stale_key.clone(),
                    value: to_json_value(&*stale_header)?,
                });
                plan
            } else {
                plan_v33_settled_closure_in_snapshot(
                    snap,
                    subject_id,
                    &begin.key,
                    &mut [SettledTurnClosureInput {
                        header: &mut header,
                        items: &all_items,
                        staged_blobs: &all_blobs,
                    }],
                    budget,
                    superseded_bundle
                        .as_ref()
                        .map(|(h, items)| (h, items.as_slice())),
                )?
            };

            for blob in &all_blobs {
                mutations.push(Mutation::PutBlob {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                    key: blob.blob_key.clone(),
                    bytes: blob.bytes.clone(),
                });
            }
            for item in &all_items {
                mutations.push(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item.storage_key(),
                    value: to_json_value(item)?,
                });
            }
            meta.last_turn_seq = meta.last_turn_seq.max(header.turn_seq);
            meta.last_settled_turn_seq = meta.last_settled_turn_seq.max(header.turn_seq);
            meta.last_item_seq = meta.last_item_seq.max(header.last_item_seq);
            if header.execution_observation.is_some() {
                meta.last_execution_observation_turn_id = Some(header.turn_id.clone());
            }
            meta.revision = meta.revision.saturating_add(1);
            meta.updated_at = meta.updated_at.max(now_secs);
            meta.validate()?;

            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key,
                value: to_json_value(&header)?,
            });
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key,
                value: to_json_value(&meta)?,
            });
            mutations.extend(settlement.owner_mutations);
            merge_preconditions(&mut preconditions, settlement.extra_preconditions)?;
            merge_preconditions(&mut preconditions, intake_pre)?;
            append_planned_index_updates(
                &mut preconditions,
                &mut mutations,
                settlement.index_plans,
            )?;

            let mut batch = WriteBatch::new(format!(
                "v32-finalize-turn:{}:{}",
                begin.key.conversation_id, begin.turn_id
            ));
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                snap,
                &begin.key.memory_space_id,
                subject_id,
                &mut batch,
            )?;
            super::append_transcript_write_events(snap, &begin.key, subject_id, "conversation_transcript_finalize", now_secs, &mut batch)?;
            let auto_interrupted = stale_settled
                .as_ref()
                .map(|(h, _, _)| (h.turn_id.clone(), h.perception_source_uses.is_empty()));
            let permits_post_turn_learning = header.permits_post_turn_learning();
            let report = TranscriptFinishTurnReport {
                meta: meta.for_turn_report(&header),
                header,
                synthetic_orphan_items: synthetic_orphans,
                permits_post_turn_learning,
                mutation_report: TranscriptBatchCommitReport::empty(),
            };
            Ok((batch, report, auto_interrupted))
        })?;

        let mut_count = batch.mutations.len();
        let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
        let commit_rep = self.storage().commit(batch)?;
        report.mutation_report = TranscriptBatchCommitReport::from_commit(
            commit_rep, mut_count, ev, json, blobs, ev_ids,
        );
        Ok((report, auto_interrupted))
    }
}
