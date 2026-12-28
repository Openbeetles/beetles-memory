//! Scoped transcript lifecycle orchestration (`apply_scoped_transcript_lifecycle`).

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    ConversationMeta, MemoryMutationEffect, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, PrivateFactScope, TranscriptAttrEnvelope, TranscriptItemPayload,
    TranscriptItemRecord, TranscriptLifecycleReport, TranscriptLifecycleRequest,
    TranscriptLifecycleState, TranscriptLifecycleTransition, TranscriptTurnHeader,
    TranscriptTurnRecord, TurnTerminalStatus,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::runtime::recall_store::index::{
    next_entry_revision, remove_recall_index_address, replace_recall_index_address,
    ConversationRecallManifest, RecallIndexAddress, RecallIndexAddressKind,
};
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, MESSAGE_INDEX_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition, WriteBatch};

use super::keyring_and_pages::{
    conversation_page_for_sequence, list_settled_turn_headers_in_snapshot,
    load_conversation_aux_in_snapshot, load_conversation_page_in_snapshot,
    load_conversation_recall_manifest_in_snapshot, load_turn_items_in_snapshot,
    plan_catalog_updates_in_snapshot, plan_conversation_aux, plan_conversation_head,
    plan_conversation_page, plan_query_keyring_in_snapshot,
};
use super::keys::{
    hash_serializable, scoped_task_artifact_prefix, transcript_attr_storage_key_prefix,
    GatewayResponseTurnMapRecord,
};
use super::lifecycle::{
    reject_explicit_forbidden_restore, retract_compaction_in_snapshot, TranscriptLifecycleHooks,
    LIFECYCLE_STAGE,
};
use super::message_index::{portable_message_index_budget, MessageIndexRow};
use super::settlement::{
    append_planned_index_updates, merge_preconditions, transcript_catalog_head_from_headers,
    transcript_factual_guard_in_snapshot,
};
use super::write_turn::{build_idempotency_spec, DurableOp};
use super::{
    count_batch_changes, decode_json_value, to_json_value, TranscriptBatchCommitReport,
    TranscriptStore, OPS_STAGE,
};

impl TranscriptStore {
    pub(crate) fn apply_scoped_transcript_lifecycle(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        budget: &TranscriptGovernanceBudget,
        access: Option<&PrivateFactScope>,
        hooks: &dyn TranscriptLifecycleHooks,
    ) -> Result<(
        TranscriptLifecycleReport,
        usize,
        bool,
        Option<TranscriptBatchCommitReport>,
    )> {
        request.key.validate()?;
        let _guard = self.lock_write()?;
        let now_secs = request.requested_at.max(1);
        let key = &request.key;

        let planned = self.storage().with_snapshot(|snap| {
            let meta_key = ConversationMeta::storage_key_for(key, mounted_subject_id);
            let raw_meta = snap.get_json(CONVERSATION_META_NAMESPACE, &meta_key)?;
            let mut meta = raw_meta
                .as_ref()
                .map(|v| decode_json_value::<ConversationMeta>(v.clone()))
                .transpose()?;
            let denied = || Error::not_found("conversation_transcript", "conversation not found");
            if let Some(m) = meta.as_ref() {
                m.validate()?;
                if m.key != request.key || m.mounted_subject_id != mounted_subject_id {
                    return Err(denied());
                }
                if access.is_some_and(|scope| !m.permits_metadata(scope)) {
                    return Err(denied());
                }
            }

            let mut preconditions = Vec::new();
            let mut mutations = Vec::new();
            let mut affected_turn_ids = Vec::new();
            let mut affected_message_ids = Vec::new();
            let mut affected_host_refs = Vec::new();
            let mut affected_items = 0usize;
            let mut affected_run_ids = BTreeSet::new();
            let mut changed_records: Vec<(TranscriptTurnRecord, TranscriptTurnRecord)> = Vec::new();
            let mut min_affected_turn_seq = u64::MAX;

            let (_, manifest_opt, manifest_before) =
                load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
            let manifest_last_seq = manifest_opt.as_ref().map_or(0, |m| m.last_sequence);

            // Handle open turn first if present and targeted.
            let mut sealed_open: Option<(TranscriptTurnHeader, Vec<TranscriptItemRecord>)> = None;
            if let Some(active_id) = meta.as_ref().and_then(|m| m.active_turn_id.clone()) {
                let targeted = request
                    .turn_id
                    .as_deref()
                    .is_none_or(|id| id == active_id.as_str());
                if targeted {
                    let open_key =
                        TranscriptTurnHeader::storage_key_for(key, mounted_subject_id, &active_id);
                    let raw_open = snap
                        .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &open_key)?
                        .ok_or_else(|| {
                            Error::config_code(LIFECYCLE_STAGE, "missing_active_open_turn")
                        })?;
                    let mut open_header: TranscriptTurnHeader =
                        decode_json_value(raw_open.clone())?;
                    open_header.validate_header()?;
                    let meta_last_seq = meta.as_ref().map_or(0, |m| m.last_turn_seq);
                    if !open_header.turn_phase.is_open()
                        || open_header.storage_key() != open_key
                        || open_header.turn_seq != meta_last_seq
                        || manifest_last_seq.checked_add(1) != Some(open_header.turn_seq)
                    {
                        return Err(Error::config_code(
                            LIFECYCLE_STAGE,
                            "invalid_active_turn_sequence",
                        ));
                    }
                    if access.is_some_and(|scope| !scope.permits_turn_header(&open_header)) {
                        return Err(denied());
                    }
                    if request.transition != TranscriptLifecycleTransition::DeleteRaw {
                        return Err(Error::conflict(LIFECYCLE_STAGE, "open_turn_in_progress"));
                    }
                    merge_preconditions(
                        &mut preconditions,
                        [Precondition::JsonExact {
                            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                            key: open_key.clone(),
                            expected: raw_open,
                        }],
                    )?;
                    let (factual_rev, factual_guard) =
                        transcript_factual_guard_in_snapshot(snap, key)?;
                    merge_preconditions(&mut preconditions, [factual_guard])?;
                    let mut open_items =
                        load_turn_items_in_snapshot(snap, mounted_subject_id, &open_header)?;
                    let actor = open_header.actor.clone();
                    let synthetic = bm_core::memory::settle_turn_header(
                        &mut open_header,
                        &open_items,
                        TurnTerminalStatus::Cancelled,
                        now_secs,
                        &actor,
                    )?;
                    open_items.extend(synthetic);
                    open_header.factual_admission_revision = factual_rev;
                    open_header.open_tool_call_ids.clear();
                    open_header.open_seen_tool_call_ids.clear();
                    open_header.open_tool_result_digests.clear();
                    sealed_open = Some((open_header, open_items));
                }
            }

            let mut all_headers = if manifest_opt.is_some() {
                list_settled_turn_headers_in_snapshot(snap, key, mounted_subject_id)?
            } else {
                Vec::new()
            };
            if let Some((ref sealed_hdr, _)) = sealed_open {
                all_headers.push(sealed_hdr.clone());
            }
            let targeted_turn = |id: &str| request.turn_id.as_deref().is_none_or(|t| t == id);
            if let Some(scope) = access {
                let owned_blank = request.turn_id.is_none()
                    && all_headers.is_empty()
                    && meta
                        .as_ref()
                        .is_some_and(|m| m.last_turn_seq == 0 && m.permits_metadata(scope));
                if !owned_blank
                    && (all_headers.is_empty()
                        || (!all_headers.iter().any(|h| targeted_turn(&h.turn_id))
                            && (request.transition == TranscriptLifecycleTransition::DeleteRaw
                                || all_headers.iter().any(|h| !scope.permits_turn_header(h))))
                        || all_headers
                            .iter()
                            .any(|h| targeted_turn(&h.turn_id) && !scope.permits_turn_header(h)))
                {
                    return Err(denied());
                }
            }
            if all_headers.is_empty() {
                return Ok((
                    TranscriptLifecycleReport {
                        key: key.clone(),
                        transition: request.transition,
                        affected_turns: 0,
                        deferred_raw_reclamation_turns: Some(0),
                        affected_turn_ids: Vec::new(),
                        affected_message_ids: Vec::new(),
                        affected_host_refs: Vec::new(),
                        redacted_host_refs: 0,
                        host_ref_redactions: Vec::new(),
                        derived_memory_refs: Vec::new(),
                        profile_budget_applied: false,
                        requested_by: request.requested_by.clone(),
                        requested_at: request.requested_at,
                        reason: request.reason.clone(),
                    },
                    0,
                    false,
                    None,
                ));
            }

            let target_ids: BTreeSet<String> = match request.turn_id.as_deref() {
                Some(id) => [id.to_string()].into_iter().collect(),
                None => all_headers.iter().map(|h| h.turn_id.clone()).collect(),
            };
            let mut pages = BTreeMap::<
                u64,
                (
                    Option<crate::runtime::recall_store::index::ConversationTranscriptPageIndex>,
                    Option<serde_json::Value>,
                    Vec<RecallIndexAddress>,
                ),
            >::new();
            let index_budget = portable_message_index_budget(budget);
            let mut updated_headers = Vec::with_capacity(all_headers.len());

            for mut header in all_headers {
                let is_sealed_open = sealed_open
                    .as_ref()
                    .is_some_and(|(s, _)| s.turn_id == header.turn_id);
                if !target_ids.contains(header.turn_id.as_str()) {
                    updated_headers.push(header);
                    continue;
                }
                if access.is_some_and(|scope| !scope.permits_turn_header(&header)) {
                    if request.turn_id.is_some() {
                        return Err(Error::not_found(OPS_STAGE, "turn not found"));
                    }
                    updated_headers.push(header);
                    continue;
                }
                if request.turn_id.is_some() {
                    reject_explicit_forbidden_restore(request.transition, header.lifecycle_state)?;
                }
                let turn_key = header.storage_key();
                let mut items = if is_sealed_open {
                    sealed_open.as_ref().expect("sealed open").1.clone()
                } else {
                    let raw_hdr = snap
                        .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
                        .ok_or_else(|| Error::config_code(OPS_STAGE, "turn_header_not_found"))?;
                    merge_preconditions(
                        &mut preconditions,
                        [Precondition::JsonExact {
                            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                            key: turn_key.clone(),
                            expected: raw_hdr,
                        }],
                    )?;
                    load_turn_items_in_snapshot(snap, mounted_subject_id, &header)?
                };
                let before_rec =
                    bm_core::memory::project_settled_turn_record(&header, &items, |blob_key| {
                        snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                    })?;

                let (next_life, next_redaction) = request
                    .transition
                    .states_after(header.lifecycle_state, header.redaction_state);
                let mut turn_changed = is_sealed_open
                    || next_life != header.lifecycle_state
                    || next_redaction != header.redaction_state;

                if request.transition == TranscriptLifecycleTransition::DeleteRaw {
                    header.apply_lifecycle_transition(
                        TranscriptLifecycleTransition::DeleteRaw,
                        now_secs,
                    );
                    for item in &mut items {
                        if let TranscriptItemPayload::WorkMilestone(body) = &item.payload {
                            affected_run_ids.insert(body.run_id.clone());
                        }
                        if item.lifecycle_state != TranscriptLifecycleState::RawDeleted
                            || is_sealed_open
                        {
                            let item_key = item.storage_key();
                            if !is_sealed_open {
                                if let Some(raw_item) = snap
                                    .get_json(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
                                {
                                    merge_preconditions(
                                        &mut preconditions,
                                        [Precondition::JsonExact {
                                            namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                                                .to_string(),
                                            key: item_key.clone(),
                                            expected: raw_item,
                                        }],
                                    )?;
                                }
                            }
                            for bk in item.redact_raw_tombstone() {
                                mutations.push(Mutation::DeleteBlobIfPresent {
                                    namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                                    key: bk,
                                });
                            }
                            item.validate_item()?;
                            mutations.push(Mutation::PutJson {
                                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                                key: item_key,
                                value: to_json_value(item)?,
                            });
                            affected_items += 1;
                            turn_changed = true;
                        }
                    }
                } else if turn_changed {
                    header.apply_lifecycle_transition(request.transition, now_secs);
                    for item in &mut items {
                        if item.lifecycle_state == TranscriptLifecycleState::RawDeleted {
                            continue;
                        }
                        let (il, ir) = request
                            .transition
                            .states_after(item.lifecycle_state, item.redaction_state);
                        if il != item.lifecycle_state || ir != item.redaction_state {
                            let item_key = item.storage_key();
                            if let Some(raw_item) =
                                snap.get_json(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?
                            {
                                merge_preconditions(
                                    &mut preconditions,
                                    [Precondition::JsonExact {
                                        namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE
                                            .to_string(),
                                        key: item_key.clone(),
                                        expected: raw_item,
                                    }],
                                )?;
                            }
                            item.lifecycle_state = il;
                            item.redaction_state = ir;
                            item.validate_item()?;
                            mutations.push(Mutation::PutJson {
                                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                                key: item_key,
                                value: to_json_value(item)?,
                            });
                            affected_items += 1;
                        }
                    }
                }

                if !turn_changed {
                    updated_headers.push(header);
                    continue;
                }

                header.updated_at = header.updated_at.max(now_secs);
                if let Some(summary) = header.settled_summary.as_mut() {
                    summary.refresh_host_ui_stats(header.lifecycle_state, header.redaction_state);
                }
                header.validate_header()?;
                let header_val = to_json_value(&header)?;
                mutations.push(Mutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                    value: header_val.clone(),
                });

                // Update message index rows for this turn.
                let msg_rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
                    &header,
                    &items,
                    &index_budget,
                    |blob_key| snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key),
                )?;
                for row in msg_rows {
                    let row_key = row.key();
                    let before_row = snap.get_json(MESSAGE_INDEX_NAMESPACE, &row_key)?;
                    merge_preconditions(
                        &mut preconditions,
                        [match before_row {
                            Some(expected) => Precondition::JsonExact {
                                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                                key: row_key.clone(),
                                expected,
                            },
                            None => Precondition::JsonAbsent {
                                namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                                key: row_key.clone(),
                            },
                        }],
                    )?;
                    mutations.push(Mutation::PutJson {
                        namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                        key: row_key,
                        value: to_json_value(&row)?,
                    });
                }

                let page_id = conversation_page_for_sequence(header.turn_seq)?;
                if let std::collections::btree_map::Entry::Vacant(e) = pages.entry(page_id) {
                    let (_, page, before) =
                        load_conversation_page_in_snapshot(snap, key, mounted_subject_id, page_id)?;
                    let entries = page.as_ref().map(|p| p.entries.clone()).unwrap_or_default();
                    e.insert((page, before, entries));
                }
                let page_state = pages.get_mut(&page_id).expect("page loaded");
                let addr = RecallIndexAddress::json(
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &turn_key,
                    next_entry_revision(
                        &page_state.2,
                        RecallIndexAddressKind::Json,
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        &turn_key,
                    ),
                    header.updated_at,
                    &header_val,
                )?;
                page_state.2 = replace_recall_index_address(&page_state.2, addr);

                let after_rec =
                    bm_core::memory::project_settled_turn_record(&header, &items, |blob_key| {
                        snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                    })?;
                min_affected_turn_seq = min_affected_turn_seq.min(header.turn_seq);
                affected_turn_ids.push(header.turn_id.clone());
                if let Some(summary) = &header.settled_summary {
                    affected_message_ids
                        .extend(summary.message_refs.iter().map(|m| m.message_id.clone()));
                }
                affected_host_refs.extend(header.host_refs.iter().cloned());
                changed_records.push((before_rec, after_rec));
                updated_headers.push(header);
            }

            if affected_turn_ids.is_empty() {
                return Ok((
                    TranscriptLifecycleReport {
                        key: key.clone(),
                        transition: request.transition,
                        affected_turns: 0,
                        deferred_raw_reclamation_turns: Some(0),
                        affected_turn_ids: Vec::new(),
                        affected_message_ids: Vec::new(),
                        affected_host_refs: Vec::new(),
                        redacted_host_refs: 0,
                        host_ref_redactions: Vec::new(),
                        derived_memory_refs: Vec::new(),
                        profile_budget_applied: false,
                        requested_by: request.requested_by.clone(),
                        requested_at: request.requested_at,
                        reason: request.reason.clone(),
                    },
                    0,
                    false,
                    None,
                ));
            }

            let affected_set: BTreeSet<&str> =
                affected_turn_ids.iter().map(String::as_str).collect();
            if request.transition == TranscriptLifecycleTransition::DeleteRaw {
                // Delete matching gateway_response_turn_map rows.
                let gw_prefix = GatewayResponseTurnMapRecord::scope_prefix(
                    &key.memory_space_id,
                    mounted_subject_id,
                );
                for (gw_key, raw_gw) in
                    snap.list_json_prefix(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &gw_prefix)?
                {
                    let rec: GatewayResponseTurnMapRecord = decode_json_value(raw_gw.clone())?;
                    if rec.mounted_subject_id == mounted_subject_id
                        && &rec.key == key
                        && affected_set.contains(rec.turn_id.as_str())
                    {
                        merge_preconditions(
                            &mut preconditions,
                            [Precondition::JsonExact {
                                namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                                key: gw_key.clone(),
                                expected: raw_gw,
                            }],
                        )?;
                        mutations.push(Mutation::DeleteJson {
                            namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                            key: gw_key,
                        });
                    }
                }
                // Delete matching conversation_transcript_attr rows & update aux manifests.
                let attr_prefix = transcript_attr_storage_key_prefix(key, mounted_subject_id);
                let mut deleted_attrs_by_turn: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for (attr_key, raw_attr) in
                    snap.list_json_prefix("conversation_transcript_attr", &attr_prefix)?
                {
                    let env: TranscriptAttrEnvelope = decode_json_value(raw_attr.clone())?;
                    if &env.target.key == key && affected_set.contains(env.target.turn_id.as_str())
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
                    let (_, aux, aux_before) = load_conversation_aux_in_snapshot(
                        snap,
                        key,
                        mounted_subject_id,
                        &attr_turn_id,
                    )?;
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
                                mounted_subject_id,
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
                // Delete linked task_artifacts for deleted WorkMilestone run_ids.
                for run_id in &affected_run_ids {
                    let art_prefix = scoped_task_artifact_prefix(
                        &key.memory_space_id,
                        mounted_subject_id,
                        run_id,
                    );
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
            }

            // Update ConversationMeta if active turn was sealed or last_execution_observation cleared.
            if let (Some(mut m), Some(raw_m)) = (meta.take(), raw_meta) {
                let mut meta_changed = false;
                if let Some((ref sealed_hdr, _)) = sealed_open {
                    m.active_turn_id = None;
                    m.last_settled_turn_seq = m.last_settled_turn_seq.max(sealed_hdr.turn_seq);
                    m.last_item_seq = m.last_item_seq.max(sealed_hdr.last_item_seq);
                    meta_changed = true;
                }
                if m.last_execution_observation_turn_id
                    .as_deref()
                    .is_some_and(|tid| affected_set.contains(tid))
                    && request.transition == TranscriptLifecycleTransition::DeleteRaw
                {
                    m.last_execution_observation_turn_id = updated_headers
                        .iter()
                        .rev()
                        .find(|h| h.execution_observation.is_some())
                        .map(|h| h.turn_id.clone());
                    meta_changed = true;
                }
                if meta_changed {
                    m.revision = m.revision.saturating_add(1);
                    m.updated_at = m.updated_at.max(now_secs);
                    m.validate()?;
                    merge_preconditions(
                        &mut preconditions,
                        [Precondition::JsonExact {
                            namespace: CONVERSATION_META_NAMESPACE.to_string(),
                            key: meta_key.clone(),
                            expected: raw_m,
                        }],
                    )?;
                    mutations.push(Mutation::PutJson {
                        namespace: CONVERSATION_META_NAMESPACE.to_string(),
                        key: meta_key,
                        value: to_json_value(&m)?,
                    });
                }
            }

            let total_turns = updated_headers.len() as u64;
            let last_seq = updated_headers.last().map_or(0, |h| h.turn_seq);
            let head_plan = plan_conversation_head(
                key,
                mounted_subject_id,
                manifest_opt.as_ref(),
                manifest_before,
                total_turns,
                last_seq,
            )?;
            let next_manifest: ConversationRecallManifest = decode_json_value(head_plan.2.clone())?;
            let catalog_head =
                transcript_catalog_head_from_headers(&next_manifest, &updated_headers)?;
            let mut index_plans = vec![head_plan];
            for (pid, (page, before, entries)) in pages {
                index_plans.push(plan_conversation_page(
                    key,
                    mounted_subject_id,
                    pid,
                    page.as_ref(),
                    before,
                    entries,
                )?);
            }
            index_plans.extend(plan_catalog_updates_in_snapshot(
                snap,
                std::slice::from_ref(&catalog_head),
            )?);
            if let Some(keyring_plan) =
                plan_query_keyring_in_snapshot(snap, &key.memory_space_id, now_secs)?
            {
                index_plans.push(keyring_plan);
            }
            append_planned_index_updates(&mut preconditions, &mut mutations, index_plans)?;

            let invalidated = retract_compaction_in_snapshot(
                snap,
                key,
                mounted_subject_id,
                min_affected_turn_seq,
                None,
                &mut preconditions,
                &mut mutations,
            )?;

            let intent_bytes =
                bm_core::compact_runtime::json::to_vec(&(request, &affected_turn_ids, now_secs))
                    .map_err(|e| Error::config("transcript_lifecycle_plan", e.to_string()))?;
            let intent_digest = format!("sha256:{:x}", Sha256::digest(&intent_bytes));
            let op_id = format!("transcript-lifecycle-{intent_digest}");
            let identity = match access {
                Some(src) => MemoryMutationOperationIdentity::for_subjects(
                    op_id,
                    src.mounted(),
                    src.actor(),
                    MemoryMutationOperationKind::ProceduralLifecycle,
                )?,
                None => MemoryMutationOperationIdentity::new(
                    op_id,
                    &key.memory_space_id,
                    mounted_subject_id,
                    &request.requested_by,
                    MemoryMutationOperationKind::ProceduralLifecycle,
                )?,
            };
            let op = DurableOp {
                identity: &identity,
                intent_digest: &intent_digest,
            };
            let tx_seed = format!("transcript-lifecycle:{}:{now_secs}", key.conversation_id);
            let tx_id = hash_serializable("v32_durable_tx_v1", &(&tx_seed, identity.storage_key()))?;
            let mut batch = WriteBatch::new(tx_id);
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            hooks.plan_cross_plane_withdrawal(
                snap,
                request,
                mounted_subject_id,
                &changed_records,
                &identity,
                &mut batch,
            )?;
            crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure(
                snap,
                &key.memory_space_id,
                mounted_subject_id,
                &mut batch,
            )?;
            let spec = build_idempotency_spec(
                &op,
                &tx_seed,
                MemoryMutationEffect::Changed,
                batch.mutations.len(),
                now_secs,
            )?;
            debug_assert_eq!(batch.transaction_id, spec.receipt.transaction_id);
            batch = batch.with_idempotency(spec);
            super::append_transcript_write_events(
                snap,
                key,
                mounted_subject_id,
                "conversation_transcript_lifecycle",
                now_secs,
                &mut batch,
            )?;

            let report = TranscriptLifecycleReport {
                key: key.clone(),
                transition: request.transition,
                affected_turns: affected_turn_ids.len(),
                deferred_raw_reclamation_turns: Some(0),
                affected_turn_ids,
                affected_message_ids,
                affected_host_refs,
                redacted_host_refs: 0,
                host_ref_redactions: Vec::new(),
                derived_memory_refs: Vec::new(),
                profile_budget_applied: false,
                requested_by: request.requested_by.clone(),
                requested_at: request.requested_at,
                reason: request.reason.clone(),
            };
            Ok((report, affected_items, invalidated, Some(batch)))
        })?;

        let (mut report, affected_items, invalidated, batch_opt) = planned;
        let batch_report = if let Some(batch) = batch_opt {
            let mut_count = batch.mutations.len();
            let (ev, json, blobs, ev_ids) = count_batch_changes(&batch.mutations);
            let commit_rep = self.storage().commit(batch)?;
            Some(TranscriptBatchCommitReport::from_commit(
                commit_rep, mut_count, ev, json, blobs, ev_ids,
            ))
        } else {
            None
        };
        for turn_id in &report.affected_turn_ids {
            report
                .derived_memory_refs
                .extend(self.list_derived_memory_refs(key, mounted_subject_id, Some(turn_id))?);
        }
        Ok((report, affected_items, invalidated, batch_report))
    }
}
