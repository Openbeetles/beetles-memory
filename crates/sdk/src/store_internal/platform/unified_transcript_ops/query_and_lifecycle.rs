use super::*;
use crate::store_internal::message_index::{MessageIndexRow, NAMESPACE as MESSAGE_INDEX_NAMESPACE};
use crate::store_internal::transcript_query::{catalog_head_key, search_message_manifest_key};
use crate::store_internal::unified_transcript::{
    GatewayResponseTurnMapRecord, CONVERSATION_META_NAMESPACE,
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
};
use bm_core::budget::TranscriptGovernanceBudget;
use sha2::{Digest, Sha256};

impl StorePlatform {
    pub fn v32_read_conversation_meta(
        &self,
        subject_id: &str,
        key: &ConversationKey,
    ) -> Result<Option<ConversationMeta>> {
        key.validate()?;
        let meta_key = ConversationMeta::storage_key_for(key, subject_id);
        self.read_v32_meta(&meta_key)
    }

    /// Lists blank v32 conversations (`last_settled_turn_seq == 0`) created via
    /// `create_conversation` so they immediately appear in `list_conversations`.
    pub fn v32_list_blank_conversation_metas(
        &self,
        subject_id: &str,
        memory_space_id: &str,
        channel_id: Option<&str>,
        include_archived: bool,
        limit: usize,
    ) -> Result<Vec<ConversationMeta>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let prefix = match channel_id {
            Some(ch) => format!(
                "{}__{}__{}__",
                encode_labeled_prefix("subject", subject_id),
                encode_labeled_prefix("ms", memory_space_id),
                encode_labeled_prefix("ch", ch),
            ),
            None => format!(
                "{}__{}__",
                encode_labeled_prefix("subject", subject_id),
                encode_labeled_prefix("ms", memory_space_id),
            ),
        };
        let keys = self.engine.list_json_keys_by_prefix_window(
            CONVERSATION_META_NAMESPACE,
            &prefix,
            None,
            usize::MAX,
        )?;
        let mut out = Vec::new();
        for key in keys {
            let Some(raw) = self
                .engine
                .get_json_value(CONVERSATION_META_NAMESPACE, &key)?
            else {
                continue;
            };
            let meta: ConversationMeta = decode_json_value(raw)?;
            if meta.mounted_subject_id != subject_id
                || meta.key.memory_space_id != memory_space_id
                || meta.last_settled_turn_seq > 0
            {
                continue;
            }
            if channel_id.is_some_and(|ch| meta.key.channel_id != ch) {
                continue;
            }
            if !include_archived
                && meta.lifecycle != bm_core::memory::ConversationLifecycleState::Active
            {
                continue;
            }
            out.push(meta);
        }
        out.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.key.conversation_id.cmp(&a.key.conversation_id))
        });
        out.truncate(limit);
        Ok(out)
    }

    pub fn v32_bind_gateway_response_turn(
        &self,
        subject_id: &str,
        response_id: &str,
        key: &ConversationKey,
        turn_id: &str,
        now_secs: u64,
    ) -> Result<()> {
        let _guard = self.lock_transaction("v32_bind_gateway_response_turn")?;
        let record = GatewayResponseTurnMapRecord {
            response_id: response_id.to_string(),
            key: key.clone(),
            mounted_subject_id: subject_id.to_string(),
            turn_id: turn_id.to_string(),
            created_at: now_secs.max(1),
        };
        record.validate()?;
        let storage_key = record.storage_key();
        let tx = StoreTransactionRequest::new(
            format!("v32-gateway-resp-map:{storage_key}"),
            Vec::new(),
            vec![StoreEngineMutation::PutJson {
                namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                key: storage_key,
                value: to_json_value(&record)?,
            }],
            None,
        );
        let admission = self.current_store_transaction_admission()?;
        self.engine.commit_transaction_admitted(&tx, &admission)?;
        Ok(())
    }

    pub fn v32_lookup_gateway_response_turn(
        &self,
        memory_space_id: &str,
        subject_id: &str,
        response_id: &str,
    ) -> Result<Option<(ConversationKey, String)>> {
        if response_id.trim().is_empty() {
            return Ok(None);
        }
        let storage_key =
            GatewayResponseTurnMapRecord::storage_key_for(memory_space_id, subject_id, response_id);
        let Some(raw) = self
            .engine
            .get_json_value(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &storage_key)?
        else {
            return Ok(None);
        };
        let record: GatewayResponseTurnMapRecord = decode_json_value(raw)?;
        record.validate()?;
        Ok(Some((record.key, record.turn_id)))
    }

    pub fn v32_read_turn_items_page(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        turn_id: &str,
        cursor: Option<&TranscriptItemCursor>,
        page_size: usize,
    ) -> Result<TranscriptTurnView> {
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
        if header.item_count == 0 || page_size == 0 {
            return Ok(TranscriptTurnView {
                header,
                items_page: TranscriptItemPage {
                    items: Vec::new(),
                    next_item_cursor: None,
                    has_more: false,
                },
            });
        }
        let prefix = TranscriptItemRecord::conversation_prefix(key, subject_id);
        let after_seq = cursor.map_or(header.first_item_seq.saturating_sub(1), |c| {
            c.after_item_seq
                .max(header.first_item_seq.saturating_sub(1))
        });
        let after_key = if after_seq == 0 {
            None
        } else {
            Some(TranscriptItemRecord::storage_key_for(
                key, subject_id, after_seq,
            ))
        };
        let keys = self.engine.list_json_keys_by_prefix_window(
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
            &prefix,
            after_key.as_deref(),
            page_size.saturating_add(1),
        )?;
        let mut items = Vec::with_capacity(page_size.min(keys.len()));
        let mut has_more = false;
        for item_key in keys {
            let Some(raw) = self
                .engine
                .get_json_value(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
            else {
                continue;
            };
            let item: TranscriptItemRecord = decode_json_value(raw)?;
            if item.item_seq > header.last_item_seq {
                break;
            }
            if item.turn_id != header.turn_id {
                continue;
            }
            if items.len() == page_size {
                has_more = true;
                break;
            }
            items.push(item);
        }
        let next_item_cursor = if has_more {
            items.last().map(|last| TranscriptItemCursor {
                turn_id: header.turn_id.clone(),
                after_item_seq: last.item_seq,
            })
        } else {
            None
        };
        Ok(TranscriptTurnView {
            header,
            items_page: TranscriptItemPage {
                items,
                next_item_cursor,
                has_more,
            },
        })
    }

    pub fn v32_read_transcript_blob(
        &self,
        subject_id: &str,
        query: &ReadTranscriptBlobQuery,
    ) -> Result<TranscriptBlobContent> {
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&query.key, subject_id, &query.turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
        let items = self.load_turn_items(subject_id, &header)?;
        if query.view == TranscriptReplayView::ModelContext
            && (header.turn_phase.is_open()
                || !matches!(
                    header.lifecycle_state,
                    TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                )
                || header.redaction_state != TranscriptRedactionState::RawAvailable)
        {
            return Err(Error::config_code(
                STAGE,
                "transcript_blob_unavailable_for_model_context",
            ));
        }
        let item = items
            .into_iter()
            .find(|candidate| candidate.item_id == query.item_id)
            .ok_or_else(|| Error::config_code(STAGE, "transcript_item_not_found"))?;
        if item.redaction_state != TranscriptRedactionState::RawAvailable {
            return Err(Error::config_code(STAGE, "transcript_item_raw_unavailable"));
        }
        if query.view == TranscriptReplayView::ModelContext
            && (!matches!(
                item.lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            ) || matches!(
                item.authority,
                bm_core::memory::MemoryEvidenceAuthority::PrivateGardenInternal
                    | bm_core::memory::MemoryEvidenceAuthority::SoulGovernance
                    | bm_core::memory::MemoryEvidenceAuthority::OperatorDiagnostic
            ))
        {
            return Err(Error::config_code(
                STAGE,
                "transcript_blob_unavailable_for_model_context",
            ));
        }
        let Some((owned_slot, expected_byte_len, expected_sha256)) =
            item.blob_metadata_for_key(&query.blob_key)
        else {
            return Err(Error::config_code(STAGE, "blob_not_owned_by_item"));
        };
        if owned_slot != query.slot {
            return Err(Error::config_code(STAGE, "blob_slot_mismatch"));
        }
        let bytes = self
            .engine
            .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, &query.blob_key)?
            .ok_or_else(|| Error::config_code(STAGE, "transcript_blob_not_found"))?;
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let byte_len = bytes.len() as u64;
        if byte_len != expected_byte_len || sha256 != expected_sha256 {
            return Err(Error::config_code(
                STAGE,
                "transcript_blob_integrity_mismatch",
            ));
        }
        if query.offset > byte_len {
            return Err(Error::config_code(STAGE, "blob_offset_out_of_bounds"));
        }
        let start = usize::try_from(query.offset)
            .map_err(|_| Error::config_code(STAGE, "blob_offset_out_of_bounds"))?;
        let end = match query.max_bytes {
            Some(0) => return Err(Error::config_code(STAGE, "blob_max_bytes_must_be_positive")),
            Some(limit) => start.saturating_add(limit).min(bytes.len()),
            None => bytes.len(),
        };
        let has_more = (end as u64) < byte_len;
        let slice = if start == 0 && end == bytes.len() {
            bytes
        } else {
            bytes[start..end].to_vec()
        };
        Ok(TranscriptBlobContent {
            blob_key: query.blob_key.clone(),
            slot: owned_slot,
            sha256,
            byte_len,
            offset: query.offset,
            has_more,
            bytes: slice,
        })
    }

    pub fn v32_transition_lifecycle(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        transition: TranscriptLifecycleTransition,
        now_secs: u64,
        budget: &TranscriptGovernanceBudget,
    ) -> Result<V32TransitionLifecycleReport> {
        if transition == TranscriptLifecycleTransition::DeleteRaw {
            let report = self.v32_delete_raw(subject_id, key, granularity, now_secs)?;
            return Ok(V32TransitionLifecycleReport {
                affected_turns: report.affected_turns,
                affected_items: report.affected_items,
                mutation_report: report.mutation_report,
            });
        }
        // Delegate settled Turn/Conversation lifecycle transitions directly to the single-tx
        // governed `apply_transcript_lifecycle` engine (zero two-transaction split).
        match granularity {
            TranscriptLifecycleGranularity::Turn { turn_id } => {
                let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
                let raw = self
                    .engine
                    .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                    .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
                let header: TranscriptTurnHeader = decode_json_value(raw)?;
                if !header.turn_phase.is_open() {
                    reject_explicit_forbidden_restore(transition, header.lifecycle_state)?;
                    let items_count = self.load_turn_items(subject_id, &header)?.len();
                    let req = bm_core::memory::TranscriptLifecycleRequest {
                        key: key.clone(),
                        turn_id: Some(turn_id.clone()),
                        transition,
                        reason: "v33_lifecycle".to_string(),
                        requested_by: subject_id.to_string(),
                        requested_at: now_secs,
                    };
                    let (report, learning_work_enqueued) =
                        self.apply_transcript_lifecycle(subject_id, &req)?;
                    let changed_items = if report.affected_turns > 0 {
                        items_count
                    } else {
                        0
                    };
                    let changed_total = report.affected_turns.saturating_add(changed_items);
                    return Ok(V32TransitionLifecycleReport {
                        affected_turns: report.affected_turns,
                        affected_items: changed_items,
                        mutation_report: StoreMutationBatchReport {
                            transaction_id: format!("v33-lifecycle:{}:{now_secs}", turn_id),
                            admitted: true,
                            committed: report.affected_turns > 0,
                            mutations: changed_total,
                            events: changed_total,
                            changed_json: changed_total,
                            changed_blobs: 0,
                            learning_work_enqueued,
                            budget_report: crate::StoreMutationBudgetReport::default(),
                            event_ids: Vec::new(),
                        },
                    });
                }
            }
            TranscriptLifecycleGranularity::Conversation
                if self
                    .load_conversation_recall_manifest(key, subject_id)?
                    .1
                    .is_some() =>
            {
                let headers = self.list_settled_turn_headers(key, subject_id)?;
                let mut total_items = 0usize;
                for h in &headers {
                    if h.lifecycle_state != TranscriptLifecycleState::RawDeleted
                        && h.lifecycle_state != TranscriptLifecycleState::Superseded
                    {
                        total_items += self.load_turn_items(subject_id, h)?.len();
                    }
                }
                let req = bm_core::memory::TranscriptLifecycleRequest {
                    key: key.clone(),
                    turn_id: None,
                    transition,
                    reason: "v33_lifecycle_conversation".to_string(),
                    requested_by: subject_id.to_string(),
                    requested_at: now_secs,
                };
                let (report, learning_work_enqueued) =
                    self.apply_transcript_lifecycle(subject_id, &req)?;
                let changed_items = if report.affected_turns > 0 {
                    total_items
                } else {
                    0
                };
                let changed_total = report.affected_turns.saturating_add(changed_items);
                return Ok(V32TransitionLifecycleReport {
                    affected_turns: report.affected_turns,
                    affected_items: changed_items,
                    mutation_report: StoreMutationBatchReport {
                        transaction_id: format!("v33-lifecycle:{}:{now_secs}", key.conversation_id),
                        admitted: true,
                        committed: report.affected_turns > 0,
                        mutations: changed_total,
                        events: changed_total,
                        changed_json: changed_total,
                        changed_blobs: 0,
                        learning_work_enqueued,
                        budget_report: crate::StoreMutationBudgetReport::default(),
                        event_ids: Vec::new(),
                    },
                });
            }
            _ => {}
        }

        let _guard = self.lock_transaction("v32_transition_lifecycle")?;
        let now_secs = now_secs.max(1);
        let mut preconditions = Vec::new();
        let mut mutations = Vec::new();
        let mut affected_turns = 0usize;
        let mut affected_items = 0usize;

        match granularity {
            TranscriptLifecycleGranularity::Item { turn_id, item_id } => {
                let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
                let raw_header = self
                    .engine
                    .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                    .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
                let header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
                if transition == TranscriptLifecycleTransition::Restore {
                    if header.lifecycle_state == TranscriptLifecycleState::Superseded {
                        return Err(Error::config_code(
                            STAGE,
                            "superseded_turn_cannot_be_restored",
                        ));
                    }
                    if header.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                        return Err(Error::config_code(STAGE, "raw_deleted_cannot_be_restored"));
                    }
                }
                let items = self.load_turn_items(subject_id, &header)?;
                let mut item = items
                    .into_iter()
                    .find(|candidate| &candidate.item_id == item_id)
                    .ok_or_else(|| Error::config_code(STAGE, "transcript_item_not_found"))?;
                reject_explicit_forbidden_restore(transition, item.lifecycle_state)?;
                let item_key = item.storage_key();
                let raw_item = self
                    .engine
                    .get_json_value(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
                    .ok_or_else(|| Error::config_code(STAGE, "transcript_item_not_found"))?;
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key,
                    value: raw_header,
                });
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item_key.clone(),
                    value: raw_item,
                });
                let (next_life, next_redaction) =
                    transition.states_after(item.lifecycle_state, item.redaction_state);
                item.lifecycle_state = next_life;
                item.redaction_state = next_redaction;
                item.validate_item()?;
                mutations.push(StoreEngineMutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item_key,
                    value: to_json_value(&item)?,
                });
                if !header.turn_phase.is_open() {
                    let index_budget =
                        crate::store_internal::message_index::portable_message_index_budget(budget);
                    for row in
                        MessageIndexRow::for_turn_header_and_items(&header, &[item], &index_budget)?
                    {
                        mutations.push(StoreEngineMutation::PutJson {
                            namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                            key: row.key(),
                            value: to_json_value(&row)?,
                        });
                    }
                }
                affected_items = 1;
            }
            TranscriptLifecycleGranularity::Turn { turn_id } => {
                let (t_count, i_count) = self.stage_turn_lifecycle_transition(
                    subject_id,
                    key,
                    turn_id,
                    transition,
                    true,
                    now_secs,
                    budget,
                    &mut preconditions,
                    &mut mutations,
                )?;
                affected_turns += t_count;
                affected_items += i_count;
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
                    let (t_count, i_count) = self.stage_turn_lifecycle_transition(
                        subject_id,
                        key,
                        &header.turn_id,
                        transition,
                        false,
                        now_secs,
                        budget,
                        &mut preconditions,
                        &mut mutations,
                    )?;
                    affected_turns += t_count;
                    affected_items += i_count;
                }
            }
        }

        let tx = StoreTransactionRequest::new(
            format!("v32-lifecycle:{}:{now_secs}", key.conversation_id),
            preconditions,
            mutations,
            None,
        );
        let admission = self.current_store_transaction_admission()?;
        let tx_report = self.engine.commit_transaction_admitted(&tx, &admission)?;
        drop(_guard);

        Ok(V32TransitionLifecycleReport {
            affected_turns,
            affected_items,
            mutation_report: tx_report_to_batch_report(tx_report, tx.mutations.len()),
        })
    }

    pub fn v32_query_execution_observations(
        &self,
        subject_id: &str,
        query: &TurnExecutionObservationQuery,
    ) -> Result<TurnExecutionObservationView> {
        let mut observations = Vec::new();
        let (prefix, relationship_filter, limit) = match query {
            TurnExecutionObservationQuery::ByConversation { key, limit } => (
                format!(
                    "{}__{}",
                    encode_labeled_prefix("subject", subject_id),
                    key.turn_storage_key_prefix()
                ),
                None,
                *limit,
            ),
            TurnExecutionObservationQuery::ByRelationship {
                relationship_id,
                limit,
            } => (
                format!("{}__", encode_labeled_prefix("subject", subject_id)),
                Some(relationship_id.as_str()),
                *limit,
            ),
        };
        let keys = self.engine.list_json_keys_by_prefix_window(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &prefix,
            None,
            usize::MAX,
        )?;
        for key in keys {
            let Some(raw) = self
                .engine
                .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &key)?
            else {
                continue;
            };
            let header: TranscriptTurnHeader = decode_json_value(raw)?;
            if header.turn_phase.is_open()
                || !matches!(
                    header.lifecycle_state,
                    TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                )
                || header.redaction_state != TranscriptRedactionState::RawAvailable
            {
                continue;
            }
            let Some(obs) = header.execution_observation else {
                continue;
            };
            if relationship_filter.is_some_and(|rel| obs.relationship_id.as_deref() != Some(rel)) {
                continue;
            }
            observations.push(*obs);
        }
        observations.sort_by(|a, b| {
            b.observed_at
                .cmp(&a.observed_at)
                .then_with(|| b.turn_seq.cmp(&a.turn_seq))
        });
        observations.truncate(limit);
        Ok(TurnExecutionObservationView { observations })
    }

    pub(in super::super) fn load_turn_items(
        &self,
        subject_id: &str,
        header: &TranscriptTurnHeader,
    ) -> Result<Vec<TranscriptItemRecord>> {
        if header.item_count == 0 {
            return Ok(Vec::new());
        }
        let prefix = TranscriptItemRecord::conversation_prefix(&header.key, subject_id);
        let after_key = header
            .first_item_seq
            .checked_sub(1)
            .filter(|seq| *seq > 0)
            .map(|seq| TranscriptItemRecord::storage_key_for(&header.key, subject_id, seq));
        let limit = usize::try_from(header.item_count)
            .unwrap_or(usize::MAX)
            .saturating_add(16);
        let keys = self.engine.list_json_keys_by_prefix_window(
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
            &prefix,
            after_key.as_deref(),
            limit,
        )?;
        let mut items = Vec::new();
        for key in keys {
            let Some(raw) = self
                .engine
                .get_json_value(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &key)?
            else {
                continue;
            };
            let item: TranscriptItemRecord = decode_json_value(raw)?;
            if item.item_seq > header.last_item_seq {
                break;
            }
            if item.turn_id == header.turn_id {
                items.push(item);
            }
        }
        Ok(items)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn stage_turn_lifecycle_transition(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        turn_id: &str,
        transition: TranscriptLifecycleTransition,
        strict_explicit_target: bool,
        now_secs: u64,
        budget: &TranscriptGovernanceBudget,
        preconditions: &mut Vec<StoreJsonPrecondition>,
        mutations: &mut Vec<StoreEngineMutation>,
    ) -> Result<(usize, usize)> {
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
        if strict_explicit_target {
            reject_explicit_forbidden_restore(transition, header.lifecycle_state)?;
        }
        let (next_life, next_redaction) =
            transition.states_after(header.lifecycle_state, header.redaction_state);
        if next_life == header.lifecycle_state && next_redaction == header.redaction_state {
            return Ok((0, 0));
        }
        preconditions.push(StoreJsonPrecondition::Exact {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
            value: raw_header,
        });
        header.lifecycle_state = next_life;
        header.redaction_state = next_redaction;
        header.updated_at = header.updated_at.max(now_secs);
        header.validate_header()?;

        let mut items = self.load_turn_items(subject_id, &header)?;
        let mut updated_items = 0usize;
        for item in &mut items {
            let (i_life, i_redaction) =
                transition.states_after(item.lifecycle_state, item.redaction_state);
            if i_life != item.lifecycle_state || i_redaction != item.redaction_state {
                item.lifecycle_state = i_life;
                item.redaction_state = i_redaction;
                item.validate_item()?;
                mutations.push(StoreEngineMutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item.storage_key(),
                    value: to_json_value(item)?,
                });
                updated_items += 1;
            }
        }
        if !header.turn_phase.is_open() {
            let index_budget =
                crate::store_internal::message_index::portable_message_index_budget(budget);
            for row in MessageIndexRow::for_turn_header_and_items(&header, &items, &index_budget)? {
                mutations.push(StoreEngineMutation::PutJson {
                    namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                    key: row.key(),
                    value: to_json_value(&row)?,
                });
            }
        }
        mutations.push(StoreEngineMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key,
            value: to_json_value(&header)?,
        });
        Ok((1, updated_items))
    }
}

fn reject_explicit_forbidden_restore(
    transition: TranscriptLifecycleTransition,
    current: TranscriptLifecycleState,
) -> Result<()> {
    if transition != TranscriptLifecycleTransition::Restore {
        return Ok(());
    }
    match current {
        TranscriptLifecycleState::Superseded => Err(Error::config_code(
            STAGE,
            "superseded_turn_cannot_be_restored",
        )),
        TranscriptLifecycleState::RawDeleted => {
            Err(Error::config_code(STAGE, "raw_deleted_cannot_be_restored"))
        }
        TranscriptLifecycleState::Masked => {
            Err(Error::config_code(STAGE, "masked_turn_cannot_be_restored"))
        }
        TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived => Ok(()),
    }
}
