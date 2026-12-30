//! Multi-conversation atomic transcript lifecycle planning (`plan_transcript_lifecycle_request`,
//! `plan_multi_transcript_query_lifecycle_indexes`) for composition with visual/Soul withdrawal.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::TranscriptGovernanceBudget;
use bm_core::memory::{
    ConversationCatalogHead, ConversationMeta, PrivateFactScope, TranscriptAttrEnvelope,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleReport,
    TranscriptLifecycleRequest, TranscriptLifecycleState, TranscriptLifecycleTransition,
    TranscriptTurnHeader, TranscriptTurnRecord, TurnTerminalStatus,
};
use bm_core::{Error, Result};

use crate::runtime::recall_store::index::{
    next_entry_revision, remove_recall_index_address, replace_recall_index_address,
    ConversationRecallManifest, RecallIndexAddress, RecallIndexAddressKind,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
    CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
    GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, MESSAGE_INDEX_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition};

use super::keyring_and_pages::{
    conversation_page_for_sequence, list_settled_turn_headers_in_snapshot,
    load_conversation_aux_in_snapshot, load_conversation_page_in_snapshot,
    load_conversation_recall_manifest_in_snapshot, load_turn_items_in_snapshot,
    plan_catalog_updates_in_snapshot, plan_conversation_aux, plan_conversation_head,
    plan_conversation_page, plan_query_keyring_in_snapshot,
};
use super::keys::{
    scoped_task_artifact_prefix, transcript_attr_storage_key_prefix, GatewayResponseTurnMapRecord,
};
use super::lifecycle::{
    reject_explicit_forbidden_restore, retract_compaction_in_snapshot, LIFECYCLE_STAGE,
};
use super::message_index::{portable_message_index_budget, MessageIndexRow};
use super::settlement::{
    append_planned_index_updates, merge_preconditions, transcript_catalog_head_from_headers,
    transcript_factual_guard_in_snapshot,
};
use super::{decode_json_value, to_json_value, TranscriptStore, OPS_STAGE};

/// Planning options for atomic composition of transcript lifecycle changes with external owners.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TranscriptLifecyclePlanOptions<'a> {
    pub(crate) target_turn_ids: Option<&'a BTreeSet<String>>,
    pub(crate) include_query_indexes: bool,
    pub(crate) include_compaction_retraction: bool,
}

impl Default for TranscriptLifecyclePlanOptions<'_> {
    fn default() -> Self {
        Self {
            target_turn_ids: None,
            include_query_indexes: true,
            include_compaction_retraction: true,
        }
    }
}

/// Planned single-conversation owner mutations/preconditions ready to merge into a larger batch.
#[derive(Clone, Debug)]
pub(crate) struct TranscriptLifecyclePlannedOwner {
    pub(crate) mounted_subject_id: String,
    pub(crate) request: TranscriptLifecycleRequest,
    pub(crate) catalog_head: ConversationCatalogHead,
    pub(crate) changed_records: Vec<(TranscriptTurnRecord, TranscriptTurnRecord)>,
    pub(crate) changed_headers: Vec<(TranscriptTurnHeader, TranscriptTurnHeader)>,
    pub(crate) mutations: Vec<Mutation>,
    pub(crate) preconditions: Vec<Precondition>,
}

/// Complete planned lifecycle result (report + optional owner plan when turns changed).
#[derive(Clone, Debug)]
pub(crate) struct TranscriptLifecyclePlannedChange {
    pub(crate) report: TranscriptLifecycleReport,
    pub(crate) affected_items: usize,
    pub(crate) compaction_invalidated: bool,
    pub(crate) owner_plan: Option<TranscriptLifecyclePlannedOwner>,
}

impl TranscriptStore {
    pub(crate) fn plan_transcript_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        budget: &TranscriptGovernanceBudget,
        options: TranscriptLifecyclePlanOptions<'_>,
    ) -> Result<TranscriptLifecyclePlannedChange> {
        self.plan_scoped_transcript_lifecycle_request(
            mounted_subject_id,
            request,
            budget,
            options,
            None,
        )
    }

    pub(crate) fn plan_scoped_transcript_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        budget: &TranscriptGovernanceBudget,
        options: TranscriptLifecyclePlanOptions<'_>,
        access: Option<&PrivateFactScope>,
    ) -> Result<TranscriptLifecyclePlannedChange> {
        request.key.validate()?;
        self.storage().with_snapshot(|snap| {
            plan_transcript_lifecycle_in_snapshot(
                snap,
                mounted_subject_id,
                request,
                budget,
                options,
                access,
            )
        })
    }

    /// Plans multi-conversation `ConversationCatalogHead`, `ConversationCatalogState`, and
    /// `MessageIndexRow` mutations + CAS preconditions for a batched cross-conversation withdrawal.
    pub(crate) fn plan_multi_transcript_query_lifecycle_indexes(
        &self,
        changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        heads: &[ConversationCatalogHead],
        budget: &TranscriptGovernanceBudget,
    ) -> Result<(Vec<Mutation>, Vec<Precondition>)> {
        self.storage().with_snapshot(|snap| {
            plan_multi_transcript_query_lifecycle_indexes_in_snapshot(snap, changed, heads, budget)
        })
    }
}

pub(crate) fn plan_transcript_lifecycle_in_snapshot(
    snap: &dyn StorageSnapshot,
    mounted_subject_id: &str,
    request: &TranscriptLifecycleRequest,
    budget: &TranscriptGovernanceBudget,
    options: TranscriptLifecyclePlanOptions<'_>,
    access: Option<&PrivateFactScope>,
) -> Result<TranscriptLifecyclePlannedChange> {
    let now_secs = request.requested_at.max(1);
    let key = &request.key;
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
    }

    let mut preconditions = Vec::new();
    let mut mutations = Vec::new();
    let mut affected_turn_ids = Vec::new();
    let mut affected_message_ids = Vec::new();
    let mut affected_host_refs = Vec::new();
    let mut affected_items = 0usize;
    let mut affected_run_ids = BTreeSet::new();
    let mut changed_records = Vec::new();
    let mut changed_headers = Vec::new();
    let mut min_affected_turn_seq = u64::MAX;

    let (_, manifest_opt, manifest_before) =
        load_conversation_recall_manifest_in_snapshot(snap, key, mounted_subject_id)?;
    let manifest_last_seq = manifest_opt.as_ref().map_or(0, |m| m.last_sequence);

    let matches_target = |id: &str| {
        options.target_turn_ids.is_none_or(|ids| ids.contains(id))
            && request.turn_id.as_deref().is_none_or(|t| t == id)
    };

    let mut active_open: Option<(TranscriptTurnHeader, Vec<TranscriptItemRecord>)> = None;
    if let Some(active_id) = meta.as_ref().and_then(|m| m.active_turn_id.clone()) {
        if matches_target(&active_id) {
            let open_key =
                TranscriptTurnHeader::storage_key_for(key, mounted_subject_id, &active_id);
            let raw_open = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &open_key)?
                .ok_or_else(|| Error::config_code(LIFECYCLE_STAGE, "missing_active_open_turn"))?;
            let open_header: TranscriptTurnHeader = decode_json_value(raw_open.clone())?;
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
                    key: open_key,
                    expected: raw_open,
                }],
            )?;
            let open_items = load_turn_items_in_snapshot(snap, mounted_subject_id, &open_header)?;
            if open_items.len() as u64 != open_header.item_count {
                return Err(Error::config_code(
                    "transcript_lifecycle",
                    "incomplete_turn_items",
                ));
            }
            active_open = Some((open_header, open_items));
        }
    }

    let mut all_headers = if manifest_opt.is_some() {
        list_settled_turn_headers_in_snapshot(snap, key, mounted_subject_id)?
    } else {
        Vec::new()
    };
    if let Some((ref open_hdr, _)) = active_open {
        all_headers.push(open_hdr.clone());
    }
    if let Some(scope) = access {
        let owned_blank = request.turn_id.is_none()
            && options.target_turn_ids.is_none()
            && all_headers.is_empty()
            && meta
                .as_ref()
                .is_some_and(|m| m.last_turn_seq == 0 && m.permits_metadata(scope));
        if !owned_blank
            && (all_headers.is_empty()
                || (!all_headers.iter().any(|h| matches_target(&h.turn_id))
                    && (request.transition == TranscriptLifecycleTransition::DeleteRaw
                        || all_headers.iter().any(|h| !scope.permits_turn_header(h))))
                || all_headers
                    .iter()
                    .any(|h| matches_target(&h.turn_id) && !scope.permits_turn_header(h)))
        {
            return Err(Error::not_found(OPS_STAGE, "turn not found"));
        }
    }
    if all_headers.is_empty() {
        return Ok(TranscriptLifecyclePlannedChange {
            report: empty_report(request),
            affected_items: 0,
            compaction_invalidated: false,
            owner_plan: None,
        });
    }

    let index_budget = portable_message_index_budget(budget);
    let mut pages = BTreeMap::<
        u64,
        (
            Option<crate::runtime::recall_store::index::ConversationTranscriptPageIndex>,
            Option<serde_json::Value>,
            Vec<RecallIndexAddress>,
        ),
    >::new();
    let mut updated_headers = Vec::with_capacity(all_headers.len());

    for mut header in all_headers {
        let is_open = header.turn_phase.is_open();
        if !matches_target(&header.turn_id) {
            updated_headers.push(header);
            continue;
        }
        if access.is_some_and(|scope| !scope.permits_turn_header(&header)) {
            return Err(Error::not_found(OPS_STAGE, "turn not found"));
        }
        if request.turn_id.is_some() {
            reject_explicit_forbidden_restore(request.transition, header.lifecycle_state)?;
        }
        let turn_key = header.storage_key();
        let before_header = header.clone();
        let mut items = if is_open {
            active_open.as_ref().expect("active open").1.clone()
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
            let loaded = load_turn_items_in_snapshot(snap, mounted_subject_id, &header)?;
            if loaded.len() as u64 != before_header.item_count {
                return Err(Error::config_code(
                    "transcript_lifecycle",
                    "incomplete_turn_items",
                ));
            }
            loaded
        };
        let before_settled_rec = if is_open {
            None
        } else {
            Some(bm_core::memory::project_settled_turn_record(
                &before_header,
                &items,
                |blob_key| snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key),
            )?)
        };
        let (next_life, next_redaction) = request
            .transition
            .states_after(header.lifecycle_state, header.redaction_state);
        let mut turn_changed = is_open
            || next_life != header.lifecycle_state
            || next_redaction != header.redaction_state;

        if request.transition == TranscriptLifecycleTransition::DeleteRaw {
            header.apply_lifecycle_transition(TranscriptLifecycleTransition::DeleteRaw, now_secs);
            for item in &mut items {
                if let TranscriptItemPayload::WorkMilestone(body) = &item.payload {
                    affected_run_ids.insert(body.run_id.clone());
                }
                if item.lifecycle_state != TranscriptLifecycleState::RawDeleted || is_open {
                    let item_key = item.storage_key();
                    let raw_item =
                        snap.get_json(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?;
                    merge_preconditions(
                        &mut preconditions,
                        [match raw_item {
                            Some(expected) => Precondition::JsonExact {
                                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                                key: item_key.clone(),
                                expected,
                            },
                            None => Precondition::JsonAbsent {
                                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                                key: item_key.clone(),
                            },
                        }],
                    )?;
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
                                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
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
        if is_open {
            let (factual_rev, factual_guard) = transcript_factual_guard_in_snapshot(snap, key)?;
            merge_preconditions(&mut preconditions, [factual_guard])?;
            header.factual_admission_revision = factual_rev;
            header.turn_phase = bm_core::memory::TurnPhase::Settled(TurnTerminalStatus::Cancelled);
            header.settled_at = Some(header.updated_at.max(header.created_at));
            header.open_tool_call_ids.clear();
            header.open_seen_tool_call_ids.clear();
            header.open_tool_result_digests.clear();
            header.canonical_turn_digest = Some(bm_core::memory::compute_canonical_turn_digest_v3(
                &header, &items,
            )?);
            header.settled_summary = Some(bm_core::memory::build_settled_summary_from_items(
                &header,
                &items,
                meta.as_ref().and_then(|m| m.external_thread_id.as_deref()),
                Vec::new(),
            )?);
        } else {
            header.updated_at = header.updated_at.max(now_secs);
            if let Some(summary) = header.settled_summary.as_mut() {
                summary.refresh_host_ui_stats(header.lifecycle_state, header.redaction_state);
            }
        }
        header.validate_header()?;
        let hdr_val = to_json_value(&header)?;
        mutations.push(Mutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
            value: hdr_val.clone(),
        });
        let page_id = conversation_page_for_sequence(header.turn_seq)?;
        let entry = match pages.entry(page_id) {
            std::collections::btree_map::Entry::Occupied(o) => o.into_mut(),
            std::collections::btree_map::Entry::Vacant(v) => {
                let (_, page, before) =
                    load_conversation_page_in_snapshot(snap, key, mounted_subject_id, page_id)?;
                let entries = if is_open && page.is_none() {
                    Vec::new()
                } else {
                    page.as_ref().map(|p| p.entries.clone()).ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_page",
                            "lifecycle target page is missing",
                        )
                    })?
                };
                v.insert((page, before, entries))
            }
        };
        let rev = next_entry_revision(
            &entry.2,
            RecallIndexAddressKind::Json,
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &turn_key,
        );
        let addr = RecallIndexAddress::json(
            CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &turn_key,
            rev,
            header.updated_at,
            &hdr_val,
        )?;
        entry.2 = replace_recall_index_address(&entry.2, addr);

        if options.include_query_indexes {
            let msg_rows = MessageIndexRow::for_turn_header_and_items_with_blobs(
                &header,
                &items,
                &index_budget,
                |blob_key| {
                    if request.transition == TranscriptLifecycleTransition::DeleteRaw {
                        Ok(None)
                    } else {
                        snap.get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                    }
                },
            )?;
            for row in msg_rows {
                let rk = row.key();
                let before_row = snap.get_json(MESSAGE_INDEX_NAMESPACE, &rk)?;
                merge_preconditions(
                    &mut preconditions,
                    [match before_row {
                        Some(expected) => Precondition::JsonExact {
                            namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                            key: rk.clone(),
                            expected,
                        },
                        None => Precondition::JsonAbsent {
                            namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                            key: rk.clone(),
                        },
                    }],
                )?;
                mutations.push(Mutation::PutJson {
                    namespace: MESSAGE_INDEX_NAMESPACE.to_string(),
                    key: rk,
                    value: to_json_value(&row)?,
                });
            }
        }

        min_affected_turn_seq = min_affected_turn_seq.min(header.turn_seq);
        affected_turn_ids.push(header.turn_id.clone());
        if let Some(summary) = header.settled_summary.as_ref() {
            for msg in &summary.message_refs {
                affected_message_ids.push(msg.message_id.clone());
            }
        }
        affected_host_refs.extend(header.host_refs.iter().cloned());
        if let Some(before_rec) = before_settled_rec {
            let mut after_rec = before_rec.clone();
            after_rec.apply_lifecycle_transition(request.transition, header.updated_at);
            changed_records.push((before_rec, after_rec));
            changed_headers.push((before_header, header.clone()));
        }
        updated_headers.push(header);
    }

    if affected_turn_ids.is_empty() {
        return Ok(TranscriptLifecyclePlannedChange {
            report: empty_report(request),
            affected_items: 0,
            compaction_invalidated: false,
            owner_plan: None,
        });
    }

    let affected_set: BTreeSet<&str> = affected_turn_ids.iter().map(String::as_str).collect();
    if request.transition == TranscriptLifecycleTransition::DeleteRaw {
        let gw_prefix =
            GatewayResponseTurnMapRecord::scope_prefix(&key.memory_space_id, mounted_subject_id);
        for (gw_key, raw_gw) in
            snap.list_json_prefix(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &gw_prefix)?
        {
            let gw: GatewayResponseTurnMapRecord = decode_json_value(raw_gw.clone())?;
            if gw.key == *key
                && gw.mounted_subject_id == mounted_subject_id
                && affected_set.contains(gw.turn_id.as_str())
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
        let attr_prefix = transcript_attr_storage_key_prefix(key, mounted_subject_id);
        let mut deleted_attrs_by_turn: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (attr_key, raw_attr) in
            snap.list_json_prefix("conversation_transcript_attr", &attr_prefix)?
        {
            let env: TranscriptAttrEnvelope = decode_json_value(raw_attr.clone())?;
            if &env.target.key == key && affected_set.contains(env.target.turn_id.as_str()) {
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
                load_conversation_aux_in_snapshot(snap, key, mounted_subject_id, &attr_turn_id)?;
            if let (Some(aux), Some(aux_before)) = (aux, aux_before) {
                let mut remaining = aux.entries.clone();
                for rk in &removed_keys {
                    remaining = remove_recall_index_address(
                        &remaining,
                        RecallIndexAddressKind::Json,
                        "conversation_transcript_attr",
                        rk,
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
                    append_planned_index_updates(&mut preconditions, &mut mutations, vec![plan])?;
                }
            }
        }
        for run_id in &affected_run_ids {
            let art_prefix =
                scoped_task_artifact_prefix(&key.memory_space_id, mounted_subject_id, run_id);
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

    merge_preconditions(
        &mut preconditions,
        [match raw_meta {
            Some(expected) => Precondition::JsonExact {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
            },
        }],
    )?;
    if let Some(mut m) = meta.take() {
        let open_sealed = active_open.is_some();
        if let Some((ref open_hdr, _)) = active_open {
            m.active_turn_id = None;
            m.last_settled_turn_seq = m.last_settled_turn_seq.max(open_hdr.turn_seq);
            m.last_item_seq = m.last_item_seq.max(open_hdr.last_item_seq);
        }
        let next_obs_turn_id = updated_headers
            .iter()
            .filter(|h| {
                !h.turn_phase.is_open()
                    && matches!(
                        h.lifecycle_state,
                        TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                    )
                    && h.redaction_state == bm_core::memory::TranscriptRedactionState::RawAvailable
            })
            .filter_map(|h| {
                h.execution_observation
                    .as_deref()
                    .map(|obs| (obs.observed_at, h.turn_seq, h.turn_id.as_str()))
            })
            .max_by_key(|(observed_at, turn_seq, _)| (*observed_at, *turn_seq))
            .map(|(_, _, tid)| tid.to_string());
        if open_sealed || m.last_execution_observation_turn_id != next_obs_turn_id {
            m.last_execution_observation_turn_id = next_obs_turn_id;
            m.revision = m.revision.saturating_add(1);
            m.updated_at = m.updated_at.max(now_secs);
            m.validate()?;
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
    let catalog_head = transcript_catalog_head_from_headers(&next_manifest, &updated_headers)?;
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
    if options.include_query_indexes {
        index_plans.extend(plan_catalog_updates_in_snapshot(
            snap,
            std::slice::from_ref(&catalog_head),
        )?);
    }
    if let Some(keyring_plan) =
        plan_query_keyring_in_snapshot(snap, &key.memory_space_id, now_secs)?
    {
        index_plans.push(keyring_plan);
    }
    append_planned_index_updates(&mut preconditions, &mut mutations, index_plans)?;

    let compaction_invalidated = if options.include_compaction_retraction {
        retract_compaction_in_snapshot(
            snap,
            key,
            mounted_subject_id,
            min_affected_turn_seq,
            None,
            &mut preconditions,
            &mut mutations,
        )?
    } else {
        false
    };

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
    Ok(TranscriptLifecyclePlannedChange {
        report,
        affected_items,
        compaction_invalidated,
        owner_plan: Some(TranscriptLifecyclePlannedOwner {
            mounted_subject_id: mounted_subject_id.to_string(),
            request: request.clone(),
            catalog_head,
            changed_records,
            changed_headers,
            mutations,
            preconditions,
        }),
    })
}

pub(crate) use super::message_index::plan_multi_transcript_query_lifecycle_indexes_in_snapshot;

fn empty_report(request: &TranscriptLifecycleRequest) -> TranscriptLifecycleReport {
    TranscriptLifecycleReport {
        key: request.key.clone(),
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
    }
}
