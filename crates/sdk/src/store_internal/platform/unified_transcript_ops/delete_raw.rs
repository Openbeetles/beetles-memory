//! Three-level `DeleteRaw` privacy withdrawal closure and `v32_verify_raw_deleted`
//! (split from `query_and_lifecycle.rs` to stay <= 800 lines).

use super::*;
use crate::store_internal::message_index::{MessageIndexRow, NAMESPACE as MESSAGE_INDEX_NAMESPACE};
use crate::store_internal::transcript_query::{catalog_head_key, search_message_manifest_key};
use crate::store_internal::unified_transcript::{
    GatewayResponseTurnMapRecord, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
};
use bm_core::memory::{
    TranscriptAttrEnvelope, TranscriptItemPayload, TranscriptItemRecord,
    TranscriptLifecycleGranularity, TranscriptLifecycleRequest, TranscriptLifecycleState,
    TranscriptLifecycleTransition, TranscriptLocator, TranscriptRedactionState,
    TranscriptTurnHeader,
};

impl StorePlatform {
    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_delete_raw(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        now_secs: u64,
    ) -> Result<V32DeleteRawReport> {
        self.delete_raw_in_scope(subject_id, key, granularity, now_secs, None)
    }

    pub(super) fn delete_raw_in_scope(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        now_secs: u64,
        access: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<V32DeleteRawReport> {
        let now_secs = now_secs.max(1);
        let TranscriptLifecycleGranularity::Item { turn_id, item_id } = granularity else {
            let req = TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: match granularity {
                    TranscriptLifecycleGranularity::Turn { turn_id } => Some(turn_id.clone()),
                    _ => None,
                },
                transition: TranscriptLifecycleTransition::DeleteRaw,
                reason: "delete_raw".into(),
                requested_by: access
                    .map_or(subject_id, |s| s.actor().subject_id.as_str())
                    .into(),
                requested_at: now_secs,
            };
            let (report, affected_items, invalidated_compaction_checkpoint, batch) =
                self.apply_scoped_transcript_lifecycle(subject_id, &req, access)?;
            let mutation_report = batch.unwrap_or_else(empty_lifecycle_report);
            return Ok(V32DeleteRawReport {
                deleted_blobs: mutation_report.changed_blobs,
                affected_items,
                affected_turns: report.affected_turns,
                invalidated_compaction_checkpoint,
                mutation_report,
            });
        };
        let mut deleted_blobs = 0usize;
        let mut invalidated_compaction_checkpoint = false;
        let mut affected_run_ids = std::collections::BTreeSet::new();

        // Phase A: atomically tombstone v32 headers/items, erase exclusive blobs, clear search
        // terms, erase matching transcript attrs & gateway_response_turn_map, and CAS-invalidate
        // overlapping compaction checkpoints.
        let mutation_report = {
            let _guard = self.lock_transaction("v32_delete_raw")?;
            let mut preconditions = Vec::new();
            let mut mutations = Vec::new();
            let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
            let raw_header = self
                .engine
                .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
            let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
            if access.is_some_and(|scope| !scope.permits_turn_header(&header)) {
                return Err(Error::not_found(STAGE, "turn not found"));
            }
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
            if item.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                return Ok(V32DeleteRawReport {
                    deleted_blobs: 0,
                    affected_turns: 0,
                    affected_items: 0,
                    invalidated_compaction_checkpoint: false,
                    mutation_report: empty_lifecycle_report(),
                });
            }
            preconditions.push(StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.into(),
                key: item_key.clone(),
                value: to_json_value(&item)?,
            });
            let min_affected_item_seq = item.item_seq;
            let min_affected_turn_seq = item.turn_seq;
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
            item.validate_item()?;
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
                let page_id = Self::conversation_page_for_sequence(header.turn_seq)?;
                let (_, Some(page), Some(page_before)) =
                    self.load_conversation_transcript_page(key, subject_id, page_id)?
                else {
                    return Err(Error::config_code(STAGE, "missing_turn_page"));
                };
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
                let next_entries = replace_recall_index_address(&page.entries, updated_addr);
                let (page_ns, page_key, page_val, _) = self.plan_conversation_transcript_page(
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
                let (_, Some(manifest), manifest_before) =
                    self.load_conversation_recall_manifest(key, subject_id)?
                else {
                    return Err(Error::config_code(STAGE, "missing_conversation_manifest"));
                };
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
                let mut all_headers = self.list_settled_turn_headers(key, subject_id)?;
                for existing in &mut all_headers {
                    if existing.turn_id == header.turn_id {
                        *existing = header.clone();
                    }
                }
                let catalog_head =
                    Self::transcript_catalog_head_from_headers(&next_manifest, &all_headers)?;
                let mut catalog_plans = vec![head_plan];
                catalog_plans
                    .extend(self.plan_catalog_updates(std::slice::from_ref(&catalog_head))?);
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
                let env = decode_json_value::<TranscriptAttrEnvelope>(raw_attr.clone())?;
                if &env.target.key != key {
                    return Err(Error::config_code(STAGE, "attribute_owner_mismatch"));
                }
                let delete_attr = env.target.turn_id == *turn_id
                    && env.target.message_id.as_deref() == Some(item_id.as_str());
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
                let stored = decode_json_value::<
                    crate::store_internal::compaction::StoredCheckpoint,
                >(raw_cp.clone())?;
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
            affected_items: 1,
            affected_turns: 0,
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

pub(super) fn empty_lifecycle_report() -> StoreMutationBatchReport {
    StoreMutationBatchReport {
        transaction_id: String::new(),
        admitted: false,
        committed: false,
        mutations: 0,
        events: 0,
        changed_json: 0,
        changed_blobs: 0,
        learning_work_enqueued: false,
        budget_report: crate::StoreMutationBudgetReport::default(),
        event_ids: Vec::new(),
    }
}
