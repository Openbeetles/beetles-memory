//! Raw deletion (`delete_raw_in_scope`) and `verify_raw_deleted` verification.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    ConversationKey, PrivateFactScope, TranscriptAttrEnvelope, TranscriptItemPayload,
    TranscriptLifecycleGranularity, TranscriptLifecycleRequest, TranscriptLifecycleState,
    TranscriptLifecycleTransition, TranscriptLocator, TranscriptRedactionState,
    TranscriptTurnHeader,
};
use bm_core::{Error, Result};

use crate::runtime::recall_store::index::{
    next_entry_revision, remove_recall_index_address, replace_recall_index_address,
    ConversationRecallManifest, RecallIndexAddress, RecallIndexAddressKind,
};
use crate::storage::schema::{
    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
    MESSAGE_INDEX_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::keyring_and_pages::{
    conversation_page_for_sequence, list_settled_turn_headers_in_snapshot,
    load_conversation_aux_in_snapshot, load_conversation_page_in_snapshot,
    load_conversation_recall_manifest_in_snapshot, load_turn_items_in_snapshot,
    plan_catalog_updates_in_snapshot, plan_conversation_aux, plan_conversation_head,
    plan_conversation_page,
};
use super::keys::{
    encode_labeled, scoped_task_artifact_prefix, search_message_manifest_key,
    transcript_attr_storage_key_prefix, GatewayResponseTurnMapRecord,
};
use super::lifecycle::{retract_compaction_in_snapshot, TranscriptLifecycleHooks};
use super::message_index::{clear_item_message_index_row_in_snapshot, MessageIndexRow};
use super::settlement::{
    append_planned_index_updates, merge_preconditions, transcript_catalog_head_from_headers,
};
use super::{
    count_batch_changes, decode_json_value, to_json_value, TranscriptBatchCommitReport,
    TranscriptDeleteRawReport, TranscriptStore, OPS_STAGE,
};

impl TranscriptStore {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn delete_raw_in_scope(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        granularity: &TranscriptLifecycleGranularity,
        now_secs: u64,
        budget: &TranscriptGovernanceBudget,
        access: Option<&PrivateFactScope>,
        hooks: &dyn TranscriptLifecycleHooks,
    ) -> Result<TranscriptDeleteRawReport> {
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
            let (report, affected_items, invalidated, batch_rep) =
                self.apply_scoped_transcript_lifecycle(subject_id, &req, budget, access, hooks)?;
            let mutation_report = batch_rep.unwrap_or_else(TranscriptBatchCommitReport::empty);
            return Ok(TranscriptDeleteRawReport {
                deleted_blobs: mutation_report.changed_blobs,
                affected_items,
                affected_turns: report.affected_turns,
                invalidated_compaction_checkpoint: invalidated,
                mutation_report,
            });
        };

        let _guard = self.lock_write()?;
        let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
        let planned = self.storage().with_snapshot(|snap| {
            let raw_header = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
            let mut header: TranscriptTurnHeader = decode_json_value(raw_header.clone())?;
            if access.is_some_and(|scope| !scope.permits_turn_header(&header)) {
                return Err(Error::not_found(OPS_STAGE, "turn not found"));
            }
            let items = load_turn_items_in_snapshot(snap, subject_id, &header)?;
            let mut item = items
                .into_iter()
                .find(|c| &c.item_id == item_id)
                .ok_or_else(|| Error::config_code(OPS_STAGE, "transcript_item_not_found"))?;
            if item.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                return Ok(None);
            }
            let mut affected_run_ids = BTreeSet::new();
            if let TranscriptItemPayload::WorkMilestone(body) = &item.payload {
                affected_run_ids.insert(body.run_id.clone());
            }
            let item_key = item.storage_key();
            let raw_item = to_json_value(&item)?;
            let min_affected_item_seq = item.item_seq;
            let min_affected_turn_seq = item.turn_seq;

            let mut preconditions = vec![
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                    expected: raw_header,
                },
                Precondition::JsonExact {
                    namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                    key: item_key.clone(),
                    expected: raw_item,
                },
            ];
            let mut mutations = Vec::new();
            let blobs = item.redact_raw_tombstone();
            let deleted_blobs = blobs.len();
            for blob_key in blobs {
                mutations.push(Mutation::DeleteBlobIfPresent {
                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                    key: blob_key,
                });
            }
            clear_item_message_index_row_in_snapshot(
                snap,
                &item,
                &mut preconditions,
                &mut mutations,
            )?;
            item.validate_item()?;
            mutations.push(Mutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: item_key,
                value: to_json_value(&item)?,
            });

            if !header.turn_phase.is_open()
                && header.mark_single_item_raw_deleted(item_id, now_secs)
            {
                header.validate_header()?;
                let header_value = to_json_value(&header)?;
                mutations.push(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                    value: header_value.clone(),
                });
                let page_id = conversation_page_for_sequence(header.turn_seq)?;
                let (_, Some(page), Some(page_before)) =
                    load_conversation_page_in_snapshot(snap, key, subject_id, page_id)?
                else {
                    return Err(Error::config_code(OPS_STAGE, "missing_turn_page"));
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
                let page_plan = plan_conversation_page(
                    key,
                    subject_id,
                    page_id,
                    Some(&page),
                    Some(page_before),
                    next_entries,
                )?;
                let (_, manifest_opt, manifest_before) =
                    load_conversation_recall_manifest_in_snapshot(snap, key, subject_id)?;
                let manifest = manifest_opt.ok_or_else(|| {
                    Error::config_code(OPS_STAGE, "missing_conversation_recall_manifest")
                })?;
                let head_plan = plan_conversation_head(
                    key,
                    subject_id,
                    Some(&manifest),
                    manifest_before,
                    manifest.turn_count,
                    manifest.last_sequence,
                )?;
                let next_manifest: ConversationRecallManifest =
                    decode_json_value(head_plan.2.clone())?;
                let mut all_headers = list_settled_turn_headers_in_snapshot(snap, key, subject_id)?;
                for existing in &mut all_headers {
                    if existing.turn_id == header.turn_id {
                        *existing = header.clone();
                    }
                }
                let catalog_head =
                    transcript_catalog_head_from_headers(&next_manifest, &all_headers)?;
                let mut plans = vec![page_plan, head_plan];
                plans.extend(plan_catalog_updates_in_snapshot(
                    snap,
                    std::slice::from_ref(&catalog_head),
                )?);
                append_planned_index_updates(&mut preconditions, &mut mutations, plans)?;
            }

            // Erase matching item-targeted transcript attrs & update aux manifests.
            let attr_prefix = transcript_attr_storage_key_prefix(key, subject_id);
            let mut deleted_attrs_by_turn: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (attr_key, raw_attr) in
                snap.list_json_prefix("conversation_transcript_attr", &attr_prefix)?
            {
                let env: TranscriptAttrEnvelope = decode_json_value(raw_attr.clone())?;
                if &env.target.key != key {
                    return Err(Error::config_code(OPS_STAGE, "attribute_owner_mismatch"));
                }
                if env.target.turn_id == *turn_id
                    && env.target.message_id.as_deref() == Some(item_id.as_str())
                {
                    merge_preconditions(
                        &mut preconditions,
                        [Precondition::JsonExact {
                            namespace: "conversation_transcript_attr".to_string(),
                            key: attr_key.clone(),
                            expected: raw_attr,
                        }],
                    )?;
                    mutations.push(Mutation::DeleteJson {
                        namespace: "conversation_transcript_attr".to_string(),
                        key: attr_key.clone(),
                    });
                    deleted_attrs_by_turn
                        .entry(env.target.turn_id)
                        .or_default()
                        .push(attr_key);
                }
            }
            for (attr_turn_id, removed_keys) in deleted_attrs_by_turn {
                let (_, aux, aux_before) =
                    load_conversation_aux_in_snapshot(snap, key, subject_id, &attr_turn_id)?;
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
                        let plan = plan_conversation_aux(
                            key,
                            subject_id,
                            &attr_turn_id,
                            Some(&aux),
                            Some(aux_before),
                            remaining,
                        )?;
                        append_planned_index_updates(
                            &mut preconditions,
                            &mut mutations,
                            vec![plan],
                        )?;
                    }
                }
            }

            // Erase composite-scoped task_artifact records linked to deleted WorkMilestone run_ids.
            for run_id in &affected_run_ids {
                let art_prefix =
                    scoped_task_artifact_prefix(&key.memory_space_id, subject_id, run_id);
                for (art_key, raw_art) in snap.list_json_prefix("task_artifact", &art_prefix)? {
                    merge_preconditions(
                        &mut preconditions,
                        [Precondition::JsonExact {
                            namespace: "task_artifact".to_string(),
                            key: art_key.clone(),
                            expected: raw_art,
                        }],
                    )?;
                    mutations.push(Mutation::DeleteJson {
                        namespace: "task_artifact".to_string(),
                        key: art_key,
                    });
                }
            }

            let invalidated = retract_compaction_in_snapshot(
                snap,
                key,
                subject_id,
                min_affected_turn_seq,
                Some(min_affected_item_seq),
                &mut preconditions,
                &mut mutations,
            )?;

            let mut batch =
                WriteBatch::new(format!("v32-delete-raw:{}:{now_secs}", key.conversation_id));
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                snap,
                &key.memory_space_id,
                subject_id,
                &mut batch,
            )?;
            super::append_transcript_write_events(
                snap,
                key,
                subject_id,
                "conversation_transcript_delete_raw",
                now_secs,
                &mut batch,
            )?;
            Ok(Some((batch, deleted_blobs, invalidated)))
        })?;

        let Some((batch, deleted_blobs, invalidated)) = planned else {
            return Ok(TranscriptDeleteRawReport {
                deleted_blobs: 0,
                affected_items: 0,
                affected_turns: 0,
                invalidated_compaction_checkpoint: false,
                mutation_report: TranscriptBatchCommitReport::empty(),
            });
        };
        let mut_count = batch.mutations.len();
        let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
        let commit_rep = self.storage().commit(batch)?;
        Ok(TranscriptDeleteRawReport {
            deleted_blobs,
            affected_items: 1,
            affected_turns: 0,
            invalidated_compaction_checkpoint: invalidated,
            mutation_report: TranscriptBatchCommitReport::from_commit(
                commit_rep, mut_count, ev, json, blobs, ev_ids,
            ),
        })
    }

    pub(crate) fn verify_raw_deleted(
        &self,
        subject_id: &str,
        key: &ConversationKey,
        turn_id: &str,
    ) -> Result<()> {
        self.storage().with_snapshot(|snap| {
            let turn_key = TranscriptTurnHeader::storage_key_for(key, subject_id, turn_id);
            let raw_header = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
            let header: TranscriptTurnHeader = decode_json_value(raw_header)?;
            header.validate_header()?;
            let whole_turn_deleted = header.lifecycle_state == TranscriptLifecycleState::RawDeleted;
            if whole_turn_deleted
                && (header.redaction_state != TranscriptRedactionState::RawDeleted
                    || header.execution_observation.is_some()
                    || header.learning_evidence.is_some()
                    || header.external_content_manifest.is_some()
                    || !header.perception_source_uses.is_empty()
                    || header.host_refs.iter().any(|r| r.label.is_some()))
            {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "raw_deleted_turn_header_retains_sensitive_fields",
                ));
            }
            let items = load_turn_items_in_snapshot(snap, subject_id, &header)?;
            let mut verified_deleted_items = 0usize;
            for item in &items {
                if whole_turn_deleted
                    && (item.lifecycle_state != TranscriptLifecycleState::RawDeleted
                        || item.redaction_state != TranscriptRedactionState::RawDeleted)
                {
                    return Err(Error::config_code(
                        OPS_STAGE,
                        "raw_deleted_turn_retains_live_item",
                    ));
                }
                if item.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                    continue;
                }
                verified_deleted_items += 1;
                let item_blob_prefix = format!(
                    "{}__{}__{}__{}__",
                    encode_labeled("subject", subject_id),
                    key.storage_key(),
                    encode_labeled("turn", turn_id),
                    encode_labeled("item", &item.item_id),
                );
                if !snap
                    .list_blob_keys_prefix(
                        CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                        &item_blob_prefix,
                    )?
                    .is_empty()
                {
                    return Err(Error::config_code(
                        OPS_STAGE,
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
                if let Some(raw_idx) = snap.get_json(MESSAGE_INDEX_NAMESPACE, &idx_key)? {
                    let row: MessageIndexRow = decode_json_value(raw_idx)?;
                    if !row.terms.is_empty()
                        || row.redaction != TranscriptRedactionState::RawDeleted
                    {
                        return Err(Error::config_code(
                            OPS_STAGE,
                            "raw_deleted_item_retains_search_terms",
                        ));
                    }
                }
            }
            if !whole_turn_deleted && verified_deleted_items == 0 {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "no_raw_deleted_content_in_turn",
                ));
            }
            if whole_turn_deleted {
                let gw_prefix =
                    GatewayResponseTurnMapRecord::scope_prefix(&key.memory_space_id, subject_id);
                for (_, raw_gw) in
                    snap.list_json_prefix(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &gw_prefix)?
                {
                    let rec: GatewayResponseTurnMapRecord = decode_json_value(raw_gw)?;
                    if rec.mounted_subject_id == subject_id
                        && &rec.key == key
                        && rec.turn_id == turn_id
                    {
                        return Err(Error::config_code(
                            OPS_STAGE,
                            "raw_deleted_turn_retains_gateway_response_map",
                        ));
                    }
                }
                let attr_prefix = transcript_attr_storage_key_prefix(key, subject_id);
                for (_, raw_attr) in
                    snap.list_json_prefix("conversation_transcript_attr", &attr_prefix)?
                {
                    let env: TranscriptAttrEnvelope = decode_json_value(raw_attr)?;
                    if &env.target.key == key && env.target.turn_id == turn_id {
                        return Err(Error::config_code(
                            OPS_STAGE,
                            "raw_deleted_turn_retains_transcript_attr",
                        ));
                    }
                }
            }
            Ok(())
        })
    }
}
