#![allow(unused_imports)]
use super::*;

impl ConversationTranscriptStore for StorePlatform {
    fn append_turn_intent(
        &self,
        intent: &TranscriptAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.append_transcript_intake_atomic(intent, None, None, &[])
    }

    fn append_canonical_turn_intent(
        &self,
        intent: &CanonicalTurnAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.append_transcript_intake_atomic(&intent.transcript, Some(intent), None, &[])
    }

    fn remember_conversation_alias(&self, alias: &TranscriptConversationAlias) -> Result<()> {
        let _transaction_guard = self.lock_transaction("archive_recall_alias_write")?;
        let owner_key = alias.storage_key();
        let value = bm_core::compact_runtime::json::to_value(alias)
            .map_err(|error| Error::config("archive_recall_manifest", error.to_string()))?;
        let manifest_key = ArchiveRecallManifest::build(
            1,
            &alias.memory_space_id,
            &alias.mounted_subject_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (previous, _) = self.load_typed_recall_index::<ArchiveRecallManifest>(&manifest_key)?;
        let previous_entries = previous
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::json(
            "conversation_transcript_alias",
            &owner_key,
            next_entry_revision(
                previous_entries,
                RecallIndexAddressKind::Json,
                "conversation_transcript_alias",
                &owner_key,
            ),
            alias.updated_at,
            &value,
        )?;
        let index = self.plan_archive_index_upsert_for_scope(
            &alias.memory_space_id,
            &alias.mounted_subject_id,
            address,
        )?;
        let mut scope = self.recall_scope();
        scope.memory_space_id.clone_from(&alias.memory_space_id);
        scope.subject_id.clone_from(&alias.mounted_subject_id);
        scope.channel.clone_from(&alias.channel_id);
        scope.chat_id.clone_from(&alias.chat_id);
        scope.conversation_id = Some(alias.conversation_id.clone());
        self.commit_recall_indexed_mutations(
            "archive.conversation_alias.write",
            scope,
            vec![StoreMutation::PutJson {
                namespace: "conversation_transcript_alias".to_string(),
                key: owner_key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "conversation_transcript_alias".to_string(),
                record_key: owner_key,
            }],
            vec![index],
        )?;
        Ok(())
    }

    fn resolve_conversation_alias(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<Option<String>> {
        let key = TranscriptConversationAlias::storage_key_for(
            memory_space_id,
            mounted_subject_id,
            channel_id,
            chat_id,
        );
        Ok(self
            .json_get::<TranscriptConversationAlias>("conversation_transcript_alias", &key)?
            .filter(|alias| {
                alias.memory_space_id == memory_space_id
                    && alias.mounted_subject_id == mounted_subject_id
                    && alias.channel_id == channel_id
                    && alias.chat_id == chat_id
            })
            .map(|alias| alias.conversation_id))
    }

    fn get_turn(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> Result<Option<TranscriptTurnRecord>> {
        let owner_key = transcript_turn_storage_key(key, mounted_subject_id, turn_id);
        let Some(value) = self
            .engine
            .get_json_value("conversation_transcript", &owner_key)?
        else {
            return Ok(None);
        };
        let record = bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value)
            .map_err(|error| Error::config("conversation_transcript_page", error.to_string()))?;
        if record.key != *key || record.subject != mounted_subject_id {
            return Err(Error::config(
                "conversation_recall_manifest",
                "transcript owner scope differs from the requested subject root",
            ));
        }
        let (_, head, _) = self.load_conversation_recall_manifest(key, mounted_subject_id)?;
        let head = head.ok_or_else(|| {
            Error::config(
                "conversation_transcript_head",
                "transcript owner exists without its required head",
            )
        })?;
        self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
        let page_id = Self::conversation_page_for_sequence(record.sequence)?;
        let records =
            self.load_validated_conversation_page_records(key, mounted_subject_id, &head, page_id)?;
        if !records.iter().any(|candidate| candidate == &record) {
            return Err(Error::config(
                "conversation_transcript_page",
                "transcript owner is not bound by its sequence page",
            ));
        }
        Ok(Some(record))
    }

    fn list_turns(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        let (_, head, _) = self.load_conversation_recall_manifest(key, mounted_subject_id)?;
        let Some(head) = head else {
            return Ok(Vec::new());
        };
        self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
        let requested = if limit == 0 {
            head.turn_count
        } else {
            u64::try_from(limit)
                .unwrap_or(u64::MAX)
                .min(head.turn_count)
        };
        if requested == 0 {
            return Ok(Vec::new());
        }
        let first_sequence = head
            .last_sequence
            .saturating_sub(requested)
            .saturating_add(1);
        let first_page = Self::conversation_page_for_sequence(first_sequence)?;
        let mut records = Vec::new();
        for page_id in first_page..head.page_count {
            records.extend(self.load_validated_conversation_page_records(
                key,
                mounted_subject_id,
                &head,
                page_id,
            )?);
        }
        records.retain(|record| record.sequence >= first_sequence);
        Ok(records)
    }

    fn list_conversation_catalog(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage> {
        query.validate()?;
        let (_, root, _, pages) = self.load_catalog_pages(
            &query.memory_space_id,
            mounted_subject_id,
            query.channel_id.as_deref(),
        )?;
        let Some(root) = root else {
            return Ok(ConversationCatalogCandidatePage {
                heads: Vec::new(),
                next_cursor: None,
                has_more: false,
            });
        };
        let keyring = self.ensure_query_keyring(
            &query.memory_space_id,
            mounted_subject_id,
            query.channel_id.as_deref(),
        )?;
        let root_bytes = bm_core::compact_runtime::json::to_vec(&root).map_err(|error| {
            Error::config("conversation_transcript_catalog_index", error.to_string())
        })?;
        let root_digest = format!("sha256:{:x}", Sha256::digest(root_bytes));
        let kind = match query.lifecycle {
            TranscriptCatalogLifecycle::ActiveOnly => "catalog_active",
            TranscriptCatalogLifecycle::ActiveAndArchived => "catalog_active_archived",
        };
        let query_digest = format!(
            "sha256:{:x}",
            Sha256::digest(
                format!(
                    "catalog:{}:{}:{}:{:?}:{}",
                    query.memory_space_id,
                    query.governance_context_digest,
                    query.channel_id.as_deref().unwrap_or("*"),
                    query.lifecycle,
                    query.limit,
                )
                .as_bytes()
            )
        );
        let start = if let Some(cursor) = query.cursor.as_ref() {
            let claims = decode_cursor(&keyring, cursor)?;
            if claims.kind != kind
                || claims.memory_space_id != query.memory_space_id
                || claims.mounted_subject_id != mounted_subject_id
                || claims.channel_id != query.channel_id.as_deref().unwrap_or("*")
                || claims.head_revision != root.revision
                || claims.head_digest != root_digest
                || claims.query_digest != query_digest
                || claims.limit != query.limit
                || claims.lifecycle != format!("{:?}", query.lifecycle)
                || claims.direction != "forward"
                || claims.view_context != "candidate"
                || claims.snapshot_upper_bound != root.entry_count
                || claims.content_generation != root.revision
                || claims.index_generation != root.revision
                || claims.incarnation != keyring.incarnation
                || claims.expires_at < current_unix_secs()
            {
                return Err(Error::config(
                    "conversation_transcript_query_cursor_stale",
                    "catalog cursor is stale or outside scope",
                ));
            }
            usize::try_from(claims.position).unwrap_or(usize::MAX)
        } else {
            0
        };
        let mut heads = pages
            .into_iter()
            .flat_map(|(_, page, _)| page.heads)
            .filter(|head| match query.lifecycle {
                TranscriptCatalogLifecycle::ActiveOnly => head.lifecycle.active.turn_count > 0,
                TranscriptCatalogLifecycle::ActiveAndArchived => {
                    head.lifecycle.active.turn_count > 0 || head.lifecycle.archived.turn_count > 0
                }
            })
            .collect::<Vec<_>>();
        if start > heads.len() {
            return Err(Error::config(
                "conversation_transcript_query_cursor_stale",
                "catalog cursor position is outside snapshot",
            ));
        }
        heads = heads.into_iter().skip(start).collect();
        let has_more = heads.len() > query.limit;
        heads.truncate(query.limit);
        let next_position = start.saturating_add(heads.len());
        let now = current_unix_secs();
        let next_cursor = if has_more {
            Some(encode_cursor(
                &keyring,
                &TranscriptQueryCursorClaimsV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    key_id: keyring.current.key_id.clone(),
                    kind: kind.to_string(),
                    direction: "forward".to_string(),
                    query_digest: query_digest.clone(),
                    lifecycle: format!("{:?}", query.lifecycle),
                    view_context: "candidate".to_string(),
                    limit: query.limit,
                    memory_space_id: query.memory_space_id.clone(),
                    mounted_subject_id: mounted_subject_id.to_string(),
                    channel_id: query.channel_id.clone().unwrap_or_else(|| "*".to_string()),
                    conversation_id: "*".to_string(),
                    head_revision: root.revision,
                    head_digest: root_digest,
                    snapshot_upper_bound: root.entry_count,
                    content_generation: root.revision,
                    index_generation: root.revision,
                    position: u64::try_from(next_position).unwrap_or(u64::MAX),
                    incarnation: keyring.incarnation.clone(),
                    issued_at: now,
                    expires_at: now.saturating_add(604_800).min(keyring.current.expires_at),
                },
            )?)
        } else {
            None
        };
        Ok(ConversationCatalogCandidatePage {
            heads,
            next_cursor,
            has_more,
        })
    }

    fn query_transcript_timeline(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage> {
        query.validate()?;
        let (_, manifest, _) =
            self.load_conversation_recall_manifest(&query.key, mounted_subject_id)?;
        let manifest = manifest.ok_or_else(|| {
            Error::config(
                "conversation_transcript_timeline",
                "conversation head not found",
            )
        })?;
        let head = self
            .load_catalog_head_exact(&query.key, mounted_subject_id)?
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_timeline",
                    "conversation catalog head not found",
                )
            })?;
        if head.revision != manifest.revision || head.head_digest != manifest.head_digest {
            return Err(Error::config(
                "conversation_transcript_timeline",
                "catalog and transcript head identity differ",
            ));
        }
        let keyring = self.ensure_query_keyring(
            &query.key.memory_space_id,
            mounted_subject_id,
            Some(&query.key.channel_id),
        )?;
        let anchor_bytes =
            bm_core::compact_runtime::json::to_vec(&query.anchor).map_err(|error| {
                Error::config("conversation_transcript_query_cursor", error.to_string())
            })?;
        let query_digest = format!(
            "sha256:{:x}",
            Sha256::digest(
                [
                    b"timeline:".as_slice(),
                    query.key.memory_space_id.as_bytes(),
                    query.key.channel_id.as_bytes(),
                    query.key.conversation_id.as_bytes(),
                    mounted_subject_id.as_bytes(),
                    query.governance_context_digest.as_bytes(),
                    &anchor_bytes,
                    query.limit.to_string().as_bytes(),
                ]
                .concat()
            )
        );
        let cursor_claims = query
            .cursor
            .as_ref()
            .map(|cursor| decode_cursor(&keyring, cursor))
            .transpose()?;
        if let Some(claims) = cursor_claims.as_ref() {
            let direction_is_valid = matches!(
                (claims.kind.as_str(), claims.direction.as_str()),
                ("timeline_older", "backward") | ("timeline_newer", "forward")
            );
            if !direction_is_valid
                || claims.memory_space_id != query.key.memory_space_id
                || claims.mounted_subject_id != mounted_subject_id
                || claims.channel_id != query.key.channel_id
                || claims.conversation_id != query.key.conversation_id
                || claims.incarnation != keyring.incarnation
                || claims.expires_at < current_unix_secs()
                || claims.head_revision > head.revision
                || (claims.head_revision == head.revision && claims.head_digest != head.head_digest)
                || claims.query_digest != query_digest
                || claims.limit != query.limit
                || claims.lifecycle != "active_and_archived"
                || claims.view_context != "candidate"
                || claims.snapshot_upper_bound > manifest.last_sequence
                || claims.content_generation != head.content_generation
                || claims.index_generation != head.index_generation
            {
                return Err(Error::config(
                    "conversation_transcript_query_cursor_stale",
                    "cursor scope, snapshot, incarnation, or expiry is stale",
                ));
            }
        }
        let snapshot_upper_bound = cursor_claims
            .as_ref()
            .map(|claims| claims.snapshot_upper_bound)
            .unwrap_or(manifest.last_sequence);
        let effective_anchor = cursor_claims.as_ref().map(|claims| claims.position);
        let (turns, _, _) = if let Some(position) = effective_anchor {
            if cursor_claims
                .as_ref()
                .is_some_and(|claims| claims.kind == "timeline_newer")
            {
                let turns = self.load_visible_timeline_forward(
                    &query.key,
                    mounted_subject_id,
                    &manifest,
                    position.saturating_add(1),
                    query.limit,
                )?;
                (turns, true, false)
            } else {
                let turns = self.load_visible_timeline_backward(
                    &query.key,
                    mounted_subject_id,
                    &manifest,
                    position.saturating_sub(1),
                    query.limit,
                )?;
                (turns, false, true)
            }
        } else {
            match &query.anchor {
                TranscriptTimelineAnchor::Latest => {
                    let turns = self.load_visible_timeline_backward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        manifest.last_sequence,
                        query.limit,
                    )?;
                    let has_older = turns.first().is_some_and(|turn| turn.sequence > 1);
                    (turns, has_older, false)
                }
                TranscriptTimelineAnchor::Before(anchor) => {
                    let end = anchor.locator.turn_sequence.saturating_sub(1);
                    let turns = self.load_visible_timeline_backward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        end,
                        query.limit,
                    )?;
                    let has_older = turns.first().is_some_and(|turn| turn.sequence > 1);
                    (turns, has_older, end < manifest.last_sequence)
                }
                TranscriptTimelineAnchor::After(anchor) => {
                    let start = anchor.locator.turn_sequence.saturating_add(1);
                    let turns = self.load_visible_timeline_forward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        start,
                        query.limit,
                    )?;
                    let has_newer = turns
                        .last()
                        .is_some_and(|turn| turn.sequence < manifest.last_sequence);
                    (turns, start > 1, has_newer)
                }
                TranscriptTimelineAnchor::Around(anchor) => {
                    let center = anchor.locator.turn_sequence;
                    let older_limit = query.limit / 2;
                    let mut turns = self.load_visible_timeline_backward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        center,
                        older_limit.saturating_add(1),
                    )?;
                    let next = turns
                        .last()
                        .map(|turn| turn.sequence.saturating_add(1))
                        .unwrap_or(center);
                    let remaining = query.limit.saturating_sub(turns.len());
                    turns.extend(self.load_visible_timeline_forward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        next,
                        remaining,
                    )?);
                    let has_older = turns.first().is_some_and(|turn| turn.sequence > 1);
                    let has_newer = turns
                        .last()
                        .is_some_and(|turn| turn.sequence < manifest.last_sequence);
                    (turns, has_older, has_newer)
                }
                TranscriptTimelineAnchor::AroundSequence(sequence) => {
                    let older_limit = query.limit / 2;
                    let mut turns = self.load_visible_timeline_backward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        *sequence,
                        older_limit.saturating_add(1),
                    )?;
                    let next = turns
                        .last()
                        .map(|turn| turn.sequence.saturating_add(1))
                        .unwrap_or(*sequence);
                    let remaining = query.limit.saturating_sub(turns.len());
                    turns.extend(self.load_visible_timeline_forward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        next,
                        remaining,
                    )?);
                    let has_older = turns.first().is_some_and(|turn| turn.sequence > 1);
                    let has_newer = turns
                        .last()
                        .is_some_and(|turn| turn.sequence < manifest.last_sequence);
                    (turns, has_older, has_newer)
                }
                TranscriptTimelineAnchor::FirstVisibleInRange(range) => {
                    let Some(sequence) = self.first_visible_sequence_in_range(
                        &query.key,
                        mounted_subject_id,
                        range,
                    )?
                    else {
                        return Ok(TranscriptTimelineCandidatePage {
                            head,
                            turns: Vec::new(),
                            older_cursor: None,
                            newer_cursor: None,
                            has_older: false,
                            has_newer: false,
                        });
                    };
                    let turns = self.load_visible_timeline_forward(
                        &query.key,
                        mounted_subject_id,
                        &manifest,
                        sequence,
                        query.limit,
                    )?;
                    let has_newer = turns
                        .last()
                        .is_some_and(|turn| turn.sequence < manifest.last_sequence);
                    (turns, sequence > 1, has_newer)
                }
            }
        };
        let has_older = match turns.first() {
            Some(first) => self.has_visible_timeline_before(
                &query.key,
                mounted_subject_id,
                &manifest,
                first.sequence,
            )?,
            None => false,
        };
        let has_newer = match turns.last() {
            Some(last) => self.has_visible_timeline_after_until(
                &query.key,
                mounted_subject_id,
                &manifest,
                last.sequence,
                snapshot_upper_bound,
            )?,
            None => false,
        };
        let now = current_unix_secs();
        let encode_timeline_cursor =
            |kind: &str, direction: &str, position: u64| -> Result<TranscriptQueryCursor> {
                encode_cursor(
                    &keyring,
                    &TranscriptQueryCursorClaimsV1 {
                        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                        key_id: keyring.current.key_id.clone(),
                        kind: kind.to_string(),
                        direction: direction.to_string(),
                        query_digest: query_digest.clone(),
                        lifecycle: "active_and_archived".to_string(),
                        view_context: "candidate".to_string(),
                        limit: query.limit,
                        memory_space_id: query.key.memory_space_id.clone(),
                        mounted_subject_id: mounted_subject_id.to_string(),
                        channel_id: query.key.channel_id.clone(),
                        conversation_id: query.key.conversation_id.clone(),
                        head_revision: cursor_claims
                            .as_ref()
                            .map(|claims| claims.head_revision)
                            .unwrap_or(head.revision),
                        head_digest: cursor_claims
                            .as_ref()
                            .map(|claims| claims.head_digest.clone())
                            .unwrap_or_else(|| head.head_digest.clone()),
                        snapshot_upper_bound,
                        content_generation: cursor_claims
                            .as_ref()
                            .map(|claims| claims.content_generation)
                            .unwrap_or(head.content_generation),
                        index_generation: cursor_claims
                            .as_ref()
                            .map(|claims| claims.index_generation)
                            .unwrap_or(head.index_generation),
                        position,
                        incarnation: keyring.incarnation.clone(),
                        issued_at: now,
                        expires_at: now.saturating_add(604_800).min(keyring.current.expires_at),
                    },
                )
            };
        let older_cursor = if has_older {
            turns
                .first()
                .map(|turn| encode_timeline_cursor("timeline_older", "backward", turn.sequence))
                .transpose()?
        } else {
            None
        };
        let newer_cursor = if has_newer {
            turns
                .last()
                .map(|turn| encode_timeline_cursor("timeline_newer", "forward", turn.sequence))
                .transpose()?
        } else {
            None
        };
        Ok(TranscriptTimelineCandidatePage {
            head,
            turns,
            older_cursor,
            newer_cursor,
            has_older,
            has_newer,
        })
    }

    fn search_transcript(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        self.search_transcript_impl(mounted_subject_id, query)
    }

    fn query_transcript_activity(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptActivityQuery,
    ) -> Result<TranscriptActivityCandidateReport> {
        query.validate()?;
        let head = self
            .load_catalog_head_exact(&query.key, mounted_subject_id)?
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_activity",
                    "conversation catalog head not found",
                )
            })?;
        let mut buckets = Vec::with_capacity(query.ranges.len());
        for range in &query.ranges {
            let first_day = range.start_inclusive / 86_400;
            let last_day = range.end_exclusive.saturating_sub(1) / 86_400;
            let mut candidates = Vec::new();
            for day in first_day..=last_day {
                let root_key = time_root_key(&query.key, mounted_subject_id, day);
                let Some(root_value) = self
                    .engine
                    .get_json_value(TRANSCRIPT_TIME_ROOT_NAMESPACE, &root_key)?
                else {
                    continue;
                };
                let root =
                    bm_core::compact_runtime::json::from_value::<TranscriptTimePostingRootV1>(
                        root_value,
                    )
                    .map_err(|error| {
                        Error::config("conversation_transcript_time_index", error.to_string())
                    })?;
                let mut postings = Vec::new();
                for page_id in 0..root.page_count {
                    let key = time_posting_key(&query.key, mounted_subject_id, day, page_id);
                    let value = self
                        .engine
                        .get_json_value(TRANSCRIPT_TIME_POSTING_NAMESPACE, &key)?
                        .ok_or_else(|| {
                            Error::config(
                                "conversation_transcript_time_index",
                                "time root references a missing page",
                            )
                        })?;
                    let page = bm_core::compact_runtime::json::from_value::<
                        TranscriptTimePostingPageV1,
                    >(value)
                    .map_err(|error| {
                        Error::config("conversation_transcript_time_index", error.to_string())
                    })?;
                    postings.extend(page.locators);
                }
                for locator in postings.into_iter().filter(|locator| {
                    locator.visible(query.lifecycle == TranscriptSearchLifecycle::ActiveAndArchived)
                        && range.contains(locator.locator.observed_at)
                }) {
                    let record = self
                        .get_turn(&query.key, mounted_subject_id, &locator.locator.turn_id)?
                        .ok_or_else(|| {
                            Error::config(
                                "conversation_transcript_time_index",
                                "posting references a missing turn",
                            )
                        })?;
                    candidates.push(TranscriptActivityCandidate {
                        record,
                        message_id: locator.locator.message_id.unwrap_or_default(),
                    });
                }
            }
            buckets.push(TranscriptActivityCandidateBucket {
                range: *range,
                candidates,
            });
        }
        Ok(TranscriptActivityCandidateReport {
            head,
            buckets,
            budget_applied: false,
        })
    }

    fn turn_count(&self, key: &ConversationKey, mounted_subject_id: &str) -> Result<usize> {
        let (_, head, _) = self.load_conversation_recall_manifest(key, mounted_subject_id)?;
        let Some(head) = head else {
            return Ok(0);
        };
        self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
        usize::try_from(head.turn_count).map_err(|_| {
            Error::config(
                "conversation_transcript_head",
                "turn count does not fit the platform",
            )
        })
    }

    fn list_turns_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<TranscriptTurnPage> {
        let decoded_cursor = cursor
            .map(str::trim)
            .filter(|cursor| !cursor.is_empty())
            .map(|encoded| TranscriptTurnCursor::decode_for_scope(encoded, key, mounted_subject_id))
            .transpose()?;
        let (_, head, _) = self.load_conversation_recall_manifest(key, mounted_subject_id)?;
        let Some(head) = head else {
            if decoded_cursor.is_some() {
                return Err(Error::config(
                    "conversation_transcript_page",
                    "cursor_not_found",
                ));
            }
            return Ok(TranscriptTurnPage {
                key: key.clone(),
                turns: Vec::new(),
                next_cursor: None,
                has_more: false,
            });
        };
        self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
        let start_sequence = match decoded_cursor {
            Some(cursor) => {
                let turn = self
                    .get_turn(key, mounted_subject_id, &cursor.turn_id)?
                    .ok_or_else(|| {
                        Error::config("conversation_transcript_page", "cursor_not_found")
                    })?;
                if turn.sequence != cursor.sequence {
                    return Err(Error::config(
                        "conversation_transcript_page",
                        "cursor_sequence_mismatch",
                    ));
                }
                cursor.sequence.saturating_add(1)
            }
            None => 1,
        };
        if start_sequence > head.last_sequence {
            return Ok(TranscriptTurnPage {
                key: key.clone(),
                turns: Vec::new(),
                next_cursor: None,
                has_more: false,
            });
        }
        let limit = limit.max(1);
        let first_page = Self::conversation_page_for_sequence(start_sequence)?;
        let mut turns = Vec::with_capacity(limit.saturating_add(1));
        for page_id in first_page..head.page_count {
            for turn in self.load_validated_conversation_page_records(
                key,
                mounted_subject_id,
                &head,
                page_id,
            )? {
                if turn.sequence >= start_sequence {
                    turns.push(turn);
                }
                if turns.len() > limit {
                    break;
                }
            }
            if turns.len() > limit {
                break;
            }
        }
        let has_more = turns.len() > limit;
        if has_more {
            turns.truncate(limit);
        }
        let next_cursor = if has_more {
            turns
                .last()
                .map(TranscriptTurnCursor::for_record)
                .map(|cursor| cursor.encode())
                .transpose()?
        } else {
            None
        };
        Ok(TranscriptTurnPage {
            key: key.clone(),
            turns,
            next_cursor,
            has_more,
        })
    }

    fn upsert_transcript_attrs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        attrs: &[TranscriptAttrEnvelope],
    ) -> Result<TranscriptAttrWriteReport> {
        let _transaction_guard = self.lock_transaction("conversation_recall_manifest_attrs")?;
        let (_, head, _) = self.load_conversation_recall_manifest(key, mounted_subject_id)?;
        let head = head.ok_or_else(|| {
            Error::config(
                "conversation_recall_manifest",
                "transcript attrs require an existing conversation recall manifest",
            )
        })?;
        self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
        let mut accepted_attrs = Vec::new();
        let mut rejected_attrs = Vec::new();
        let mut mutations = Vec::new();
        let mut aux_by_turn = BTreeMap::<
            String,
            (
                Option<ConversationTranscriptAuxManifest>,
                Option<serde_json::Value>,
                Vec<RecallIndexAddress>,
            ),
        >::new();
        let mut seen_keys = BTreeSet::new();
        let mut owner_subject_id = None::<String>;
        for attr in attrs {
            if attr.target.key != *key {
                rejected_attrs.push(transcript_attr_rejection(
                    attr,
                    "attr target key does not match conversation key",
                ));
                continue;
            }
            let Some(turn) = self.get_turn(key, mounted_subject_id, &attr.target.turn_id)? else {
                rejected_attrs.push(transcript_attr_rejection(
                    attr,
                    "attr target turn does not exist",
                ));
                continue;
            };
            if let Err(error) = attr.validate_for_record(&turn) {
                rejected_attrs.push(transcript_attr_rejection(attr, error.to_string()));
                continue;
            }
            if owner_subject_id
                .as_ref()
                .is_some_and(|subject_id| subject_id != &turn.subject)
            {
                rejected_attrs.push(transcript_attr_rejection(
                    attr,
                    "attrs from different subject owners cannot share one transaction",
                ));
                continue;
            }
            owner_subject_id.get_or_insert_with(|| turn.subject.clone());
            let owner_key = transcript_attr_storage_key(key, mounted_subject_id, attr);
            if !seen_keys.insert(owner_key.clone()) {
                rejected_attrs.push(transcript_attr_rejection(
                    attr,
                    "duplicate attr storage key in one write",
                ));
                continue;
            }
            if !aux_by_turn.contains_key(&attr.target.turn_id) {
                let (_, manifest, before) = self.load_conversation_transcript_aux(
                    key,
                    mounted_subject_id,
                    &attr.target.turn_id,
                )?;
                let entries = manifest
                    .as_ref()
                    .map(|manifest| manifest.entries.clone())
                    .unwrap_or_default();
                aux_by_turn.insert(attr.target.turn_id.clone(), (manifest, before, entries));
            }
            let (_, _, entries) = aux_by_turn
                .get_mut(&attr.target.turn_id)
                .expect("turn aux initialized");
            let value = bm_core::compact_runtime::json::to_value(attr)
                .map_err(|error| Error::config("conversation_transcript_aux", error.to_string()))?;
            let address = RecallIndexAddress::json(
                "conversation_transcript_attr",
                &owner_key,
                next_entry_revision(
                    entries,
                    RecallIndexAddressKind::Json,
                    "conversation_transcript_attr",
                    &owner_key,
                ),
                attr.created_at,
                &value,
            )?;
            *entries = replace_recall_index_address(entries, address);
            mutations.push(StoreMutation::PutJson {
                namespace: "conversation_transcript_attr".to_string(),
                key: owner_key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "conversation_transcript_attr".to_string(),
                record_key: owner_key,
            });
            accepted_attrs.push(attr.clone());
        }
        if !mutations.is_empty() {
            let mut indexes = Vec::with_capacity(aux_by_turn.len());
            for (turn_id, (manifest, before, entries)) in aux_by_turn {
                indexes.push(self.plan_conversation_transcript_aux(
                    key,
                    mounted_subject_id,
                    &turn_id,
                    manifest.as_ref(),
                    before,
                    entries,
                )?);
            }
            let mut scope = self.recall_scope();
            scope.memory_space_id.clone_from(&key.memory_space_id);
            let owner_subject_id = owner_subject_id.expect("accepted attrs have a subject owner");
            if owner_subject_id != mounted_subject_id {
                return Err(Error::config(
                    "conversation_recall_manifest",
                    "transcript attr owner differs from the requested subject root",
                ));
            }
            scope.subject_id = owner_subject_id;
            scope.channel.clone_from(&key.channel_id);
            scope.conversation_id = Some(key.conversation_id.clone());
            self.commit_recall_indexed_mutations(
                "conversation.transcript_attrs.upsert",
                scope,
                mutations,
                indexes,
            )?;
        }
        Ok(TranscriptAttrWriteReport {
            key: key.clone(),
            accepted_attrs,
            rejected_attrs,
        })
    }

    fn list_transcript_attrs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<TranscriptAttrEnvelope>> {
        let turns = match turn_id {
            Some(turn_id) => self
                .get_turn(key, mounted_subject_id, turn_id)?
                .into_iter()
                .collect::<Vec<_>>(),
            None => self.list_turns(key, mounted_subject_id, usize::MAX)?,
        };
        let mut attrs = Vec::new();
        for turn in turns {
            let (_, manifest, _) =
                self.load_conversation_transcript_aux(key, mounted_subject_id, &turn.turn_id)?;
            let Some(manifest) = manifest else {
                continue;
            };
            if manifest.memory_space_id != key.memory_space_id
                || manifest.mounted_subject_id != mounted_subject_id
                || manifest.channel_id != key.channel_id
                || manifest.conversation_id != key.conversation_id
                || manifest.turn_id != turn.turn_id
            {
                return Err(Error::config(
                    "conversation_transcript_aux",
                    "transcript aux scope differs from its target turn",
                ));
            }
            for entry in &manifest.entries {
                if entry.kind != RecallIndexAddressKind::Json
                    || entry.namespace != "conversation_transcript_attr"
                {
                    continue;
                }
                let value = self
                    .engine
                    .get_json_value("conversation_transcript_attr", &entry.key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_aux",
                            "indexed transcript attr owner is missing",
                        )
                    })?;
                let attr = bm_core::compact_runtime::json::from_value::<TranscriptAttrEnvelope>(
                    value.clone(),
                )
                .map_err(|error| Error::config("conversation_transcript_aux", error.to_string()))?;
                let expected_address = RecallIndexAddress::json(
                    "conversation_transcript_attr",
                    &entry.key,
                    entry.revision,
                    entry.updated_at,
                    &value,
                )?;
                if expected_address.content_sha256 != entry.content_sha256
                    || attr.target.key != *key
                    || attr.target.turn_id != turn.turn_id
                    || transcript_attr_storage_key(key, mounted_subject_id, &attr) != entry.key
                {
                    return Err(Error::config(
                        "conversation_transcript_aux",
                        "transcript attr owner binding differs from its turn aux",
                    ));
                }
                attr.validate_for_record(&turn)?;
                attrs.push(attr);
            }
        }
        attrs.compact_sort_by(|left, right| {
            left.target
                .turn_id
                .cmp(&right.target.turn_id)
                .then_with(|| left.target.message_id.cmp(&right.target.message_id))
                .then_with(|| left.created_at.cmp(&right.created_at))
                .then_with(|| left.attr_id.cmp(&right.attr_id))
        });
        Ok(attrs)
    }

    fn inspect_repair_records(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<TranscriptRepairInspection> {
        let (_, head, _) = self.load_conversation_recall_manifest(key, mounted_subject_id)?;
        let mut inspection = TranscriptRepairInspection::default();
        if let Some(head) = head {
            self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
            for page_id in 0..head.page_count {
                inspection
                    .turns
                    .extend(self.load_validated_conversation_page_records(
                        key,
                        mounted_subject_id,
                        &head,
                        page_id,
                    )?);
            }
        }
        inspection.checked_turns = inspection.turns.len();
        for aux_key in self
            .engine
            .list_json_keys(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE)?
        {
            let Some(aux_value) = self
                .engine
                .get_json_value(CONVERSATION_TRANSCRIPT_AUX_MANIFEST_NAMESPACE, &aux_key)?
            else {
                continue;
            };
            let aux = decode_typed_recall_index::<ConversationTranscriptAuxManifest>(
                &aux_key, aux_value,
            )?;
            if aux.memory_space_id != key.memory_space_id
                || aux.mounted_subject_id != mounted_subject_id
                || aux.channel_id != key.channel_id
                || aux.conversation_id != key.conversation_id
            {
                continue;
            }
            for entry in &aux.entries {
                let Some(value) = self.engine.get_json_value(&entry.namespace, &entry.key)? else {
                    inspection.issues.push(TranscriptRepairIssue {
                        kind: TranscriptRepairIssueKind::CorruptRecord,
                        turn_id: aux.turn_id.clone(),
                        message_id: None,
                        derived_ref: None,
                        reason: format!(
                            "conversation_aux_owner_missing:{}:{}",
                            entry.namespace, entry.key
                        ),
                    });
                    continue;
                };
                match entry.namespace.as_str() {
                    "conversation_transcript_attr" => {
                        inspection.checked_attrs = inspection.checked_attrs.saturating_add(1);
                        match bm_core::compact_runtime::json::from_value::<TranscriptAttrEnvelope>(
                            value.clone(),
                        ) {
                            Ok(attr)
                                if attr.target.key == *key
                                    && attr.target.turn_id == aux.turn_id
                                    && transcript_attr_storage_key(
                                        key,
                                        mounted_subject_id,
                                        &attr,
                                    ) == entry.key =>
                            {
                                inspection.attrs.push(attr);
                            }
                            Ok(attr) => inspection.issues.push(TranscriptRepairIssue {
                                kind: TranscriptRepairIssueKind::MismatchedAttrSourceKey,
                                turn_id: attr.target.turn_id,
                                message_id: attr.target.message_id,
                                derived_ref: None,
                                reason: "transcript_attr_owner_scope_or_storage_key_mismatch"
                                    .to_string(),
                            }),
                            Err(error) => {
                                let (turn_id, message_id) =
                                    transcript_attr_repair_target_from_value(&value);
                                inspection.issues.push(TranscriptRepairIssue {
                                    kind: TranscriptRepairIssueKind::CorruptTranscriptAttrRecord,
                                    turn_id,
                                    message_id,
                                    derived_ref: None,
                                    reason: format!("transcript_attr_decode_failed:{error}"),
                                });
                            }
                        }
                    }
                    "conversation_transcript_derived_ref" => {
                        inspection.checked_derived_refs =
                            inspection.checked_derived_refs.saturating_add(1);
                        match bm_core::compact_runtime::json::from_value::<DerivedMemoryRef>(value)
                        {
                            Ok(derived)
                                if validate_derived_ref_matches_key(key, &derived).is_ok()
                                    && derived.source.turn_id == aux.turn_id
                                    && exact_derived_owner_subject(&derived).ok()
                                        == Some(mounted_subject_id)
                                    && transcript_derived_ref_storage_key(
                                        key,
                                        mounted_subject_id,
                                        &derived,
                                    )
                                    .ok()
                                    .as_deref()
                                        == Some(entry.key.as_str()) =>
                            {
                                inspection.derived_refs.push(derived);
                            }
                            Ok(derived) => inspection.issues.push(TranscriptRepairIssue {
                                kind: TranscriptRepairIssueKind::MismatchedSourceKey,
                                turn_id: derived.source.turn_id.clone(),
                                message_id: derived.source.message_id.clone(),
                                derived_ref: Some(derived),
                                reason: "derived_memory_ref_owner_scope_or_storage_key_mismatch"
                                    .to_string(),
                            }),
                            Err(error) => inspection.issues.push(TranscriptRepairIssue {
                                kind: TranscriptRepairIssueKind::CorruptRecord,
                                turn_id: aux.turn_id.clone(),
                                message_id: None,
                                derived_ref: None,
                                reason: format!("derived_memory_ref_decode_failed:{error}"),
                            }),
                        }
                    }
                    _ => inspection.issues.push(TranscriptRepairIssue {
                        kind: TranscriptRepairIssueKind::CorruptRecord,
                        turn_id: aux.turn_id.clone(),
                        message_id: None,
                        derived_ref: None,
                        reason: format!(
                            "conversation_aux_contains_non_aux_owner:{}",
                            entry.namespace
                        ),
                    }),
                }
            }
        }
        Ok(inspection)
    }

    fn append_derived_memory_ref(
        &self,
        key: &ConversationKey,
        derived: &DerivedMemoryRef,
    ) -> Result<()> {
        validate_derived_ref_matches_key(key, derived)?;
        let subject_id = exact_derived_owner_subject(derived)?;
        let record_key = transcript_derived_ref_storage_key(key, subject_id, derived)?;
        let value = bm_core::compact_runtime::json::to_value(derived).map_err(|error| {
            Error::config("conversation_transcript_derived_ref", error.to_string())
        })?;
        let mut scope = self.recall_scope();
        scope.memory_space_id.clone_from(&key.memory_space_id);
        scope.subject_id = subject_id.to_string();
        scope.channel.clone_from(&key.channel_id);
        scope.conversation_id = Some(key.conversation_id.clone());
        self.commit_governed_memory_transaction_authorized(
            StoreMutationBatch {
                transaction_id: format!("conversation-derived-ref:{}", current_unix_nanos()),
                operation: "conversation.derived_ref.append".to_string(),
                scope,
                mutations: vec![StoreMutation::PutJson {
                    namespace: "conversation_transcript_derived_ref".to_string(),
                    key: record_key.clone(),
                    value,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: "conversation_transcript_derived_ref".to_string(),
                    record_key,
                }],
            },
            StoreCommitPreconditions::new(&[], &[]),
            None,
            None,
            Some(derived.created_at),
            None,
        )?;
        Ok(())
    }

    fn list_derived_memory_refs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<DerivedMemoryRef>> {
        let turns = match turn_id {
            Some(turn_id) => self
                .get_turn(key, mounted_subject_id, turn_id)?
                .into_iter()
                .collect::<Vec<_>>(),
            None => self.list_turns(key, mounted_subject_id, usize::MAX)?,
        };
        let mut refs = Vec::new();
        for turn in turns {
            let (_, manifest, _) =
                self.load_conversation_transcript_aux(key, mounted_subject_id, &turn.turn_id)?;
            let Some(manifest) = manifest else {
                continue;
            };
            if manifest.memory_space_id != key.memory_space_id
                || manifest.mounted_subject_id != mounted_subject_id
                || manifest.channel_id != key.channel_id
                || manifest.conversation_id != key.conversation_id
                || manifest.turn_id != turn.turn_id
            {
                return Err(Error::config(
                    "conversation_transcript_aux",
                    "transcript aux scope differs from its target turn",
                ));
            }
            for entry in &manifest.entries {
                if entry.kind != RecallIndexAddressKind::Json
                    || entry.namespace != "conversation_transcript_derived_ref"
                {
                    continue;
                }
                let value = self
                    .engine
                    .get_json_value("conversation_transcript_derived_ref", &entry.key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_aux",
                            "indexed transcript derived owner is missing",
                        )
                    })?;
                let derived =
                    bm_core::compact_runtime::json::from_value::<DerivedMemoryRef>(value.clone())
                        .map_err(|error| {
                        Error::config("conversation_transcript_aux", error.to_string())
                    })?;
                let expected_address = RecallIndexAddress::json(
                    "conversation_transcript_derived_ref",
                    &entry.key,
                    entry.revision,
                    entry.updated_at,
                    &value,
                )?;
                validate_derived_ref_matches_key(key, &derived)?;
                if expected_address.content_sha256 != entry.content_sha256
                    || derived.source.turn_id != turn.turn_id
                    || exact_derived_owner_subject(&derived)? != mounted_subject_id
                    || transcript_derived_ref_storage_key(key, mounted_subject_id, &derived)?
                        != entry.key
                {
                    return Err(Error::config(
                        "conversation_transcript_aux",
                        "transcript derived owner binding differs from its turn aux",
                    ));
                }
                refs.push(derived);
            }
        }
        refs.compact_sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.store_key.cmp(&right.store_key))
                .then_with(|| left.source.turn_id.cmp(&right.source.turn_id))
                .then_with(|| left.source.message_id.cmp(&right.source.message_id))
        });
        Ok(refs)
    }

    fn apply_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
    ) -> Result<TranscriptLifecycleReport> {
        let _transaction_guard = self.lock_transaction("conversation_recall_manifest_lifecycle")?;
        let target_turn_ids = request
            .turn_id
            .as_ref()
            .map(|turn_id| bm_core::compact_runtime::btree_set([turn_id.clone()]));
        let planned = self.plan_transcript_lifecycle_request(
            mounted_subject_id,
            request,
            TranscriptLifecyclePlanOptions {
                target_turn_ids: target_turn_ids.as_ref(),
                close_perception_roots: true,
                purged_long_term_owner_ids: &BTreeSet::new(),
                shared_changed_records: None,
                include_shared: true,
                include_query_indexes: true,
            },
        )?;
        if let Some(owner_plan) = planned.owner_plan {
            let TranscriptLifecycleOwnerPlan {
                request,
                scope,
                changed_records,
                catalog_head: _,
                mutations,
                preconditions,
                runtime_budget,
            } = owner_plan;
            if let Some(soul_plan) =
                super::super::subject_soul::plan_transcript_subject_soul_withdrawal(
                    self,
                    &scope,
                    &changed_records,
                    &request,
                    super::super::subject_soul::SubjectSoulWithdrawalContext {
                        additional_mutations: &mutations,
                        additional_preconditions: &preconditions,
                        additional_blob_preconditions: &[],
                        withdrawn_perception_sources: &[],
                        transaction_id: None,
                        runtime_budget: &runtime_budget,
                    },
                )?
            {
                self.commit_subject_soul_mutation_with_runtime_budget(soul_plan, &runtime_budget)
                    .map_err(
                        super::super::subject_soul::SubjectSoulStoreFailure::into_store_error,
                    )?;
            } else {
                let intent_bytes =
                    bm_core::compact_runtime::json::to_vec(&(&request, &mutations, &preconditions))
                        .map_err(|error| {
                            Error::config("transcript_lifecycle_plan", error.to_string())
                        })?;
                let intent_digest = format!("sha256:{:x}", Sha256::digest(&intent_bytes));
                let identity = MemoryMutationOperationIdentity::new(
                    format!("transcript-lifecycle-{intent_digest}"),
                    &scope.memory_space_id,
                    &scope.subject_id,
                    &request.requested_by,
                    MemoryMutationOperationKind::ProceduralLifecycle,
                )?;
                let operation = StoreMutationOperationPlan::new(
                    identity,
                    intent_digest,
                    MemoryMutationEffect::Changed,
                    mutations.len(),
                    &request.requested_by,
                    request.requested_at,
                )?;
                self.commit_memory_mutation_operation_with_runtime_budget(
                    StoreMutationBatch {
                        transaction_id: operation.transaction_id().to_string(),
                        operation: "conversation.transcript.lifecycle".to_string(),
                        scope,
                        mutations,
                    },
                    &preconditions,
                    operation,
                    &runtime_budget,
                )?;
            }
        }
        let mut report = planned.report;
        for turn_id in &report.affected_turn_ids {
            report
                .derived_memory_refs
                .extend(self.list_derived_memory_refs(
                    &request.key,
                    mounted_subject_id,
                    Some(turn_id),
                )?);
        }
        Ok(report)
    }
}

pub(crate) struct TranscriptLifecycleOwnerPlan {
    pub(crate) request: TranscriptLifecycleRequest,
    pub(crate) scope: StoreEventScope,
    pub(crate) changed_records: Vec<(TranscriptTurnRecord, TranscriptTurnRecord)>,
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) catalog_head: ConversationCatalogHead,
    pub(crate) mutations: Vec<StoreMutation>,
    pub(crate) preconditions: Vec<StoreJsonPrecondition>,
    pub(crate) runtime_budget: RuntimeBudgetReport,
}

pub(crate) struct TranscriptLifecyclePlannedChange {
    pub(crate) report: TranscriptLifecycleReport,
    pub(crate) owner_plan: Option<TranscriptLifecycleOwnerPlan>,
}

pub(crate) struct TranscriptLifecyclePlanOptions<'a> {
    pub(crate) target_turn_ids: Option<&'a BTreeSet<String>>,
    pub(crate) close_perception_roots: bool,
    pub(crate) purged_long_term_owner_ids: &'a BTreeSet<String>,
    pub(crate) shared_changed_records: Option<&'a [(TranscriptTurnRecord, TranscriptTurnRecord)]>,
    pub(crate) include_shared: bool,
    pub(crate) include_query_indexes: bool,
}
