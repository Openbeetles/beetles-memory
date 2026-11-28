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
        let mut records = self.list_turns(&request.key, mounted_subject_id, usize::MAX)?;
        let mut changed_records = Vec::<(TranscriptTurnRecord, TranscriptTurnRecord)>::new();
        let mut owner_subject_id = None::<String>;
        for record in &mut records {
            let matches_turn = target_turn_ids
                .map(|turn_ids| turn_ids.contains(&record.turn_id))
                .unwrap_or(true);
            if matches_turn {
                if owner_subject_id
                    .as_ref()
                    .is_some_and(|subject_id| subject_id != &record.subject)
                {
                    return Err(Error::config(
                        "conversation_recall_manifest",
                        "one conversation manifest cannot contain multiple subject owners",
                    ));
                }
                owner_subject_id.get_or_insert_with(|| record.subject.clone());
                let before_record = record.clone();
                record.apply_lifecycle_transition(request.transition, request.requested_at);
                if *record == before_record {
                    continue;
                }
                affected_turn_ids.push(record.turn_id.clone());
                for message in &record.input_messages {
                    affected_message_ids.push(message.message_id.clone());
                }
                for assistant in &record.assistant_messages {
                    affected_message_ids.push(assistant.message.message_id.clone());
                }
                affected_host_refs.extend(record.host_refs.clone());
                changed_records.push((before_record, record.clone()));
                let page_id = Self::conversation_page_for_sequence(record.sequence)?;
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
                let record_key =
                    transcript_turn_storage_key(&request.key, mounted_subject_id, &record.turn_id);
                let value =
                    bm_core::compact_runtime::json::to_value(&*record).map_err(|error| {
                        Error::config("conversation_recall_manifest", error.to_string())
                    })?;
                let address = RecallIndexAddress::json(
                    "conversation_transcript",
                    &record_key,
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
                        "conversation_transcript",
                        &record_key,
                    ),
                    record.updated_at,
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
                    namespace: "conversation_transcript".to_string(),
                    key: record_key.clone(),
                    value,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: "conversation_transcript".to_string(),
                    record_key,
                });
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
                let mut session_targets = BTreeMap::<String, Vec<&TranscriptTurnRecord>>::new();
                if include_shared {
                    for (before, _) in shared_records {
                        session_targets
                            .entry(before.session_chat_id.clone())
                            .or_default()
                            .push(before);
                    }
                }
                let summary_chats = session_targets.keys().cloned().collect::<Vec<_>>();
                let validate_archive_owner_binding = |namespace: &str,
                                                      chat_id: &str,
                                                      before_value: &serde_json::Value|
                 -> Result<()> {
                    let binding_key = recall_owner_scope_binding_key("json", namespace, chat_id)?;
                    let binding_value = self
                        .engine
                        .get_json_value(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?
                        .ok_or_else(|| {
                            Error::config(
                                "transcript_lifecycle_plan",
                                "archive shadow lacks owner binding",
                            )
                        })?;
                    let binding = bm_core::compact_runtime::json::from_value::<
                        RecallOwnerScopeBinding,
                    >(binding_value)
                    .map_err(|error| {
                        Error::config("transcript_lifecycle_plan", error.to_string())
                    })?;
                    let source_address = RecallIndexAddress::json(
                        namespace,
                        chat_id,
                        1,
                        request.requested_at,
                        before_value,
                    )?;
                    let expected_binding = RecallOwnerScopeBinding::build(
                        &request.key.memory_space_id,
                        mounted_subject_id,
                        "json",
                        namespace,
                        chat_id,
                        &source_address.content_sha256,
                    )?;
                    if binding != expected_binding {
                        return Err(Error::config(
                            "transcript_lifecycle_plan",
                            "archive shadow owner binding differs",
                        ));
                    }
                    Ok(())
                };
                let mut session_addresses = Vec::new();
                for (chat_id, turns) in session_targets {
                    let Some(before_value) = self.engine.get_json_value("session", &chat_id)?
                    else {
                        continue;
                    };
                    let mut session = bm_core::compact_runtime::json::from_value::<
                        Vec<SessionMessage>,
                    >(before_value.clone())
                    .map_err(|error| {
                        Error::config("transcript_lifecycle_plan", error.to_string())
                    })?;
                    let mut changed = false;
                    for turn in turns {
                        for message in turn
                            .input_messages
                            .iter()
                            .chain(turn.assistant_messages.iter().map(|item| &item.message))
                        {
                            let matches = session
                                .iter()
                                .enumerate()
                                .filter(|(_, item)| item.message_id == message.message_id)
                                .map(|(index, _)| index)
                                .collect::<Vec<_>>();
                            if matches.len() > 1 {
                                return Err(Error::config(
                                    "transcript_lifecycle_plan",
                                    "session shadow message is ambiguous",
                                ));
                            }
                            if let Some(index) = matches.first() {
                                let item = &session[*index];
                                if item.role != message.role
                                    || item.content != message.content
                                    || item.observed_at != message.observed_at
                                    || item.created_at != message.created_at
                                    || item.speaker_id != message.actor.speaker_id
                                    || item.speaker_kind != message.actor.speaker_kind
                                {
                                    return Err(Error::config(
                                        "transcript_lifecycle_plan",
                                        "session shadow message differs from transcript owner",
                                    ));
                                }
                                session[*index].content.clear();
                                changed = true;
                            }
                        }
                    }
                    if !changed {
                        continue;
                    }
                    validate_archive_owner_binding("session", &chat_id, &before_value)?;
                    let next_value =
                        bm_core::compact_runtime::json::to_value(&session).map_err(|error| {
                            Error::config("transcript_lifecycle_plan", error.to_string())
                        })?;
                    lifecycle_preconditions.push(StoreJsonPrecondition::Exact {
                        namespace: "session".into(),
                        key: chat_id.clone(),
                        value: before_value.clone(),
                    });
                    mutations.push(StoreMutation::PutJson {
                        namespace: "session".into(),
                        key: chat_id.clone(),
                        value: next_value.clone(),
                        event_kind: MemoryStoreEventKind::MemoryWrite,
                        plane: "session".into(),
                        record_key: chat_id.clone(),
                    });
                    session_addresses.push((chat_id, before_value, next_value));
                }
                let mut summary_deletions = Vec::new();
                for chat_id in summary_chats {
                    let Some(before_value) =
                        self.engine.get_json_value("session_summary", &chat_id)?
                    else {
                        continue;
                    };
                    validate_archive_owner_binding("session_summary", &chat_id, &before_value)?;
                    lifecycle_preconditions.push(StoreJsonPrecondition::Exact {
                        namespace: "session_summary".into(),
                        key: chat_id.clone(),
                        value: before_value.clone(),
                    });
                    mutations.push(StoreMutation::DeleteJson {
                        namespace: "session_summary".into(),
                        key: chat_id.clone(),
                        event_kind: MemoryStoreEventKind::MemoryDelete,
                        plane: "session_summary".into(),
                        record_key: chat_id.clone(),
                    });
                    summary_deletions.push((chat_id, before_value));
                }
                if !session_addresses.is_empty() || !summary_deletions.is_empty() {
                    let manifest_key = ArchiveRecallManifest::build(
                        1,
                        &request.key.memory_space_id,
                        mounted_subject_id,
                        std::iter::empty(),
                    )?
                    .physical_key;
                    let (previous, before) =
                        self.load_typed_recall_index::<ArchiveRecallManifest>(&manifest_key)?;
                    let previous = previous.ok_or_else(|| {
                        Error::config(
                            "transcript_lifecycle_plan",
                            "session shadow lacks archive manifest",
                        )
                    })?;
                    let mut entries = previous.entries.clone();
                    for (chat_id, before_session, value) in &session_addresses {
                        let previous_digest = RecallIndexAddress::json(
                            "session",
                            chat_id,
                            1,
                            request.requested_at,
                            before_session,
                        )?
                        .content_sha256;
                        let owners = entries
                            .iter()
                            .filter(|entry| {
                                entry.kind == RecallIndexAddressKind::Json
                                    && entry.namespace == "session"
                                    && entry.key == *chat_id
                            })
                            .collect::<Vec<_>>();
                        if owners.len() != 1 || owners[0].content_sha256 != previous_digest {
                            return Err(Error::config(
                                "transcript_lifecycle_plan",
                                "session archive address differs from owner pre-image",
                            ));
                        }
                        let address = RecallIndexAddress::json(
                            "session",
                            chat_id,
                            next_entry_revision(
                                &entries,
                                RecallIndexAddressKind::Json,
                                "session",
                                chat_id,
                            ),
                            request.requested_at,
                            value,
                        )?;
                        entries = replace_recall_index_address(&entries, address);
                    }
                    for (chat_id, before_summary) in &summary_deletions {
                        let previous_digest = RecallIndexAddress::json(
                            "session_summary",
                            chat_id,
                            1,
                            request.requested_at,
                            before_summary,
                        )?
                        .content_sha256;
                        let owners = entries
                            .iter()
                            .filter(|entry| {
                                entry.kind == RecallIndexAddressKind::Json
                                    && entry.namespace == "session_summary"
                                    && entry.key == *chat_id
                            })
                            .collect::<Vec<_>>();
                        if owners.len() != 1 || owners[0].content_sha256 != previous_digest {
                            return Err(Error::config(
                                "transcript_lifecycle_plan",
                                "session summary archive address differs from owner pre-image",
                            ));
                        }
                        entries = remove_recall_index_address(
                            &entries,
                            RecallIndexAddressKind::Json,
                            "session_summary",
                            chat_id,
                        );
                    }
                    let next = ArchiveRecallManifest::build(
                        previous.revision.saturating_add(1),
                        &request.key.memory_space_id,
                        mounted_subject_id,
                        entries,
                    )?;
                    indexes.push((
                        ArchiveRecallManifest::NAMESPACE,
                        manifest_key,
                        bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                            Error::config("transcript_lifecycle_plan", error.to_string())
                        })?,
                        before,
                    ));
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
                Self::transcript_catalog_head_from_records(&next_manifest, &records)?;
            indexes.push(head_plan);
            if include_query_indexes {
                indexes.extend(
                    self.plan_transcript_query_lifecycle_indexes(&changed_records, &catalog_head)?,
                );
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
            mutations.extend(learning.mutations);
            for (before, _) in &changed_records {
                preconditions.push(StoreJsonPrecondition::Exact {
                    namespace: "conversation_transcript".to_string(),
                    key: transcript_turn_storage_key(
                        &before.key,
                        mounted_subject_id,
                        &before.turn_id,
                    ),
                    value: bm_core::compact_runtime::json::to_value(before).map_err(|error| {
                        Error::config("transcript_lifecycle_plan", error.to_string())
                    })?,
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
            let runtime_budget = self.current_runtime_budget(current_unix_secs());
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
        "conversation_transcript" => {
            let record =
                bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value.clone())
                    .map_err(|error| {
                    Error::config(
                        "typed_recall_manifest_closure",
                        format!("conversation turn decode failed: {error}"),
                    )
                })?;
            record.key.memory_space_id == memory_space_id
                && record.subject == mounted_subject_id
                && transcript_turn_storage_key(&record.key, mounted_subject_id, &record.turn_id)
                    == physical_key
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

pub(crate) fn transcript_turn_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: &str,
) -> String {
    format!(
        "{}turn__{}",
        transcript_owner_storage_key_prefix(key, mounted_subject_id),
        stable_hash_hex(turn_id)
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
        let expected_digest = head
            .retained_revision_digests
            .iter()
            .find(|entry| entry.owner_revision == head.current_revision)
            .map(|entry| entry.content_digest.as_str());
        if material.owner_ref != head.owner_ref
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
        let mut entries = bm_core::memory::LongTermMemoryReadStore::list(self, usize::MAX)?;
        let query = query.trim().to_lowercase();
        if !query.is_empty() {
            entries.retain(|entry| {
                entry.topic.to_lowercase().contains(&query)
                    || entry.content.to_lowercase().contains(&query)
                    || entry
                        .keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(&query))
            });
        }
        entries.compact_sort_by(|left, right| {
            let left_scope = usize::from(left.source_chat_id.as_deref() == source_chat_id);
            let right_scope = usize::from(right.source_chat_id.as_deref() == source_chat_id);
            right_scope
                .cmp(&left_scope)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
        });
        if limit > 0 {
            entries.truncate(limit);
        }
        Ok(entries)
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

impl ContinuityCapsuleStore for StorePlatform {
    fn upsert_many(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> Result<ContinuityCapsuleWriteOutcome> {
        let _transaction_guard = self.lock_transaction("continuity_capsule_scope_index_upsert")?;
        let mut upserted = 0usize;
        for draft in drafts {
            let capsule_id = stable_hash_id(
                "cc",
                &(
                    draft.kind.label(),
                    draft.scope_kind.label(),
                    &draft.scope_id,
                    &draft.topic,
                ),
            );
            let capsule = ContinuityCapsule {
                capsule_id: capsule_id.clone(),
                kind: draft.kind,
                scope_kind: draft.scope_kind,
                scope_id: draft.scope_id.clone(),
                source_chat_id: draft.source_chat_id.clone(),
                source_channel: draft.source_channel.clone(),
                run_id: draft.run_id.clone(),
                topic: draft.topic.clone(),
                summary: draft.summary.clone(),
                outcome: draft.outcome.clone(),
                decisions: draft.decisions.clone(),
                next_step: draft.next_step.clone(),
                unresolved: draft.unresolved.clone(),
                artifact_refs: draft.artifact_refs.clone(),
                provenance_refs: draft.provenance_refs.clone(),
                source: draft.source,
                status: draft.status,
                supersedes: Vec::new(),
                observed_at: if draft.observed_at > 0 {
                    draft.observed_at
                } else {
                    now_secs
                },
                updated_at: now_secs,
            };
            if capsule.is_meaningful() {
                let scope_kind = capsule.scope_kind.label();
                let manifest_key = ContinuityCapsuleScopeIndex::build(
                    1,
                    &self.config.event_scope.memory_space_id,
                    scope_kind,
                    &capsule.scope_id,
                    std::iter::empty(),
                )?
                .physical_key;
                let (previous, before) =
                    self.load_typed_recall_index::<ContinuityCapsuleScopeIndex>(&manifest_key)?;
                if self
                    .engine
                    .get_json_value("continuity_capsule", &capsule_id)?
                    .is_some()
                    && previous.is_none()
                {
                    return Err(Error::config(
                        "continuity_capsule_scope_index",
                        "capsule exists without its required scope index",
                    ));
                }
                let previous_entries = previous
                    .as_ref()
                    .map(|index| index.entries.as_slice())
                    .unwrap_or(&[]);
                let value =
                    bm_core::compact_runtime::json::to_value(&capsule).map_err(|error| {
                        Error::config("continuity_capsule_scope_index", error.to_string())
                    })?;
                let address = RecallIndexAddress::json(
                    "continuity_capsule",
                    &capsule_id,
                    next_entry_revision(
                        previous_entries,
                        RecallIndexAddressKind::Json,
                        "continuity_capsule",
                        &capsule_id,
                    ),
                    capsule.updated_at,
                    &value,
                )?;
                let next = ContinuityCapsuleScopeIndex::build(
                    previous
                        .as_ref()
                        .map(|index| index.revision.saturating_add(1))
                        .unwrap_or(1),
                    &self.config.event_scope.memory_space_id,
                    scope_kind,
                    &capsule.scope_id,
                    replace_recall_index_address(previous_entries, address),
                )?;
                let index = (
                    ContinuityCapsuleScopeIndex::NAMESPACE,
                    manifest_key,
                    bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                        Error::config("continuity_capsule_scope_index", error.to_string())
                    })?,
                    before,
                );
                let mut event_scope = self.recall_scope();
                event_scope.channel.clone_from(&capsule.source_channel);
                event_scope.chat_id.clone_from(&capsule.source_chat_id);
                self.commit_recall_indexed_mutations(
                    "continuity_capsule.upsert",
                    event_scope,
                    vec![StoreMutation::PutJson {
                        namespace: "continuity_capsule".to_string(),
                        key: capsule_id.clone(),
                        value,
                        event_kind: MemoryStoreEventKind::MemoryWrite,
                        plane: "continuity_capsule".to_string(),
                        record_key: capsule_id.clone(),
                    }],
                    vec![index],
                )?;
                upserted = upserted.saturating_add(1);
            }
        }
        Ok(ContinuityCapsuleWriteOutcome {
            considered: drafts.len(),
            upserted,
            superseded: 0,
            total: ContinuityCapsuleStore::count(self)?,
        })
    }

    fn get(&self, capsule_id: &str) -> Result<Option<ContinuityCapsule>> {
        self.json_get("continuity_capsule", capsule_id)
    }

    fn list(&self, limit: usize) -> Result<Vec<ContinuityCapsule>> {
        let mut items = self.json_list::<ContinuityCapsule>("continuity_capsule", limit)?;
        items.compact_sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        items.truncate(limit);
        Ok(items)
    }

    fn count(&self) -> Result<usize> {
        self.engine
            .list_json_keys("continuity_capsule")
            .map(|keys| keys.len())
    }
}

impl TurnContinuityEvidenceStore for StorePlatform {
    fn append(&self, chat_id: &str, evidence: &TurnContinuityEvidence) -> Result<()> {
        let mut items = self
            .json_get::<Vec<TurnContinuityEvidence>>("turn_continuity_evidence", chat_id)?
            .unwrap_or_default();
        items.push(evidence.clone());
        if items.len() > TURN_CONTINUITY_EVIDENCE_HISTORY_MAX_ITEMS {
            let remove_count = items.len() - TURN_CONTINUITY_EVIDENCE_HISTORY_MAX_ITEMS;
            items.drain(0..remove_count);
        }
        self.json_put("turn_continuity_evidence", chat_id, &items)
    }

    fn clear(&self, chat_id: &str) -> Result<()> {
        self.json_delete("turn_continuity_evidence", chat_id)
            .map(|_| ())
    }

    fn list_recent(&self, chat_id: &str, limit: usize) -> Result<Vec<TurnContinuityEvidence>> {
        let mut items = self
            .json_get::<Vec<TurnContinuityEvidence>>("turn_continuity_evidence", chat_id)?
            .unwrap_or_default();
        items.reverse();
        items.truncate(limit);
        Ok(items)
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
    fn list(&self, channel: &str, chat_id: &str, query: TaskQuery) -> Result<Vec<TaskItem>> {
        let mut items = self.json_list::<TaskItem>("task", usize::MAX)?;
        items.retain(|task| {
            task.channel == channel
                && task.chat_id == chat_id
                && query.status.is_none_or(|status| task.status == status)
                && (query.include_completed || !task.status.is_terminal())
                && (query.project.trim().is_empty() || task.project == query.project)
        });
        items.compact_sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        items.truncate(query.limit);
        Ok(items)
    }

    fn get(&self, channel: &str, chat_id: &str, id: &str) -> Result<Option<TaskItem>> {
        self.json_get("task", &triple_key(channel, chat_id, id))
    }

    fn upsert(&self, task: &TaskItem) -> Result<()> {
        let task = normalize_task_item(task.clone())?;
        self.json_put(
            "task",
            &triple_key(&task.channel, &task.chat_id, &task.id),
            &task,
        )
    }

    fn delete(&self, channel: &str, chat_id: &str, id: &str) -> Result<bool> {
        self.json_delete("task", &triple_key(channel, chat_id, id))
    }

    fn list_due_unnotified(&self, now_unix_secs: u64, limit: usize) -> Result<Vec<TaskItem>> {
        let mut items = self.json_list::<TaskItem>("task", usize::MAX)?;
        items.retain(|task| {
            task.due_at_unix_secs > 0
                && task.due_at_unix_secs <= now_unix_secs
                && task.due_notified_at_unix_secs == 0
                && !task.status.is_terminal()
        });
        items.compact_sort_by_key(|item| item.due_at_unix_secs);
        items.truncate(limit);
        Ok(items)
    }

    fn mark_due_notified(&self, task: &TaskItem, notified_at_unix_secs: u64) -> Result<bool> {
        let key = triple_key(&task.channel, &task.chat_id, &task.id);
        let Some(mut latest) = self.json_get::<TaskItem>("task", &key)? else {
            return Ok(false);
        };
        latest.due_notified_at_unix_secs = notified_at_unix_secs;
        self.json_put("task", &key, &latest)?;
        Ok(true)
    }

    fn next_due_at(&self) -> Result<Option<u64>> {
        let mut values = self
            .json_list::<TaskItem>("task", usize::MAX)?
            .into_iter()
            .filter_map(|task| {
                (task.due_at_unix_secs > 0
                    && task.due_notified_at_unix_secs == 0
                    && !task.status.is_terminal())
                .then_some(task.due_at_unix_secs)
            })
            .collect::<Vec<_>>();
        values.compact_sort();
        Ok(values.into_iter().next())
    }
}

impl TaskRunStore for StorePlatform {
    fn get(&self, run_id: &str) -> Result<Option<TaskRunRecord>> {
        self.json_get("task_run", run_id)
    }

    fn upsert(&self, record: &TaskRunRecord) -> Result<()> {
        let _transaction_guard = self.lock_transaction("active_task_run_by_chat_index_upsert")?;
        let owner_key = record.run.run_id.clone();
        let previous_record = self.json_get::<TaskRunRecord>("task_run", &owner_key)?;
        let value = bm_core::compact_runtime::json::to_value(record)
            .map_err(|error| Error::config("active_task_run_by_chat_index", error.to_string()))?;
        let mut indexes = Vec::new();
        if let Some(previous_record) = previous_record.as_ref().filter(|previous| {
            previous.run.source_channel != record.run.source_channel
                || previous.run.source_chat_id != record.run.source_chat_id
        }) {
            let old_key = ActiveTaskRunByChatIndex::build(
                1,
                &self.config.event_scope.memory_space_id,
                &previous_record.run.source_channel,
                &previous_record.run.source_chat_id,
                std::iter::empty(),
            )?
            .physical_key;
            let (old, before) =
                self.load_typed_recall_index::<ActiveTaskRunByChatIndex>(&old_key)?;
            let old = old.ok_or_else(|| {
                Error::config(
                    "active_task_run_by_chat_index",
                    "task run exists without its prior chat index",
                )
            })?;
            let next = ActiveTaskRunByChatIndex::build(
                old.revision.saturating_add(1),
                &self.config.event_scope.memory_space_id,
                &previous_record.run.source_channel,
                &previous_record.run.source_chat_id,
                remove_recall_index_address(
                    &old.entries,
                    RecallIndexAddressKind::Json,
                    "task_run",
                    &owner_key,
                ),
            )?;
            indexes.push((
                ActiveTaskRunByChatIndex::NAMESPACE,
                old_key,
                bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                    Error::config("active_task_run_by_chat_index", error.to_string())
                })?,
                before,
            ));
        }
        let new_key = ActiveTaskRunByChatIndex::build(
            1,
            &self.config.event_scope.memory_space_id,
            &record.run.source_channel,
            &record.run.source_chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (current, before) =
            self.load_typed_recall_index::<ActiveTaskRunByChatIndex>(&new_key)?;
        if previous_record.is_some() && indexes.is_empty() && current.is_none() {
            return Err(Error::config(
                "active_task_run_by_chat_index",
                "task run exists without its required chat index",
            ));
        }
        let current_entries = current
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let mut entries = remove_recall_index_address(
            current_entries,
            RecallIndexAddressKind::Json,
            "task_run",
            &owner_key,
        );
        if record.run.status.is_active() {
            let address = RecallIndexAddress::json(
                "task_run",
                &owner_key,
                next_entry_revision(
                    current_entries,
                    RecallIndexAddressKind::Json,
                    "task_run",
                    &owner_key,
                ),
                record.run.updated_at,
                &value,
            )?;
            entries = replace_recall_index_address(&entries, address);
        }
        let next = ActiveTaskRunByChatIndex::build(
            current
                .as_ref()
                .map(|index| index.revision.saturating_add(1))
                .unwrap_or(1),
            &self.config.event_scope.memory_space_id,
            &record.run.source_channel,
            &record.run.source_chat_id,
            entries,
        )?;
        indexes.push((
            ActiveTaskRunByChatIndex::NAMESPACE,
            new_key,
            bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                Error::config("active_task_run_by_chat_index", error.to_string())
            })?,
            before,
        ));
        let mut scope = self.recall_scope();
        scope.channel.clone_from(&record.run.source_channel);
        scope.chat_id.clone_from(&record.run.source_chat_id);
        self.commit_recall_indexed_mutations(
            "task_run.upsert",
            scope,
            vec![StoreMutation::PutJson {
                namespace: "task_run".to_string(),
                key: owner_key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "task_run".to_string(),
                record_key: owner_key,
            }],
            indexes,
        )?;
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskRunRecord>> {
        let mut records = self.json_list::<TaskRunRecord>("task_run", usize::MAX)?;
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.run.updated_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_active_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskRunRecord>> {
        let mut records = self.json_list::<TaskRunRecord>("task_run", usize::MAX)?;
        records.retain(|record| {
            record.run.source_channel == channel
                && record.run.source_chat_id == chat_id
                && record.run.status.is_active()
        });
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.run.updated_at));
        records.truncate(limit);
        Ok(records)
    }
}

impl TaskArtifactStore for StorePlatform {
    fn put(&self, record: &TaskArtifactRecord) -> Result<()> {
        self.json_put(
            "task_artifact",
            &triple_key("", &record.artifact.run_id, &record.artifact.artifact_id),
            record,
        )
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskArtifactRecord>> {
        let mut records = self.json_list::<TaskArtifactRecord>("task_artifact", usize::MAX)?;
        records.retain(|record| record.artifact.run_id == run_id);
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.artifact.created_at));
        records.truncate(limit);
        Ok(records)
    }

    fn delete(&self, run_id: &str, artifact_id: &str) -> Result<bool> {
        self.json_delete("task_artifact", &triple_key("", run_id, artifact_id))
    }
}

impl TaskLearningStore for StorePlatform {
    fn get(&self, learning_id: &str) -> Result<Option<TaskLearningRecord>> {
        self.json_get("task_learning", learning_id)
    }

    fn upsert(&self, record: &TaskLearningRecord) -> Result<()> {
        let _transaction_guard = self.lock_transaction("task_learning_by_chat_index_upsert")?;
        let owner_key = record.learning_id.clone();
        let previous_record = self.json_get::<TaskLearningRecord>("task_learning", &owner_key)?;
        let value = bm_core::compact_runtime::json::to_value(record)
            .map_err(|error| Error::config("task_learning_by_chat_index", error.to_string()))?;
        let mut indexes = Vec::new();
        if let Some(previous_record) = previous_record.as_ref().filter(|previous| {
            previous.source_channel != record.source_channel
                || previous.source_chat_id != record.source_chat_id
        }) {
            let old_key = TaskLearningByChatIndex::build(
                1,
                &self.config.event_scope.memory_space_id,
                &previous_record.source_channel,
                &previous_record.source_chat_id,
                std::iter::empty(),
            )?
            .physical_key;
            let (old, before) =
                self.load_typed_recall_index::<TaskLearningByChatIndex>(&old_key)?;
            let old = old.ok_or_else(|| {
                Error::config(
                    "task_learning_by_chat_index",
                    "task learning exists without its prior chat index",
                )
            })?;
            let next = TaskLearningByChatIndex::build(
                old.revision.saturating_add(1),
                &self.config.event_scope.memory_space_id,
                &previous_record.source_channel,
                &previous_record.source_chat_id,
                remove_recall_index_address(
                    &old.entries,
                    RecallIndexAddressKind::Json,
                    "task_learning",
                    &owner_key,
                ),
            )?;
            indexes.push((
                TaskLearningByChatIndex::NAMESPACE,
                old_key,
                bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                    Error::config("task_learning_by_chat_index", error.to_string())
                })?,
                before,
            ));
        }
        let new_key = TaskLearningByChatIndex::build(
            1,
            &self.config.event_scope.memory_space_id,
            &record.source_channel,
            &record.source_chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (current, before) =
            self.load_typed_recall_index::<TaskLearningByChatIndex>(&new_key)?;
        if previous_record.is_some() && indexes.is_empty() && current.is_none() {
            return Err(Error::config(
                "task_learning_by_chat_index",
                "task learning exists without its required chat index",
            ));
        }
        let current_entries = current
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::json(
            "task_learning",
            &owner_key,
            next_entry_revision(
                current_entries,
                RecallIndexAddressKind::Json,
                "task_learning",
                &owner_key,
            ),
            record.observed_at,
            &value,
        )?;
        let next = TaskLearningByChatIndex::build(
            current
                .as_ref()
                .map(|index| index.revision.saturating_add(1))
                .unwrap_or(1),
            &self.config.event_scope.memory_space_id,
            &record.source_channel,
            &record.source_chat_id,
            replace_recall_index_address(current_entries, address),
        )?;
        indexes.push((
            TaskLearningByChatIndex::NAMESPACE,
            new_key,
            bm_core::compact_runtime::json::to_value(next)
                .map_err(|error| Error::config("task_learning_by_chat_index", error.to_string()))?,
            before,
        ));
        let mut scope = self.recall_scope();
        scope.channel.clone_from(&record.source_channel);
        scope.chat_id.clone_from(&record.source_chat_id);
        self.commit_recall_indexed_mutations(
            "task_learning.upsert",
            scope,
            vec![StoreMutation::PutJson {
                namespace: "task_learning".to_string(),
                key: owner_key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "task_learning".to_string(),
                record_key: owner_key,
            }],
            indexes,
        )?;
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self.json_list::<TaskLearningRecord>("task_learning", usize::MAX)?;
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self.json_list::<TaskLearningRecord>("task_learning", usize::MAX)?;
        records
            .retain(|record| record.source_channel == channel && record.source_chat_id == chat_id);
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self.json_list::<TaskLearningRecord>("task_learning", usize::MAX)?;
        records.retain(|record| record.run_id == run_id);
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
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

#[cfg(not(feature = "target-esp"))]
pub(super) fn file_engine(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    open_preflight: &StoreOpenPreflight,
) -> Result<(Arc<dyn StoreEngine>, StoreRepairReport, StoreSchemaManifest)> {
    let (engine, repair, manifest) =
        crate::store_internal::file::FileStoreEngine::open_with_capacity_and_authority(
            config,
            capacity,
            admission_authority,
            open_preflight,
        )?;
    Ok((Arc::new(engine), repair, manifest))
}

#[cfg(feature = "target-esp")]
pub(super) fn file_engine(
    _config: &StoreBackendConfig,
    _capacity: StoreCapacityBudget,
    _admission_authority: StoreAdmissionAuthority,
    _open_preflight: &StoreOpenPreflight,
) -> Result<(Arc<dyn StoreEngine>, StoreRepairReport, StoreSchemaManifest)> {
    Err(Error::config_code(
        "store_platform_open",
        "file_backend_disabled_on_esp",
    ))
}

#[cfg(feature = "sqlite-store")]
pub(super) fn sqlite_engine(
    config: &StoreBackendConfig,
    capacity: StoreCapacityBudget,
    admission_authority: StoreAdmissionAuthority,
    open_preflight: &StoreOpenPreflight,
) -> Result<(Arc<dyn StoreEngine>, StoreSchemaManifest)> {
    let (engine, manifest) = SqliteStoreEngine::open_with_capacity_and_authority(
        config,
        capacity,
        admission_authority,
        open_preflight,
    )?;
    Ok((Arc::new(engine), manifest))
}
