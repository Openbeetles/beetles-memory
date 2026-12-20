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
    pub(crate) fn check_metadata_access(
        &self,
        meta: &ConversationMeta,
        caller: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<()> {
        let Some(caller) = caller else {
            return meta.check_turn_owner(None);
        };
        if !meta.permits_metadata(caller) {
            return Err(Error::not_found(STAGE, "conversation not found"));
        }
        if meta.last_settled_turn_seq > 0 {
            self.require_conversation_owner(&meta.key, caller)?;
        }
        if let Some(active) = &meta.active_turn_id {
            let header = self
                .v32_read_turn_items_page(&meta.mounted_subject_id, &meta.key, active, None, 0)?
                .header;
            if !caller.permits_turn_header(&header) {
                return Err(Error::not_found(STAGE, "conversation not found"));
            }
        }
        Ok(())
    }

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
        scope: &bm_core::memory::PrivateFactScope,
        memory_space_id: &str,
        channel_id: Option<&str>,
        include_archived: bool,
        limit: usize,
    ) -> Result<Vec<ConversationMeta>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let subject_id = &scope.mounted().subject_id;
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
            if !meta.permits_metadata(scope)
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
        scope: &bm_core::memory::PrivateFactScope,
        response_id: &str,
        key: &ConversationKey,
        turn_id: &str,
        now_secs: u64,
    ) -> Result<()> {
        let _guard = self.lock_transaction("v32_bind_gateway_response_turn")?;
        let subject_id = &scope.mounted().subject_id;
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let raw = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::not_found(STAGE, "turn not found"))?;
        let header: TranscriptTurnHeader = decode_json_value(raw.clone())?;
        if header.storage_key() != turn_key
            || !scope.permits_turn_header(&header)
            || header.redaction_state != TranscriptRedactionState::RawAvailable
        {
            return Err(Error::not_found(STAGE, "turn not found"));
        }
        let record = GatewayResponseTurnMapRecord {
            response_id: response_id.to_string(),
            key: key.clone(),
            mounted_subject_id: subject_id.to_string(),
            turn_id: turn_id.to_string(),
            created_at: now_secs.max(1),
        };
        record.validate()?;
        let storage_key = record.storage_key();
        if let Some(previous) = self
            .engine
            .get_json_value(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &storage_key)?
        {
            let previous: GatewayResponseTurnMapRecord = decode_json_value(previous)?;
            if previous.key == record.key
                && previous.turn_id == record.turn_id
                && previous.storage_key() == storage_key
            {
                return Ok(());
            }
            return Err(Error::conflict(STAGE, "response_id_already_bound"));
        }
        let tx = StoreTransactionRequest::new(
            format!("v32-gateway-resp-map:{storage_key}"),
            vec![
                StoreJsonPrecondition::Exact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                    key: turn_key,
                    value: raw,
                },
                StoreJsonPrecondition::Absent {
                    namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.into(),
                    key: storage_key.clone(),
                },
            ],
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
        scope: &bm_core::memory::PrivateFactScope,
        response_id: &str,
    ) -> Result<Option<(ConversationKey, String)>> {
        let subject_id = &scope.mounted().subject_id;
        let memory_space_id = &scope.mounted().space_id;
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
        if record.storage_key() != storage_key {
            return Err(Error::config_code(STAGE, "response_binding_mismatch"));
        }
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&record.key, subject_id, &record.turn_id);
        let Some(header): Option<TranscriptTurnHeader> =
            self.json_get(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
        else {
            return Ok(None);
        };
        if header.storage_key() != turn_key
            || !scope.permits_turn_header(&header)
            || header.redaction_state != TranscriptRedactionState::RawAvailable
        {
            return Ok(None);
        }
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
        if header.storage_key() != turn_key {
            return Err(Error::config_code(STAGE, "turn_header_binding_mismatch"));
        }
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
            verify_loaded_item(&item, &header, &item_key)?;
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
                || matches!(
                    query.slot,
                    bm_core::memory::TranscriptBlobSlot::ToolOutput
                        | bm_core::memory::TranscriptBlobSlot::ToolArguments
                )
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
        if header.redaction_state != TranscriptRedactionState::RawAvailable
            || item.redaction_state != TranscriptRedactionState::RawAvailable
        {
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

    #[cfg(feature = "nonproduction-replay-harness")]
    pub fn v32_transition_lifecycle(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        transition: TranscriptLifecycleTransition,
        now_secs: u64,
        budget: &TranscriptGovernanceBudget,
    ) -> Result<V32TransitionLifecycleReport> {
        self.transition_in_scope(
            subject_id,
            key,
            granularity,
            transition,
            now_secs,
            budget,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transition_in_scope(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        transition: TranscriptLifecycleTransition,
        now_secs: u64,
        budget: &TranscriptGovernanceBudget,
        access: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<V32TransitionLifecycleReport> {
        if transition == TranscriptLifecycleTransition::DeleteRaw {
            let report =
                self.delete_raw_in_scope(subject_id, key, granularity, now_secs, access)?;
            return Ok(V32TransitionLifecycleReport {
                affected_turns: report.affected_turns,
                affected_items: report.affected_items,
                mutation_report: report.mutation_report,
            });
        }
        let TranscriptLifecycleGranularity::Item { turn_id, item_id } = granularity else {
            let req = bm_core::memory::TranscriptLifecycleRequest {
                key: key.clone(),
                turn_id: match granularity {
                    TranscriptLifecycleGranularity::Turn { turn_id } => Some(turn_id.clone()),
                    _ => None,
                },
                transition,
                reason: "transcript_lifecycle".into(),
                requested_by: access
                    .map_or(subject_id, |s| s.actor().subject_id.as_str())
                    .into(),
                requested_at: now_secs,
            };
            let (report, affected_items, _, batch) =
                self.apply_scoped_transcript_lifecycle(subject_id, &req, access)?;
            return Ok(V32TransitionLifecycleReport {
                affected_turns: report.affected_turns,
                affected_items,
                mutation_report: batch.unwrap_or_else(super::delete_raw::empty_lifecycle_report),
            });
        };
        let _guard = self.lock_transaction("v32_transition_lifecycle")?;
        let now_secs = now_secs.max(1);
        let mut preconditions = Vec::new();
        let mut mutations = Vec::new();
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let raw_header = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
            .ok_or_else(|| Error::config_code(STAGE, "turn_header_not_found"))?;
        let header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
        if access.is_some_and(|scope| !scope.permits_turn_header(&header)) {
            return Err(Error::not_found(STAGE, "turn not found"));
        }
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
        // Compare the actual image that supplied the mutation. A second read
        // could authorize an overwrite of an intervening deletion.
        let raw_item = to_json_value(&item)?;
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
            for row in MessageIndexRow::for_turn_header_and_items(&header, &[item], &index_budget)?
            {
                mutations.push(StoreEngineMutation::PutJson {
                    namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                    key: row.key(),
                    value: to_json_value(&row)?,
                });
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
            affected_turns: 0,
            affected_items: 1,
            mutation_report: tx_report_to_batch_report(tx_report, tx.mutations.len()),
        })
    }

    pub fn v32_query_execution_observations(
        &self,
        subject_id: &str,
        query: &TurnExecutionObservationQuery,
    ) -> Result<TurnExecutionObservationView> {
        self.scoped_execution_observations(subject_id, query, None)
    }

    pub(crate) fn scoped_execution_observations(
        &self,
        subject_id: &str,
        query: &TurnExecutionObservationQuery,
        scope: Option<&bm_core::memory::PrivateFactScope>,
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
            if scope.is_some_and(|scope| !scope.permits_turn_header(&header)) {
                continue;
            }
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
            verify_loaded_item(&item, header, &key)?;
            items.push(item);
        }
        Ok(items)
    }
}

fn verify_loaded_item(
    item: &TranscriptItemRecord,
    header: &TranscriptTurnHeader,
    key: &str,
) -> Result<()> {
    if item.key != header.key
        || item.mounted_subject_id != header.mounted_subject_id
        || item.turn_id != header.turn_id
        || item.turn_seq != header.turn_seq
        || item.storage_key() != key
    {
        return Err(Error::config_code(
            STAGE,
            "transcript_item_binding_mismatch",
        ));
    }
    item.validate_item()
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
