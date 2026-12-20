//! Single governed transaction for settled and active transcript lifecycle changes.
use super::*;

impl StorePlatform {
    #[inline(never)]
    pub(crate) fn plan_transcript_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        options: TranscriptLifecyclePlanOptions<'_>,
    ) -> Result<TranscriptLifecyclePlannedChange> {
        self.plan_scoped_transcript_lifecycle_request(mounted_subject_id, request, options, None)
    }

    pub(in super::super) fn plan_scoped_transcript_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        options: TranscriptLifecyclePlanOptions<'_>,
        access: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<TranscriptLifecyclePlannedChange> {
        let TranscriptLifecyclePlanOptions {
            target_turn_ids,
            close_perception_roots,
            purged_long_term_owner_ids,
            shared_changed_records,
            include_shared,
            include_query_indexes,
        } = options;
        let (_, head, head_before) =
            self.load_conversation_recall_manifest(&request.key, mounted_subject_id)?;
        if let Some(head) = &head {
            self.validate_conversation_manifest_subject(head, mounted_subject_id)?;
        }
        let meta_key = ConversationMeta::storage_key_for(&request.key, mounted_subject_id);
        let meta_before = self.engine.get_json_value(
            crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE,
            &meta_key,
        )?;
        let meta = meta_before
            .as_ref()
            .map(|raw| bm_core::compact_runtime::json::from_value::<ConversationMeta>(raw.clone()))
            .transpose()
            .map_err(|error| Error::config("conversation_meta", error.to_string()))?;
        let mut final_sequence = head.as_ref().map_or(0, |h| h.last_sequence);
        let mut final_count = head.as_ref().map_or(0, |h| h.turn_count);
        let mut open_sealed = false;
        let mut affected_turns = 0usize;
        let mut affected_turn_ids = Vec::new();
        let mut affected_message_ids = Vec::new();
        let mut affected_host_refs = Vec::new();
        let mut mutations = Vec::new();
        let mut pages = BTreeMap::<
            u64,
            (
                Option<ConversationTranscriptPageIndex>,
                Option<serde_json::Value>,
                Vec<RecallIndexAddress>,
            ),
        >::new();
        let mut headers = self.list_settled_turn_headers(&request.key, mounted_subject_id)?;
        let mut changed_records = Vec::<(TranscriptTurnRecord, TranscriptTurnRecord)>::new();
        let mut changed_headers = Vec::<(
            bm_core::memory::TranscriptTurnHeader,
            bm_core::memory::TranscriptTurnHeader,
            Vec<bm_core::memory::TranscriptItemRecord>,
        )>::new();
        let mut owner_subject_id = None::<String>;
        let mut header_preconditions = Vec::new();
        let mut affected_run_ids = std::collections::BTreeSet::new();
        use crate::store_internal::unified_transcript::{
            GatewayResponseTurnMapRecord, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
        };
        let targeted = |id: &str| target_turn_ids.is_none_or(|ids| ids.contains(id));
        let denied = || Error::not_found("conversation_transcript", "conversation not found");
        if let Some(meta) = &meta {
            meta.validate()?;
            if meta.key != request.key || meta.mounted_subject_id != mounted_subject_id {
                return Err(denied());
            }
            if let Some(active) = meta.active_turn_id.as_ref().filter(|id| targeted(id)) {
                let key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
                    &request.key,
                    mounted_subject_id,
                    active,
                );
                let open: bm_core::memory::TranscriptTurnHeader = self
                    .json_get(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &key)?
                    .ok_or_else(|| {
                        Error::config_code("transcript_lifecycle", "missing_active_open_turn")
                    })?;
                open.validate_header()?;
                if !open.turn_phase.is_open()
                    || open.storage_key() != key
                    || open.turn_seq != meta.last_turn_seq
                    || final_sequence.checked_add(1) != Some(open.turn_seq)
                {
                    return Err(Error::config_code(
                        "transcript_lifecycle",
                        "invalid_active_turn_sequence",
                    ));
                }
                if access.is_some_and(|scope| !scope.permits_turn_header(&open)) {
                    return Err(denied());
                }
                if request.transition != TranscriptLifecycleTransition::DeleteRaw {
                    return Err(Error::conflict(
                        "transcript_lifecycle",
                        "open_turn_in_progress",
                    ));
                }
                final_sequence = open.turn_seq;
                final_count = final_count.checked_add(1).ok_or_else(|| {
                    Error::config_code("transcript_lifecycle", "turn_count_overflow")
                })?;
                headers.push(open);
                open_sealed = true;
            }
        }
        if let Some(access) = access {
            if self.subject_authority.is_some() {
                self.check_mounted_authority()?;
            }
            let owned_blank = target_turn_ids.is_none()
                && headers.is_empty()
                && meta
                    .as_ref()
                    .is_some_and(|row| row.last_turn_seq == 0 && row.permits_metadata(access));
            if !owned_blank
                && (headers.is_empty()
                    || (!headers.iter().any(|h| targeted(&h.turn_id))
                        && (request.transition == TranscriptLifecycleTransition::DeleteRaw
                            || headers.iter().any(|h| !access.permits_turn_header(h))))
                    || headers
                        .iter()
                        .any(|h| targeted(&h.turn_id) && !access.permits_turn_header(h)))
            {
                return Err(denied());
            }
        }
        for header in &mut headers {
            let matches_turn = target_turn_ids
                .map(|turn_ids| turn_ids.contains(&header.turn_id))
                .unwrap_or(true);
            if matches_turn {
                if owner_subject_id
                    .as_ref()
                    .is_some_and(|subject_id| subject_id != &header.mounted_subject_id)
                {
                    return Err(Error::config(
                        "conversation_recall_manifest",
                        "one conversation manifest cannot contain multiple subject owners",
                    ));
                }
                owner_subject_id.get_or_insert_with(|| header.mounted_subject_id.clone());
                if request.turn_id.is_some()
                    && request.transition == TranscriptLifecycleTransition::Restore
                    && matches!(
                        header.lifecycle_state,
                        TranscriptLifecycleState::Superseded | TranscriptLifecycleState::RawDeleted
                    )
                {
                    return Err(Error::conflict(
                        "transcript_lifecycle",
                        "terminal_or_superseded_turn_cannot_be_restored",
                    ));
                }
                let before_header = header.clone();
                header.apply_lifecycle_transition(request.transition, request.requested_at);
                if *header == before_header {
                    continue;
                }
                let mut turn_items = self.load_turn_items(mounted_subject_id, &before_header)?;
                if turn_items.len() as u64 != before_header.item_count {
                    return Err(Error::config_code(
                        "transcript_lifecycle",
                        "incomplete_turn_items",
                    ));
                }
                if !before_header.turn_phase.is_open() {
                    let before_record = bm_core::memory::project_settled_turn_record(
                        &before_header,
                        &turn_items,
                        |blob_key| {
                            self.engine
                                .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                        },
                    )?;
                    let mut after_record = before_record.clone();
                    after_record
                        .apply_lifecycle_transition(request.transition, request.requested_at);

                    changed_records.push((before_record, after_record));
                }

                for item in &mut turn_items {
                    let item_key = item.storage_key();
                    header_preconditions.push(StoreJsonPrecondition::Exact {
                        namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                        key: item_key.clone(),
                        value: bm_core::compact_runtime::json::to_value(&*item).map_err(|err| {
                            Error::config("transcript_lifecycle", err.to_string())
                        })?,
                    });
                    if request.transition == TranscriptLifecycleTransition::DeleteRaw {
                        if let bm_core::memory::TranscriptItemPayload::WorkMilestone(body) =
                            &item.payload
                        {
                            affected_run_ids.insert(body.run_id.clone());
                        }
                        let blobs = item.redact_raw_tombstone();
                        item.validate_item()?;
                        for blob_key in blobs {
                            mutations.push(StoreMutation::DeleteBlob {
                                namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                                key: blob_key.clone(),
                                event_kind: MemoryStoreEventKind::MemoryDelete,
                                plane: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                                record_key: blob_key,
                            });
                        }
                    } else {
                        let (next_life, next_red) = request
                            .transition
                            .states_after(item.lifecycle_state, item.redaction_state);
                        item.lifecycle_state = next_life;
                        item.redaction_state = next_red;
                        item.validate_item()?;
                    }
                    mutations.push(StoreMutation::PutJson {
                        namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                        key: item_key.clone(),
                        value: bm_core::compact_runtime::json::to_value(&*item).map_err(
                            |error| {
                                Error::config("conversation_transcript_item", error.to_string())
                            },
                        )?,
                        event_kind: MemoryStoreEventKind::MemoryWrite,
                        plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                        record_key: item_key,
                    });
                }

                if before_header.turn_phase.is_open() {
                    let (revision, guard) = self.transcript_factual_guard(&request.key)?;
                    header_preconditions.push(guard);
                    header.factual_admission_revision = revision;
                    header.turn_phase = bm_core::memory::TurnPhase::Settled(
                        bm_core::memory::TurnTerminalStatus::Cancelled,
                    );
                    header.settled_at = Some(header.updated_at.max(header.created_at));
                    header.open_tool_call_ids.clear();
                    header.open_seen_tool_call_ids.clear();
                    header.open_tool_result_digests.clear();
                    header.canonical_turn_digest = Some(
                        bm_core::memory::compute_canonical_turn_digest_v3(header, &turn_items)?,
                    );
                    header.settled_summary =
                        Some(bm_core::memory::build_settled_summary_from_items(
                            header,
                            &turn_items,
                            meta.as_ref().and_then(|m| m.external_thread_id.as_deref()),
                            Vec::new(),
                        )?);
                    header.validate_header()?;
                }
                affected_turn_ids.push(header.turn_id.clone());
                if let Some(summary) = header.settled_summary.as_ref() {
                    for msg in &summary.message_refs {
                        affected_message_ids.push(msg.message_id.clone());
                    }
                }
                affected_host_refs.extend(header.host_refs.clone());

                let page_id = Self::conversation_page_for_sequence(header.turn_seq)?;
                if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(page_id) {
                    let (_, page, before) = self.load_conversation_transcript_page(
                        &request.key,
                        mounted_subject_id,
                        page_id,
                    )?;
                    let entries = if before_header.turn_phase.is_open() && page.is_none() {
                        Vec::new()
                    } else {
                        page.as_ref()
                            .map(|page| page.entries.clone())
                            .ok_or_else(|| {
                                Error::config(
                                    "conversation_transcript_page",
                                    "lifecycle target page is missing",
                                )
                            })?
                    };
                    entry.insert((page, before, entries));
                }
                let turn_key = header.storage_key();
                let value =
                    bm_core::compact_runtime::json::to_value(&*header).map_err(|error| {
                        Error::config("conversation_recall_manifest", error.to_string())
                    })?;
                let address = RecallIndexAddress::json(
                    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                    &turn_key,
                    next_entry_revision(
                        &pages
                            .get(&page_id)
                            .ok_or_else(|| {
                                Error::config(
                                    "conversation_transcript_page",
                                    "lifecycle page state is missing",
                                )
                            })?
                            .2,
                        RecallIndexAddressKind::Json,
                        CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
                        &turn_key,
                    ),
                    header.updated_at,
                    &value,
                )?;
                let page_state = pages.get_mut(&page_id).ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_page",
                        "lifecycle page state is missing",
                    )
                })?;
                page_state.2 = replace_recall_index_address(&page_state.2, address);
                mutations.push(StoreMutation::PutJson {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: turn_key.clone(),
                    value,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    record_key: turn_key,
                });
                changed_headers.push((before_header, header.clone(), turn_items));
                affected_turns = affected_turns.saturating_add(1);
            }
        }
        let mut owner_plan = None;
        if !mutations.is_empty() {
            let shared_records = shared_changed_records.unwrap_or(&changed_records);
            let mut indexes = Vec::with_capacity(pages.len().saturating_add(8));
            let mut lifecycle_preconditions = Vec::new();
            for (page_id, (page, before, entries)) in pages {
                indexes.push(self.plan_conversation_transcript_page(
                    &request.key,
                    mounted_subject_id,
                    page_id,
                    page.as_ref(),
                    before,
                    entries,
                )?);
            }
            if request.transition == TranscriptLifecycleTransition::DeleteRaw {
                let gw_prefix = GatewayResponseTurnMapRecord::scope_prefix(
                    &request.key.memory_space_id,
                    mounted_subject_id,
                );
                let gw_keys = self.engine.list_json_keys_by_prefix_window(
                    GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
                    &gw_prefix,
                    None,
                    usize::MAX,
                )?;
                let deleted_turn_set: std::collections::BTreeSet<&str> =
                    affected_turn_ids.iter().map(String::as_str).collect();
                for gw_key in gw_keys {
                    if let Some(raw_gw) = self
                        .engine
                        .get_json_value(GATEWAY_RESPONSE_TURN_MAP_NAMESPACE, &gw_key)?
                    {
                        if let Ok(rec) = bm_core::compact_runtime::json::from_value::<
                            GatewayResponseTurnMapRecord,
                        >(raw_gw.clone())
                        {
                            if rec.mounted_subject_id == mounted_subject_id
                                && rec.key == request.key
                                && deleted_turn_set.contains(rec.turn_id.as_str())
                            {
                                lifecycle_preconditions.push(StoreJsonPrecondition::Exact {
                                    namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                                    key: gw_key.clone(),
                                    value: raw_gw,
                                });
                                mutations.push(StoreMutation::DeleteJson {
                                    namespace: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                                    key: gw_key.clone(),
                                    event_kind: MemoryStoreEventKind::MemoryDelete,
                                    plane: GATEWAY_RESPONSE_TURN_MAP_NAMESPACE.to_string(),
                                    record_key: gw_key,
                                });
                            }
                        }
                    }
                }
                for run_id in &affected_run_ids {
                    let art_prefix =
                        crate::store_internal::unified_transcript::scoped_task_artifact_prefix(
                            &request.key.memory_space_id,
                            mounted_subject_id,
                            run_id,
                        );
                    let art_keys = self.engine.list_json_keys_by_prefix_window(
                        "task_artifact",
                        &art_prefix,
                        None,
                        usize::MAX,
                    )?;
                    for art_key in art_keys {
                        if let Some(raw_art) =
                            self.engine.get_json_value("task_artifact", &art_key)?
                        {
                            lifecycle_preconditions.push(StoreJsonPrecondition::Exact {
                                namespace: "task_artifact".to_string(),
                                key: art_key.clone(),
                                value: raw_art,
                            });
                            mutations.push(StoreMutation::DeleteJson {
                                namespace: "task_artifact".to_string(),
                                key: art_key.clone(),
                                event_kind: MemoryStoreEventKind::MemoryDelete,
                                plane: "task_artifact".to_string(),
                                record_key: art_key,
                            });
                        }
                    }
                }
                for (before, _, _) in &changed_headers {
                    let (_, aux, aux_before) = self.load_conversation_transcript_aux(
                        &request.key,
                        mounted_subject_id,
                        &before.turn_id,
                    )?;
                    if let Some(aux) = aux {
                        let mut remaining = aux.entries.clone();
                        for entry in aux
                            .entries
                            .iter()
                            .filter(|entry| entry.namespace == "conversation_transcript_attr")
                        {
                            let value = self
                                .engine
                                .get_json_value("conversation_transcript_attr", &entry.key)?
                                .ok_or_else(|| {
                                    Error::config(
                                        "transcript_lifecycle_plan",
                                        "attr index references missing owner",
                                    )
                                })?;
                            lifecycle_preconditions.push(StoreJsonPrecondition::Exact {
                                namespace: "conversation_transcript_attr".into(),
                                key: entry.key.clone(),
                                value,
                            });
                            mutations.push(StoreMutation::DeleteJson {
                                namespace: "conversation_transcript_attr".into(),
                                key: entry.key.clone(),
                                event_kind: MemoryStoreEventKind::MemoryDelete,
                                plane: "conversation_transcript_attr".into(),
                                record_key: entry.key.clone(),
                            });
                            remaining = remove_recall_index_address(
                                &remaining,
                                RecallIndexAddressKind::Json,
                                "conversation_transcript_attr",
                                &entry.key,
                            );
                        }
                        if remaining != aux.entries {
                            indexes.push(self.plan_conversation_transcript_aux(
                                &request.key,
                                mounted_subject_id,
                                &before.turn_id,
                                Some(&aux),
                                aux_before,
                                remaining,
                            )?);
                        }
                    }
                }
            }
            if let (Some(mut meta), Some(raw_meta)) = (meta, meta_before) {
                let meta_ns =
                    crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE;
                lifecycle_preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: meta_ns.into(),
                    key: meta_key.clone(),
                    value: raw_meta,
                });
                if open_sealed {
                    meta.active_turn_id = None;
                    meta.last_settled_turn_seq = final_sequence;
                }
                let next_obs_turn_id = headers
                    .iter()
                    .filter(|h| {
                        !h.turn_phase.is_open()
                            && matches!(
                                h.lifecycle_state,
                                TranscriptLifecycleState::Active
                                    | TranscriptLifecycleState::Archived
                            )
                            && h.redaction_state == TranscriptRedactionState::RawAvailable
                    })
                    .filter_map(|h| {
                        h.execution_observation
                            .as_deref()
                            .map(|obs| (obs.observed_at, h.turn_seq, h.turn_id.as_str()))
                    })
                    .max_by_key(|(observed_at, turn_seq, _)| (*observed_at, *turn_seq))
                    .map(|(_, _, turn_id)| turn_id.to_string());
                if open_sealed || meta.last_execution_observation_turn_id != next_obs_turn_id {
                    meta.last_execution_observation_turn_id = next_obs_turn_id;
                    meta.revision = meta.revision.saturating_add(1);
                    meta.updated_at = meta.updated_at.max(request.requested_at.max(1));
                    meta.validate()?;
                    mutations.push(StoreMutation::PutJson {
                        namespace: meta_ns.to_string(),
                        key: meta_key.clone(),
                        value: bm_core::compact_runtime::json::to_value(&meta).map_err(
                            |error| Error::config("conversation_meta", error.to_string()),
                        )?,
                        event_kind: MemoryStoreEventKind::MemoryWrite,
                        plane: meta_ns.to_string(),
                        record_key: meta_key,
                    });
                }
            }
            let head_plan = self.plan_conversation_head(
                &request.key,
                mounted_subject_id,
                head.as_ref(),
                head_before,
                final_count,
                final_sequence,
            )?;
            let next_manifest = bm_core::compact_runtime::json::from_value::<
                ConversationRecallManifest,
            >(head_plan.2.clone())
            .map_err(|error| Error::config("conversation_transcript_head", error.to_string()))?;
            let catalog_head =
                Self::transcript_catalog_head_from_headers(&next_manifest, &headers)?;
            indexes.push(head_plan);
            let runtime_budget = self.current_runtime_budget(current_unix_secs());
            if head.is_none() {
                indexes.extend(self.plan_query_keyring(&request.key.memory_space_id)?);
            }
            if include_query_indexes {
                indexes.extend(self.plan_catalog_updates(std::slice::from_ref(&catalog_head))?);
                let index_budget =
                    crate::store_internal::message_index::portable_message_index_budget(
                        &runtime_budget.transcript_governance_budget,
                    );
                for (_, after_header, after_items) in &changed_headers {
                    let msg_rows =
                        crate::store_internal::message_index::MessageIndexRow::for_turn_header_and_items_with_blobs(
                            after_header,
                            after_items,
                            &index_budget,
                            |blob_key| {
                                self.engine.get_blob(
                                    CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                                    blob_key,
                                )
                            },
                        )?;
                    for row in msg_rows {
                        let row_key = row.key();
                        let before_row = self.engine.get_json_value(
                            crate::store_internal::message_index::NAMESPACE,
                            &row_key,
                        )?;
                        indexes.push((
                            crate::store_internal::message_index::NAMESPACE,
                            row_key,
                            bm_core::compact_runtime::json::to_value(&row).map_err(|error| {
                                Error::config("conversation_message_index", error.to_string())
                            })?,
                            before_row,
                        ));
                    }
                }
            }
            let mut scope = self.recall_scope();
            scope
                .memory_space_id
                .clone_from(&request.key.memory_space_id);
            scope.subject_id = owner_subject_id.expect("affected turns have a subject owner");
            scope.physical_owning_scope =
                crate::store_internal::StorePhysicalOwningScope::Subject {
                    mounted_subject_id: scope.subject_id.clone(),
                };
            scope.channel.clone_from(&request.key.channel_id);
            scope.conversation_id = Some(request.key.conversation_id.clone());
            let learning = if include_shared {
                crate::store_internal::procedural_feedback::plan_transcript_learning_lifecycle(
                    self,
                    &scope,
                    shared_records,
                    request.transition,
                    request.requested_at,
                )?
            } else {
                StoreOwnerMutationPlan::default()
            };
            let mut preconditions = learning.preconditions;
            preconditions.extend(lifecycle_preconditions);
            preconditions.extend(header_preconditions);
            if let Some(first) = changed_headers
                .iter()
                .map(|(before, _, _)| before.turn_seq)
                .min()
            {
                self.retract_compaction(
                    &request.key,
                    mounted_subject_id,
                    first,
                    &mut mutations,
                    &mut preconditions,
                )?;
            }
            mutations.extend(learning.mutations);
            for (before_header, _, _) in &changed_headers {
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                    key: before_header.storage_key(),
                    value: bm_core::compact_runtime::json::to_value(before_header).map_err(
                        |error| Error::config("transcript_lifecycle_plan", error.to_string()),
                    )?,
                });
            }
            for (namespace, key, value, before) in indexes {
                preconditions.push(match before {
                    Some(value) => StoreJsonPrecondition::Exact {
                        namespace: namespace.to_string(),
                        key: key.clone(),
                        value,
                    },
                    None => StoreJsonPrecondition::Absent {
                        namespace: namespace.to_string(),
                        key: key.clone(),
                    },
                });
                mutations.push(StoreMutation::PutJson {
                    namespace: namespace.to_string(),
                    key: key.clone(),
                    value,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: namespace.to_string(),
                    record_key: key,
                });
            }
            let factual = if include_shared {
                crate::runtime::governed_indexes::plan_transcript_factual_source_withdrawal_excluding(
                    self,
                    &scope.memory_space_id,
                    shared_records,
                    &runtime_budget,
                    purged_long_term_owner_ids,
                )?
            } else {
                crate::runtime::MemoryStoreMutationPlan::default()
            };
            mutations.extend(factual.mutations);
            crate::store_internal::merge_json_preconditions(
                &mut preconditions,
                factual.preconditions,
            )?;
            if request.transition == TranscriptLifecycleTransition::DeleteRaw
                && close_perception_roots
            {
                let (perception_mutations, perception_preconditions) =
                    self.plan_perception_transcript_withdrawal(&changed_records, &mutations)?;
                mutations.extend(perception_mutations);
                crate::store_internal::merge_json_preconditions(
                    &mut preconditions,
                    perception_preconditions,
                )?;
            }
            owner_plan = Some(TranscriptLifecycleOwnerPlan {
                request: request.clone(),
                scope,
                changed_records,
                catalog_head,
                mutations,
                preconditions,
                runtime_budget,
            });
        }
        Ok(TranscriptLifecyclePlannedChange {
            report: TranscriptLifecycleReport {
                key: request.key.clone(),
                transition: request.transition,
                affected_turns,
                deferred_raw_reclamation_turns: None,
                affected_turn_ids,
                affected_message_ids,
                affected_host_refs,
                redacted_host_refs: 0,
                host_ref_redactions: Vec::new(),
                derived_memory_refs: Vec::new(),
                profile_budget_applied: false,
                reason: request.reason.clone(),
                requested_by: request.requested_by.clone(),
                requested_at: request.requested_at,
            },
            owner_plan,
        })
    }
}
