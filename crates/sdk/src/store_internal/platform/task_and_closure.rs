#![allow(unused_imports)]
use super::*;
use crate::store_internal::transcript_query::CatalogSelection;
use bm_core::memory::{RedactedTranscriptSlice, TranscriptReplayView};

impl ConversationTranscriptStore for StorePlatform {
    fn canonical_conversation_counts(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<(usize, usize)> {
        let mut head = self.load_catalog_head_exact(key, mounted_subject_id)?;
        if head.is_none()
            && self
                .load_conversation_recall_manifest(key, mounted_subject_id)?
                .1
                .is_some()
        {
            head = Some(
                self.load_catalog_head_exact(key, mounted_subject_id)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_head",
                            "transcript has no catalog head for the mounted subject",
                        )
                    })?,
            );
        }
        Ok(head.map_or((0, 0), |head| {
            (
                usize::try_from(head.turn_count).unwrap_or(usize::MAX),
                usize::try_from(head.message_count).unwrap_or(usize::MAX),
            )
        }))
    }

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
        let _transaction_guard =
            self.lock_transaction("conversation_meta_external_thread_write")?;
        let key = ConversationKey::new(
            &alias.memory_space_id,
            &alias.channel_id,
            &alias.conversation_id,
        )?;
        let Some((mutation, precondition)) = self.plan_conversation_meta_external_thread_upsert(
            &key,
            &alias.mounted_subject_id,
            &alias.chat_id,
            alias.updated_at,
        )?
        else {
            return Ok(());
        };
        let mut scope = self.recall_scope();
        scope.memory_space_id.clone_from(&alias.memory_space_id);
        scope.subject_id.clone_from(&alias.mounted_subject_id);
        scope.channel.clone_from(&alias.channel_id);
        scope.chat_id.clone_from(&alias.chat_id);
        scope.conversation_id = Some(alias.conversation_id.clone());
        let batch = StoreMutationBatch {
            transaction_id: format!(
                "v32-meta-thread:{}:{}",
                ConversationMeta::storage_key_for(&key, &alias.mounted_subject_id),
                alias.updated_at
            ),
            operation: "conversation_meta.external_thread.write".to_string(),
            scope,
            mutations: vec![mutation],
        };
        self.commit_governed_memory_transaction_authorized(
            batch,
            StoreCommitPreconditions::new(&[precondition], &[]),
            None,
            None,
            None,
            None,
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
        use crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE;
        let prefix = format!(
            "{}__{}__{}__",
            super::unified_transcript_ops::encode_labeled_prefix("subject", mounted_subject_id),
            super::unified_transcript_ops::encode_labeled_prefix("ms", memory_space_id),
            super::unified_transcript_ops::encode_labeled_prefix("ch", channel_id),
        );
        let keys = self.engine.list_json_keys_by_prefix_window(
            CONVERSATION_META_NAMESPACE,
            &prefix,
            None,
            usize::MAX,
        )?;
        let mut best: Option<(u64, String)> = None;
        for meta_key in keys {
            let Some(meta) =
                self.json_get::<ConversationMeta>(CONVERSATION_META_NAMESPACE, &meta_key)?
            else {
                continue;
            };
            if meta.key.memory_space_id == memory_space_id
                && meta.mounted_subject_id == mounted_subject_id
                && meta.key.channel_id == channel_id
                && meta.external_thread_id.as_deref() == Some(chat_id)
            {
                let replace = match &best {
                    None => true,
                    Some((ts, conv_id)) => {
                        meta.updated_at > *ts
                            || (meta.updated_at == *ts && meta.key.conversation_id > *conv_id)
                    }
                };
                if replace {
                    best = Some((meta.updated_at, meta.key.conversation_id));
                }
            }
        }
        Ok(best.map(|(_, conv_id)| conv_id))
    }

    fn get_turn(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> Result<Option<TranscriptTurnRecord>> {
        let owner_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
            key,
            mounted_subject_id,
            turn_id,
        );
        let Some(value) = self.engine.get_json_value(
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &owner_key,
        )?
        else {
            return Ok(None);
        };
        let header = bm_core::compact_runtime::json::from_value::<
            bm_core::memory::TranscriptTurnHeader,
        >(value)
        .map_err(|error| Error::config("conversation_transcript_page", error.to_string()))?;
        if header.turn_phase.is_open() {
            return Ok(None);
        }
        if header.key != *key || header.mounted_subject_id != mounted_subject_id {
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
        let page_id = Self::conversation_page_for_sequence(header.turn_seq)?;
        let headers =
            self.load_validated_conversation_page_headers(key, mounted_subject_id, &head, page_id)?;
        if !headers.iter().any(|candidate| candidate == &header) {
            return Err(Error::config(
                "conversation_transcript_page",
                "transcript owner is not bound by its sequence page",
            ));
        }
        Ok(Some(self.load_and_project_turn_record(&header)?))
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

    fn recent_session_slice(
        &self,
        key: &ConversationKey,
        scope: &bm_core::memory::PrivateFactScope,
        view: TranscriptReplayView,
        limit: usize,
    ) -> Result<bm_core::memory::TranscriptSessionSlice> {
        let mounted_subject_id = scope.mounted().subject_id.as_str();
        let (_, head, _) = self.load_conversation_recall_manifest(key, mounted_subject_id)?;
        let Some(head) = head else {
            if self
                .load_catalog_head_exact(key, mounted_subject_id)?
                .is_some()
            {
                return Err(Error::config(
                    "conversation_transcript_head",
                    "catalog references a missing transcript head",
                ));
            }
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        };
        self.validate_conversation_manifest_subject(&head, mounted_subject_id)?;
        let catalog = self
            .load_catalog_head_exact(key, mounted_subject_id)?
            .filter(|current| {
                current.head_digest == head.head_digest && current.revision == head.revision
            })
            .ok_or_else(|| {
                Error::conflict(
                    "conversation_transcript_head",
                    "transcript window changed or lost its catalog binding",
                )
            })?;
        if !catalog.may_contain(scope) {
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        }
        let limit = catalog.recent_visible_message_limit(view, limit);
        if limit == 0 {
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        }
        let slice = super::super::transcript_window::recent_session_slice(
            key,
            scope,
            view,
            limit,
            head.page_count,
            |page| {
                self.load_validated_conversation_page_records(key, mounted_subject_id, &head, page)
            },
        )?;
        let catalog = self.load_catalog_head_exact(key, mounted_subject_id)?;
        if !catalog.is_some_and(|current| {
            current.head_digest == head.head_digest && current.revision == head.revision
        }) {
            return Err(Error::conflict(
                "conversation_transcript_head",
                "transcript window changed or lost its catalog binding",
            ));
        }
        Ok(slice)
    }

    fn list_conversation_catalog(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage> {
        self.catalog_page(mounted_subject_id, query)
    }

    fn conversation_keys_by_id(
        &self,
        scope: &bm_core::memory::PrivateFactScope,
        query: &TranscriptCatalogQuery,
        id: &str,
    ) -> Result<Vec<ConversationKey>> {
        let selection = CatalogSelection {
            space: &query.memory_space_id,
            subject: &scope.mounted().subject_id,
            channel: None,
            conversation: Some(id),
            view: query.view,
            include_archived: true,
        };
        Ok(self
            .engine
            .catalog_window(&selection, None, 2)?
            .into_iter()
            .filter(|head| head.exclusively_owned_by(scope))
            .map(|head| head.key)
            .collect())
    }

    fn query_transcript_timeline(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage> {
        self.timeline_page(mounted_subject_id, query)
    }

    fn search_transcript(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        self.indexed_search(mounted_subject_id, query)
    }

    fn query_transcript_activity(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptActivityQuery,
    ) -> Result<TranscriptActivityCandidateReport> {
        self.activity_candidates(query, mounted_subject_id)
    }

    fn first_catalog_source(
        &self,
        scope: &bm_core::memory::PrivateFactScope,
        query: &TranscriptActivityQuery,
        view: TranscriptReplayView,
    ) -> Result<(ConversationCatalogHead, bool, Option<TranscriptTurnRecord>)> {
        let subject = scope.mounted().subject_id.as_str();
        let mut matched = false;
        let mut first = None;
        let (head, _) = self.visit_activity_rows(query, subject, &mut |index, candidate| {
            if !scope.permits_turn(&candidate.record) {
                return Ok(std::ops::ControlFlow::Continue(()));
            }
            let visible = candidate
                .record
                .visible_session_messages(view)
                .any(|m| m.message_id == candidate.message_id);
            matched |= visible;
            if visible
                && candidate
                    .record
                    .catalog_preview_message(view, false, query.ranges.get(index).copied())
                    .is_some()
            {
                first = Some(candidate.record);
                Ok(std::ops::ControlFlow::Break(()))
            } else {
                Ok(std::ops::ControlFlow::Continue(()))
            }
        })?;
        if self.load_catalog_head_exact(&query.key, subject)?.as_ref() != Some(&head) {
            return Err(Error::conflict(
                "query.transcript.catalog",
                "conversation changed during directory read",
            ));
        }
        Ok((head, matched, first))
    }

    fn visit_transcript_activity(
        &self,
        subject: &str,
        query: &TranscriptActivityQuery,
        visit: &mut dyn FnMut(usize, TranscriptActivityCandidate) -> Result<()>,
    ) -> Result<(ConversationCatalogHead, bool)> {
        self.visit_activity_rows(query, subject, &mut |index, candidate| {
            visit(index, candidate).map(std::ops::ControlFlow::Continue)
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

    fn redacted_replay_page(
        &self,
        key: &ConversationKey,
        scope: &bm_core::memory::PrivateFactScope,
        cursor: Option<&str>,
        limit: usize,
        view: TranscriptReplayView,
        governance_context_digest: &str,
    ) -> Result<(RedactedTranscriptSlice, Option<String>, bool)> {
        self.disclosed_replay_page(key, scope, cursor, limit, view, governance_context_digest)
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
                let attr =
                    bm_core::compact_runtime::json::from_value_ref::<TranscriptAttrEnvelope>(
                        &value,
                    )
                    .map_err(|error| {
                        Error::config("conversation_transcript_aux", error.to_string())
                    })?;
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
                        match bm_core::compact_runtime::json::from_value_ref::<TranscriptAttrEnvelope>(
                            &value,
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
                    bm_core::compact_runtime::json::from_value_ref::<DerivedMemoryRef>(&value)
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
        self.apply_transcript_lifecycle(mounted_subject_id, request)
            .map(|(report, _)| report)
    }
}

impl StorePlatform {
    pub(crate) fn apply_transcript_lifecycle(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
    ) -> Result<(TranscriptLifecycleReport, bool)> {
        let (report, _, _, batch) =
            self.apply_scoped_transcript_lifecycle(mounted_subject_id, request, None)?;
        Ok((
            report,
            batch.is_some_and(|batch| batch.learning_work_enqueued),
        ))
    }

    pub(crate) fn apply_scoped_transcript_lifecycle(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
        access: Option<&bm_core::memory::PrivateFactScope>,
    ) -> Result<(
        TranscriptLifecycleReport,
        usize,
        bool,
        Option<StoreMutationBatchReport>,
    )> {
        let _transaction_guard = self.lock_transaction("conversation_recall_manifest_lifecycle")?;
        let target_turn_ids = request
            .turn_id
            .as_ref()
            .map(|turn_id| bm_core::compact_runtime::btree_set([turn_id.clone()]));
        let planned = self.plan_scoped_transcript_lifecycle_request(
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
            access,
        )?;
        let mut affected_items = 0;
        let mut invalidated = false;
        let batch = if let Some(owner_plan) = planned.owner_plan {
            invalidated=owner_plan.mutations.iter().any(|m|matches!(m,StoreMutation::DeleteJson{namespace,..} if namespace==crate::store_internal::compaction::CHECKPOINT));
            affected_items=owner_plan.mutations.iter().filter(|m| matches!(m,StoreMutation::PutJson{namespace,..} if namespace == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)).count();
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
                        withdrawal_operation: None,
                        runtime_budget: &runtime_budget,
                    },
                )?
            {
                match self
                    .commit_subject_soul_mutation_with_runtime_budget(soul_plan, &runtime_budget)
                    .map_err(
                        super::super::subject_soul::SubjectSoulStoreFailure::into_store_error,
                    )? {
                    super::super::subject_soul::SubjectSoulStoreMutationOutcome::Committed {
                        report,
                        ..
                    } => Some(*report),
                    super::super::subject_soul::SubjectSoulStoreMutationOutcome::Replayed {
                        ..
                    } => None,
                }
            } else {
                let intent_bytes =
                    bm_core::compact_runtime::json::to_vec(&(&request, &mutations, &preconditions))
                        .map_err(|error| {
                            Error::config("transcript_lifecycle_plan", error.to_string())
                        })?;
                let intent_digest = format!("sha256:{:x}", Sha256::digest(&intent_bytes));
                let operation_id = format!("transcript-lifecycle-{intent_digest}");
                let identity = match access {
                    Some(source) => MemoryMutationOperationIdentity::for_subjects(
                        operation_id,
                        source.mounted(),
                        source.actor(),
                        MemoryMutationOperationKind::ProceduralLifecycle,
                    )?,
                    None => MemoryMutationOperationIdentity::new(
                        operation_id,
                        &scope.memory_space_id,
                        &scope.subject_id,
                        &request.requested_by,
                        MemoryMutationOperationKind::ProceduralLifecycle,
                    )?,
                };
                let operation = StoreMutationOperationPlan::new(
                    identity,
                    intent_digest,
                    MemoryMutationEffect::Changed,
                    mutations.len(),
                    &request.requested_by,
                    request.requested_at,
                )?;
                let outcome = self.commit_memory_mutation_operation_with_runtime_budget(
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
                match outcome {
                    StoreMutationOperationOutcome::Committed { report, .. } => Some(report),
                    StoreMutationOperationOutcome::Replayed { .. } => None,
                }
            }
        } else {
            None
        };
        let mut report = planned.report;
        drop(_transaction_guard);
        for turn_id in &report.affected_turn_ids {
            report
                .derived_memory_refs
                .extend(self.list_derived_memory_refs(
                    &request.key,
                    mounted_subject_id,
                    Some(turn_id),
                )?);
        }
        Ok((report, affected_items, invalidated, batch))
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
