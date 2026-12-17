#![allow(unused_imports)]
use super::*;

impl StorePlatform {
    #[inline(never)]
    pub(crate) fn plan_transcript_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        options: TranscriptLifecyclePlanOptions<'_>,
    ) -> Result<TranscriptLifecyclePlannedChange> {
        let TranscriptLifecyclePlanOptions {
            target_turn_ids,
            close_perception_roots,
            purged_long_term_owner_ids,
            shared_changed_records,
            include_shared,
            include_query_indexes,
        } = options;
        let (_, head, _) =
            self.load_conversation_recall_manifest(&request.key, mounted_subject_id)?;
        let head = head.ok_or_else(|| {
            Error::config(
                "conversation_recall_manifest",
                "transcript lifecycle transition requires its typed recall manifest",
            )
        })?;
        self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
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
                let before_header = header.clone();
                header.apply_lifecycle_transition(request.transition, request.requested_at);
                if *header == before_header {
                    continue;
                }
                let mut turn_items = self.load_turn_items(mounted_subject_id, &before_header)?;
                let before_record = bm_core::memory::project_settled_turn_record(
                    &before_header,
                    &turn_items,
                    |blob_key| {
                        self.engine
                            .get_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                    },
                )?;
                let mut after_record = before_record.clone();
                after_record.apply_lifecycle_transition(request.transition, request.requested_at);

                for item in &mut turn_items {
                    let item_key = item.storage_key();
                    let raw_item = self
                        .engine
                        .get_json_value(CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, &item_key)?;
                    if request.transition == TranscriptLifecycleTransition::DeleteRaw {
                        if let bm_core::memory::TranscriptItemPayload::WorkMilestone(body) =
                            &item.payload
                        {
                            affected_run_ids.insert(body.run_id.clone());
                        }
                        let blobs = item.redact_raw_tombstone();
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
                    if let Some(raw_item) = raw_item {
                        header_preconditions.push(StoreJsonPrecondition::Exact {
                            namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                            key: item_key.clone(),
                            value: raw_item,
                        });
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

                affected_turn_ids.push(header.turn_id.clone());
                if let Some(summary) = header.settled_summary.as_ref() {
                    for msg in &summary.message_refs {
                        affected_message_ids.push(msg.message_id.clone());
                    }
                }
                affected_host_refs.extend(header.host_refs.clone());
                changed_records.push((before_record, after_record));
                let page_id = Self::conversation_page_for_sequence(header.turn_seq)?;
                if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(page_id) {
                    let (_, page, before) = self.load_conversation_transcript_page(
                        &request.key,
                        mounted_subject_id,
                        page_id,
                    )?;
                    let entries =
                        page.as_ref()
                            .map(|page| page.entries.clone())
                            .ok_or_else(|| {
                                Error::config(
                                    "conversation_transcript_page",
                                    "lifecycle target page is missing",
                                )
                            })?;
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
                for (before, _) in &changed_records {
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
            let meta_key = ConversationMeta::storage_key_for(&request.key, mounted_subject_id);
            if let Some(raw_meta) = self.engine.get_json_value(
                crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE,
                &meta_key,
            )? {
                let mut meta: ConversationMeta =
                    bm_core::compact_runtime::json::from_value(raw_meta.clone())
                        .map_err(|error| Error::config("conversation_meta", error.to_string()))?;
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
                if meta.last_execution_observation_turn_id != next_obs_turn_id {
                    meta.last_execution_observation_turn_id = next_obs_turn_id;
                    meta.revision = meta.revision.saturating_add(1);
                    meta.updated_at = meta.updated_at.max(request.requested_at.max(1));
                    meta.validate()?;
                    let meta_ns =
                        crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE;
                    lifecycle_preconditions.push(StoreJsonPrecondition::Exact {
                        namespace: meta_ns.to_string(),
                        key: meta_key.clone(),
                        value: raw_meta,
                    });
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
                Some(&head),
                self.engine
                    .get_json_value(ConversationRecallManifest::NAMESPACE, &head.physical_key)?,
                head.turn_count,
                head.last_sequence,
            )?;
            let next_manifest = bm_core::compact_runtime::json::from_value::<
                ConversationRecallManifest,
            >(head_plan.2.clone())
            .map_err(|error| Error::config("conversation_transcript_head", error.to_string()))?;
            let catalog_head =
                Self::transcript_catalog_head_from_headers(&next_manifest, &headers)?;
            indexes.push(head_plan);
            let runtime_budget = self.current_runtime_budget(current_unix_secs());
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
            scope.physical_owning_scope = super::super::StorePhysicalOwningScope::Subject {
                mounted_subject_id: scope.subject_id.clone(),
            };
            scope.channel.clone_from(&request.key.channel_id);
            scope.conversation_id = Some(request.key.conversation_id.clone());
            let learning = if include_shared {
                super::super::procedural_feedback::plan_transcript_learning_lifecycle(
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
            if let Some(first) = changed_records
                .iter()
                .map(|(before, _)| before.sequence)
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
            super::super::merge_json_preconditions(&mut preconditions, factual.preconditions)?;
            if request.transition == TranscriptLifecycleTransition::DeleteRaw
                && close_perception_roots
            {
                let (perception_mutations, perception_preconditions) =
                    self.plan_perception_transcript_withdrawal(&changed_records, &mutations)?;
                mutations.extend(perception_mutations);
                super::super::merge_json_preconditions(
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

pub(super) fn validate_derived_ref_matches_key(
    key: &ConversationKey,
    derived: &DerivedMemoryRef,
) -> Result<()> {
    if derived.source.memory_space_id != key.memory_space_id
        || derived.source.channel_id != key.channel_id
        || derived.source.conversation_id != key.conversation_id
    {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref source does not match conversation key",
        ));
    }
    if derived.source.turn_id.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref turn_id must not be empty",
        ));
    }
    if derived.store_key.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref store_key must not be empty",
        ));
    }
    Ok(())
}

pub(crate) fn validate_conversation_recall_owner_for_scope(
    namespace: &str,
    physical_key: &str,
    value: &serde_json::Value,
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> Result<()> {
    let valid = match namespace {
        crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE => {
            let header = bm_core::compact_runtime::json::from_value::<
                bm_core::memory::TranscriptTurnHeader,
            >(value.clone())
            .map_err(|error| {
                Error::config(
                    "typed_recall_manifest_closure",
                    format!("conversation turn decode failed: {error}"),
                )
            })?;
            header.key.memory_space_id == memory_space_id
                && header.mounted_subject_id == mounted_subject_id
                && header.storage_key() == physical_key
        }
        "conversation_transcript_attr" => {
            let attr =
                bm_core::compact_runtime::json::from_value::<TranscriptAttrEnvelope>(value.clone())
                    .map_err(|error| {
                        Error::config(
                            "typed_recall_manifest_closure",
                            format!("conversation attr decode failed: {error}"),
                        )
                    })?;
            attr.validate()?;
            attr.target.key.memory_space_id == memory_space_id
                && transcript_attr_storage_key(&attr.target.key, mounted_subject_id, &attr)
                    == physical_key
        }
        "conversation_transcript_derived_ref" => {
            let derived =
                bm_core::compact_runtime::json::from_value::<DerivedMemoryRef>(value.clone())
                    .map_err(|error| {
                        Error::config(
                            "typed_recall_manifest_closure",
                            format!("conversation derived-ref decode failed: {error}"),
                        )
                    })?;
            let key = ConversationKey::new(
                &derived.source.memory_space_id,
                &derived.source.channel_id,
                &derived.source.conversation_id,
            )?;
            validate_derived_ref_matches_key(&key, &derived)?;
            key.memory_space_id == memory_space_id
                && exact_derived_owner_subject(&derived)? == mounted_subject_id
                && transcript_derived_ref_storage_key(&key, mounted_subject_id, &derived)?
                    == physical_key
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::config(
            "typed_recall_manifest_closure",
            "conversation recall owner key or exact subject scope is not canonical",
        ))
    }
}

pub(super) fn exact_derived_owner_subject(derived: &DerivedMemoryRef) -> Result<&str> {
    let subject_id = derived
        .subject_id
        .as_deref()
        .or(derived.source.subject_id.as_deref())
        .ok_or_else(|| {
            Error::config(
                "conversation_transcript_derived_ref",
                "derived memory ref requires an exact subject owner",
            )
        })?;
    if derived
        .subject_id
        .as_deref()
        .zip(derived.source.subject_id.as_deref())
        .is_some_and(|(owner, source_owner)| owner != source_owner)
    {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref owner and source subject differ",
        ));
    }
    Ok(subject_id)
}

pub(super) fn transcript_owner_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}__subject__{}__",
        key.storage_key(),
        stable_hash_hex(mounted_subject_id)
    )
}

pub(super) fn transcript_derived_ref_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}derived_ref__",
        transcript_owner_storage_key_prefix(key, mounted_subject_id)
    )
}

pub(crate) fn transcript_derived_ref_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    derived: &DerivedMemoryRef,
) -> Result<String> {
    let payload = bm_core::compact_runtime::json::to_string(derived)
        .map_err(|error| Error::config("conversation_transcript_derived_ref", error.to_string()))?;
    Ok(format!(
        "{}{}",
        transcript_derived_ref_storage_key_prefix(key, mounted_subject_id),
        stable_hash_hex(&payload)
    ))
}

pub(super) fn transcript_attr_rejection(
    attr: &TranscriptAttrEnvelope,
    reason: impl Into<String>,
) -> TranscriptAttrWriteRejection {
    TranscriptAttrWriteRejection {
        attr_id: attr.attr_id.clone(),
        attr_key: attr.key.clone(),
        reason: reason.into(),
    }
}

pub(super) fn transcript_attr_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}attr__",
        transcript_owner_storage_key_prefix(key, mounted_subject_id)
    )
}

pub(super) fn transcript_attr_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    attr: &TranscriptAttrEnvelope,
) -> String {
    format!(
        "{}{}",
        transcript_attr_storage_key_prefix(key, mounted_subject_id),
        stable_hash_hex(&attr.attr_id)
    )
}

pub(super) fn transcript_attr_repair_target_from_value(
    value: &serde_json::Value,
) -> (String, Option<String>) {
    let Some(target) = value.get("target") else {
        return ("*".to_string(), None);
    };
    let turn_id = target
        .get("turn_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("*")
        .to_string();
    let message_id = target
        .get("message_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);
    (turn_id, message_id)
}

impl ScopedLongTermMemoryStore {
    pub(super) fn scope_manifest(&self) -> Result<Option<LongTermMemoryVersionScopeManifest>> {
        let key =
            long_term_version_scope_manifest_key(&self.memory_space_id, &self.factual_owner_id)?;
        let manifest = self
            .platform
            .json_get::<LongTermMemoryVersionScopeManifest>(
                crate::store_internal::schema::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
                &key,
            )?;
        if manifest
            .as_ref()
            .is_some_and(|manifest| manifest.physical_key != key)
        {
            return Err(Error::config(
                "long_term_storage_scope",
                "long-term scope manifest physical key drift",
            ));
        }
        Ok(manifest)
    }

    pub(super) fn current_projection_for_head(
        &self,
        head: &LongTermMemoryHeadManifest,
    ) -> Result<LongTermMemoryEntry> {
        let material_key = long_term_version_material_key(
            &self.memory_space_id,
            &self.factual_owner_id,
            &head.owner_ref,
            head.current_revision,
        )?;
        let material = self
            .platform
            .json_get::<LongTermMemoryVersionMaterial>(
                crate::store_internal::schema::LONG_TERM_VERSION_MATERIAL_NAMESPACE,
                &material_key,
            )?
            .ok_or_else(|| {
                Error::config(
                    "long_term_storage_scope",
                    "head current material is missing",
                )
            })?;
        Self::verified_projection(head, material)
    }

    pub(super) fn verified_projection(
        head: &LongTermMemoryHeadManifest,
        material: LongTermMemoryVersionMaterial,
    ) -> Result<LongTermMemoryEntry> {
        let expected_digest = head
            .retained_revision_digests
            .iter()
            .find(|entry| entry.owner_revision == head.current_revision)
            .map(|entry| entry.content_digest.as_str());
        if material.memory_space_id != head.memory_space_id
            || material.factual_owner_id != head.factual_owner_id
            || material.owner_ref != head.owner_ref
            || material.owner_revision != head.current_revision
            || expected_digest != Some(material.content_digest.as_str())
        {
            return Err(Error::config(
                "long_term_storage_scope",
                "head current material identity or digest drift",
            ));
        }
        material.to_current_projection()
    }
}

impl bm_core::memory::LongTermMemoryReadStore for ScopedLongTermMemoryStore {
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let entries = bm_core::memory::LongTermMemoryReadStore::list(self, usize::MAX)?;
        Ok(bm_core::memory::filter_and_rank_long_term_entries(
            entries,
            query,
            source_chat_id,
            current_unix_secs(),
            (limit > 0).then_some(limit),
        ))
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id.to_string());
        let key =
            long_term_version_head_key(&self.memory_space_id, &self.factual_owner_id, &owner_ref)?;
        let Some(head) = self.platform.json_get::<LongTermMemoryHeadManifest>(
            crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
            &key,
        )?
        else {
            return Ok(None);
        };
        if head.owner_ref != owner_ref || !head.validate_contract().accepted {
            return Err(Error::config(
                "long_term_storage_scope",
                "long-term head identity or contract drift",
            ));
        }
        if head.terminal_transition_ref.is_some() {
            return Ok(None);
        }
        self.current_projection_for_head(&head).map(Some)
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let Some(manifest) = self.scope_manifest()? else {
            return Ok(Vec::new());
        };
        let mut entries = Vec::new();
        for binding in &manifest.head_bindings {
            let head = self
                .platform
                .json_get::<LongTermMemoryHeadManifest>(
                    crate::store_internal::schema::LONG_TERM_HEAD_MANIFEST_NAMESPACE,
                    &binding.head_physical_key,
                )?
                .ok_or_else(|| Error::config("long_term_storage_scope", "scope head is missing"))?;
            if LongTermMemoryVersionHeadBinding::from_head(&head)? != *binding {
                return Err(Error::config(
                    "long_term_storage_scope",
                    "scope head binding drift",
                ));
            }
            if head.terminal_transition_ref.is_some() {
                continue;
            }
            entries.push(self.current_projection_for_head(&head)?);
        }
        entries.compact_sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        if limit > 0 {
            entries.truncate(limit);
        }
        Ok(entries)
    }

    fn count(&self) -> Result<usize> {
        Ok(bm_core::memory::LongTermMemoryReadStore::list(self, usize::MAX)?.len())
    }
}

impl ScopedLongTermMemoryControlReadStore {
    pub(super) fn list_scoped<T>(&self, namespace: &str) -> Result<Vec<T>>
    where
        T: DeserializeOwned,
    {
        let manifest_key =
            control_plane_scope_manifest_key(&self.memory_space_id, &self.control_owner_id)?;
        let mut session = self
            .platform
            .engine
            .open_immutable_read_session(self.platform.capacity)?;
        let manifest_reads = session.read_json_known_keys(&[(
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            manifest_key.clone(),
        )])?;
        let manifest_value = manifest_reads
            .into_iter()
            .next()
            .and_then(|read| read.value);
        let Some(manifest_value) = manifest_value else {
            return Ok(Vec::new());
        };
        let manifest =
            bm_core::compact_runtime::json::from_value::<ControlPlaneScopeManifest>(manifest_value)
                .map_err(|error| {
                    Error::config(
                        "control_plane_scope_manifest",
                        format!("control read manifest decode failed: {error}"),
                    )
                })?;
        manifest.validate(self.platform.capacity.kv_max_entries)?;
        if manifest.physical_key != manifest_key
            || manifest.memory_space_id != self.memory_space_id
            || manifest.mounted_subject_id != self.control_owner_id
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control read manifest differs from the exact mounted subject scope",
            ));
        }
        let entries = manifest
            .entries
            .iter()
            .filter(|entry| entry.namespace == namespace)
            .collect::<Vec<_>>();
        let addresses = entries
            .iter()
            .map(|entry| (entry.namespace.clone(), entry.key.clone()))
            .collect::<Vec<_>>();
        let reads = session.read_json_known_keys(&addresses)?;
        if reads.len() != entries.len() {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "bounded control read returned the wrong address count",
            ));
        }
        reads
            .into_iter()
            .zip(entries)
            .map(|(read, entry)| {
                if read.namespace != entry.namespace || read.key != entry.key {
                    return Err(Error::config(
                        "control_plane_scope_manifest",
                        "bounded control read returned a wrong address",
                    ));
                }
                let value = read.value.ok_or_else(|| {
                    Error::config(
                        "control_plane_scope_manifest",
                        "manifested control document is missing",
                    )
                })?;
                entry.validate_value(&value)?;
                validate_control_document_for_scope(
                    namespace,
                    &entry.key,
                    &value,
                    &self.memory_space_id,
                    &self.control_owner_id,
                )?;
                bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                    Error::config("control_plane_scope_manifest", error.to_string())
                })
            })
            .collect()
    }
}

impl LongTermMemoryControlReadStore for ScopedLongTermMemoryControlReadStore {
    fn list_long_term_control_revisions(
        &self,
        record_id: &str,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlRevision>> {
        let mut revisions = self
            .list_scoped::<LongTermMemoryControlRevision>(LONG_TERM_CONTROL_REVISION_NAMESPACE)?;
        revisions
            .retain(|revision| revision.transition.predecessor.owner_ref.owner_id == record_id);
        revisions.compact_sort_by_key(|revision| std::cmp::Reverse(revision.created_at));
        revisions.truncate(limit);
        Ok(revisions)
    }

    fn get_long_term_control_tombstone(
        &self,
        record_id: &str,
    ) -> Result<Option<LongTermMemoryTombstone>> {
        Ok(self
            .list_scoped::<LongTermMemoryTombstone>(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?
            .into_iter()
            .find(|tombstone| tombstone.record_id == record_id))
    }

    fn list_long_term_control_tombstones(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryTombstone>> {
        let mut tombstones =
            self.list_scoped::<LongTermMemoryTombstone>(LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE)?;
        tombstones.compact_sort_by_key(|tombstone| std::cmp::Reverse(tombstone.created_at));
        tombstones.truncate(limit);
        Ok(tombstones)
    }

    fn list_long_term_governance_policies(
        &self,
        limit: usize,
    ) -> Result<Vec<MemoryLongTermGovernancePolicy>> {
        let mut policies = self
            .list_scoped::<MemoryLongTermGovernancePolicy>(LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)?;
        policies.compact_sort_by_key(|policy| std::cmp::Reverse(policy.updated_at));
        policies.truncate(limit);
        Ok(policies)
    }

    fn list_long_term_control_audit(
        &self,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryControlAuditEvent>> {
        let mut events =
            self.list_scoped::<LongTermMemoryControlAuditEvent>(LONG_TERM_CONTROL_AUDIT_NAMESPACE)?;
        events.compact_sort_by_key(|event| std::cmp::Reverse(event.created_at));
        events.truncate(limit);
        Ok(events)
    }
}

impl TurnContinuityEvidenceStore for StorePlatform {
    fn append(&self, _chat_id: &str, _evidence: &TurnContinuityEvidence) -> Result<()> {
        Err(Error::config(
            "turn_continuity_evidence",
            "legacy turn_continuity_evidence namespace retired; use soul_turn_persona_evidence",
        ))
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Err(Error::config(
            "turn_continuity_evidence",
            "legacy turn_continuity_evidence namespace retired; use soul_turn_persona_evidence",
        ))
    }

    fn list_recent(&self, _chat_id: &str, _limit: usize) -> Result<Vec<TurnContinuityEvidence>> {
        Ok(Vec::new())
    }
}

impl PrivateGardenStore for StorePlatform {
    fn list(&self, mounted_subject_id: &str, limit: usize) -> Result<Vec<PrivateGardenDocRecord>> {
        let prefix = private_garden_key_prefix(mounted_subject_id);
        let mut docs = Vec::new();
        for key in self.engine.list_json_keys("private_garden")? {
            if !key.starts_with(&prefix) {
                continue;
            }
            if let Some(doc) = self.json_get::<PrivateGardenDoc>("private_garden", &key)? {
                docs.push(private_garden_record(&doc));
            }
        }
        docs.compact_sort_by_key(|doc| std::cmp::Reverse(doc.updated_at));
        docs.truncate(limit);
        Ok(docs)
    }

    fn read(&self, mounted_subject_id: &str, doc_path: &str) -> Result<Option<PrivateGardenDoc>> {
        let path = normalize_private_garden_doc_path(doc_path)?;
        self.json_get(
            "private_garden",
            &private_garden_key(mounted_subject_id, &path),
        )
    }

    fn write(
        &self,
        mounted_subject_id: &str,
        doc_path: &str,
        content: &str,
        now_secs: u64,
    ) -> Result<PrivateGardenDocRecord> {
        if content.len() > PRIVATE_GARDEN_MAX_DOC_BYTES {
            return Err(Error::config(
                "private_garden_write",
                format!(
                    "document size {} exceeds {}",
                    content.len(),
                    PRIVATE_GARDEN_MAX_DOC_BYTES
                ),
            ));
        }
        let path = normalize_private_garden_doc_path(doc_path)?;
        let key = private_garden_key(mounted_subject_id, &path);
        let revision = self
            .json_get::<PrivateGardenDoc>("private_garden", &key)?
            .map(|doc| doc.revision.saturating_add(1))
            .unwrap_or(1);
        let doc = PrivateGardenDoc {
            path,
            content: content.to_string(),
            updated_at: now_secs,
            revision,
        };
        let record = private_garden_record(&doc);
        self.json_put("private_garden", &key, &doc)?;
        Ok(record)
    }

    fn move_doc(
        &self,
        mounted_subject_id: &str,
        from_path: &str,
        to_path: &str,
        now_secs: u64,
    ) -> Result<Option<PrivateGardenDocRecord>> {
        let from = normalize_private_garden_doc_path(from_path)?;
        let to = normalize_private_garden_doc_path(to_path)?;
        let Some(doc) = PrivateGardenStore::read(self, mounted_subject_id, &from)? else {
            return Ok(None);
        };
        PrivateGardenStore::delete(self, mounted_subject_id, &from)?;
        Ok(Some(PrivateGardenStore::write(
            self,
            mounted_subject_id,
            &to,
            &doc.content,
            now_secs,
        )?))
    }

    fn delete(&self, mounted_subject_id: &str, doc_path: &str) -> Result<bool> {
        let path = normalize_private_garden_doc_path(doc_path)?;
        self.json_delete(
            "private_garden",
            &private_garden_key(mounted_subject_id, &path),
        )
    }
}

impl RemindAtStore for StorePlatform {
    fn get(
        &self,
        channel: &str,
        chat_id: &str,
        id: &str,
    ) -> Result<Option<bm_core::reminder::ReminderItem>> {
        self.json_get("remind_at", &triple_key(channel, chat_id, id))
    }

    fn upsert(&self, reminder: &bm_core::reminder::ReminderItem) -> Result<()> {
        self.json_put(
            "remind_at",
            &triple_key(&reminder.channel, &reminder.chat_id, &reminder.id),
            reminder,
        )
    }

    fn delete(&self, channel: &str, chat_id: &str, id: &str) -> Result<bool> {
        self.json_delete("remind_at", &triple_key(channel, chat_id, id))
    }

    fn list_due(
        &self,
        now_unix_secs: u64,
        limit: usize,
    ) -> Result<Vec<bm_core::reminder::ReminderItem>> {
        let mut items =
            self.json_list::<bm_core::reminder::ReminderItem>("remind_at", usize::MAX)?;
        items.retain(|item| item.at_unix_secs > 0 && item.at_unix_secs <= now_unix_secs);
        items.compact_sort_by_key(|item| item.at_unix_secs);
        items.truncate(limit);
        Ok(items)
    }

    fn delete_due(&self, reminder: &bm_core::reminder::ReminderItem) -> Result<bool> {
        self.json_delete(
            "remind_at",
            &triple_key(&reminder.channel, &reminder.chat_id, &reminder.id),
        )
    }

    fn next_due_at(&self) -> Result<Option<u64>> {
        let mut due_times = self
            .json_list::<bm_core::reminder::ReminderItem>("remind_at", usize::MAX)?
            .into_iter()
            .filter_map(|item| (item.at_unix_secs > 0).then_some(item.at_unix_secs))
            .collect::<Vec<_>>();
        due_times.compact_sort();
        Ok(due_times.into_iter().next())
    }

    fn list_upcoming(
        &self,
        channel: &str,
        chat_id: &str,
        now_unix_secs: u64,
        limit: usize,
    ) -> Result<Vec<bm_core::reminder::ReminderItem>> {
        let mut items =
            self.json_list::<bm_core::reminder::ReminderItem>("remind_at", usize::MAX)?;
        items.retain(|item| {
            item.channel == channel && item.chat_id == chat_id && item.at_unix_secs > now_unix_secs
        });
        items.compact_sort_by_key(|item| item.at_unix_secs);
        items.truncate(limit);
        Ok(items)
    }
}

impl TaskStore for StorePlatform {
    fn list(&self, _channel: &str, _chat_id: &str, _query: TaskQuery) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<Option<TaskItem>> {
        Ok(None)
    }

    fn upsert(&self, _task: &TaskItem) -> Result<()> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn list_due_unnotified(&self, _now_unix_secs: u64, _limit: usize) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn mark_due_notified(&self, _task: &TaskItem, _notified_at_unix_secs: u64) -> Result<bool> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn next_due_at(&self) -> Result<Option<u64>> {
        Ok(None)
    }
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(super) fn canonical_transaction_timestamp(
    batch: &StoreMutationBatch,
    runtime_timestamp_unix_secs: Option<u64>,
) -> Result<u64> {
    let event_timestamp = batch
        .mutations
        .iter()
        .filter_map(|mutation| match mutation {
            StoreMutation::AppendEvent { event } => Some(event.timestamp_unix_secs),
            _ => None,
        })
        .try_fold(None, |observed, timestamp| match observed {
            Some(existing) if existing != timestamp => Err(Error::config(
                "memory_write_transaction_timestamp",
                "transaction events do not share one canonical runtime timestamp",
            )),
            Some(existing) => Ok(Some(existing)),
            None => Ok(Some(timestamp)),
        })?;
    match (runtime_timestamp_unix_secs, event_timestamp) {
        (Some(runtime), Some(event)) if runtime != event => Err(Error::config(
            "memory_write_transaction_timestamp",
            "explicit runtime clock does not match the transaction event timestamp",
        )),
        (Some(runtime), _) => Ok(runtime),
        (None, Some(event)) => Ok(event),
        (None, None) => Ok(current_unix_secs()),
    }
}

pub(super) fn current_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[cfg(not(target_os = "espidf"))]
pub(super) fn in_memory_engine(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    now_secs: u64,
) -> Result<(Arc<dyn StoreEngine>, StoreRepairReport, StoreSchemaManifest)> {
    Ok((
        Arc::new(crate::InMemoryStoreEngine::new_with_admission_authority(
            capacity,
            admission_authority,
        )),
        StoreRepairReport::clean(),
        StoreSchemaManifest::new(config.backend, config.profile, now_secs),
    ))
}

#[cfg(target_os = "espidf")]
pub(super) fn in_memory_engine(
    _config: &StoreBackendConfig,
    _capacity: StoreCapacityBudget,
    _admission_authority: StoreAdmissionAuthority,
    _now_secs: u64,
) -> Result<(Arc<dyn StoreEngine>, StoreRepairReport, StoreSchemaManifest)> {
    Err(Error::config_code(
        "store_platform_open",
        "in_memory_backend_disabled_on_espidf",
    ))
}

#[cfg(feature = "sqlite-store")]
pub(super) fn sqlite_engine(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    open_preflight: &StoreOpenPreflight,
) -> Result<(
    Arc<dyn StoreEngine>,
    StoreSchemaManifest,
    super::super::error::SqliteOpenObservation,
    StoreOpenClosureCertificate,
)> {
    let (engine, manifest) = SqliteStoreEngine::open_with_capacity_and_authority(
        config,
        capacity,
        admission_authority,
        open_preflight,
    )?;
    let observation = engine.open_observation;
    let certificate = engine.soul_certificate.clone();
    Ok((Arc::new(engine), manifest, observation, certificate))
}
