mod delete_raw;
mod durable;
mod finish;
mod query_and_lifecycle;
mod settlement_closure;

pub(crate) use self::settlement_closure::SettledTurnClosureInput;

use self::durable::V32DurableOp;

use super::*;
use crate::store_internal::message_index::{MessageIndexRow, NAMESPACE as MESSAGE_INDEX_NAMESPACE};
use crate::store_internal::unified_transcript::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::store_internal::StoreTransactionReport;
use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::authorization::LearningControls;
use sha2::{Digest, Sha256};

pub(super) const STAGE: &str = "unified_transcript_store_ops";

pub use crate::ops::{
    V32AppendTurnItemsReport, V32BeginTurnReport, V32DeleteRawReport, V32FinishTurnReport,
    V32TransitionLifecycleReport,
};

impl StorePlatform {
    pub fn v32_create_conversation(
        &self,
        subject_id: &str,
        intent: &CreateConversationIntent,
        caller: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<ConversationMeta> {
        let (meta, _, _) = self.v32_create_conversation_inner(subject_id, intent, caller, None)?;
        Ok(meta.expect("non-replayed create_conversation"))
    }

    fn v32_create_conversation_inner(
        &self,
        subject_id: &str,
        intent: &CreateConversationIntent,
        caller: Option<&bm_core::memory::PrivateFactScope>,
        durable: Option<V32DurableOp<'_>>,
    ) -> Result<(
        Option<ConversationMeta>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_transaction("v32_create_conversation")?;
        if let Some(op) = &durable {
            if let Some(receipt) = self.check_v32_durable_receipt(op)? {
                return Ok((None, Some(receipt), true));
            }
        }
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let now_secs = intent.now_secs.max(1);
        if let Some(existing) = self.read_v32_meta(&meta_key)? {
            self.check_metadata_access(&existing, caller)?;
            if existing.title == intent.title
                && existing.external_thread_id == intent.external_thread_id
            {
                let receipt = match &durable {
                    Some(op) => Some(self.commit_v32_noop_durable_receipt(
                        op,
                        &format!("v32-create-conv-noop:{meta_key}"),
                        now_secs,
                    )?),
                    None => None,
                };
                return Ok((Some(existing), receipt, false));
            }
            return Err(Error::conflict(STAGE, "conversation_meta_already_exists"));
        }
        let meta = ConversationMeta {
            source_scope: caller.cloned().map(Box::new),
            key: intent.key.clone(),
            mounted_subject_id: subject_id.to_string(),
            title: intent.title.clone(),
            external_thread_id: intent.external_thread_id.clone(),
            lifecycle: ConversationLifecycleState::Active,
            active_turn_id: None,
            last_execution_observation_turn_id: None,
            last_turn_seq: 0,
            last_settled_turn_seq: 0,
            last_item_seq: 0,
            revision: 1,
            created_at: now_secs,
            updated_at: now_secs,
        };
        meta.validate()?;
        let tx_seed = format!("v32-create-conv:{meta_key}");
        let mut preconditions = vec![StoreJsonPrecondition::Absent {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key.clone(),
        }];
        let mut mutations = vec![StoreEngineMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key,
            value: to_json_value(&meta)?,
        }];
        let receipt = match &durable {
            Some(op) => Some(Self::stage_v32_durable_receipt(
                op,
                &tx_seed,
                MemoryMutationEffect::Changed,
                1,
                now_secs,
                &mut preconditions,
                &mut mutations,
            )?),
            None => None,
        };
        let tx = StoreTransactionRequest::new(tx_seed, preconditions, mutations, None);
        let admission = self.current_store_transaction_admission()?;
        self.engine.commit_transaction_admitted(&tx, &admission)?;
        Ok((Some(meta), receipt, false))
    }

    pub fn v32_update_conversation_meta(
        &self,
        subject_id: &str,
        intent: &UpdateConversationMetaIntent,
        caller: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<ConversationMeta> {
        let (meta, _, _) =
            self.v32_update_conversation_meta_inner(subject_id, intent, caller, None)?;
        Ok(meta.expect("non-replayed update_conversation_meta"))
    }

    fn v32_update_conversation_meta_inner(
        &self,
        subject_id: &str,
        intent: &UpdateConversationMetaIntent,
        caller: Option<&bm_core::memory::PrivateFactScope>,
        durable: Option<V32DurableOp<'_>>,
    ) -> Result<(
        Option<ConversationMeta>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_transaction("v32_update_conversation_meta")?;
        if let Some(op) = &durable {
            if let Some(receipt) = self.check_v32_durable_receipt(op)? {
                return Ok((None, Some(receipt), true));
            }
        }
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let raw_before = self
            .engine
            .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
            .ok_or_else(|| Error::config_code(STAGE, "conversation_meta_not_found"))?;
        let mut meta: ConversationMeta = decode_json_value(raw_before.clone())?;
        self.check_metadata_access(&meta, caller)?;
        if let Some(title) = &intent.title {
            meta.title = title.clone();
        }
        if let Some(lifecycle) = intent.lifecycle {
            meta.lifecycle = lifecycle;
        }
        if let Some(thread_id) = &intent.external_thread_id {
            meta.external_thread_id = thread_id.clone();
        }
        meta.revision = meta.revision.saturating_add(1);
        let now_secs = intent.now_secs.max(1);
        meta.updated_at = meta.updated_at.max(now_secs);
        meta.validate()?;
        let tx_seed = format!("v32-update-conv:{meta_key}:{}", meta.revision);
        let mut preconditions = vec![StoreJsonPrecondition::Exact {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key.clone(),
            value: raw_before,
        }];
        let mut mutations = vec![StoreEngineMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key,
            value: to_json_value(&meta)?,
        }];
        let receipt = match &durable {
            Some(op) => Some(Self::stage_v32_durable_receipt(
                op,
                &tx_seed,
                MemoryMutationEffect::Changed,
                1,
                now_secs,
                &mut preconditions,
                &mut mutations,
            )?),
            None => None,
        };
        let tx = StoreTransactionRequest::new(tx_seed, preconditions, mutations, None);
        let admission = self.current_store_transaction_admission()?;
        self.engine.commit_transaction_admitted(&tx, &admission)?;
        Ok((Some(meta), receipt, false))
    }

    fn authorize_begin_target(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        scope: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<()> {
        let Some(scope) = scope else { return Ok(()) };
        if let Some(catalog) = self.load_catalog_head_exact(&intent.key, subject_id)? {
            if !catalog
                .source_scope
                .as_deref()
                .is_some_and(|owner| owner.same_account(scope))
            {
                return Err(Error::conflict(STAGE, "conversation_owner_mismatch"));
            }
        }
        Ok(())
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_begin_turn(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
    ) -> Result<V32BeginTurnReport> {
        self.v32_begin_turn_with_scope(subject_id, intent, budget, None, None)
            .map(|(report, _)| report)
    }

    pub fn v32_begin_turn_with_scope(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
        source_scope: Option<Box<bm_core::memory::PrivateFactScope>>,
        learning_ceiling: Option<LearningControls>,
    ) -> Result<(V32BeginTurnReport, Option<bool>)> {
        let (report, _, _, stale_without_visual_uses) = self.v32_begin_turn_inner(
            subject_id,
            intent,
            budget,
            source_scope,
            learning_ceiling,
            None,
        )?;
        Ok((
            report.expect("non-replayed begin_turn"),
            stale_without_visual_uses,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn v32_begin_turn_inner(
        &self,
        subject_id: &str,
        intent: &BeginTurnIntent,
        budget: &TranscriptGovernanceBudget,
        source_scope: Option<Box<bm_core::memory::PrivateFactScope>>,
        learning_ceiling: Option<LearningControls>,
        durable: Option<V32DurableOp<'_>>,
    ) -> Result<(
        Option<V32BeginTurnReport>,
        Option<MemoryMutationReceipt>,
        bool,
        Option<bool>,
    )> {
        intent.validate()?;
        let _guard = self.lock_transaction("v32_begin_turn")?;
        self.authorize_begin_target(subject_id, intent, source_scope.as_deref())?;
        if let Some(op) = &durable {
            if let Some(receipt) = self.check_v32_durable_receipt(op)? {
                return Ok((None, Some(receipt), true, None));
            }
        }
        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&intent.key, subject_id, &intent.turn_id);
        let now_secs = intent.now_secs.max(1);

        let raw_meta_before = self
            .engine
            .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?;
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
        // Idempotency check if this exact turn_id already exists.
        if let Some(raw_existing) = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
        {
            let existing_header: TranscriptTurnHeader = decode_json_value(raw_existing)?;
            if existing_header.source_scope != source_scope
                || existing_header.redaction_state
                    != bm_core::memory::TranscriptRedactionState::RawAvailable
            {
                return Err(Error::not_found(STAGE, "turn not found"));
            }
            let existing_items = self.load_turn_items(subject_id, &existing_header)?;
            if existing_items
                .iter()
                .any(|item| item.redaction_state != TranscriptRedactionState::RawAvailable)
            {
                return Err(Error::not_found(STAGE, "turn not found"));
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
                let receipt = match &durable {
                    Some(op) => Some(self.commit_v32_noop_durable_receipt(
                        op,
                        &format!("v32-begin-turn-noop:{}", intent.turn_id),
                        now_secs,
                    )?),
                    None => None,
                };
                return Ok((
                    Some(V32BeginTurnReport {
                        meta: meta.for_turn_report(&existing_header),
                        header: existing_header,
                        items: probe.items,
                        auto_interrupted_turn_id: None,
                        already_committed: true,
                        mutation_report: None,
                    }),
                    receipt,
                    false,
                    None,
                ));
            }
            return Err(Error::conflict(
                STAGE,
                "turn_id_already_exists_with_divergent_initial_input",
            ));
        }

        let mut preconditions = Vec::new();
        match &raw_meta_before {
            Some(raw) => preconditions.push(StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                value: raw.clone(),
            }),
            None => preconditions.push(StoreJsonPrecondition::Absent {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
            }),
        }
        preconditions.push(StoreJsonPrecondition::Absent {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
        });

        let mut mutations = Vec::new();
        let mut auto_interrupted_turn_id = None;
        let mut auto_interrupted_without_visual_uses = None;
        let mut auto_interrupted_governed: Option<(
            Vec<StoreMutation>,
            Vec<RecallIndexMutationPlan>,
            Vec<StoreJsonPrecondition>,
        )> = None;

        // Handle stale open turn according to policy.
        if let Some(stale_turn_id) = meta.active_turn_id.clone() {
            match intent.stale_open_turn_policy {
                StaleOpenTurnPolicy::Reject => {
                    return Err(Error::conflict(STAGE, "conversation_has_active_open_turn"));
                }
                StaleOpenTurnPolicy::AutoInterrupt => {
                    let stale_key = TranscriptTurnHeader::storage_key_for(
                        &intent.key,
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
                    let synthetic_orphans = settle_turn_header(
                        &mut stale_header,
                        &stale_items,
                        TurnTerminalStatus::InterruptedByCrash,
                        now_secs,
                        &stale_actor,
                    )?;
                    let mut all_stale_items = stale_items;
                    all_stale_items.extend(synthetic_orphans.iter().cloned());
                    let settlement = self.plan_v33_settled_closure(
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
                    let mut gov_mutations = Vec::new();
                    for orphan in &synthetic_orphans {
                        let k = orphan.storage_key();
                        gov_mutations.push(StoreMutation::PutJson {
                            namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                            key: k.clone(),
                            value: to_json_value(orphan)?,
                            event_kind: MemoryStoreEventKind::MemoryWrite,
                            plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                            record_key: k,
                        });
                    }
                    gov_mutations.push(StoreMutation::PutJson {
                        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                        key: stale_key.clone(),
                        value: to_json_value(&stale_header)?,
                        event_kind: MemoryStoreEventKind::MemoryWrite,
                        plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                        record_key: stale_key,
                    });
                    gov_mutations.extend(settlement.owner_mutations);
                    auto_interrupted_governed = Some((
                        gov_mutations,
                        settlement.index_plans,
                        settlement.extra_preconditions,
                    ));
                    meta.last_settled_turn_seq =
                        meta.last_settled_turn_seq.max(stale_header.turn_seq);
                    meta.last_item_seq = meta.last_item_seq.max(stale_header.last_item_seq);
                    meta.active_turn_id = None;
                    auto_interrupted_without_visual_uses =
                        Some(stale_header.perception_source_uses.is_empty());
                    auto_interrupted_turn_id = Some(stale_turn_id);
                }
            }
        }

        let (_, manifest_head, _) =
            self.load_conversation_recall_manifest(&intent.key, subject_id)?;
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

        let tx_seed = format!(
            "v32-begin-turn:{}:{}",
            intent.key.conversation_id, intent.turn_id
        );
        if let Some((mut gov_mutations, index_plans, extra_preconditions)) =
            auto_interrupted_governed
        {
            crate::store_internal::transaction::merge_json_preconditions(
                &mut preconditions,
                extra_preconditions,
            )?;
            for (ns, k, v, before) in index_plans {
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
                gov_mutations.push(StoreMutation::PutJson {
                    namespace: ns.to_string(),
                    key: k.clone(),
                    value: v,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: ns.to_string(),
                    record_key: k,
                });
            }
            for blob in &admitted.blobs {
                gov_mutations.push(StoreMutation::PutBlob {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                    key: blob.blob_key.clone(),
                    value: blob.bytes.clone(),
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                    record_key: blob.blob_key.clone(),
                });
            }
            for item in &admitted.items {
                let k = item.storage_key();
                gov_mutations.push(StoreMutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: k.clone(),
                    value: to_json_value(item)?,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    record_key: k,
                });
            }
            gov_mutations.push(StoreMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key.clone(),
                value: to_json_value(&header)?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                record_key: turn_key,
            });
            gov_mutations.push(StoreMutation::PutJson {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                value: to_json_value(&meta)?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: CONVERSATION_META_NAMESPACE.to_string(),
                record_key: meta_key,
            });
            let operation_plan = match &durable {
                Some(op) => Some(StoreMutationOperationPlan::new(
                    op.identity.clone(),
                    op.intent_digest.to_string(),
                    MemoryMutationEffect::Changed,
                    gov_mutations.len(),
                    op.identity.actor_subject_id(),
                    now_secs,
                )?),
                None => None,
            };
            let mut scope = self.recall_scope();
            scope
                .memory_space_id
                .clone_from(&intent.key.memory_space_id);
            scope.subject_id = subject_id.to_string();
            scope.channel.clone_from(&intent.key.channel_id);
            scope.conversation_id = Some(intent.key.conversation_id.clone());
            let batch = StoreMutationBatch {
                transaction_id: operation_plan
                    .as_ref()
                    .map(|p| p.transaction_id().to_string())
                    .unwrap_or(tx_seed),
                operation: "v32.begin_turn.auto_interrupt".to_string(),
                scope,
                mutations: gov_mutations,
            };
            let batch_report = self.commit_governed_memory_transaction_authorized(
                batch,
                StoreCommitPreconditions::new(&preconditions, &[]),
                None,
                None,
                Some(now_secs),
                operation_plan.as_ref(),
            )?;
            let receipt = match &durable {
                Some(op) => self.check_v32_durable_receipt(op)?,
                None => None,
            };
            return Ok((
                Some(V32BeginTurnReport {
                    meta: meta.for_turn_report(&header),
                    header,
                    items: admitted.items,
                    auto_interrupted_turn_id,
                    already_committed: false,
                    mutation_report: Some(batch_report),
                }),
                receipt,
                false,
                auto_interrupted_without_visual_uses,
            ));
        }
        for blob in &admitted.blobs {
            mutations.push(StoreEngineMutation::PutBlob {
                namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                key: blob.blob_key.clone(),
                value: blob.bytes.clone(),
            });
        }
        for item in &admitted.items {
            mutations.push(StoreEngineMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: item.storage_key(),
                value: to_json_value(item)?,
            });
        }
        mutations.push(StoreEngineMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key,
            value: to_json_value(&header)?,
        });
        mutations.push(StoreEngineMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key,
            value: to_json_value(&meta)?,
        });

        let receipt = match &durable {
            Some(op) => Some(Self::stage_v32_durable_receipt(
                op,
                &tx_seed,
                MemoryMutationEffect::Changed,
                mutations.len(),
                now_secs,
                &mut preconditions,
                &mut mutations,
            )?),
            None => None,
        };
        let tx = StoreTransactionRequest::new(tx_seed, preconditions, mutations, None);
        let admission = self.current_store_transaction_admission()?;
        let tx_report = self.engine.commit_transaction_admitted(&tx, &admission)?;
        Ok((
            Some(V32BeginTurnReport {
                meta: meta.for_turn_report(&header),
                header,
                items: admitted.items,
                auto_interrupted_turn_id,
                already_committed: false,
                mutation_report: Some(tx_report_to_batch_report(tx_report, tx.mutations.len())),
            }),
            receipt,
            false,
            auto_interrupted_without_visual_uses,
        ))
    }

    pub fn v32_append_turn_items(
        &self,
        subject_id: &str,
        intent: &AppendTurnItemsIntent,
        budget: &TranscriptGovernanceBudget,
    ) -> Result<V32AppendTurnItemsReport> {
        let (report, _, _) = self.v32_append_turn_items_inner(subject_id, intent, budget, None)?;
        Ok(report.expect("non-replayed append_turn_items"))
    }

    fn v32_append_turn_items_inner(
        &self,
        subject_id: &str,
        intent: &AppendTurnItemsIntent,
        budget: &TranscriptGovernanceBudget,
        durable: Option<V32DurableOp<'_>>,
    ) -> Result<(
        Option<V32AppendTurnItemsReport>,
        Option<MemoryMutationReceipt>,
        bool,
    )> {
        intent.validate()?;
        let _guard = self.lock_transaction("v32_append_turn_items")?;
        if let Some(op) = &durable {
            if let Some(receipt) = self.check_v32_durable_receipt(op)? {
                return Ok((None, Some(receipt), true));
            }
        }
        let now_secs = intent.now_secs.max(1);

        let turn_key =
            TranscriptTurnHeader::storage_key_for(&intent.key, subject_id, &intent.turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
        let (op_key, body_hash) = intent.append_commitment(header.source_scope.as_deref())?;
        let actor = header
            .source_scope
            .as_deref()
            .map_or(subject_id, |s| s.actor().subject_id.as_str())
            .to_owned();
        let operation_id = format!("append:{op_key}");
        let op_identity = match header.source_scope.as_deref() {
            Some(scope) => MemoryMutationOperationIdentity::for_subjects(
                operation_id,
                scope.mounted(),
                scope.actor(),
                MemoryMutationOperationKind::Write,
            )?,
            None => MemoryMutationOperationIdentity::new(
                operation_id,
                &intent.key.memory_space_id,
                subject_id,
                &actor,
                MemoryMutationOperationKind::Write,
            )?,
        };
        let receipt_key = op_identity.storage_key();
        let intent_digest = format!("sha256:{body_hash}");
        if self
            .load_committed_mutation_operation_parts(&op_identity, Some(&intent_digest))?
            .is_some()
        {
            if header.redaction_state != bm_core::memory::TranscriptRedactionState::RawAvailable {
                return Err(Error::not_found(STAGE, "turn not found"));
            }
            let durable_receipt = match &durable {
                Some(op) => Some(self.commit_v32_noop_durable_receipt(
                    op,
                    &format!("v32-append-noop:{}:{}", intent.turn_id, intent.append_op_id),
                    now_secs,
                )?),
                None => None,
            };
            return Ok((
                Some(V32AppendTurnItemsReport {
                    header,
                    items: Vec::new(),
                    skipped_duplicate_tool_results: 0,
                    already_applied: true,
                    mutation_report: None,
                }),
                durable_receipt,
                false,
            ));
        }

        let meta_key = ConversationMeta::storage_key_for(&intent.key, subject_id);
        let raw_meta = self
            .engine
            .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
            .ok_or_else(|| Error::config_code(STAGE, "conversation_meta_not_found"))?;
        let mut meta: ConversationMeta = decode_json_value(raw_meta.clone())?;

        if !header.turn_phase.is_open() {
            return Err(Error::config_code(
                STAGE,
                "cannot_append_items_to_settled_turn",
            ));
        }

        // Tool call IDs and result digests are tracked directly in `header.open_seen_tool_call_ids`
        // and `header.open_tool_result_digests` during `TurnPhase::Open`, avoiding O(N^2) item rescans.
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
        let receipt = MemoryMutationReceipt::new(
            op_identity.clone(),
            intent_digest.clone(),
            intent_digest.clone(),
            tx_id.clone(),
            if admitted.items.is_empty() {
                MemoryMutationEffect::Noop
            } else {
                MemoryMutationEffect::Changed
            },
            admitted.items.len(),
            now_secs,
        )?;
        let audit = MemoryMutationAuditRecord::new(
            op_identity,
            intent_digest.clone(),
            intent_digest,
            tx_id.clone(),
            receipt.effect,
            admitted.items.len(),
            &actor,
            now_secs,
        )?;

        let mut mutations = Vec::new();
        for blob in &admitted.blobs {
            mutations.push(StoreEngineMutation::PutBlob {
                namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                key: blob.blob_key.clone(),
                value: blob.bytes.clone(),
            });
        }
        for item in &admitted.items {
            mutations.push(StoreEngineMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: item.storage_key(),
                value: to_json_value(item)?,
            });
        }
        mutations.push(StoreEngineMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
            value: to_json_value(&header)?,
        });
        mutations.push(StoreEngineMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key.clone(),
            value: to_json_value(&meta)?,
        });
        mutations.push(StoreEngineMutation::PutJson {
            namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
            value: to_json_value(&receipt)?,
        });
        mutations.push(StoreEngineMutation::PutJson {
            namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
            key: receipt_key.clone(),
            value: to_json_value(&audit)?,
        });

        let mut preconditions = vec![
            StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key,
                value: raw_meta,
            },
            StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key,
                value: raw_header,
            },
            StoreJsonPrecondition::Absent {
                namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                key: receipt_key.clone(),
            },
            StoreJsonPrecondition::Absent {
                namespace: MEMORY_MUTATION_AUDIT_NAMESPACE.to_string(),
                key: receipt_key,
            },
        ];
        let durable_receipt = match &durable {
            Some(op) => Some(Self::stage_v32_durable_receipt(
                op,
                &tx_id,
                MemoryMutationEffect::Changed,
                mutations.len(),
                now_secs,
                &mut preconditions,
                &mut mutations,
            )?),
            None => None,
        };
        let tx = StoreTransactionRequest::new(tx_id, preconditions, mutations, None);
        let admission = self.current_store_transaction_admission()?;
        let tx_report = self.engine.commit_transaction_admitted(&tx, &admission)?;
        Ok((
            Some(V32AppendTurnItemsReport {
                header,
                items: admitted.items,
                skipped_duplicate_tool_results: admitted.skipped_duplicate_tool_results,
                already_applied: false,
                mutation_report: Some(tx_report_to_batch_report(tx_report, tx.mutations.len())),
            }),
            durable_receipt,
            false,
        ))
    }

    fn read_v32_meta(&self, meta_key: &str) -> Result<Option<ConversationMeta>> {
        self.engine
            .get_json_value(CONVERSATION_META_NAMESPACE, meta_key)?
            .map(decode_json_value)
            .transpose()
    }
}

pub(super) fn tx_report_to_batch_report(
    report: StoreTransactionReport,
    mutation_count: usize,
) -> StoreMutationBatchReport {
    StoreMutationBatchReport {
        transaction_id: report.transaction_id,
        admitted: true,
        committed: true,
        mutations: mutation_count,
        events: report.appended_events,
        changed_json: report.changed_json,
        changed_blobs: report.changed_blobs,
        learning_work_enqueued: report.learning_work_enqueued,
        budget_report: report.budget_report,
        event_ids: report.event_ids,
    }
}

pub(super) fn to_json_value<T: serde::Serialize>(value: &T) -> Result<serde_json::Value> {
    bm_core::compact_runtime::json::to_value(value).map_err(|e| Error::config(STAGE, e.to_string()))
}

pub(super) fn decode_json_value<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
) -> Result<T> {
    bm_core::compact_runtime::json::from_value(value)
        .map_err(|e| Error::config(STAGE, e.to_string()))
}

pub(super) fn hash_serializable<T: serde::Serialize>(domain: &str, value: &T) -> Result<String> {
    let bytes = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|e| Error::config(STAGE, e.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(&bytes);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

pub(super) fn encode_labeled_prefix(label: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    let encoded = if trimmed.is_empty() {
        "_".to_string()
    } else {
        let mut out = String::with_capacity(trimmed.len());
        for byte in trimmed.bytes() {
            let ch = byte as char;
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                out.push(ch);
            } else {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{byte:02X}");
            }
        }
        out
    };
    format!("{label}{}:{encoded}", encoded.len())
}
