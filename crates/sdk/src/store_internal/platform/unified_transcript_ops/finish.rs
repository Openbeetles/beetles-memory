//! Unified v32 turn settlement (`v32_finish_turn`, `v32_finish_turn_durable`, and single-tx
//! `v32_finalize_unified_turn_atomic`) bridging directly into the governed canonical turn closure.

use super::durable::V32DurableOp;
use super::*;
use crate::store_internal::unified_transcript::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    admit_turn_items_batch, settle_turn_header, BeginTurnIntent, FinishTurnIntent,
    MemoryMutationEffect, MemoryMutationReceipt, PrivateFactScope, StaleOpenTurnPolicy,
    TranscriptItemInput, TranscriptLifecycleState, TranscriptRedactionState, TranscriptTurnHeader,
    TurnExecutionObservation, TurnPhase, TurnTerminalStatus,
};

pub(crate) type V32LearningAdmitter<'a> = &'a mut dyn FnMut(
    &TranscriptTurnHeader,
    &[bm_core::memory::TranscriptItemRecord],
) -> Result<
    Option<(
        bm_core::memory::PostTurnLearningEvidenceV3,
        Option<crate::learning::ProceduralIntakeAuthorization>,
    )>,
>;

impl StorePlatform {
    #[cfg_attr(not(feature = "nonproduction-replay-harness"), allow(dead_code))]
    pub fn v32_finish_turn(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
    ) -> Result<V32FinishTurnReport> {
        self.v32_finish_turn_with_chat_id(subject_id, intent, budget, None, None)
    }

    pub(crate) fn v32_finish_turn_with_chat_id(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
        fallback_chat_id: Option<&str>,
        admit_learning: Option<V32LearningAdmitter<'_>>,
    ) -> Result<V32FinishTurnReport> {
        let (report, _, _) = self.v32_finish_turn_inner(
            subject_id,
            intent,
            budget,
            None,
            fallback_chat_id,
            admit_learning,
        )?;
        Ok(report.expect("non-replayed finish_turn"))
    }

    /// Single-transaction sugar unifying `begin_turn + append_turn_items + finish_turn`
    /// plus governed canonical settlement without intermediate multi-transaction partial states.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn v32_finalize_unified_turn_atomic(
        &self,
        subject_id: &str,
        begin: &BeginTurnIntent,
        follow_up_items: &[TranscriptItemInput],
        terminal_status: TurnTerminalStatus,
        execution_observation: Option<Box<TurnExecutionObservation>>,
        learning_input: Option<Box<bm_core::memory::PostTurnLearningInputV3>>,
        selection_receipt_id: Option<String>,
        source_scope: Option<Box<PrivateFactScope>>,
        learning_ceiling: Option<bm_core::memory::authorization::LearningControls>,
        fallback_chat_id: Option<&str>,
        budget: &TranscriptGovernanceBudget,
        now_secs: u64,
        admit_learning: Option<V32LearningAdmitter<'_>>,
    ) -> Result<(V32FinishTurnReport, Option<(String, bool)>)> {
        begin.validate()?;
        let _guard = self.lock_transaction("v32_finalize_unified_turn_atomic")?;
        self.authorize_begin_target(subject_id, begin, source_scope.as_deref())?;
        let now_secs = now_secs.max(begin.now_secs).max(1);
        let meta_key = ConversationMeta::storage_key_for(&begin.key, subject_id);
        let raw_meta = self
            .engine
            .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?;
        let (_, manifest_head, _) =
            self.load_conversation_recall_manifest(&begin.key, subject_id)?;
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
        let mut preconditions = vec![match raw_meta {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
            },
        }];

        let turn_key =
            TranscriptTurnHeader::storage_key_for(&begin.key, subject_id, &begin.turn_id);
        if self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .is_some()
        {
            return Err(Error::conflict(
                STAGE,
                "turn_id_already_exists_in_finalize_unified_turn",
            ));
        }
        preconditions.push(StoreJsonPrecondition::Absent {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
        });

        let mut owner_mutations = Vec::new();
        let mut stale_settled: Option<(
            TranscriptTurnHeader,
            Vec<bm_core::memory::TranscriptItemRecord>,
            String,
        )> = None;
        if let Some(stale_turn_id) = meta.active_turn_id.clone() {
            match begin.stale_open_turn_policy {
                StaleOpenTurnPolicy::Reject => {
                    return Err(Error::conflict(STAGE, "conversation_has_active_open_turn"));
                }
                StaleOpenTurnPolicy::AutoInterrupt => {
                    let stale_key = TranscriptTurnHeader::storage_key_for(
                        &begin.key,
                        subject_id,
                        &stale_turn_id,
                    );
                    let raw_stale = self
                        .engine
                        .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &stale_key)?
                        .ok_or_else(|| Error::config_code(STAGE, "missing_active_open_turn"))?;
                    let mut stale_header: TranscriptTurnHeader =
                        decode_json_value(raw_stale.clone())?;
                    if stale_header.source_scope != source_scope {
                        return Err(Error::not_found(STAGE, "turn not found"));
                    }
                    preconditions.push(StoreJsonPrecondition::Exact {
                        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                        key: stale_key.clone(),
                        value: raw_stale,
                    });
                    let stale_items = self.load_turn_items(subject_id, &stale_header)?;
                    let stale_actor = stale_header.actor.clone();
                    let stale_orphans = settle_turn_header(
                        &mut stale_header,
                        &stale_items,
                        TurnTerminalStatus::InterruptedByCrash,
                        now_secs,
                        &stale_actor,
                    )?;
                    for orphan in &stale_orphans {
                        let k = orphan.storage_key();
                        owner_mutations.push(StoreMutation::PutJson {
                            namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                            key: k.clone(),
                            value: to_json_value(orphan)?,
                            event_kind: MemoryStoreEventKind::MemoryWrite,
                            plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                            record_key: k,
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
            learning_ceiling: learning_ceiling
                .unwrap_or(bm_core::memory::authorization::LearningControls::STANDARD),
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

        let intake_authority = admit_v32_learning_under_lock(
            &mut header,
            &all_items,
            finish_intent.learning_input.is_some(),
            admit_learning,
        )?;
        header.validate_header()?;
        let superseded_bundle = self.stage_superseded_v32_turn(
            subject_id,
            &header,
            now_secs,
            &mut preconditions,
            &mut owner_mutations,
        )?;
        let settlement =
            if let Some((ref mut stale_header, ref stale_items, ref stale_key)) = stale_settled {
                apply_session_chat_id(stale_header, ext_thread);
                let plan = self.plan_v33_settled_closure(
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
                owner_mutations.push(StoreMutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: stale_key.clone(),
                    value: to_json_value(&*stale_header)?,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    record_key: stale_key.clone(),
                });
                plan
            } else {
                self.plan_v33_settled_closure(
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
            owner_mutations.push(StoreMutation::PutBlob {
                namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                key: blob.blob_key.clone(),
                value: blob.bytes.clone(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                record_key: blob.blob_key.clone(),
            });
        }
        for item in &all_items {
            let k = item.storage_key();
            owner_mutations.push(StoreMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: k.clone(),
                value: to_json_value(item)?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                record_key: k,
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

        owner_mutations.push(StoreMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
            value: to_json_value(&header)?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            record_key: turn_key,
        });
        owner_mutations.push(StoreMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key.clone(),
            value: to_json_value(&meta)?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_META_NAMESPACE.to_string(),
            record_key: meta_key,
        });
        owner_mutations.extend(settlement.owner_mutations);
        crate::store_internal::transaction::merge_json_preconditions(
            &mut preconditions,
            settlement.extra_preconditions,
        )?;
        for (ns, k, v, before) in settlement.index_plans {
            crate::store_internal::transaction::merge_json_preconditions(
                &mut preconditions,
                [match before {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: ns.to_string(),
                        key: k.clone(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: ns.to_string(),
                        key: k.clone(),
                    },
                }],
            )?;
            owner_mutations.push(StoreMutation::PutJson {
                namespace: ns.to_string(),
                key: k.clone(),
                value: v,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: ns.to_string(),
                record_key: k,
            });
        }

        let mut scope = self.recall_scope();
        scope.memory_space_id = header.key.memory_space_id.clone();
        scope.subject_id = subject_id.to_string();
        scope.channel = header.key.channel_id.clone();
        scope.chat_id = header.session_chat_id().to_string();
        scope.conversation_id = Some(header.key.conversation_id.clone());

        merge_v32_intake_authority_preconditions(
            &header,
            intake_authority.as_ref(),
            &mut preconditions,
        )?;
        let tx_seed = format!(
            "v32-finalize-turn:{}:{}",
            begin.key.conversation_id, begin.turn_id
        );
        let mutation_report = self.commit_governed_memory_transaction_with_intake_authority(
            StoreMutationBatch {
                transaction_id: tx_seed,
                operation: "v32.turn.finalize".to_string(),
                scope,
                mutations: owner_mutations,
            },
            StoreCommitPreconditions::new(&preconditions, &[]),
            None,
            None,
            Some(now_secs),
            None,
            intake_authority.as_ref(),
        )?;
        let auto_interrupted = stale_settled.as_ref().map(|(stale_header, _, _)| {
            (
                stale_header.turn_id.clone(),
                stale_header.perception_source_uses.is_empty(),
            )
        });
        let permits_post_turn_learning = header.permits_post_turn_learning();
        Ok((
            V32FinishTurnReport {
                meta: meta.for_turn_report(&header),
                header,
                synthetic_orphan_items: synthetic_orphans,
                permits_post_turn_learning,
                mutation_report,
            },
            auto_interrupted,
        ))
    }

    pub(super) fn v32_finish_turn_inner(
        &self,
        subject_id: &str,
        intent: &FinishTurnIntent,
        budget: &TranscriptGovernanceBudget,
        durable: Option<V32DurableOp<'_>>,
        fallback_chat_id: Option<&str>,
        admit_learning: Option<V32LearningAdmitter<'_>>,
    ) -> Result<(
        Option<V32FinishTurnReport>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_transaction("v32_finish_turn")?;
        if let Some(op) = &durable {
            if let Some(receipt) = self.check_v32_durable_receipt(op)? {
                return Ok((None, Some(receipt), true));
            }
        }
        let now_secs = intent.now_secs.max(1);
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let raw_meta = self
            .engine
            .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
            .ok_or_else(|| Error::config_code(STAGE, "conversation_meta_not_found"))?;
        let mut meta: ConversationMeta = decode_json_value(raw_meta.clone())?;

        let turn_key =
            TranscriptTurnHeader::storage_key_for(&intent.key, subject_id, &intent.turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;

        bind_selection_receipt_to_header(&mut header, intent)?;
        let existing_items = self.load_turn_items(subject_id, &header)?;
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

        let intake_authority = admit_v32_learning_under_lock(
            &mut header,
            &all_items,
            intent.learning_input.is_some(),
            admit_learning,
        )?;
        header.validate_header()?;

        let mut preconditions = vec![
            StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                value: raw_meta,
            },
            StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key.clone(),
                value: raw_header,
            },
        ];
        let mut owner_mutations = Vec::new();

        let superseded_bundle = self.stage_superseded_v32_turn(
            subject_id,
            &header,
            now_secs,
            &mut preconditions,
            &mut owner_mutations,
        )?;

        let settlement = self.plan_v33_settled_closure(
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
            let k = orphan.storage_key();
            owner_mutations.push(StoreMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: k.clone(),
                value: to_json_value(orphan)?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                record_key: k,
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

        owner_mutations.push(StoreMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
            value: to_json_value(&header)?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            record_key: turn_key,
        });
        owner_mutations.push(StoreMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key.clone(),
            value: to_json_value(&meta)?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_META_NAMESPACE.to_string(),
            record_key: meta_key,
        });
        owner_mutations.extend(settlement.owner_mutations);
        crate::store_internal::transaction::merge_json_preconditions(
            &mut preconditions,
            settlement.extra_preconditions,
        )?;
        for (ns, k, v, before) in settlement.index_plans {
            crate::store_internal::transaction::merge_json_preconditions(
                &mut preconditions,
                [match before {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: ns.to_string(),
                        key: k.clone(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: ns.to_string(),
                        key: k.clone(),
                    },
                }],
            )?;
            owner_mutations.push(StoreMutation::PutJson {
                namespace: ns.to_string(),
                key: k.clone(),
                value: v,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: ns.to_string(),
                record_key: k,
            });
        }

        let tx_seed = format!(
            "v32-finish-turn:{}:{}",
            intent.key.conversation_id, intent.turn_id
        );
        let operation_plan = match &durable {
            Some(op) => Some(StoreMutationOperationPlan::new(
                op.identity.clone(),
                op.intent_digest.to_string(),
                MemoryMutationEffect::Changed,
                owner_mutations.len(),
                op.identity.actor_subject_id(),
                now_secs,
            )?),
            None => None,
        };
        let mut scope = self.recall_scope();
        scope.memory_space_id = header.key.memory_space_id.clone();
        scope.subject_id = subject_id.to_string();
        scope.channel = header.key.channel_id.clone();
        scope.chat_id = header.session_chat_id().to_string();
        scope.conversation_id = Some(header.key.conversation_id.clone());

        merge_v32_intake_authority_preconditions(
            &header,
            intake_authority.as_ref(),
            &mut preconditions,
        )?;
        let mutation_report = self.commit_governed_memory_transaction_with_intake_authority(
            StoreMutationBatch {
                transaction_id: operation_plan
                    .as_ref()
                    .map(|p| p.transaction_id().to_string())
                    .unwrap_or(tx_seed),
                operation: "v32.turn.finish".to_string(),
                scope,
                mutations: owner_mutations,
            },
            StoreCommitPreconditions::new(&preconditions, &[]),
            None,
            None,
            Some(now_secs),
            operation_plan.as_ref(),
            intake_authority.as_ref(),
        )?;
        let receipt = match &durable {
            Some(op) => self.check_v32_durable_receipt(op)?,
            None => None,
        };
        let permits_post_turn_learning = header.permits_post_turn_learning();
        Ok((
            Some(V32FinishTurnReport {
                meta: meta.for_turn_report(&header),
                header,
                synthetic_orphan_items: synthetic_orphans,
                permits_post_turn_learning,
                mutation_report,
            }),
            receipt,
            false,
        ))
    }

    /// Validates and stages `supersedes_turn_id` on the v32 turn/item rows:
    /// forbids self-supersession and never resurrects a `RawDeleted` predecessor.
    fn stage_superseded_v32_turn(
        &self,
        subject_id: &str,
        header: &TranscriptTurnHeader,
        now_secs: u64,
        preconditions: &mut Vec<StoreJsonPrecondition>,
        mutations: &mut Vec<StoreMutation>,
    ) -> Result<
        Option<(
            TranscriptTurnHeader,
            Vec<bm_core::memory::TranscriptItemRecord>,
        )>,
    > {
        let Some(old_turn_id) = header.supersedes_turn_id.as_deref() else {
            return Ok(None);
        };
        if old_turn_id == header.turn_id {
            return Err(Error::config_code(
                STAGE,
                "supersedes_turn_cannot_reference_self",
            ));
        }
        let old_turn_key =
            TranscriptTurnHeader::storage_key_for(&header.key, subject_id, old_turn_id);
        let raw_old = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &old_turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "superseded_turn_not_found"))?;
        let mut old_header: TranscriptTurnHeader = decode_json_value(raw_old.clone())?;
        if old_header.source_scope != header.source_scope {
            return Err(Error::not_found(STAGE, "turn not found"));
        }
        if old_header.turn_phase.is_open() {
            return Err(Error::conflict(
                STAGE,
                "cannot_supersede_unsettled_open_turn",
            ));
        }
        preconditions.push(StoreJsonPrecondition::Exact {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: old_turn_key.clone(),
            value: raw_old,
        });
        // Never resurrect a RawDeleted turn header into Superseded!
        if old_header.lifecycle_state == TranscriptLifecycleState::RawDeleted {
            return Ok(None);
        }
        old_header.lifecycle_state = TranscriptLifecycleState::Superseded;
        old_header.updated_at = old_header.updated_at.max(now_secs);
        if let Some(summary) = old_header.settled_summary.as_mut() {
            summary.refresh_host_ui_stats(old_header.lifecycle_state, old_header.redaction_state);
        }
        old_header.validate_header()?;

        let mut old_items = self.load_turn_items(subject_id, &old_header)?;
        for old_item in &mut old_items {
            if old_item.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                old_item.lifecycle_state = TranscriptLifecycleState::Superseded;
                old_item.validate_item()?;
                let k = old_item.storage_key();
                mutations.push(StoreMutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: k.clone(),
                    value: to_json_value(old_item)?,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    record_key: k,
                });
            }
        }
        mutations.push(StoreMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: old_turn_key.clone(),
            value: to_json_value(&old_header)?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            record_key: old_turn_key,
        });
        Ok(Some((old_header, old_items)))
    }
}

fn apply_session_chat_id(header: &mut TranscriptTurnHeader, external_thread_id: Option<&str>) {
    if let Some(summary) = header.settled_summary.as_mut() {
        summary.session_chat_id = external_thread_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != header.key.conversation_id)
            .map(str::to_owned);
    }
}

fn admit_v32_learning_under_lock(
    header: &mut TranscriptTurnHeader,
    all_items: &[bm_core::memory::TranscriptItemRecord],
    has_learning_input: bool,
    admit_learning: Option<V32LearningAdmitter<'_>>,
) -> Result<Option<crate::learning::ProceduralIntakeAuthorization>> {
    if !has_learning_input {
        return Ok(None);
    }
    let Some(admitter) = admit_learning else {
        return Err(Error::config_code(
            STAGE,
            "learning_input_requires_sdk_runtime_admission",
        ));
    };
    let Some((evidence, authority)) = admitter(header, all_items)? else {
        return Ok(None);
    };
    header.learning_evidence = Some(Box::new(evidence));
    Ok(authority)
}

fn merge_v32_intake_authority_preconditions(
    header: &TranscriptTurnHeader,
    intake_authority: Option<&crate::learning::ProceduralIntakeAuthorization>,
    preconditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<()> {
    let Some(authority) = intake_authority else {
        return Ok(());
    };
    if !authority.authorizes_header(header) {
        return Err(Error::config(
            "procedural_intake_authority",
            "submission proof differs from the admitted turn",
        ));
    }
    crate::store_internal::transaction::merge_json_preconditions(
        preconditions,
        authority.source_preconditions.clone(),
    )?;
    crate::store_internal::transaction::merge_json_preconditions(
        preconditions,
        [StoreJsonPrecondition::Exact {
            namespace: crate::store_internal::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
            key: authority.current_head.binding_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&authority.current_head).map_err(
                |_| Error::config("procedural_intake_authority", "invalid producer head"),
            )?,
        }],
    )?;
    Ok(())
}

fn bind_selection_receipt_to_header(
    header: &mut TranscriptTurnHeader,
    intent: &FinishTurnIntent,
) -> Result<()> {
    if let Some(receipt_id) = intent.selection_receipt_id.as_deref() {
        if receipt_id.trim().is_empty()
            || receipt_id.len() > 256
            || receipt_id.trim() != receipt_id
            || receipt_id.chars().any(char::is_control)
        {
            return Err(Error::config_code(STAGE, "invalid_selection_receipt_id"));
        }
        if let Some(input) = intent.learning_input.as_deref() {
            if let Some(ev_receipt) = input.selection_receipt.as_ref() {
                if ev_receipt.selection_digest != receipt_id {
                    return Err(Error::conflict(
                        STAGE,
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
