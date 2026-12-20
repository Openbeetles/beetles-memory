use super::*;

impl MemoryRuntime {
    pub(crate) fn check_search_lookup_permission(&self, view: TranscriptReplayView) -> Result<()> {
        self.ensure_transcript_query_visible(
            "query.transcript.search",
            self.capabilities.transcript_search,
            view,
        )
    }

    pub(crate) fn visible_conversation_keys(
        &self,
        id: &str,
        view: TranscriptReplayView,
    ) -> Result<Vec<ConversationKey>> {
        self.ensure_transcript_query_visible(
            "query.transcript.catalog",
            self.capabilities.transcript_replay,
            view,
        )?;
        let query = bm_core::memory::TranscriptCatalogQuery {
            memory_space_id: self.config.memory_space_id.clone(),
            view,
            channel_id: None,
            governance_context_digest: self.transcript_query_governance_context_digest(
                TranscriptCursorOperationKind::Catalog,
                self.capabilities.transcript_replay,
                view,
            )?,
            lifecycle: bm_core::memory::TranscriptCatalogLifecycle::ActiveAndArchived,
            limit: self
                .runtime_budget()
                .transcript_governance_budget
                .query_budget()
                .result_page_size,
            cursor: None,
        };
        self.config
            .platform
            .conversation_transcript_store()
            .conversation_keys_by_id(&self.transcript_access_scope()?, &query, id)
    }

    pub fn list_conversations(
        &self,
        request: MemoryConversationListRequest,
    ) -> Result<MemoryConversationListReport> {
        self.list_conversations_page(request, None)
    }

    /// Return only conversations with a message actually visible inside the half-open UTC range.
    /// A candidate page with no matches can still carry a cursor for the next page.
    pub fn list_conversations_in_range(
        &self,
        request: MemoryConversationListRequest,
        range: bm_core::memory::TranscriptUtcRange,
    ) -> Result<MemoryConversationListReport> {
        self.list_conversations_page(request, Some(range))
    }

    fn list_conversations_page(
        &self,
        request: MemoryConversationListRequest,
        range: Option<bm_core::memory::TranscriptUtcRange>,
    ) -> Result<MemoryConversationListReport> {
        self.ensure_transcript_query_visible(
            "query.transcript.catalog",
            self.capabilities.transcript_replay,
            request.view,
        )?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Replay,
            RuntimeLifecycleTrigger::ReplayInspection,
            RuntimeLifecycleModeInput::default(),
        );
        let runtime_budget = self.runtime_budget();
        let query_budget = runtime_budget.transcript_governance_budget.query_budget();
        let governance_context_digest = self.transcript_query_governance_context_digest(
            TranscriptCursorOperationKind::Catalog,
            self.capabilities.transcript_replay,
            request.view,
        )?;
        let governance_context_digest = if let Some(range) = range {
            self.ensure_transcript_query_visible(
                "query.transcript.activity",
                self.capabilities.transcript_activity,
                request.view,
            )?;
            range.validate()?;
            if range.end_exclusive - range.start_inclusive
                > query_budget.activity_total_span_max_secs
            {
                return Err(Error::invalid_input_code(
                    "query.transcript.activity",
                    "activity_query_exceeds_runtime_budget",
                ));
            }
            let rights = memory_operation_visibility_bits(self.capabilities.transcript_activity);
            sha256_field_digest(&[
                b"beetle.transcript.catalog-activity.v1",
                governance_context_digest.as_bytes(),
                &rights,
                &range.start_inclusive.to_be_bytes(),
                &range.end_exclusive.to_be_bytes(),
            ])
        } else {
            governance_context_digest
        };
        let query = bm_core::memory::TranscriptCatalogQuery {
            view: request.view,
            memory_space_id: self.config.memory_space_id.clone(),
            governance_context_digest,
            channel_id: request.channel_id,
            lifecycle: request.lifecycle,
            limit: request.limit.max(1).min(query_budget.result_page_size),
            cursor: request.cursor,
        };
        query.validate()?;
        let mounted_subject_id = &self.config.scoped_runtime.mounted_subject_id;
        let candidates = self
            .config
            .platform
            .conversation_transcript_store()
            .list_conversation_catalog(mounted_subject_id, &query)?;
        candidates.validate_for_query(mounted_subject_id, &query)?;
        let store = self.config.platform.conversation_transcript_store();
        let mut conversations = Vec::with_capacity(candidates.heads.len());
        let include_archived =
            query.lifecycle == bm_core::memory::TranscriptCatalogLifecycle::ActiveAndArchived;
        let scope = self.transcript_access_scope()?;
        for head in candidates.heads {
            if !head.exclusively_owned_by(&scope) {
                continue;
            }
            let mut entry = head
                .catalog_entry(query.view, include_archived)?
                .ok_or_else(|| {
                    Error::config(
                        "query.transcript.catalog",
                        "index selected a conversation outside the requested disclosure",
                    )
                })?;
            let first = entry.first_visible_observed_at;
            let search_range = range.or_else(|| {
                let at = first?;
                Some(bm_core::memory::TranscriptUtcRange {
                    start_inclusive: at,
                    end_exclusive: entry.last_visible_observed_at?.checked_add(1)?,
                })
            });
            if let Some(window) = search_range {
                if first.is_none_or(|at| at >= window.end_exclusive)
                    || entry
                        .last_visible_observed_at
                        .is_none_or(|at| at < window.start_inclusive)
                {
                    continue;
                }
                let source_query = bm_core::memory::TranscriptActivityQuery {
                    key: entry.key.clone(),
                    ranges: vec![window],
                    lifecycle: if include_archived {
                        bm_core::memory::TranscriptSearchLifecycle::ActiveAndArchived
                    } else {
                        bm_core::memory::TranscriptSearchLifecycle::ActiveOnly
                    },
                };
                let (current, matched, source) =
                    store.first_catalog_source(&scope, &source_query, query.view)?;
                if current.key != entry.key
                    || &current.mounted_subject_id != mounted_subject_id
                    || current.presentation_identity(query.view, include_archived)?
                        != (entry.head_revision, entry.head_digest.clone())
                {
                    return Err(Error::conflict(
                        "query.transcript.catalog",
                        "directory source changed",
                    ));
                }
                if let Some(turn) = source {
                    if turn.subject != *mounted_subject_id || turn.key != entry.key {
                        return Err(Error::config_code(
                            "query.transcript.catalog",
                            "directory_source_owner_mismatch",
                        ));
                    }
                    entry.preview = entry.preview_from_turn(&turn, query.view, false, Some(window));
                } else if range.is_some() && !matched {
                    continue;
                }
            }
            conversations.push(entry);
        }
        let expose_meta = matches!(
            query.view,
            TranscriptReplayView::HostUi | TranscriptReplayView::RawOwnerOnly
        );
        if expose_meta && !conversations.is_empty() {
            if let Some(store_platform) = self.config.store_platform.as_ref() {
                let meta_keys: Vec<String> = conversations
                    .iter()
                    .map(|entry| {
                        bm_core::memory::ConversationMeta::storage_key_for(
                            &entry.key,
                            mounted_subject_id,
                        )
                    })
                    .collect();
                let docs = store_platform.read_json_docs_by_keys(
                    crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE,
                    &meta_keys,
                )?;
                let mut by_key: std::collections::BTreeMap<
                    String,
                    bm_core::memory::ConversationMeta,
                > = std::collections::BTreeMap::new();
                for doc in docs {
                    let meta: bm_core::memory::ConversationMeta =
                        bm_core::compact_runtime::json::from_value(doc.value).map_err(|error| {
                            Error::config("query.transcript.catalog", error.to_string())
                        })?;
                    by_key.insert(doc.key, meta);
                }
                for (entry, meta_key) in conversations.iter_mut().zip(meta_keys.iter()) {
                    if let Some(meta) = by_key.get(meta_key) {
                        if meta.key != entry.key || meta.mounted_subject_id != *mounted_subject_id {
                            return Err(Error::config_code(
                                "query.transcript.catalog",
                                "directory_meta_owner_mismatch",
                            ));
                        }
                        if !meta.permits_metadata(&scope) {
                            continue;
                        }
                        entry.title = meta.title.clone();
                        if let Some(active) = &meta.active_turn_id {
                            let header = store_platform
                                .v32_read_turn_items_page(
                                    mounted_subject_id,
                                    &entry.key,
                                    active,
                                    None,
                                    0,
                                )?
                                .header;
                            if scope.permits_turn_header(&header) {
                                entry.active_turn_id = Some(active.clone());
                            }
                        }
                    }
                }
            }
        }
        // Surface blank v32 conversations created via `create_conversation` (0 settled turns)
        // when listing the first page without a UTC activity range filter.
        if query.cursor.is_none() && range.is_none() && conversations.len() < query.limit {
            if let Some(store_platform) = self.config.store_platform.as_ref() {
                let existing_keys: std::collections::BTreeSet<String> =
                    conversations.iter().map(|e| e.key.storage_key()).collect();
                let metas = store_platform.v32_list_blank_conversation_metas(
                    &scope,
                    &self.config.memory_space_id,
                    query.channel_id.as_deref(),
                    include_archived,
                    query.limit.saturating_sub(conversations.len()),
                )?;
                for meta in metas {
                    if existing_keys.contains(&meta.key.storage_key()) {
                        continue;
                    }
                    let mut entry = bm_core::memory::ConversationCatalogEntry {
                        key: meta.key.clone(),
                        title: if expose_meta {
                            meta.title.clone()
                        } else {
                            None
                        },
                        active_turn_id: if expose_meta {
                            meta.active_turn_id.clone()
                        } else {
                            None
                        },
                        preview: None,
                        visible_turn_count: 0,
                        visible_message_count: 0,
                        first_visible_observed_at: None,
                        last_visible_observed_at: Some(meta.updated_at),
                        archived: meta.lifecycle
                            == bm_core::memory::ConversationLifecycleState::Archived,
                        head_revision: meta.revision,
                        head_digest: format!("meta:rev:{}", meta.revision),
                    };
                    if let Some(title) = entry.title.as_deref().filter(|t| !t.trim().is_empty()) {
                        entry.preview =
                            Some(Box::new(bm_core::memory::ConversationCatalogPreview {
                                anchor: bm_core::memory::TranscriptAnchor {
                                    locator: bm_core::memory::TranscriptLocator {
                                        key: meta.key.clone(),
                                        mounted_subject_id: mounted_subject_id.clone(),
                                        turn_id: "meta".to_string(),
                                        message_id: None,
                                        turn_sequence: 0,
                                        observed_at: meta.updated_at,
                                    },
                                    head_revision: meta.revision,
                                    head_digest: entry.head_digest.clone(),
                                },
                                text: title.to_string(),
                            }));
                    }
                    conversations.push(entry);
                    if conversations.len() >= query.limit {
                        break;
                    }
                }
            }
        }
        self.audit(
            "query.transcript.catalog",
            true,
            "transcript_catalog_query_completed",
        );
        Ok(MemoryConversationListReport {
            page: bm_core::memory::ConversationCatalogPage {
                conversations,
                next_cursor: candidates.next_cursor,
                has_more: candidates.has_more,
            },
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunReplayInspection,
                false,
                "transcript_catalog_query_completed",
            )?,
        })
    }
    pub fn query_transcript_timeline(
        &self,
        request: MemoryTranscriptTimelineRequest,
    ) -> Result<MemoryTranscriptTimelineReport> {
        self.ensure_transcript_query_visible(
            "query.transcript.timeline",
            self.capabilities.transcript_replay,
            request.view,
        )?;
        let mounted_subject_id = &self.config.scoped_runtime.mounted_subject_id;
        validate_timeline_anchor_subject(&request.anchor, mounted_subject_id)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Replay,
            RuntimeLifecycleTrigger::ReplayInspection,
            RuntimeLifecycleModeInput::default(),
        );
        let runtime_budget = self.runtime_budget();
        let query_budget = runtime_budget.transcript_governance_budget.query_budget();
        let governance_context_digest = self.transcript_query_governance_context_digest(
            TranscriptCursorOperationKind::Timeline,
            self.capabilities.transcript_replay,
            request.view,
        )?;
        let query = bm_core::memory::TranscriptTimelineQuery {
            view: request.view,
            key: ConversationKey::new(
                self.config.memory_space_id.clone(),
                request.channel_id,
                request.conversation_id,
            )?,
            governance_context_digest,
            anchor: request.anchor,
            limit: request.limit.max(1).min(query_budget.result_page_size),
            cursor: request.cursor,
        };
        query.validate()?;
        let transcript_store = self.config.platform.conversation_transcript_store();
        let scope = self.transcript_access_scope()?;
        let mut candidates =
            transcript_store.query_transcript_timeline(mounted_subject_id, &query)?;
        validate_transcript_candidate_head(
            &candidates.head,
            &query.key.memory_space_id,
            mounted_subject_id,
            Some(&query.key),
            "query.transcript.timeline",
        )?;
        if !candidates.head.may_contain(&scope) {
            return Err(Error::not_found(
                "conversation_transcript_timeline",
                "conversation not found",
            ));
        }
        validate_timeline_source(transcript_store.as_ref(), &candidates.head, &query, &scope)?;
        candidates.turns.retain(|turn| scope.permits_turn(turn));
        if candidates
            .head
            .catalog_disclosure(query.view)
            .last_observed_at(true)
            .is_none()
        {
            return Err(Error::not_found(
                "conversation_transcript_timeline",
                "conversation not found",
            ));
        }
        let (head_revision, head_digest) =
            candidates.head.presentation_identity(request.view, true)?;
        validate_transcript_candidate_records(
            &candidates.turns,
            &query.key,
            mounted_subject_id,
            "query.transcript.timeline",
        )?;
        let mut slice = redacted_transcript_candidate_slice(
            transcript_store.as_ref(),
            &query.key,
            mounted_subject_id,
            &candidates.turns,
            request.view,
        )?;
        apply_transcript_governance_budget_to_slice(
            &mut slice,
            runtime_budget.transcript_governance_budget,
        );
        self.audit(
            "query.transcript.timeline",
            true,
            "transcript_timeline_query_completed",
        );
        Ok(MemoryTranscriptTimelineReport {
            page: bm_core::memory::TranscriptTimelinePage {
                key: query.key,
                head_revision,
                head_digest,
                turns: slice.turns,
                older_cursor: candidates.older_cursor,
                newer_cursor: candidates.newer_cursor,
                has_older: candidates.has_older,
                has_newer: candidates.has_newer,
            },
            lifecycle_report: self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::RunReplayInspection,
                false,
                "transcript_timeline_query_completed",
            )?,
        })
    }
}

fn validate_timeline_source(
    store: &dyn bm_core::memory::ConversationTranscriptStore,
    head: &bm_core::memory::ConversationCatalogHead,
    query: &bm_core::memory::TranscriptTimelineQuery,
    scope: &bm_core::memory::PrivateFactScope,
) -> Result<()> {
    let anchor = match &query.anchor {
        TranscriptTimelineAnchor::Before(anchor)
        | TranscriptTimelineAnchor::After(anchor)
        | TranscriptTimelineAnchor::Around(anchor) => anchor,
        _ => return Ok(()),
    };
    let stale = || {
        Error::config_code(
            "conversation_transcript_query_cursor_stale",
            "timeline_anchor_source_changed",
        )
    };
    let matches = |(revision, digest): (u64, String)| {
        revision == anchor.head_revision && digest == anchor.head_digest
    };
    if !matches(head.presentation_identity(query.view, true)?)
        && !matches(head.presentation_identity(query.view, false)?)
    {
        return Err(stale());
    }
    let locator = &anchor.locator;
    let turn = store
        .get_turn(&query.key, &head.mounted_subject_id, &locator.turn_id)?
        .ok_or_else(stale)?;
    if !scope.permits_turn(&turn)
        || turn.sequence != locator.turn_sequence
        || !turn.is_searchable_for_presentation()
        || !turn.visible_session_messages(query.view).any(|message| {
            locator
                .message_id
                .as_ref()
                .is_none_or(|id| id == &message.message_id)
                && locator.observed_at == message.observed_at
        })
    {
        return Err(stale());
    }
    Ok(())
}
