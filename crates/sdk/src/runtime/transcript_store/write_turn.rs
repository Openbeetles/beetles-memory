//! Unified transcript write operations: conversation CRUD, turn begin, item append,
//! gateway response mapping, aliases, attrs, and derived memory refs.

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::authorization::LearningControls;
use bm_core::memory::{
    admit_turn_items_batch, settle_turn_header, ActorAttribution, BeginTurnIntent,
    ConversationLifecycleState, ConversationMeta, MemoryMutationEffect,
    MemoryMutationOperationIdentity, MemoryMutationReceipt, PrivateFactScope, StaleOpenTurnPolicy,
    TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnHeader, TurnPhase,
    TurnTerminalStatus, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};

use crate::storage::backend::{evaluate_existing_idempotency, StorageSnapshot};
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::types::{IdempotencySpec, Mutation, Precondition, WriteBatch};

use super::keyring_and_pages::{
    load_catalog_head_exact_in_snapshot, load_conversation_recall_manifest_in_snapshot,
    load_turn_items_in_snapshot,
};
use super::keys::hash_serializable;
use super::settlement::{
    append_planned_index_updates, merge_preconditions, plan_v33_settled_closure_in_snapshot,
    SettledTurnClosureInput,
};
use super::{
    count_batch_changes, decode_json_value, to_json_value, TranscriptBatchCommitReport,
    TranscriptBeginTurnReport, TranscriptDurableExecution, TranscriptStore, OPS_STAGE,
};

pub(crate) struct DurableOp<'a> {
    pub identity: &'a MemoryMutationOperationIdentity,
    pub intent_digest: &'a str,
}

pub(crate) fn build_idempotency_spec(
    op: &DurableOp<'_>,
    tx_seed: &str,
    effect: MemoryMutationEffect,
    changed_count: usize,
    now_secs: u64,
) -> Result<IdempotencySpec> {
    let key = op.identity.storage_key();
    let tx_digest = hash_serializable("v32_durable_tx_v1", &(tx_seed, &key))?;
    let effect_digest =
        hash_serializable("v32_durable_effect_v1", &(tx_seed, effect, changed_count))?;
    let receipt = MemoryMutationReceipt::new(
        op.identity.clone(),
        op.intent_digest,
        effect_digest,
        tx_digest,
        effect,
        changed_count,
        now_secs.max(1),
    )?;
    receipt.validate_contract()?;
    receipt.business_result_digest()?;
    Ok(IdempotencySpec {
        receipt_storage_key: key,
        intent_digest: op.intent_digest.to_string(),
        receipt,
        quota: None,
        max_receipts: None,
    })
}

pub(crate) fn check_durable_receipt_in_snapshot(
    snap: &dyn StorageSnapshot,
    op: &DurableOp<'_>,
) -> Result<Option<MemoryMutationReceipt>> {
    let key = op.identity.storage_key();
    let existing = snap.get_json(MEMORY_MUTATION_RECEIPT_NAMESPACE, &key)?;
    let probe = build_idempotency_spec(op, "probe", MemoryMutationEffect::Noop, 0, 1)?;
    evaluate_existing_idempotency(existing.as_ref(), &probe)
}

pub(crate) fn authorize_begin_target_in_snapshot(
    snap: &dyn StorageSnapshot,
    subject_id: &str,
    intent: &BeginTurnIntent,
    scope: Option<&PrivateFactScope>,
) -> Result<()> {
    let Some(scope) = scope else { return Ok(()) };
    if let Some(catalog) = load_catalog_head_exact_in_snapshot(snap, &intent.key, subject_id)? {
        if !catalog
            .source_scope
            .as_deref()
            .is_some_and(|owner| owner.same_account(scope))
        {
            return Err(Error::conflict(OPS_STAGE, "conversation_owner_mismatch"));
        }
    }
    Ok(())
}

pub(crate) fn check_metadata_access_in_snapshot(
    snap: &dyn StorageSnapshot,
    meta: &ConversationMeta,
    caller: Option<&PrivateFactScope>,
) -> Result<()> {
    let Some(caller) = caller else {
        return meta.check_turn_owner(None);
    };
    if !meta.permits_metadata(caller) {
        return Err(Error::not_found(OPS_STAGE, "conversation not found"));
    }
    if meta.last_settled_turn_seq > 0 {
        let head =
            load_catalog_head_exact_in_snapshot(snap, &meta.key, &caller.mounted().subject_id)?;
        if !head
            .as_ref()
            .is_some_and(|head| head.exclusively_owned_by(caller))
        {
            return Err(Error::not_found(
                "conversation_transcript",
                "conversation not found",
            ));
        }
    }
    if let Some(active) = &meta.active_turn_id {
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&meta.key, &meta.mounted_subject_id, active);
        let raw = snap
            .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
        let header: TranscriptTurnHeader = decode_json_value(raw)?;
        if !caller.permits_turn_header(&header) {
            return Err(Error::not_found(OPS_STAGE, "conversation not found"));
        }
    }
    Ok(())
}

impl TranscriptStore {
    pub(super) fn commit_noop_durable_receipt(
        &self,
        op: &DurableOp<'_>,
        tx_seed: &str,
        now_secs: u64,
    ) -> Result<MemoryMutationReceipt> {
        let spec = build_idempotency_spec(op, tx_seed, MemoryMutationEffect::Noop, 0, now_secs)?;
        let expected = spec.receipt.clone();
        let batch = WriteBatch::new(format!("v32-noop-receipt:{}", op.identity.storage_key()))
            .with_idempotency(spec);
        let report = self.storage().commit(batch)?;
        Ok(report.replayed_receipt.unwrap_or(expected))
    }

    pub(crate) fn begin_turn_with_scope(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
        source_scope: Option<Box<PrivateFactScope>>,
        learning_ceiling: Option<LearningControls>,
    ) -> Result<(TranscriptBeginTurnReport, Option<bool>)> {
        let (report, _, _, stale_flag) = self.begin_turn_inner(
            subject_id,
            intent,
            budget,
            source_scope,
            learning_ceiling,
            None,
        )?;
        Ok((report.expect("non-replayed begin_turn"), stale_flag))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_turn_durable_with_scope(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
        source_scope: Option<Box<PrivateFactScope>>,
        learning_ceiling: Option<LearningControls>,
        identity: &MemoryMutationOperationIdentity,
        intent_digest: &str,
    ) -> Result<(
        TranscriptDurableExecution<TranscriptBeginTurnReport>,
        Option<bool>,
    )> {
        let (report, receipt, replayed, stale_flag) = self.begin_turn_inner(
            subject_id,
            intent,
            budget,
            source_scope,
            learning_ceiling,
            Some(DurableOp {
                identity,
                intent_digest,
            }),
        )?;
        Ok((
            TranscriptDurableExecution {
                report,
                receipt: receipt.expect("durable receipt"),
                replayed,
            },
            stale_flag,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_turn_inner(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
        source_scope: Option<Box<PrivateFactScope>>,
        learning_ceiling: Option<LearningControls>,
        durable: Option<DurableOp<'_>>,
    ) -> Result<(
        Option<TranscriptBeginTurnReport>,
        Option<MemoryMutationReceipt>,
        bool,
        Option<bool>,
    )> {
        intent.validate()?;
        let _guard = self.lock_write()?;
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&intent.key, subject_id, &intent.turn_id);
        let now_secs = intent.now_secs.max(1);

        enum BeginPlan {
            Replayed(MemoryMutationReceipt),
            AlreadyCommitted(TranscriptBeginTurnReport),
            Commit {
                batch: WriteBatch,
                report: TranscriptBeginTurnReport,
                staged_receipt: Option<MemoryMutationReceipt>,
                stale_without_visual_uses: Option<bool>,
            },
        }

        let plan = self.storage().with_snapshot(|snap| {
            authorize_begin_target_in_snapshot(snap, subject_id, intent, source_scope.as_deref())?;
            if let Some(op) = &durable {
                if let Some(receipt) = check_durable_receipt_in_snapshot(snap, op)? {
                    return Ok(BeginPlan::Replayed(receipt));
                }
            }
            let raw_meta_before = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)?;
            let mut meta = match &raw_meta_before {
                Some(raw) => decode_json_value::<ConversationMeta>(raw.clone())?,
                None => ConversationMeta {
                    source_scope: source_scope.clone(),
                    key: intent.key.clone(),
                    mounted_subject_id: subject_id.to_string(),
                    title: None,
                    external_thread_id: None,
                    lifecycle: ConversationLifecycleState::Active,
                    active_turn_id: None,
                    last_execution_observation_turn_id: None,
                    last_turn_seq: 0,
                    last_settled_turn_seq: 0,
                    last_item_seq: 0,
                    revision: 0,
                    created_at: now_secs,
                    updated_at: now_secs,
                },
            };
            meta.check_turn_owner(source_scope.as_deref())?;

            if let Some(raw_existing) =
                snap.get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            {
                let existing_header: TranscriptTurnHeader = decode_json_value(raw_existing)?;
                if existing_header.source_scope != source_scope
                    || existing_header.redaction_state != TranscriptRedactionState::RawAvailable
                {
                    return Err(Error::not_found(OPS_STAGE, "turn not found"));
                }
                let existing_items =
                    load_turn_items_in_snapshot(snap, subject_id, &existing_header)?;
                if existing_items
                    .iter()
                    .any(|item| item.redaction_state != TranscriptRedactionState::RawAvailable)
                {
                    return Err(Error::not_found(OPS_STAGE, "turn not found"));
                }
                let probe_actor = intent
                    .actor
                    .clone()
                    .unwrap_or_else(|| ActorAttribution::for_subject(subject_id));
                let mut probe_header = TranscriptTurnHeader {
                    key: existing_header.key.clone(),
                    mounted_subject_id: existing_header.mounted_subject_id.clone(),
                    turn_id: existing_header.turn_id.clone(),
                    turn_seq: existing_header.turn_seq,
                    first_item_seq: 0,
                    last_item_seq: 0,
                    item_count: 0,
                    turn_phase: TurnPhase::Open,
                    lifecycle_state: TranscriptLifecycleState::Active,
                    redaction_state: TranscriptRedactionState::RawAvailable,
                    parent_turn_id: intent.parent_turn_id.clone(),
                    supersedes_turn_id: intent.supersedes_turn_id.clone(),
                    open_tool_call_ids: Vec::new(),
                    open_seen_tool_call_ids: Vec::new(),
                    open_tool_result_digests: Vec::new(),
                    actor: probe_actor,
                    source: intent.source.clone(),
                    source_scope: None,
                    mounted_relationship_id: intent.mounted_relationship_id.clone(),
                    learning_ceiling: LearningControls::STANDARD,
                    factual_admission_revision: 1,
                    canonical_turn_digest: None,
                    external_content_used: false,
                    external_content_manifest: None,
                    perception_source_uses: Vec::new(),
                    execution_observation: None,
                    host_refs: intent.host_refs.clone(),
                    learning_evidence: None,
                    selection_receipt_id: None,
                    created_at: existing_header.created_at,
                    updated_at: existing_header.created_at,
                    settled_at: None,
                    settled_summary: None,
                };
                let probe = admit_turn_items_batch(
                    &mut probe_header,
                    &intent.initial_items,
                    existing_header.first_item_seq.max(1),
                    &[],
                    &[],
                    budget,
                    existing_header.created_at,
                )?;
                if existing_header.parent_turn_id == intent.parent_turn_id
                    && existing_header.supersedes_turn_id == intent.supersedes_turn_id
                    && existing_items.len() >= probe.items.len()
                    && existing_items[..probe.items.len()] == probe.items[..]
                {
                    return Ok(BeginPlan::AlreadyCommitted(TranscriptBeginTurnReport {
                        meta: meta.for_turn_report(&existing_header),
                        header: existing_header,
                        items: probe.items,
                        auto_interrupted_turn_id: None,
                        already_committed: true,
                        mutation_report: None,
                    }));
                }
                return Err(Error::conflict(
                    OPS_STAGE,
                    "turn_id_already_exists_with_divergent_initial_input",
                ));
            }

            let mut preconditions = vec![
                match &raw_meta_before {
                    Some(expected) => Precondition::JsonExact {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key.clone(),
                        expected: expected.clone(),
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
            let mut auto_interrupted_turn_id = None;
            let mut stale_without_visual_uses = None;

            if let Some(stale_turn_id) = meta.active_turn_id.clone() {
                match intent.stale_open_turn_policy {
                    StaleOpenTurnPolicy::Reject => {
                        return Err(Error::conflict(
                            OPS_STAGE,
                            "conversation_has_active_open_turn",
                        ));
                    }
                    StaleOpenTurnPolicy::AutoInterrupt => {
                        let stale_key = TranscriptTurnHeader::storage_key_for(
                            &intent.key,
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
                        let synthetic_orphans = settle_turn_header(
                            &mut stale_header,
                            &stale_items,
                            TurnTerminalStatus::InterruptedByCrash,
                            now_secs,
                            &stale_actor,
                        )?;
                        let mut all_stale_items = stale_items;
                        all_stale_items.extend(synthetic_orphans.iter().cloned());
                        let settlement = plan_v33_settled_closure_in_snapshot(
                            snap,
                            subject_id,
                            &intent.key,
                            &mut [SettledTurnClosureInput {
                                header: &mut stale_header,
                                items: &all_stale_items,
                                staged_blobs: &[],
                            }],
                            budget,
                            None,
                        )?;
                        for orphan in &synthetic_orphans {
                            mutations.push(Mutation::PutJson {
                                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                                key: orphan.storage_key(),
                                value: to_json_value(orphan)?,
                            });
                        }
                        mutations.push(Mutation::PutJson {
                            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                            key: stale_key,
                            value: to_json_value(&stale_header)?,
                        });
                        mutations.extend(settlement.owner_mutations);
                        merge_preconditions(&mut preconditions, settlement.extra_preconditions)?;
                        append_planned_index_updates(
                            &mut preconditions,
                            &mut mutations,
                            settlement.index_plans,
                        )?;
                        meta.last_settled_turn_seq =
                            meta.last_settled_turn_seq.max(stale_header.turn_seq);
                        meta.last_item_seq = meta.last_item_seq.max(stale_header.last_item_seq);
                        meta.active_turn_id = None;
                        stale_without_visual_uses =
                            Some(stale_header.perception_source_uses.is_empty());
                        auto_interrupted_turn_id = Some(stale_turn_id);
                    }
                }
            }

            let (_, manifest_head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, &intent.key, subject_id)?;
            let manifest_last_seq = manifest_head.as_ref().map_or(0, |h| h.last_sequence);
            let turn_seq = meta.last_turn_seq.max(manifest_last_seq).saturating_add(1);
            let next_item_seq = meta.last_item_seq.saturating_add(1);
            let actor = intent
                .actor
                .clone()
                .unwrap_or_else(|| ActorAttribution::for_subject(subject_id));
            let mut header = TranscriptTurnHeader {
                key: intent.key.clone(),
                mounted_subject_id: subject_id.to_string(),
                turn_id: intent.turn_id.clone(),
                turn_seq,
                first_item_seq: 0,
                last_item_seq: 0,
                item_count: 0,
                turn_phase: TurnPhase::Open,
                lifecycle_state: TranscriptLifecycleState::Active,
                redaction_state: TranscriptRedactionState::RawAvailable,
                parent_turn_id: intent.parent_turn_id.clone(),
                supersedes_turn_id: intent.supersedes_turn_id.clone(),
                open_tool_call_ids: Vec::new(),
                open_seen_tool_call_ids: Vec::new(),
                open_tool_result_digests: Vec::new(),
                actor,
                source: intent.source.clone(),
                source_scope,
                mounted_relationship_id: intent.mounted_relationship_id.clone(),
                learning_ceiling: learning_ceiling.unwrap_or(LearningControls::STANDARD),
                factual_admission_revision: 1,
                canonical_turn_digest: None,
                external_content_used: false,
                external_content_manifest: None,
                perception_source_uses: Vec::new(),
                execution_observation: None,
                host_refs: intent.host_refs.clone(),
                learning_evidence: None,
                selection_receipt_id: None,
                created_at: now_secs,
                updated_at: now_secs,
                settled_at: None,
                settled_summary: None,
            };
            let admitted = admit_turn_items_batch(
                &mut header,
                &intent.initial_items,
                next_item_seq,
                &[],
                &[],
                budget,
                now_secs,
            )?;
            header.validate_header()?;

            meta.active_turn_id = Some(header.turn_id.clone());
            meta.last_turn_seq = turn_seq;
            meta.last_item_seq = meta.last_item_seq.max(header.last_item_seq);
            meta.revision = meta.revision.saturating_add(1);
            meta.updated_at = meta.updated_at.max(now_secs);
            meta.validate()?;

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
                key: turn_key,
                value: to_json_value(&header)?,
            });
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key,
                value: to_json_value(&meta)?,
            });

            let tx_seed = format!(
                "v32-begin-turn:{}:{}",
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
            super::append_transcript_write_events(
                snap,
                &intent.key,
                subject_id,
                "conversation_transcript_begin",
                now_secs,
                &mut batch,
            )?;
            let report = TranscriptBeginTurnReport {
                meta: meta.for_turn_report(&header),
                header,
                items: admitted.items,
                auto_interrupted_turn_id,
                already_committed: false,
                mutation_report: None,
            };
            Ok(BeginPlan::Commit {
                batch,
                report,
                staged_receipt,
                stale_without_visual_uses,
            })
        })?;

        match plan {
            BeginPlan::Replayed(receipt) => Ok((None, Some(receipt), true, None)),
            BeginPlan::AlreadyCommitted(report) => {
                let receipt = match &durable {
                    Some(op) => Some(self.commit_noop_durable_receipt(
                        op,
                        &format!("v32-begin-turn-noop:{}", intent.turn_id),
                        now_secs,
                    )?),
                    None => None,
                };
                Ok((Some(report), receipt, false, None))
            }
            BeginPlan::Commit {
                batch,
                mut report,
                staged_receipt,
                stale_without_visual_uses,
            } => {
                let mut_count = batch.mutations.len();
                let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
                let commit_rep = self.storage().commit(batch)?;
                let receipt = commit_rep.replayed_receipt.clone().or(staged_receipt);
                report.mutation_report = Some(TranscriptBatchCommitReport::from_commit(
                    commit_rep, mut_count, ev, json, blobs, ev_ids,
                ));
                Ok((Some(report), receipt, false, stale_without_visual_uses))
            }
        }
    }
}
