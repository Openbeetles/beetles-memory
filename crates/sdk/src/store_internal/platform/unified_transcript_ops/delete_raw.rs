//! Three-level `DeleteRaw` privacy withdrawal closure and `v32_verify_raw_deleted`
//! (split from `query_and_lifecycle.rs` to stay <= 800 lines).

use super::*;
use crate::store_internal::message_index::{MessageIndexRow, NAMESPACE as MESSAGE_INDEX_NAMESPACE};
use crate::store_internal::transcript_query::{catalog_head_key, search_message_manifest_key};
use crate::store_internal::unified_transcript::{
    GatewayResponseTurnMapRecord, CONVERSATION_META_NAMESPACE,
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
};
use bm_core::memory::{
    TranscriptAttrEnvelope, TranscriptItemPayload, TranscriptItemRecord,
    TranscriptLifecycleGranularity, TranscriptLifecycleRequest, TranscriptLifecycleState,
    TranscriptLifecycleTransition, TranscriptLocator, TranscriptRedactionState,
    TranscriptTurnHeader, TurnTerminalStatus,
};

impl StorePlatform {
    pub fn v32_delete_raw(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        now_secs: u64,
    ) -> Result<V32DeleteRawReport> {
        let now_secs = now_secs.max(1);
        // Settled Turn granularity runs in ONE single atomic governed transaction via
        // `apply_transcript_lifecycle` (eliminating the v32 two-transaction split & attr drift).
        if let TranscriptLifecycleGranularity::Turn { turn_id } = granularity {
            let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
            let raw_header = self
                .engine
                .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
            let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
            if !header.turn_phase.is_open() {
                let pre_items = self.load_turn_items(subject_id, &header)?;
                let deleted_blobs: usize = pre_items
                    .iter()
                    .map(|item| item.owned_blob_keys().len())
                    .sum();
                let affected_items = pre_items.len();
                let cp_key = catalog_head_key(key, subject_id);
                let had_cp = self
                    .engine
                    .get_json_value(crate::store_internal::compaction::CHECKPOINT, &cp_key)?
                    .is_some();
                let req = TranscriptLifecycleRequest {
                    key: key.clone(),
                    turn_id: Some(turn_id.clone()),
                    transition: TranscriptLifecycleTransition::DeleteRaw,
                    reason: "v32_delete_raw".to_string(),
                    requested_by: subject_id.to_string(),
                    requested_at: now_secs,
                };
                let (report, learning_work_enqueued) =
                    self.apply_transcript_lifecycle(subject_id, &req)?;
                let has_cp = self
                    .engine
                    .get_json_value(crate::store_internal::compaction::CHECKPOINT, &cp_key)?
                    .is_some();
                let changed_total = report.affected_turns.saturating_add(affected_items);
                return Ok(V32DeleteRawReport {
                    deleted_blobs,
                    affected_items,
                    affected_turns: report.affected_turns,
                    invalidated_compaction_checkpoint: had_cp && !has_cp,
                    mutation_report: StoreMutationBatchReport {
                        transaction_id: format!("v33-delete-raw:{}:{now_secs}", turn_id),
                        admitted: true,
                        committed: report.affected_turns > 0,
                        mutations: changed_total,
                        events: changed_total,
                        changed_json: changed_total,
                        changed_blobs: deleted_blobs,
                        learning_work_enqueued,
                        budget_report: crate::StoreMutationBudgetReport::default(),
                        event_ids: Vec::new(),
                    },
                });
            }
        }
        if matches!(granularity, TranscriptLifecycleGranularity::Conversation)
            && self
                .load_conversation_recall_manifest(key, subject_id)?
                .1
                .is_some()
        {
            let settled_headers = self.list_settled_turn_headers(key, subject_id)?;
            let mut deleted_blobs = 0usize;
            let mut affected_items = 0usize;
            for h in &settled_headers {
                if h.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                    let items = self.load_turn_items(subject_id, h)?;
                    affected_items += items.len();
                    deleted_blobs += items
                        .iter()
                        .map(|i| i.owned_blob_keys().len())
                        .sum::<usize>();
                }
            }
            let cp_key = catalog_head_key(key, subject_id);
            let had_cp = self
                .engine
                .get_json_value(crate::store_internal::compaction::CHECKPOINT, &cp_key)?
                .is_some();
            let req = TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: None,
                transition: TranscriptLifecycleTransition::DeleteRaw,
                reason: "v32_delete_raw_conversation".to_string(),
                requested_by: subject_id.to_string(),
                requested_at: now_secs,
            };
            let (report, learning_work_enqueued) =
                self.apply_transcript_lifecycle(subject_id, &req)?;
            let mut affected_turns = report.affected_turns;
            // Also tombstone any active open turn if one existed alongside settled turns.
            let meta_key = ConversationMeta::storage_key_for(key, subject_id);
            if let Some(raw_meta) = self
                .engine
                .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
            {
                let meta: ConversationMeta = decode_json_value(raw_meta)?;
                if let Some(open_turn_id) = meta.active_turn_id {
                    let open_rep = self.v32_delete_raw(
                        subject_id,
                        key,
                        &TranscriptLifecycleGranularity::Turn {
                            turn_id: open_turn_id,
                        },
                        now_secs,
                    )?;
                    deleted_blobs += open_rep.deleted_blobs;
                    affected_items += open_rep.affected_items;
                    affected_turns += open_rep.affected_turns;
                }
            }
            let has_cp = self
                .engine
                .get_json_value(crate::store_internal::compaction::CHECKPOINT, &cp_key)?
                .is_some();
            let changed_total = affected_turns.saturating_add(affected_items);
            return Ok(V32DeleteRawReport {
                deleted_blobs,
                affected_items,
                affected_turns,
                invalidated_compaction_checkpoint: had_cp && !has_cp,
                mutation_report: StoreMutationBatchReport {
                    transaction_id: format!("v33-delete-raw:{}:{now_secs}", key.conversation_id),
                    admitted: true,
                    committed: affected_turns > 0,
                    mutations: changed_total,
                    events: changed_total,
                    changed_json: changed_total,
                    changed_blobs: deleted_blobs,
                    learning_work_enqueued,
                    budget_report: crate::StoreMutationBudgetReport::default(),
                    event_ids: Vec::new(),
                },
            });
        }

        let mut deleted_blobs = 0usize;
        let mut affected_items = 0usize;
        let mut affected_turns = 0usize;
        let mut invalidated_compaction_checkpoint = false;
        let mut _turn_ids_for_canonical_withdrawal = Vec::new();
        let mut affected_run_ids = std::collections::BTreeSet::new();

        // Phase A: atomically tombstone v32 headers/items, erase exclusive blobs, clear search
        // terms, erase matching transcript attrs & gateway_response_turn_map, and CAS-invalidate
        // overlapping compaction checkpoints.
        let mutation_report = {
            let _guard = self.lock_transaction("v32_delete_raw")?;
            let mut preconditions = Vec::new();
            let mut mutations = Vec::new();
            let mut min_affected_item_seq = u64::MAX;
            let mut min_affected_turn_seq = u64::MAX;
            let mut cleared_open_turn_ids = Vec::new();
            let mut deleted_item_targets: Vec<(String, String)> = Vec::new();

            match granularity {
                TranscriptLifecycleGranularity::Item { turn_id, item_id } => {
                    let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
                    let raw_header = self
                        .engine
                        .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                        .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
                    let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
                    preconditions.push(StoreJsonPrecondition::Exact {
                        namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                        key: turn_key.clone(),
                        value: raw_header,
                    });
                    let items = self.load_turn_items(subject_id, &header)?;
                    let mut item = items
                        .into_iter()
                        .find(|candidate| &candidate.item_id == item_id)
                        .ok_or_else(|| Error::config_code(STAGE, "transcript_item_not_found"))?;
                    if let TranscriptItemPayload::WorkMilestone(body) = &item.payload {
                        affected_run_ids.insert(body.run_id.clone());
                    }
                    let item_key = item.storage_key();
                    if let Some(raw_item) = self
                        .engine
                        .get_json_value(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
                    {
                        preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                            key: item_key.clone(),
                            value: raw_item,
                        });
                    }
                    min_affected_item_seq = item.item_seq;
                    min_affected_turn_seq = item.turn_seq;
                    let blobs = item.redact_raw_tombstone();
                    for blob_key in blobs {
                        mutations.push(StoreEngineMutation::DeleteBlob {
                            namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                            key: blob_key,
                        });
                        deleted_blobs += 1;
                    }
                    self.clear_item_message_index_row(&item, &mut mutations)?;
                    mutations.push(StoreEngineMutation::PutJson {
                        namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                        key: item_key,
                        value: to_json_value(&item)?,
                    });
                    deleted_item_targets.push((turn_id.clone(), item_id.clone()));
                    if !header.turn_phase.is_open()
                        && header.mark_single_item_raw_deleted(item_id, now_secs)
                    {
                        header.validate_header()?;
                        let header_value = to_json_value(&header)?;
                        mutations.push(StoreEngineMutation::PutJson {
                            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                            key: turn_key.clone(),
                            value: header_value.clone(),
                        });
                        if let Ok(page_id) = Self::conversation_page_for_sequence(header.turn_seq) {
                            if let Ok((_, Some(page), Some(page_before))) =
                                self.load_conversation_transcript_page(key, subject_id, page_id)
                            {
                                let updated_addr = RecallIndexAddress::json(
                                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                                    &turn_key,
                                    next_entry_revision(
                                        &page.entries,
                                        RecallIndexAddressKind::Json,
                                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                                        &turn_key,
                                    ),
                                    header.updated_at,
                                    &header_value,
                                )?;
                                let next_entries =
                                    replace_recall_index_address(&page.entries, updated_addr);
                                let (page_ns, page_key, page_val, _) = self
                                    .plan_conversation_transcript_page(
                                        key,
                                        subject_id,
                                        page_id,
                                        Some(&page),
                                        Some(page_before.clone()),
                                        next_entries,
                                    )?;
                                preconditions.push(StoreJsonPrecondition::Exact {
                                    namespace: page_ns.to_string(),
                                    key: page_key.clone(),
                                    value: page_before,
                                });
                                mutations.push(StoreEngineMutation::PutJson {
                                    namespace: page_ns.to_string(),
                                    key: page_key,
                                    value: page_val,
                                });
                            }
                        }
                        let binding_key = recall_owner_scope_binding_key(
                            "json",
                            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                            &turn_key,
                        )?;
                        if let Some(binding_before) = self
                            .engine
                            .get_json_value(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?
                        {
                            let content_digest = RecallIndexAddress::json(
                                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                                &turn_key,
                                1,
                                0,
                                &header_value,
                            )?
                            .content_sha256;
                            let next_binding = RecallOwnerScopeBinding::build(
                                &key.memory_space_id,
                                subject_id,
                                "json",
                                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                                &turn_key,
                                &content_digest,
                            )?;
                            preconditions.push(StoreJsonPrecondition::Exact {
                                namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                                key: binding_key.clone(),
                                value: binding_before,
                            });
                            mutations.push(StoreEngineMutation::PutJson {
                                namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                                key: binding_key,
                                value: to_json_value(&next_binding)?,
                            });
                        }
                        if let (_, Some(manifest), manifest_before) =
                            self.load_conversation_recall_manifest(key, subject_id)?
                        {
                            let head_plan = self.plan_conversation_head(
                                key,
                                subject_id,
                                Some(&manifest),
                                manifest_before,
                                manifest.turn_count,
                                manifest.last_sequence,
                            )?;
                            let next_manifest: ConversationRecallManifest =
                                decode_json_value(head_plan.2.clone())?;
                            let mut all_headers =
                                self.list_settled_turn_headers(key, subject_id)?;
                            for existing in &mut all_headers {
                                if existing.turn_id == header.turn_id {
                                    *existing = header.clone();
                                }
                            }
                            let catalog_head = Self::transcript_catalog_head_from_headers(
                                &next_manifest,
                                &all_headers,
                            )?;
                            let mut catalog_plans = vec![head_plan];
                            catalog_plans.extend(
                                self.plan_catalog_updates(std::slice::from_ref(&catalog_head))?,
                            );
                            for (ns, k, v, before) in catalog_plans {
                                preconditions.push(match before {
                                    Some(value) => StoreJsonPrecondition::Exact {
                                        namespace: ns.to_string(),
                                        key: k.clone(),
                                        value,
                                    },
                                    None => StoreJsonPrecondition::Absent {
                                        namespace: ns.to_string(),
                                        key: k.clone(),
                                    },
                                });
                                mutations.push(StoreEngineMutation::PutJson {
                                    namespace: ns.to_string(),
                                    key: k,
                                    value: v,
                                });
                            }
                        }
                    }
                    affected_items = 1;
                }
                TranscriptLifecycleGranularity::Turn { turn_id } => {
                    let (blobs, items_count, min_item, turn_seq, was_open, run_ids) = self
                        .stage_turn_delete_raw(
                            subject_id,
                            key,
                            turn_id,
                            now_secs,
                            &mut preconditions,
                            &mut mutations,
                        )?;
                    deleted_blobs += blobs;
                    affected_items += items_count;
                    affected_turns = 1;
                    min_affected_item_seq = min_item;
                    min_affected_turn_seq = turn_seq;
                    affected_run_ids.extend(run_ids);
                    if was_open {
                        cleared_open_turn_ids.push(turn_id.clone());
                    } else {
                        _turn_ids_for_canonical_withdrawal.push(turn_id.clone());
                    }
                }
                TranscriptLifecycleGranularity::Conversation => {
                    let turn_prefix = format!(
                        "{}__{}",
                        encode_labeled_prefix("subject", subject_id),
                        key.turn_storage_key_prefix()
                    );
                    let turn_keys = self.engine.list_json_keys_by_prefix_window(
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        &turn_prefix,
                        None,
                        usize::MAX,
                    )?;
                    for turn_key in turn_keys {
                        let Some(raw) = self
                            .engine
                            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                        else {
                            continue;
                        };
                        let header: TranscriptTurnHeader = decode_json_value(raw)?;
                        let (blobs, items_count, min_item, turn_seq, was_open, run_ids) = self
                            .stage_turn_delete_raw(
                                subject_id,
                                key,
                                &header.turn_id,
                                now_secs,
                                &mut preconditions,
                                &mut mutations,
                            )?;
                        deleted_blobs += blobs;
                        affected_items += items_count;
                        affected_turns += 1;
                        min_affected_item_seq = min_affected_item_seq.min(min_item);
                        min_affected_turn_seq = min_affected_turn_seq.min(turn_seq);
                        affected_run_ids.extend(run_ids);
                        if was_open {
                            cleared_open_turn_ids.push(header.turn_id);
                        } else {
                            _turn_ids_for_canonical_withdrawal.push(header.turn_id);
                        }
                    }
                }
            }

            if !cleared_open_turn_ids.is_empty() {
                let meta_key = ConversationMeta::storage_key_for(key, subject_id);
                if let Some(raw_meta) = self
                    .engine
                    .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
                {
                    let mut meta: ConversationMeta = decode_json_value(raw_meta.clone())?;
                    if meta
                        .active_turn_id
                        .as_ref()
                        .is_some_and(|active| cleared_open_turn_ids.contains(active))
                    {
                        preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: CONVERSATION_META_NAMESPACE.to_string(),
                            key: meta_key.clone(),
                            value: raw_meta,
                        });
                        meta.active_turn_id = None;
                        meta.revision = meta.revision.saturating_add(1);
                        meta.updated_at = meta.updated_at.max(now_secs);
                        meta.validate()?;
                        mutations.push(StoreEngineMutation::PutJson {
                            namespace: CONVERSATION_META_NAMESPACE.to_string(),
                            key: meta_key,
                            value: to_json_value(&meta)?,
                        });
                    }
                }
            }

            // Erase gateway_response_turn_map entries pointing to deleted turns.
            if matches!(
                granularity,
                TranscriptLifecycleGranularity::Turn { .. }
                    | TranscriptLifecycleGranularity::Conversation
            ) {
                let gw_prefix =
                    GatewayResponseTurnMapRecord::scope_prefix(&key.memory_space_id, subject_id);
                let gw_keys = self.engine.list_json_keys_by_prefix_window(
                    GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
                    &gw_prefix,
                    None,
                    usize::MAX,
                )?;
                for gw_key in gw_keys {
                    let Some(raw_gw) = self
                        .engine
                        .get_json_value(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &gw_key)?
                    else {
                        continue;
                    };
                    if let Ok(rec) =
                        decode_json_value::<GatewayResponseTurnMapRecord>(raw_gw.clone())
                    {
                        let matches_target = rec.mounted_subject_id == subject_id
                            && &rec.key == key
                            && match granularity {
                                TranscriptLifecycleGranularity::Turn { turn_id } => {
                                    rec.turn_id == *turn_id
                                }
                                TranscriptLifecycleGranularity::Conversation => true,
                                TranscriptLifecycleGranularity::Item { .. } => false,
                            };
                        if matches_target {
                            preconditions.push(StoreJsonPrecondition::Exact {
                                namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                                key: gw_key.clone(),
                                value: raw_gw,
                            });
                            mutations.push(StoreEngineMutation::DeleteJson {
                                namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                                key: gw_key,
                            });
                        }
                    }
                }
            }

            // Erase matching conversation_transcript_attr entries (single-item, turn, or conversation)
            // and keep ConversationTranscriptAuxManifest + RecallOwnerScopeBinding consistent.
            let attr_prefix = transcript_attr_storage_key_prefix(key, subject_id);
            let attr_keys = self.engine.list_json_keys_by_prefix_window(
                "conversation_transcript_attr",
                &attr_prefix,
                None,
                usize::MAX,
            )?;
            let mut deleted_attrs_by_turn: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for attr_key in attr_keys {
                let Some(raw_attr) = self
                    .engine
                    .get_json_value("conversation_transcript_attr", &attr_key)?
                else {
                    continue;
                };
                if let Ok(env) = decode_json_value::<TranscriptAttrEnvelope>(raw_attr.clone()) {
                    if &env.target.key != key {
                        continue;
                    }
                    let delete_attr = match granularity {
                        TranscriptLifecycleGranularity::Conversation => true,
                        TranscriptLifecycleGranularity::Turn { turn_id } => {
                            env.target.turn_id == *turn_id
                        }
                        TranscriptLifecycleGranularity::Item { .. } => {
                            deleted_item_targets.iter().any(|(tid, iid)| {
                                env.target.turn_id == *tid
                                    && env.target.message_id.as_deref() == Some(iid.as_str())
                            })
                        }
                    };
                    if delete_attr {
                        preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: "conversation_transcript_attr".to_string(),
                            key: attr_key.clone(),
                            value: raw_attr,
                        });
                        mutations.push(StoreEngineMutation::DeleteJson {
                            namespace: "conversation_transcript_attr".to_string(),
                            key: attr_key.clone(),
                        });
                        let binding_key = recall_owner_scope_binding_key(
                            "json",
                            "conversation_transcript_attr",
                            &attr_key,
                        )?;
                        if let Some(raw_binding) = self
                            .engine
                            .get_json_value(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?
                        {
                            preconditions.push(StoreJsonPrecondition::Exact {
                                namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                                key: binding_key.clone(),
                                value: raw_binding,
                            });
                            mutations.push(StoreEngineMutation::DeleteJson {
                                namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.to_string(),
                                key: binding_key,
                            });
                        }
                        deleted_attrs_by_turn
                            .entry(env.target.turn_id)
                            .or_default()
                            .push(attr_key);
                    }
                }
            }
            for (attr_turn_id, removed_keys) in deleted_attrs_by_turn {
                let (_, aux, aux_before) =
                    self.load_conversation_transcript_aux(key, subject_id, &attr_turn_id)?;
                if let (Some(aux), Some(aux_before)) = (aux, aux_before) {
                    let mut remaining = aux.entries.clone();
                    for removed_key in &removed_keys {
                        remaining = remove_recall_index_address(
                            &remaining,
                            RecallIndexAddressKind::Json,
                            "conversation_transcript_attr",
                            removed_key,
                        );
                    }
                    if remaining != aux.entries {
                        let (aux_ns, aux_key, aux_val, _) = self.plan_conversation_transcript_aux(
                            key,
                            subject_id,
                            &attr_turn_id,
                            Some(&aux),
                            Some(aux_before.clone()),
                            remaining,
                        )?;
                        preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: aux_ns.to_string(),
                            key: aux_key.clone(),
                            value: aux_before,
                        });
                        mutations.push(StoreEngineMutation::PutJson {
                            namespace: aux_ns.to_string(),
                            key: aux_key,
                            value: aux_val,
                        });
                    }
                }
            }

            // Erase composite-scoped task_artifact records linked to deleted WorkMilestone run_ids.
            for run_id in &affected_run_ids {
                let art_prefix =
                    crate::store_internal::unified_transcript::scoped_task_artifact_prefix(
                        &key.memory_space_id,
                        subject_id,
                        run_id,
                    );
                let art_keys = self.engine.list_json_keys_by_prefix_window(
                    "task_artifact",
                    &art_prefix,
                    None,
                    usize::MAX,
                )?;
                for art_key in art_keys {
                    if let Some(raw_art) = self.engine.get_json_value("task_artifact", &art_key)? {
                        preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: "task_artifact".to_string(),
                            key: art_key.clone(),
                            value: raw_art,
                        });
                        mutations.push(StoreEngineMutation::DeleteJson {
                            namespace: "task_artifact".to_string(),
                            key: art_key,
                        });
                    }
                }
            }

            // Invalidate compaction checkpoint atomically with CAS precondition if affected prefix overlaps.
            let cp_key = catalog_head_key(key, subject_id);
            if let Some(raw_cp) = self
                .engine
                .get_json_value(crate::store_internal::compaction::CHECKPOINT, &cp_key)?
            {
                if let Ok(stored) = decode_json_value::<
                    crate::store_internal::compaction::StoredCheckpoint,
                >(raw_cp.clone())
                {
                    let cp = &stored.checkpoint;
                    if min_affected_turn_seq <= cp.through_sequence
                        || (cp.through_item_seq > 0 && min_affected_item_seq <= cp.through_item_seq)
                    {
                        preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: crate::store_internal::compaction::CHECKPOINT.to_string(),
                            key: cp_key.clone(),
                            value: raw_cp,
                        });
                        mutations.push(StoreEngineMutation::DeleteJson {
                            namespace: crate::store_internal::compaction::CHECKPOINT.to_string(),
                            key: cp_key,
                        });
                        invalidated_compaction_checkpoint = true;
                    }
                }
            }

            let tx = StoreTransactionRequest::new(
                format!("v32-delete-raw:{}:{now_secs}", key.conversation_id),
                preconditions,
                mutations,
                None,
            );
            let admission = self.current_store_transaction_admission()?;
            let tx_report = self.engine.commit_transaction_admitted(&tx, &admission)?;
            tx_report_to_batch_report(tx_report, tx.mutations.len())
        };

        Ok(V32DeleteRawReport {
            deleted_blobs,
            affected_items,
            affected_turns,
            invalidated_compaction_checkpoint,
            mutation_report,
        })
    }

    pub fn v32_verify_raw_deleted(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        turn_id: &str,
    ) -> Result<()> {
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
        header.validate_header()?;
        let whole_turn_deleted = header.lifecycle_state == TranscriptLifecycleState::RawDeleted;
        if whole_turn_deleted {
            if header.redaction_state != TranscriptRedactionState::RawDeleted
                || header.execution_observation.is_some()
                || header.learning_evidence.is_some()
                || header.external_content_manifest.is_some()
                || !header.perception_source_uses.is_empty()
                || header.host_refs.iter().any(|r| r.label.is_some())
            {
                return Err(Error::config_code(
                    STAGE,
                    "raw_deleted_turn_header_retains_sensitive_fields",
                ));
            }
        }
        let items = self.load_turn_items(subject_id, &header)?;
        let mut verified_deleted_items = 0usize;
        let all_blob_keys = self
            .engine
            .list_blob_keys(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE)?;
        for item in &items {
            item.validate_item()?;
            if whole_turn_deleted
                && (item.lifecycle_state != TranscriptLifecycleState::RawDeleted
                    || item.redaction_state != TranscriptRedactionState::RawDeleted)
            {
                return Err(Error::config_code(
                    STAGE,
                    "raw_deleted_turn_retains_live_item",
                ));
            }
            if item.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                continue;
            }
            verified_deleted_items += 1;
            let item_blob_prefix = format!(
                "{}__{}__{}__{}__",
                encode_labeled_prefix("subject", subject_id),
                key.storage_key(),
                encode_labeled_prefix("turn", turn_id),
                encode_labeled_prefix("item", &item.item_id),
            );
            if all_blob_keys
                .iter()
                .any(|bk| bk.starts_with(&item_blob_prefix))
            {
                return Err(Error::config_code(
                    STAGE,
                    "raw_deleted_item_exclusive_blob_still_present",
                ));
            }
            let locator = TranscriptLocator {
                key: item.key.clone(),
                mounted_subject_id: item.mounted_subject_id.clone(),
                turn_id: item.turn_id.clone(),
                message_id: Some(item.item_id.clone()),
                turn_sequence: item.turn_seq,
                observed_at: item.observed_at,
            };
            let idx_key = search_message_manifest_key(&locator);
            if let Some(raw_idx) = self
                .engine
                .get_json_value(MESSAGE_INDEX_NAMESPACE, &idx_key)?
            {
                let row: MessageIndexRow = decode_json_value(raw_idx)?;
                if !row.terms.is_empty() || row.redaction != TranscriptRedactionState::RawDeleted {
                    return Err(Error::config_code(
                        STAGE,
                        "raw_deleted_item_retains_search_terms",
                    ));
                }
            }
        }
        if !whole_turn_deleted && verified_deleted_items == 0 {
            return Err(Error::config_code(STAGE, "no_raw_deleted_content_in_turn"));
        }
        if whole_turn_deleted {
            let gw_prefix =
                GatewayResponseTurnMapRecord::scope_prefix(&key.memory_space_id, subject_id);
            let gw_keys = self.engine.list_json_keys_by_prefix_window(
                GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
                &gw_prefix,
                None,
                usize::MAX,
            )?;
            for gw_key in gw_keys {
                if let Some(raw_gw) = self
                    .engine
                    .get_json_value(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &gw_key)?
                {
                    if let Ok(rec) = decode_json_value::<GatewayResponseTurnMapRecord>(raw_gw) {
                        if rec.mounted_subject_id == subject_id
                            && &rec.key == key
                            && rec.turn_id == turn_id
                        {
                            return Err(Error::config_code(
                                STAGE,
                                "raw_deleted_turn_retains_gateway_response_map",
                            ));
                        }
                    }
                }
            }
            let attr_keys = self.engine.list_json_keys_by_prefix_window(
                "conversation_transcript_attr",
                "",
                None,
                usize::MAX,
            )?;
            for attr_key in attr_keys {
                if let Some(raw_attr) = self
                    .engine
                    .get_json_value("conversation_transcript_attr", &attr_key)?
                {
                    if let Ok(env) = decode_json_value::<TranscriptAttrEnvelope>(raw_attr) {
                        if &env.target.key == key && env.target.turn_id == turn_id {
                            return Err(Error::config_code(
                                STAGE,
                                "raw_deleted_turn_retains_transcript_attr",
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn stage_turn_delete_raw(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        turn_id: &str,
        now_secs: u64,
        preconditions: &mut Vec<StoreJsonPrecondition>,
        mutations: &mut Vec<StoreEngineMutation>,
    ) -> Result<(usize, usize, u64, u64, bool, Vec<String>)> {
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
        preconditions.push(StoreJsonPrecondition::Exact {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
            value: raw_header,
        });
        let was_open = header.turn_phase.is_open();
        let items = self.load_turn_items(subject_id, &header)?;
        let items_count = items.len();
        let mut blobs_deleted = 0usize;
        let mut min_item_seq = u64::MAX;
        let mut run_ids = Vec::new();

        for mut item in items {
            min_item_seq = min_item_seq.min(item.item_seq);
            if let TranscriptItemPayload::WorkMilestone(body) = &item.payload {
                run_ids.push(body.run_id.clone());
            }
            let blobs = item.redact_raw_tombstone();
            for blob_key in blobs {
                mutations.push(StoreEngineMutation::DeleteBlob {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                    key: blob_key,
                });
                blobs_deleted += 1;
            }
            self.clear_item_message_index_row(&item, mutations)?;
            mutations.push(StoreEngineMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: item.storage_key(),
                value: to_json_value(&item)?,
            });
        }
        if was_open {
            header.turn_phase = TurnPhase::Settled(TurnTerminalStatus::Cancelled);
            header.open_tool_call_ids.clear();
            header.open_seen_tool_call_ids.clear();
            header.open_tool_result_digests.clear();
            header.settled_at = Some(now_secs);
            if header.canonical_turn_digest.is_none() {
                header.canonical_turn_digest = Some(format!(
                    "sha256:{:x}",
                    Sha256::digest(format!("raw-deleted-open:{turn_key}:{now_secs}").as_bytes())
                ));
            }
        }
        header.lifecycle_state = TranscriptLifecycleState::RawDeleted;
        header.redaction_state = TranscriptRedactionState::RawDeleted;
        header.execution_observation = None;
        header.learning_evidence = None;
        header.external_content_manifest = None;
        header.perception_source_uses.clear();
        header.selection_receipt_id = None;
        for host_ref in &mut header.host_refs {
            host_ref.label = None;
        }
        header.updated_at = header.updated_at.max(now_secs);
        header.validate_header()?;
        mutations.push(StoreEngineMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key,
            value: to_json_value(&header)?,
        });
        Ok((
            blobs_deleted,
            items_count,
            min_item_seq,
            header.turn_seq,
            was_open,
            run_ids,
        ))
    }

    pub(super) fn clear_item_message_index_row(
        &self,
        item: &TranscriptItemRecord,
        mutations: &mut Vec<StoreEngineMutation>,
    ) -> Result<()> {
        let locator = TranscriptLocator {
            key: item.key.clone(),
            mounted_subject_id: item.mounted_subject_id.clone(),
            turn_id: item.turn_id.clone(),
            message_id: Some(item.item_id.clone()),
            turn_sequence: item.turn_seq,
            observed_at: item.observed_at,
        };
        let idx_key = search_message_manifest_key(&locator);
        if let Some(raw_existing) = self
            .engine
            .get_json_value(MESSAGE_INDEX_NAMESPACE, &idx_key)?
        {
            let preserved_seq = decode_json_value::<MessageIndexRow>(raw_existing)
                .map(|row| row.message_sequence)
                .unwrap_or(item.item_seq);
            let cleared = MessageIndexRow {
                locator,
                message_sequence: preserved_seq,
                lifecycle: TranscriptLifecycleState::RawDeleted,
                redaction: TranscriptRedactionState::RawDeleted,
                terms: Vec::new(),
                indexed_truncated: false,
            };
            mutations.push(StoreEngineMutation::PutJson {
                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                key: idx_key,
                value: to_json_value(&cleared)?,
            });
        }
        Ok(())
    }
}
