#![allow(unused_imports)]
use super::*;

impl SessionStore for StorePlatform {
    fn append(&self, chat_id: &str, role: &str, content: &str) -> Result<()> {
        let _transaction_guard = self.lock_transaction("archive_recall_session_append")?;
        if role.trim().is_empty() {
            return Err(Error::config("session_append", "role must not be empty"));
        }
        if content.len() > MAX_SESSION_MESSAGE_LEN {
            return Err(Error::config(
                "session_append",
                format!(
                    "content length {} exceeds {}",
                    content.len(),
                    MAX_SESSION_MESSAGE_LEN
                ),
            ));
        }
        let mut messages = self
            .json_get::<Vec<SessionMessage>>("session", chat_id)?
            .unwrap_or_default();
        let now_secs = current_unix_secs();
        let (speaker_id, speaker_kind) = default_session_speaker_for_role(role);
        let message_id = stable_hash_id(
            "msg",
            &(
                chat_id,
                role,
                content,
                messages.len(),
                now_secs,
                current_unix_nanos(),
            ),
        );
        messages.push(SessionMessage::new(
            message_id,
            role,
            content,
            now_secs,
            now_secs,
            speaker_id,
            speaker_kind,
        ));
        if messages.len() > MAX_SESSION_ENTRIES {
            let remove_count = messages.len() - MAX_SESSION_ENTRIES;
            messages.drain(0..remove_count);
        }
        let value = bm_core::compact_runtime::json::to_value(&messages)
            .map_err(|error| Error::config("archive_recall_session", error.to_string()))?;
        let manifest_key = ArchiveRecallManifest::build(
            1,
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (previous, _) = self.load_typed_recall_index::<ArchiveRecallManifest>(&manifest_key)?;
        let previous_entries = previous
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::json(
            "session",
            chat_id,
            next_entry_revision(
                previous_entries,
                RecallIndexAddressKind::Json,
                "session",
                chat_id,
            ),
            now_secs,
            &value,
        )?;
        let index = self.plan_archive_index_upsert(address)?;
        self.commit_recall_indexed_mutations(
            "archive.session.append",
            self.recall_scope(),
            vec![StoreMutation::PutJson {
                namespace: "session".to_string(),
                key: chat_id.to_string(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "session".to_string(),
                record_key: chat_id.to_string(),
            }],
            vec![index],
        )?;
        Ok(())
    }

    fn append_batch(&self, chat_id: &str, messages: &[SessionMessage]) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let _transaction_guard = self.lock_transaction("archive_recall_session_append_batch")?;
        let mut persisted = self
            .json_get::<Vec<SessionMessage>>("session", chat_id)?
            .unwrap_or_default();
        for message in messages {
            if message.message_id.trim().is_empty() {
                return Err(Error::config(
                    "session_append_batch",
                    "message_id must not be empty",
                ));
            }
            if message.role.trim().is_empty() {
                return Err(Error::config(
                    "session_append_batch",
                    "role must not be empty",
                ));
            }
            if message.content.len() > MAX_SESSION_MESSAGE_LEN {
                return Err(Error::config(
                    "session_append_batch",
                    format!(
                        "content length {} exceeds {}",
                        message.content.len(),
                        MAX_SESSION_MESSAGE_LEN
                    ),
                ));
            }
            persisted.push(message.clone());
        }
        if persisted.len() > MAX_SESSION_ENTRIES {
            let remove_count = persisted.len() - MAX_SESSION_ENTRIES;
            persisted.drain(0..remove_count);
        }
        let value = bm_core::compact_runtime::json::to_value(&persisted)
            .map_err(|error| Error::config("archive_recall_session", error.to_string()))?;
        let manifest_key = ArchiveRecallManifest::build(
            1,
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (previous, _) = self.load_typed_recall_index::<ArchiveRecallManifest>(&manifest_key)?;
        let previous_entries = previous
            .as_ref()
            .map(|index| index.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::json(
            "session",
            chat_id,
            next_entry_revision(
                previous_entries,
                RecallIndexAddressKind::Json,
                "session",
                chat_id,
            ),
            current_unix_secs(),
            &value,
        )?;
        let index = self.plan_archive_index_upsert(address)?;
        self.commit_recall_indexed_mutations(
            "archive.session.append_batch",
            self.recall_scope(),
            vec![StoreMutation::PutJson {
                namespace: "session".to_string(),
                key: chat_id.to_string(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "session".to_string(),
                record_key: chat_id.to_string(),
            }],
            vec![index],
        )?;
        Ok(())
    }

    fn load_recent(&self, chat_id: &str, n: usize) -> Result<Vec<SessionMessage>> {
        let messages = self
            .json_get::<Vec<SessionMessage>>("session", chat_id)?
            .unwrap_or_default();
        Ok(tail(messages, n))
    }

    fn message_count(&self, chat_id: &str) -> Result<usize> {
        Ok(self
            .json_get::<Vec<SessionMessage>>("session", chat_id)?
            .map(|messages| messages.len())
            .unwrap_or(0))
    }

    fn clear(&self, chat_id: &str) -> Result<()> {
        let _transaction_guard = self.lock_transaction("archive_recall_session_clear")?;
        if self.engine.get_json_value("session", chat_id)?.is_none() {
            return Ok(());
        }
        let index =
            self.plan_archive_index_remove(RecallIndexAddressKind::Json, "session", chat_id)?;
        self.commit_recall_indexed_mutations(
            "archive.session.clear",
            self.recall_scope(),
            vec![StoreMutation::DeleteJson {
                namespace: "session".to_string(),
                key: chat_id.to_string(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: "session".to_string(),
                record_key: chat_id.to_string(),
            }],
            vec![index],
        )?;
        Ok(())
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        self.engine.list_json_keys("session")
    }
}

impl StorePlatform {
    pub(super) fn load_catalog_head_exact(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<Option<ConversationCatalogHead>> {
        let (_, root, _, pages) = self.load_catalog_pages(
            &key.memory_space_id,
            mounted_subject_id,
            Some(&key.channel_id),
        )?;
        if root.is_none() {
            return Ok(None);
        }
        Ok(pages
            .into_iter()
            .flat_map(|(_, page, _)| page.heads)
            .find(|head| head.key == *key))
    }

    pub(super) fn load_query_keyring(
        &self,
        memory_space_id: &str,
    ) -> Result<TranscriptQueryKeyringV1> {
        let key = keyring_key(memory_space_id);
        let value = self
            .engine
            .get_json_value(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &key)?
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_query_cursor",
                    "query keyring is missing",
                )
            })?;
        let keyring = bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(value)
            .map_err(|error| {
                Error::config("conversation_transcript_query_cursor", error.to_string())
            })?;
        keyring.validate_for_memory_space(memory_space_id)?;
        Ok(keyring)
    }

    pub(super) fn fresh_query_keyring(
        memory_space_id: &str,
        now: u64,
    ) -> Result<TranscriptQueryKeyringV1> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|error| {
            Error::config(
                "conversation_transcript_query_cursor_entropy",
                error.to_string(),
            )
        })?;
        let digest = secret
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Ok(TranscriptQueryKeyringV1 {
            schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
            memory_space_id: memory_space_id.to_string(),
            incarnation: format!(
                "sha256:{:x}",
                Sha256::digest(format!("incarnation:{digest}").as_bytes())
            ),
            current: crate::store_internal::transcript_query::TranscriptQuerySigningKeyV1 {
                key_id: format!(
                    "sha256:{:x}",
                    Sha256::digest(format!("key-id:{digest}").as_bytes())
                ),
                key_hex: digest,
                created_at: now,
                expires_at: now.saturating_add(7_776_000),
            },
            previous: None,
        })
    }

    pub(super) fn plan_query_keyring(
        &self,
        memory_space_id: &str,
    ) -> Result<Option<RecallIndexMutationPlan>> {
        let key = keyring_key(memory_space_id);
        let before = self
            .engine
            .get_json_value(TRANSCRIPT_QUERY_KEYRING_NAMESPACE, &key)?;
        let now = current_unix_secs();
        let previous = before
            .as_ref()
            .map(|value| {
                bm_core::compact_runtime::json::from_value::<TranscriptQueryKeyringV1>(
                    value.clone(),
                )
            })
            .transpose()
            .map_err(|error| {
                Error::config("conversation_transcript_query_cursor", error.to_string())
            })?;
        if let Some(existing) = previous.as_ref() {
            existing.validate_for_memory_space(memory_space_id)?;
            if existing.current.expires_at > now.saturating_add(604_800) {
                if existing
                    .previous
                    .as_ref()
                    .is_some_and(|key| key.expires_at <= now)
                {
                    let mut pruned = existing.clone();
                    pruned.previous = None;
                    return Ok(Some((
                        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
                        key,
                        bm_core::compact_runtime::json::to_value(pruned).map_err(|error| {
                            Error::config("conversation_transcript_query_cursor", error.to_string())
                        })?,
                        before,
                    )));
                }
                return Ok(None);
            }
        }
        let mut keyring = Self::fresh_query_keyring(memory_space_id, now)?;
        if let Some(previous) = previous {
            keyring.incarnation = previous.incarnation;
            keyring.previous = Some(previous.current).filter(|key| key.expires_at > now);
        }
        Ok(Some((
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
            key,
            bm_core::compact_runtime::json::to_value(keyring).map_err(|error| {
                Error::config("conversation_transcript_query_cursor", error.to_string())
            })?,
            before,
        )))
    }

    pub(super) fn ensure_query_keyring(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: Option<&str>,
    ) -> Result<TranscriptQueryKeyringV1> {
        let _transaction_guard = self.lock_transaction("conversation_transcript_query_keyring")?;
        if let Some(plan) = self.plan_query_keyring(memory_space_id)? {
            let mut scope = self.recall_scope();
            scope.memory_space_id = memory_space_id.to_string();
            scope.subject_id = mounted_subject_id.to_string();
            if let Some(channel_id) = channel_id {
                scope.channel = channel_id.to_string();
            }
            self.commit_recall_indexed_mutations(
                "conversation.transcript.query_keyring.rotate",
                scope,
                Vec::new(),
                vec![plan],
            )?;
        }
        self.load_query_keyring(memory_space_id)
    }

    pub(super) fn validate_transcript_query_record_closure(
        &self,
        record: &TranscriptTurnRecord,
        owner_head: &ConversationRecallManifest,
    ) -> Result<()> {
        let catalog_head = self
            .load_catalog_head_exact(&record.key, &record.subject)?
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_query_repair_required",
                    "transcript owner is missing its catalog head",
                )
            })?;
        if catalog_head.revision != owner_head.revision
            || catalog_head.head_digest != owner_head.head_digest
            || catalog_head.content_generation != owner_head.revision
            || catalog_head.index_generation != owner_head.revision
        {
            return Err(Error::config(
                "conversation_transcript_query_repair_required",
                "transcript catalog head identity differs from its owner head",
            ));
        }
        self.load_query_keyring(&record.key.memory_space_id)?;
        for (locator, content, message_sequence) in message_locators(record) {
            let manifest_key = search_message_manifest_key(&locator);
            let manifest_value = self
                .engine
                .get_json_value(TRANSCRIPT_SEARCH_MESSAGE_MANIFEST_NAMESPACE, &manifest_key)?
                .ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_query_repair_required",
                        "transcript message is missing its search manifest",
                    )
                })?;
            let manifest = bm_core::compact_runtime::json::from_value::<
                TranscriptMessageSearchManifestV1,
            >(manifest_value)
            .map_err(|error| {
                Error::config(
                    "conversation_transcript_query_repair_required",
                    error.to_string(),
                )
            })?;
            let expected_terms = TranscriptSearchNormalizerV1::index_terms(
                content,
                MAX_TRANSCRIPT_INDEX_TERMS_PER_MESSAGE,
            )?
            .iter()
            .map(|term| term_digest(term))
            .collect::<Vec<_>>();
            if manifest.locator != locator
                || manifest.term_set_digest != term_set_digest(&expected_terms)
            {
                return Err(Error::config(
                    "conversation_transcript_query_repair_required",
                    "transcript message search manifest differs from canonical content",
                ));
            }
            let day = locator.observed_at / 86_400;
            let time_root_key = time_root_key(&record.key, &record.subject, day);
            let time_root = self
                .engine
                .get_json_value(TRANSCRIPT_TIME_ROOT_NAMESPACE, &time_root_key)?
                .map(bm_core::compact_runtime::json::from_value::<TranscriptTimePostingRootV1>)
                .transpose()
                .map_err(|error| {
                    Error::config(
                        "conversation_transcript_query_repair_required",
                        error.to_string(),
                    )
                })?
                .ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_query_repair_required",
                        "transcript message is missing its time root",
                    )
                })?;
            let mut time_bound = false;
            for page_id in 0..time_root.page_count {
                let page_key = time_posting_key(&record.key, &record.subject, day, page_id);
                let page = self
                    .engine
                    .get_json_value(TRANSCRIPT_TIME_POSTING_NAMESPACE, &page_key)?
                    .map(bm_core::compact_runtime::json::from_value::<TranscriptTimePostingPageV1>)
                    .transpose()
                    .map_err(|error| {
                        Error::config(
                            "conversation_transcript_query_repair_required",
                            error.to_string(),
                        )
                    })?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_query_repair_required",
                            "time root references a missing page",
                        )
                    })?;
                time_bound |= page.locators.iter().any(|entry| {
                    entry.locator == locator && entry.message_sequence == message_sequence
                });
            }
            if !time_bound {
                return Err(Error::config(
                    "conversation_transcript_query_repair_required",
                    "transcript message is absent from its time posting",
                ));
            }
            for digest in &expected_terms {
                let root_key =
                    search_root_key(&record.key.memory_space_id, &record.subject, digest);
                let root = self
                    .engine
                    .get_json_value(TRANSCRIPT_SEARCH_ROOT_NAMESPACE, &root_key)?
                    .map(
                        bm_core::compact_runtime::json::from_value::<TranscriptSearchPostingRootV1>,
                    )
                    .transpose()
                    .map_err(|error| {
                        Error::config(
                            "conversation_transcript_query_repair_required",
                            error.to_string(),
                        )
                    })?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_query_repair_required",
                            "transcript message search term root is missing",
                        )
                    })?;
                let mut search_bound = false;
                for page_id in 0..root.page_count {
                    let page_key = search_posting_key(
                        &record.key.memory_space_id,
                        &record.subject,
                        digest,
                        page_id,
                    );
                    let page = self
                        .engine
                        .get_json_value(TRANSCRIPT_SEARCH_POSTING_NAMESPACE, &page_key)?
                        .map(
                            bm_core::compact_runtime::json::from_value::<
                                TranscriptSearchPostingPageV1,
                            >,
                        )
                        .transpose()
                        .map_err(|error| {
                            Error::config(
                                "conversation_transcript_query_repair_required",
                                error.to_string(),
                            )
                        })?
                        .ok_or_else(|| {
                            Error::config(
                                "conversation_transcript_query_repair_required",
                                "search root references a missing page",
                            )
                        })?;
                    search_bound |= page.locators.iter().any(|entry| {
                        entry.locator == locator && entry.message_sequence == message_sequence
                    });
                }
                if !search_bound {
                    return Err(Error::config(
                        "conversation_transcript_query_repair_required",
                        "transcript message is absent from its search posting",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn transcript_catalog_head_after_append(
        previous: Option<&ConversationCatalogHead>,
        manifest: &ConversationRecallManifest,
        record: &TranscriptTurnRecord,
    ) -> Result<ConversationCatalogHead> {
        if let Some(previous) = previous {
            if previous.revision.saturating_add(1) != manifest.revision
                || previous.head_digest == manifest.head_digest
                || previous.key != record.key
                || previous.mounted_subject_id != record.subject
            {
                return Err(Error::config(
                    "conversation_transcript_catalog_index",
                    "catalog head is not the exact predecessor of the transcript head",
                ));
            }
        }
        let mut lifecycle = previous.map(|head| head.lifecycle).unwrap_or_default();
        let stats = match record.lifecycle_state {
            TranscriptLifecycleState::Active => &mut lifecycle.active,
            TranscriptLifecycleState::Archived => &mut lifecycle.archived,
            TranscriptLifecycleState::Masked => &mut lifecycle.masked,
            TranscriptLifecycleState::RawDeleted => &mut lifecycle.raw_deleted,
        };
        let messages = record
            .input_messages
            .iter()
            .chain(record.assistant_messages.iter().map(|item| &item.message))
            .collect::<Vec<_>>();
        stats.turn_count = stats.turn_count.saturating_add(1);
        stats.message_count = stats
            .message_count
            .saturating_add(u64::try_from(messages.len()).unwrap_or(u64::MAX));
        for message in messages {
            stats.first_observed_at = Some(
                stats
                    .first_observed_at
                    .map(|value| value.min(message.observed_at))
                    .unwrap_or(message.observed_at),
            );
            stats.last_observed_at = Some(
                stats
                    .last_observed_at
                    .map(|value| value.max(message.observed_at))
                    .unwrap_or(message.observed_at),
            );
        }
        let head = ConversationCatalogHead {
            key: record.key.clone(),
            mounted_subject_id: record.subject.clone(),
            revision: manifest.revision,
            head_digest: manifest.head_digest.clone(),
            turn_count: manifest.turn_count,
            message_count: previous
                .map(|head| head.message_count)
                .unwrap_or(0)
                .saturating_add(
                    u64::try_from(record.input_messages.len() + record.assistant_messages.len())
                        .unwrap_or(u64::MAX),
                ),
            lifecycle,
            first_sequence: previous
                .and_then(|head| head.first_sequence)
                .or(Some(record.sequence)),
            last_sequence: Some(record.sequence),
            // Append extends the immutable transcript tail but does not invalidate a
            // cursor whose authenticated snapshot upper bound precedes the append.
            // Lifecycle/repair rebuilds intentionally advance both generations.
            content_generation: previous.map(|head| head.content_generation).unwrap_or(1),
            index_generation: previous.map(|head| head.index_generation).unwrap_or(1),
            updated_at: record.updated_at,
        };
        head.validate()?;
        Ok(head)
    }

    pub(super) fn transcript_catalog_head_from_records(
        manifest: &ConversationRecallManifest,
        records: &[TranscriptTurnRecord],
    ) -> Result<ConversationCatalogHead> {
        if records.len() != usize::try_from(manifest.turn_count).unwrap_or(usize::MAX) {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "head and transcript page closure differ",
            ));
        }
        let mut message_count = 0u64;
        let mut lifecycle = TranscriptLifecycleAggregate::default();
        for record in records {
            let count =
                u64::try_from(record.input_messages.len() + record.assistant_messages.len())
                    .unwrap_or(u64::MAX);
            message_count = message_count.saturating_add(count);
            let stats = match record.lifecycle_state {
                TranscriptLifecycleState::Active => &mut lifecycle.active,
                TranscriptLifecycleState::Archived => &mut lifecycle.archived,
                TranscriptLifecycleState::Masked => &mut lifecycle.masked,
                TranscriptLifecycleState::RawDeleted => &mut lifecycle.raw_deleted,
            };
            stats.turn_count = stats.turn_count.saturating_add(1);
            stats.message_count = stats.message_count.saturating_add(count);
            for message in record
                .input_messages
                .iter()
                .chain(record.assistant_messages.iter().map(|item| &item.message))
            {
                stats.first_observed_at = Some(
                    stats
                        .first_observed_at
                        .map(|value| value.min(message.observed_at))
                        .unwrap_or(message.observed_at),
                );
                stats.last_observed_at = Some(
                    stats
                        .last_observed_at
                        .map(|value| value.max(message.observed_at))
                        .unwrap_or(message.observed_at),
                );
            }
        }
        let head = ConversationCatalogHead {
            key: ConversationKey::new(
                manifest.memory_space_id.clone(),
                manifest.channel_id.clone(),
                manifest.conversation_id.clone(),
            )?,
            mounted_subject_id: manifest.mounted_subject_id.clone(),
            revision: manifest.revision,
            head_digest: manifest.head_digest.clone(),
            turn_count: manifest.turn_count,
            message_count,
            lifecycle,
            first_sequence: records.first().map(|record| record.sequence),
            last_sequence: records.last().map(|record| record.sequence),
            content_generation: manifest.revision,
            index_generation: manifest.revision,
            updated_at: records
                .iter()
                .map(|record| record.updated_at)
                .max()
                .unwrap_or(1),
        };
        head.validate()?;
        Ok(head)
    }

    pub(super) fn load_catalog_pages(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: Option<&str>,
    ) -> Result<TranscriptCatalogLoad> {
        let root_key = catalog_root_key(memory_space_id, mounted_subject_id, channel_id);
        let root_before = self
            .engine
            .get_json_value(TRANSCRIPT_CATALOG_ROOT_NAMESPACE, &root_key)?;
        let root = root_before
            .clone()
            .map(bm_core::compact_runtime::json::from_value::<TranscriptCatalogRootV1>)
            .transpose()
            .map_err(|error| {
                Error::config("conversation_transcript_catalog_index", error.to_string())
            })?;
        let mut pages = Vec::new();
        if let Some(root) = root.as_ref() {
            for page_id in 0..root.page_count {
                let key =
                    catalog_page_key(memory_space_id, mounted_subject_id, channel_id, page_id);
                let value = self
                    .engine
                    .get_json_value(TRANSCRIPT_CATALOG_PAGE_NAMESPACE, &key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_catalog_index",
                            "catalog root references a missing page",
                        )
                    })?;
                let page = bm_core::compact_runtime::json::from_value::<TranscriptCatalogPageV1>(
                    value.clone(),
                )
                .map_err(|error| {
                    Error::config("conversation_transcript_catalog_index", error.to_string())
                })?;
                page.validate()?;
                if page.page_id != page_id {
                    return Err(Error::config(
                        "conversation_transcript_catalog_index",
                        "catalog page ordinal differs from root",
                    ));
                }
                pages.push((key, page, value));
            }
        }
        Ok((root_key, root, root_before, pages))
    }

    pub(super) fn plan_catalog_page_upsert(
        &self,
        head: &ConversationCatalogHead,
        channel_id: Option<&str>,
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        self.plan_catalog_page_upsert_many(std::slice::from_ref(head), channel_id)
    }

    #[inline(never)]
    pub(super) fn plan_catalog_page_upsert_many(
        &self,
        new_heads: &[ConversationCatalogHead],
        channel_id: Option<&str>,
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        let head = new_heads.first().ok_or_else(|| {
            Error::config(
                "conversation_transcript_catalog_index",
                "no heads to update",
            )
        })?;
        if new_heads.iter().any(|item| {
            item.key.memory_space_id != head.key.memory_space_id
                || item.mounted_subject_id != head.mounted_subject_id
                || channel_id.is_some_and(|channel| item.key.channel_id != channel)
        }) {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "batched heads span different catalog scopes",
            ));
        }
        let (root_key, previous_root, root_before, previous_pages) = self.load_catalog_pages(
            &head.key.memory_space_id,
            &head.mounted_subject_id,
            channel_id,
        )?;
        let mut heads = previous_pages
            .iter()
            .flat_map(|(_, page, _)| page.heads.clone())
            .collect::<Vec<_>>();
        heads.retain(|candidate| !new_heads.iter().any(|head| candidate.key == head.key));
        heads.extend(new_heads.iter().cloned());
        heads.compact_sort_by(|left, right| {
            (right.updated_at, &right.key.conversation_id)
                .cmp(&(left.updated_at, &left.key.conversation_id))
        });
        let revision = previous_root
            .as_ref()
            .map(|root| root.revision.saturating_add(1))
            .unwrap_or(1);
        let page_count =
            u64::try_from(heads.len().div_ceil(TRANSCRIPT_QUERY_PAGE_CAPACITY)).unwrap_or(u64::MAX);
        let root = TranscriptCatalogRootV1 {
            schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
            memory_space_id: head.key.memory_space_id.clone(),
            mounted_subject_id: head.mounted_subject_id.clone(),
            channel_id: channel_id.map(str::to_string),
            revision,
            page_count,
            entry_count: u64::try_from(heads.len()).unwrap_or(u64::MAX),
        };
        let mut plans = vec![(
            TRANSCRIPT_CATALOG_ROOT_NAMESPACE,
            root_key,
            bm_core::compact_runtime::json::to_value(root).map_err(|error| {
                Error::config("conversation_transcript_catalog_index", error.to_string())
            })?,
            root_before,
        )];
        for (page_id, chunk) in heads.chunks(TRANSCRIPT_QUERY_PAGE_CAPACITY).enumerate() {
            let page_id = u64::try_from(page_id).unwrap_or(u64::MAX);
            let page = TranscriptCatalogPageV1 {
                schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                memory_space_id: head.key.memory_space_id.clone(),
                mounted_subject_id: head.mounted_subject_id.clone(),
                channel_id: channel_id.map(str::to_string),
                page_id,
                revision,
                heads: chunk.to_vec(),
            };
            page.validate()?;
            let key = catalog_page_key(
                &head.key.memory_space_id,
                &head.mounted_subject_id,
                channel_id,
                page_id,
            );
            let before = previous_pages
                .iter()
                .find(|(candidate, _, _)| candidate == &key)
                .map(|(_, _, value)| value.clone());
            plans.push((
                TRANSCRIPT_CATALOG_PAGE_NAMESPACE,
                key,
                bm_core::compact_runtime::json::to_value(page).map_err(|error| {
                    Error::config("conversation_transcript_catalog_index", error.to_string())
                })?,
                before,
            ));
        }
        Ok(plans)
    }

    #[inline(never)]
    pub(super) fn plan_transcript_query_indexes(
        &self,
        record: &TranscriptTurnRecord,
        head: &ConversationCatalogHead,
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        let mut plans = self.plan_catalog_page_upsert(head, None)?;
        plans.extend(self.plan_catalog_page_upsert(head, Some(&record.key.channel_id))?);
        if let Some(keyring) = self.plan_query_keyring(&record.key.memory_space_id)? {
            plans.push(keyring);
        }
        let mut by_day = BTreeMap::<u64, Vec<TranscriptPostingLocatorV1>>::new();
        for (locator, _content, message_sequence) in message_locators(record) {
            let posting_locator = TranscriptPostingLocatorV1 {
                locator: locator.clone(),
                message_sequence,
                lifecycle_state: record.lifecycle_state,
                redaction_state: record.redaction_state,
            };
            let utc_day = locator.observed_at / 86_400;
            by_day.entry(utc_day).or_default().push(posting_locator);
        }
        for (utc_day, additions) in by_day {
            plans.extend(self.plan_time_posting_upsert(record, utc_day, additions)?);
        }
        self.append_transcript_search_index_plans(record, &mut plans)?;
        Ok(plans)
    }

    pub(super) fn plan_time_posting_upsert(
        &self,
        record: &TranscriptTurnRecord,
        utc_day: u64,
        additions: Vec<TranscriptPostingLocatorV1>,
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        let root_key = time_root_key(&record.key, &record.subject, utc_day);
        let root_before = self
            .engine
            .get_json_value(TRANSCRIPT_TIME_ROOT_NAMESPACE, &root_key)?;
        let previous_root = root_before
            .clone()
            .map(bm_core::compact_runtime::json::from_value::<TranscriptTimePostingRootV1>)
            .transpose()
            .map_err(|error| {
                Error::config("conversation_transcript_time_index", error.to_string())
            })?;
        if let Some(root) = previous_root.as_ref() {
            root.validate()?;
            let last_page_id = root.page_count.saturating_sub(1);
            let last_key = time_posting_key(&record.key, &record.subject, utc_day, last_page_id);
            let last_before = self
                .engine
                .get_json_value(TRANSCRIPT_TIME_POSTING_NAMESPACE, &last_key)?
                .ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_time_index",
                        "time root references a missing tail page",
                    )
                })?;
            let last_page =
                bm_core::compact_runtime::json::from_value::<TranscriptTimePostingPageV1>(
                    last_before.clone(),
                )
                .map_err(|error| {
                    Error::config("conversation_transcript_time_index", error.to_string())
                })?;
            last_page.validate_for_root(root)?;
            let order = |entry: &TranscriptPostingLocatorV1| {
                (
                    entry.locator.observed_at,
                    entry.locator.turn_sequence,
                    entry.message_sequence,
                    entry.locator.message_id.clone(),
                )
            };
            let mut additions = additions.clone();
            additions.compact_sort_by_key(&order);
            if last_page.locators.last().is_some_and(|last| {
                additions
                    .first()
                    .is_some_and(|first| order(first) > order(last))
            }) {
                let revision = root.revision.saturating_add(1);
                let mut tail = last_page.locators.clone();
                tail.extend(additions);
                let added_pages = tail.len().div_ceil(TRANSCRIPT_QUERY_PAGE_CAPACITY);
                let page_count =
                    last_page_id.saturating_add(u64::try_from(added_pages).unwrap_or(u64::MAX));
                let next_root = TranscriptTimePostingRootV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    key: record.key.clone(),
                    mounted_subject_id: record.subject.clone(),
                    utc_day,
                    revision,
                    page_count,
                    entry_count: root.entry_count.saturating_add(
                        u64::try_from(tail.len() - last_page.locators.len()).unwrap_or(u64::MAX),
                    ),
                };
                let mut plans = vec![(
                    TRANSCRIPT_TIME_ROOT_NAMESPACE,
                    root_key,
                    bm_core::compact_runtime::json::to_value(next_root).map_err(|error| {
                        Error::config("conversation_transcript_time_index", error.to_string())
                    })?,
                    root_before,
                )];
                for (offset, chunk) in tail.chunks(TRANSCRIPT_QUERY_PAGE_CAPACITY).enumerate() {
                    let page_id =
                        last_page_id.saturating_add(u64::try_from(offset).unwrap_or(u64::MAX));
                    let key = time_posting_key(&record.key, &record.subject, utc_day, page_id);
                    plans.push((
                        TRANSCRIPT_TIME_POSTING_NAMESPACE,
                        key,
                        bm_core::compact_runtime::json::to_value(TranscriptTimePostingPageV1 {
                            schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                            key: record.key.clone(),
                            mounted_subject_id: record.subject.clone(),
                            utc_day,
                            page_id,
                            revision: if page_id == last_page_id {
                                last_page.revision.saturating_add(1)
                            } else {
                                1
                            },
                            locators: chunk.to_vec(),
                        })
                        .map_err(|error| {
                            Error::config("conversation_transcript_time_index", error.to_string())
                        })?,
                        (page_id == last_page_id).then(|| last_before.clone()),
                    ));
                }
                return Ok(plans);
            }
        }
        let mut previous_pages = Vec::new();
        let mut locators = Vec::new();
        for page_id in 0..previous_root
            .as_ref()
            .map(|root| root.page_count)
            .unwrap_or(0)
        {
            let key = time_posting_key(&record.key, &record.subject, utc_day, page_id);
            let value = self
                .engine
                .get_json_value(TRANSCRIPT_TIME_POSTING_NAMESPACE, &key)?
                .ok_or_else(|| {
                    Error::config(
                        "conversation_transcript_time_index",
                        "time root references a missing page",
                    )
                })?;
            let page = bm_core::compact_runtime::json::from_value::<TranscriptTimePostingPageV1>(
                value.clone(),
            )
            .map_err(|error| {
                Error::config("conversation_transcript_time_index", error.to_string())
            })?;
            locators.extend(page.locators);
            previous_pages.push((key, value));
        }
        for addition in additions {
            locators.retain(|candidate| candidate.locator != addition.locator);
            locators.push(addition);
        }
        locators.compact_sort_by_key(|candidate| {
            (
                candidate.locator.observed_at,
                candidate.locator.turn_sequence,
                candidate.message_sequence,
                candidate.locator.message_id.clone(),
            )
        });
        let revision = previous_root
            .as_ref()
            .map(|root| root.revision.saturating_add(1))
            .unwrap_or(1);
        let page_count = u64::try_from(locators.len().div_ceil(TRANSCRIPT_QUERY_PAGE_CAPACITY))
            .unwrap_or(u64::MAX);
        let mut plans = vec![(
            TRANSCRIPT_TIME_ROOT_NAMESPACE,
            root_key,
            bm_core::compact_runtime::json::to_value(TranscriptTimePostingRootV1 {
                schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                key: record.key.clone(),
                mounted_subject_id: record.subject.clone(),
                utc_day,
                revision,
                page_count,
                entry_count: u64::try_from(locators.len()).unwrap_or(u64::MAX),
            })
            .map_err(|error| {
                Error::config("conversation_transcript_time_index", error.to_string())
            })?,
            root_before,
        )];
        for (page_id, chunk) in locators.chunks(TRANSCRIPT_QUERY_PAGE_CAPACITY).enumerate() {
            let page_id = u64::try_from(page_id).unwrap_or(u64::MAX);
            let key = time_posting_key(&record.key, &record.subject, utc_day, page_id);
            plans.push((
                TRANSCRIPT_TIME_POSTING_NAMESPACE,
                key.clone(),
                bm_core::compact_runtime::json::to_value(TranscriptTimePostingPageV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    key: record.key.clone(),
                    mounted_subject_id: record.subject.clone(),
                    utc_day,
                    page_id,
                    revision,
                    locators: chunk.to_vec(),
                })
                .map_err(|error| {
                    Error::config("conversation_transcript_time_index", error.to_string())
                })?,
                previous_pages
                    .iter()
                    .find(|(candidate, _)| candidate == &key)
                    .map(|(_, value)| value.clone()),
            ));
        }
        Ok(plans)
    }

    #[inline(never)]
    pub(super) fn plan_transcript_query_lifecycle_indexes(
        &self,
        changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        head: &ConversationCatalogHead,
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        self.plan_transcript_query_lifecycle_indexes_many(changed, std::slice::from_ref(head))
    }

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn plan_multi_transcript_query_lifecycle_indexes(
        &self,
        changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        heads: &[ConversationCatalogHead],
    ) -> Result<crate::runtime::MemoryStoreMutationPlan> {
        let indexes = self.plan_transcript_query_lifecycle_indexes_many(changed, heads)?;
        let mut plan = crate::runtime::MemoryStoreMutationPlan::default();
        for (namespace, key, value, before) in indexes {
            plan.preconditions.push(match before {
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
            plan.mutations.push(StoreMutation::PutJson {
                namespace: namespace.to_string(),
                key: key.clone(),
                value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: namespace.to_string(),
                record_key: key,
            });
        }
        Ok(plan)
    }

    pub(super) fn plan_transcript_query_lifecycle_indexes_many(
        &self,
        changed: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        heads: &[ConversationCatalogHead],
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        let first = heads.first().ok_or_else(|| {
            Error::config(
                "conversation_transcript_catalog_index",
                "no lifecycle heads",
            )
        })?;
        if heads.iter().any(|head| {
            head.key.memory_space_id != first.key.memory_space_id
                || head.mounted_subject_id != first.mounted_subject_id
        }) {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "lifecycle heads span different subject scopes",
            ));
        }
        let head_keys = heads
            .iter()
            .map(|head| {
                (
                    head.key.memory_space_id.as_str(),
                    head.key.channel_id.as_str(),
                    head.key.conversation_id.as_str(),
                )
            })
            .collect_btree_set();
        if head_keys.len() != heads.len()
            || changed.iter().any(|(before, after)| {
                before.key != after.key
                    || before.subject != after.subject
                    || before.subject != first.mounted_subject_id
                    || !head_keys.contains(&(
                        before.key.memory_space_id.as_str(),
                        before.key.channel_id.as_str(),
                        before.key.conversation_id.as_str(),
                    ))
            })
        {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "lifecycle turns do not match the batched heads",
            ));
        }
        let mut plans = self.plan_catalog_page_upsert_many(heads, None)?;
        let mut by_channel = BTreeMap::<String, Vec<ConversationCatalogHead>>::new();
        for head in heads {
            by_channel
                .entry(head.key.channel_id.clone())
                .or_default()
                .push(head.clone());
        }
        for (channel, heads) in by_channel {
            plans.extend(self.plan_catalog_page_upsert_many(&heads, Some(&channel))?);
        }
        let mut by_day = BTreeMap::<
            (String, String, String, u64),
            (TranscriptTurnRecord, Vec<TranscriptPostingLocatorV1>),
        >::new();
        for (before_record, after_record) in changed {
            for (locator, _content, message_sequence) in message_locators(before_record) {
                let replacement = TranscriptPostingLocatorV1 {
                    locator: locator.clone(),
                    message_sequence,
                    lifecycle_state: after_record.lifecycle_state,
                    redaction_state: after_record.redaction_state,
                };
                let utc_day = locator.observed_at / 86_400;
                by_day
                    .entry((
                        before_record.key.memory_space_id.clone(),
                        before_record.key.channel_id.clone(),
                        before_record.key.conversation_id.clone(),
                        utc_day,
                    ))
                    .or_insert_with(|| (before_record.clone(), Vec::new()))
                    .1
                    .push(replacement);
            }
        }
        for ((_, _, _, utc_day), (record, additions)) in by_day {
            plans.extend(self.plan_time_posting_upsert(&record, utc_day, additions)?);
        }
        self.append_transcript_lifecycle_search_index_plans(changed, &mut plans)?;
        Ok(plans)
    }

    pub(super) fn load_visible_timeline_backward(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        end_sequence: u64,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        if end_sequence == 0 || limit == 0 {
            return Ok(Vec::new());
        }
        let mut page_id =
            Self::conversation_page_for_sequence(end_sequence.min(manifest.last_sequence))?;
        let mut output = Vec::new();
        loop {
            let mut page = self.load_validated_conversation_page_records(
                key,
                mounted_subject_id,
                manifest,
                page_id,
            )?;
            page.reverse();
            for record in page {
                if record.sequence <= end_sequence && record.is_searchable_for_presentation() {
                    output.push(record);
                    if output.len() == limit {
                        output.reverse();
                        return Ok(output);
                    }
                }
            }
            if page_id == 0 {
                break;
            }
            page_id -= 1;
        }
        output.reverse();
        Ok(output)
    }

    pub(super) fn load_visible_timeline_forward(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        start_sequence: u64,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        if start_sequence == 0 || start_sequence > manifest.last_sequence || limit == 0 {
            return Ok(Vec::new());
        }
        let first_page = Self::conversation_page_for_sequence(start_sequence)?;
        let mut output = Vec::new();
        for page_id in first_page..manifest.page_count {
            for record in self.load_validated_conversation_page_records(
                key,
                mounted_subject_id,
                manifest,
                page_id,
            )? {
                if record.sequence >= start_sequence && record.is_searchable_for_presentation() {
                    output.push(record);
                    if output.len() == limit {
                        return Ok(output);
                    }
                }
            }
        }
        Ok(output)
    }

    pub(super) fn has_visible_timeline_before(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        sequence: u64,
    ) -> Result<bool> {
        if sequence <= 1 {
            return Ok(false);
        }
        self.load_visible_timeline_backward(
            key,
            mounted_subject_id,
            manifest,
            sequence.saturating_sub(1),
            1,
        )
        .map(|turns| !turns.is_empty())
    }

    pub(super) fn has_visible_timeline_after_until(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        sequence: u64,
        snapshot_upper_bound: u64,
    ) -> Result<bool> {
        if sequence >= snapshot_upper_bound {
            return Ok(false);
        }
        let first_page = Self::conversation_page_for_sequence(sequence.saturating_add(1))?;
        let last_page = Self::conversation_page_for_sequence(snapshot_upper_bound)?;
        for page_id in first_page..=last_page.min(manifest.page_count.saturating_sub(1)) {
            if self
                .load_validated_conversation_page_records(
                    key,
                    mounted_subject_id,
                    manifest,
                    page_id,
                )?
                .into_iter()
                .any(|record| {
                    record.sequence > sequence
                        && record.sequence <= snapshot_upper_bound
                        && record.is_searchable_for_presentation()
                })
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn first_visible_sequence_in_range(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        range: &TranscriptUtcRange,
    ) -> Result<Option<u64>> {
        let mut first = None::<u64>;
        for day in range.start_inclusive / 86_400..=range.end_exclusive.saturating_sub(1) / 86_400 {
            let root_key = time_root_key(key, mounted_subject_id, day);
            let Some(root_value) = self
                .engine
                .get_json_value(TRANSCRIPT_TIME_ROOT_NAMESPACE, &root_key)?
            else {
                continue;
            };
            let root = bm_core::compact_runtime::json::from_value::<TranscriptTimePostingRootV1>(
                root_value,
            )
            .map_err(|error| {
                Error::config("conversation_transcript_time_index", error.to_string())
            })?;
            for page_id in 0..root.page_count {
                let page_key = time_posting_key(key, mounted_subject_id, day, page_id);
                let value = self
                    .engine
                    .get_json_value(TRANSCRIPT_TIME_POSTING_NAMESPACE, &page_key)?
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_time_index",
                            "time root references a missing page",
                        )
                    })?;
                let page =
                    bm_core::compact_runtime::json::from_value::<TranscriptTimePostingPageV1>(
                        value,
                    )
                    .map_err(|error| {
                        Error::config("conversation_transcript_time_index", error.to_string())
                    })?;
                for locator in page.locators.into_iter().filter(|locator| {
                    locator.visible(true) && range.contains(locator.locator.observed_at)
                }) {
                    first = Some(
                        first
                            .map(|value| value.min(locator.locator.turn_sequence))
                            .unwrap_or(locator.locator.turn_sequence),
                    );
                }
            }
        }
        Ok(first)
    }
}

impl StorePlatform {
    #[inline(never)]
    pub(super) fn append_transcript_intake_atomic(
        &self,
        intent: &TranscriptAppendIntent,
        canonical: Option<&CanonicalTurnAppendIntent>,
        intake_authority: Option<&crate::learning::ProceduralIntakeAuthorization>,
        perception_episodes: &[crate::store_internal::perception::PerceptionTurnEpisodeIntakeV1],
    ) -> Result<TranscriptCommitReport> {
        intent.validate()?;
        if let Some(canonical) = canonical {
            canonical.validate()?;
        }
        let record = &intent.record;
        if !perception_episodes.is_empty() && canonical.is_none() {
            return Err(Error::invalid_input(
                "perception_turn_intake",
                "visual source intake requires the canonical turn transaction",
            ));
        }
        let _transaction_guard = self.lock_transaction("conversation_recall_manifest_append")?;
        let key = transcript_turn_storage_key(&record.key, &record.subject, &record.turn_id);
        let (_, head, head_before) =
            self.load_conversation_recall_manifest(&record.key, &record.subject)?;
        if let Some(head) = head.as_ref() {
            self.validate_conversation_manifest_subject(head, &record.subject)?;
        }
        let before_count = head
            .as_ref()
            .map(|head| usize::try_from(head.turn_count).unwrap_or(usize::MAX))
            .unwrap_or(0);
        if let Some(value) = self
            .engine
            .get_json_value("conversation_transcript", &key)?
        {
            let existing =
                bm_core::compact_runtime::json::from_value::<TranscriptTurnRecord>(value.clone())
                    .map_err(|error| {
                    Error::config("conversation_transcript_page", error.to_string())
                })?;
            let head = head.as_ref().ok_or_else(|| {
                Error::config(
                    "conversation_transcript_head",
                    "transcript owner exists without its required head",
                )
            })?;
            let page_id = Self::conversation_page_for_sequence(existing.sequence)?;
            let records = self.load_validated_conversation_page_records(
                &record.key,
                &record.subject,
                head,
                page_id,
            )?;
            if !records.iter().any(|candidate| candidate == &existing) {
                return Err(Error::config(
                    "conversation_transcript_page",
                    "transcript owner exists without its required page binding",
                ));
            }
            existing.validate_canonical_intake()?;
            if record.canonical_turn_digest != existing.canonical_turn_digest
                || record.mounted_relationship_id != existing.mounted_relationship_id
                || record.host_refs != existing.host_refs
                || record.learning_evidence != existing.learning_evidence
                || record.perception_source_uses != existing.perception_source_uses
            {
                return Err(Error::config(
                    "conversation_transcript_append",
                    "turn id already exists with divergent payload",
                ));
            }
            self.validate_transcript_query_record_closure(&existing, head)?;
            if let Some(alias) = intent.conversation_alias.as_ref() {
                let alias_key = alias.storage_key();
                let stored = self
                    .engine
                    .get_json_value("conversation_transcript_alias", &alias_key)?
                    .map(bm_core::compact_runtime::json::from_value::<TranscriptConversationAlias>)
                    .transpose()
                    .map_err(|error| {
                        Error::config("conversation_transcript_alias", error.to_string())
                    })?;
                let exact_owner = stored.as_ref().is_some_and(|stored| {
                    let mut requested = alias.clone();
                    requested.updated_at = stored.updated_at;
                    stored == &requested
                });
                if !exact_owner {
                    return Err(Error::config(
                        "conversation_transcript_query_repair_required",
                        "idempotent transcript retry is missing its exact conversation alias",
                    ));
                }
            }
            return Ok(TranscriptCommitReport {
                key: existing.key,
                turn_id: existing.turn_id,
                sequence: existing.sequence,
                committed: false,
                before_count,
                after_count: before_count,
                skipped_reason: Some("conversation_transcript_turn_already_committed".to_string()),
            });
        }
        let mut record = record.clone();
        let factual_root_key = long_term_version_scope_manifest_key(
            &record.key.memory_space_id,
            &record.key.memory_space_id,
        )?;
        let factual_root_before = self.engine.get_json_value(
            crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE,
            &factual_root_key,
        )?;
        record.factual_admission_revision = factual_root_before
            .as_ref()
            .map(|value| {
                bm_core::compact_runtime::json::from_value::<LongTermMemoryVersionScopeManifest>(
                    value.clone(),
                )
            })
            .transpose()
            .map_err(|error| Error::config("transcript_factual_admission", error.to_string()))?
            .map(|root| root.manifest_revision)
            .unwrap_or(0);
        let next_sequence = head
            .as_ref()
            .map(|head| head.last_sequence.saturating_add(1))
            .unwrap_or(1);
        if record.sequence == 0 {
            record.sequence = next_sequence;
        } else if record.sequence != next_sequence {
            return Err(Error::config(
                "conversation_transcript_append",
                "turn sequence must be the exact next conversation sequence",
            ));
        }
        let sequence = record.sequence;
        let value = bm_core::compact_runtime::json::to_value(&record)
            .map_err(|error| Error::config("conversation_transcript_page", error.to_string()))?;
        let page_id = Self::conversation_page_for_sequence(sequence)?;
        let (_, page, page_before) =
            self.load_conversation_transcript_page(&record.key, &record.subject, page_id)?;
        let previous_entries = page
            .as_ref()
            .map(|page| page.entries.as_slice())
            .unwrap_or(&[]);
        let address = RecallIndexAddress::json(
            "conversation_transcript",
            &key,
            next_entry_revision(
                previous_entries,
                RecallIndexAddressKind::Json,
                "conversation_transcript",
                &key,
            ),
            record.updated_at,
            &value,
        )?;
        let entries = replace_recall_index_address(previous_entries, address);
        let page_plan = self.plan_conversation_transcript_page(
            &record.key,
            &record.subject,
            page_id,
            page.as_ref(),
            page_before,
            entries,
        )?;
        let head_plan = self.plan_conversation_head(
            &record.key,
            &record.subject,
            head.as_ref(),
            head_before,
            sequence,
            sequence,
        )?;
        let next_manifest =
            bm_core::compact_runtime::json::from_value::<ConversationRecallManifest>(
                head_plan.2.clone(),
            )
            .map_err(|error| Error::config("conversation_transcript_head", error.to_string()))?;
        let previous_catalog_head = self.load_catalog_head_exact(&record.key, &record.subject)?;
        if head.is_some() && previous_catalog_head.is_none() {
            return Err(Error::config(
                "conversation_transcript_query_migration_required",
                "existing transcript head has no current catalog closure",
            ));
        }
        let catalog_head = Self::transcript_catalog_head_after_append(
            previous_catalog_head.as_ref(),
            &next_manifest,
            &record,
        )?;
        let mut index_plans = vec![head_plan, page_plan];
        index_plans.extend(self.plan_transcript_query_indexes(&record, &catalog_head)?);

        let mut owner_mutations = vec![StoreMutation::PutJson {
            namespace: "conversation_transcript".to_string(),
            key: key.clone(),
            value,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "conversation_transcript".to_string(),
            record_key: key,
        }];
        let (perception_mutations, perception_preconditions, perception_blob_preconditions) =
            crate::store_internal::perception::plan_perception_episode_intake(
                self,
                &record,
                perception_episodes,
            )?;
        owner_mutations.extend(perception_mutations);
        if let Some(alias) = intent.conversation_alias.as_ref() {
            let alias_key = alias.storage_key();
            let alias_value = bm_core::compact_runtime::json::to_value(alias).map_err(|error| {
                Error::config("conversation_transcript_alias", error.to_string())
            })?;
            let archive_plan = self.plan_archive_index_upsert_for_scope(
                &alias.memory_space_id,
                &alias.mounted_subject_id,
                RecallIndexAddress::json(
                    "conversation_transcript_alias",
                    &alias_key,
                    1,
                    alias.updated_at,
                    &alias_value,
                )?,
            )?;
            owner_mutations.push(StoreMutation::PutJson {
                namespace: "conversation_transcript_alias".to_string(),
                key: alias_key.clone(),
                value: alias_value,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: "conversation_transcript_alias".to_string(),
                record_key: alias_key,
            });
            index_plans.push(archive_plan);
        }

        let mut scope = self.recall_scope();
        scope
            .memory_space_id
            .clone_from(&record.key.memory_space_id);
        scope.subject_id.clone_from(&record.subject);
        scope.channel.clone_from(&record.key.channel_id);
        scope.conversation_id = Some(record.key.conversation_id.clone());
        let mut owner_preconditions = vec![match factual_root_before {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                    .to_string(),
                key: factual_root_key,
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: crate::store_internal::LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE
                    .to_string(),
                key: factual_root_key,
            },
        }];
        owner_preconditions.extend(perception_preconditions);
        if let Some(canonical) = canonical {
            scope.chat_id.clone_from(&canonical.session_chat_id);
            let before = self
                .engine
                .get_json_value("session", &canonical.session_chat_id)?;
            let persisted = before
                .clone()
                .map(bm_core::compact_runtime::json::from_value::<Vec<SessionMessage>>)
                .transpose()
                .map_err(|error| Error::config("canonical_turn_intake", error.to_string()))?
                .unwrap_or_default();
            if persisted != canonical.session_before {
                return Err(Error::conflict(
                    "canonical_turn_intake",
                    "exact session pre-image changed before atomic turn intake",
                ));
            }
            if !persisted.is_empty() {
                let binding_key =
                    recall_owner_scope_binding_key("json", "session", &canonical.session_chat_id)?;
                let binding_value = self
                    .engine
                    .get_json_value(RECALL_OWNER_SCOPE_BINDING_NAMESPACE, &binding_key)?
                    .ok_or_else(|| {
                        Error::config(
                            "canonical_turn_intake",
                            "nonempty session requires its exact owner scope binding",
                        )
                    })?;
                let binding: RecallOwnerScopeBinding = bm_core::compact_runtime::json::from_value(
                    binding_value.clone(),
                )
                .map_err(|error| Error::config("canonical_turn_intake", error.to_string()))?;
                let source_value = before.as_ref().ok_or_else(|| {
                    Error::config(
                        "canonical_turn_intake",
                        "nonempty session pre-image is missing",
                    )
                })?;
                let source_address = RecallIndexAddress::json(
                    "session",
                    &canonical.session_chat_id,
                    1,
                    record.updated_at,
                    source_value,
                )?;
                let expected_binding = RecallOwnerScopeBinding::build(
                    &record.key.memory_space_id,
                    &record.subject,
                    "json",
                    "session",
                    &canonical.session_chat_id,
                    &source_address.content_sha256,
                )?;
                if binding != expected_binding {
                    return Err(Error::config(
                        "canonical_turn_intake",
                        "session pre-image is not owned by the exact mounted subject",
                    ));
                }
                // A Session write receives this CAS from the shared recall
                // binding closure. Backfill consumes the owner read-only.
                if canonical.session_append.is_empty() {
                    owner_preconditions.push(StoreJsonPrecondition::Exact {
                        namespace: RECALL_OWNER_SCOPE_BINDING_NAMESPACE.into(),
                        key: binding_key,
                        value: binding_value,
                    });
                }
            }
            owner_preconditions.push(match before {
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: "session".into(),
                    key: canonical.session_chat_id.clone(),
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: "session".into(),
                    key: canonical.session_chat_id.clone(),
                },
            });
            if !canonical.session_append.is_empty() {
                let mut next_messages = persisted;
                next_messages.extend(canonical.session_append.iter().cloned());
                if next_messages.len() > MAX_SESSION_ENTRIES {
                    next_messages.drain(..next_messages.len() - MAX_SESSION_ENTRIES);
                }
                let session_value = bm_core::compact_runtime::json::to_value(&next_messages)
                    .map_err(|error| Error::config("canonical_turn_intake", error.to_string()))?;
                let manifest_key = ArchiveRecallManifest::build(
                    1,
                    &record.key.memory_space_id,
                    &record.subject,
                    std::iter::empty(),
                )?
                .physical_key;
                let (previous, previous_value) =
                    self.load_typed_recall_index::<ArchiveRecallManifest>(&manifest_key)?;
                let address = RecallIndexAddress::json(
                    "session",
                    &canonical.session_chat_id,
                    next_entry_revision(
                        previous
                            .as_ref()
                            .map(|manifest| manifest.entries.as_slice())
                            .unwrap_or(&[]),
                        RecallIndexAddressKind::Json,
                        "session",
                        &canonical.session_chat_id,
                    ),
                    record.updated_at,
                    &session_value,
                )?;
                // Session and the optional conversation alias share one archive
                // root: merge their addresses into one revision/post-image.
                if let Some(plan) = index_plans.iter_mut().find(|plan| {
                    plan.0 == ArchiveRecallManifest::NAMESPACE && plan.1 == manifest_key
                }) {
                    if plan.3 != previous_value {
                        return Err(Error::conflict(
                            "canonical_turn_intake",
                            "archive root changed during canonical intake planning",
                        ));
                    }
                    let planned = decode_typed_recall_index::<ArchiveRecallManifest>(
                        &manifest_key,
                        plan.2.clone(),
                    )?;
                    let merged = ArchiveRecallManifest::build(
                        planned.revision,
                        &record.key.memory_space_id,
                        &record.subject,
                        replace_recall_index_address(&planned.entries, address),
                    )?;
                    plan.2 = bm_core::compact_runtime::json::to_value(merged).map_err(|error| {
                        Error::config("canonical_turn_intake", error.to_string())
                    })?;
                } else {
                    let next = ArchiveRecallManifest::build(
                        previous
                            .as_ref()
                            .map(|manifest| manifest.revision.saturating_add(1))
                            .unwrap_or(1),
                        &record.key.memory_space_id,
                        &record.subject,
                        replace_recall_index_address(
                            previous
                                .as_ref()
                                .map(|manifest| manifest.entries.as_slice())
                                .unwrap_or(&[]),
                            address,
                        ),
                    )?;
                    index_plans.push((
                        ArchiveRecallManifest::NAMESPACE,
                        manifest_key,
                        bm_core::compact_runtime::json::to_value(next).map_err(|error| {
                            Error::config("canonical_turn_intake", error.to_string())
                        })?,
                        previous_value,
                    ));
                }
                owner_mutations.push(StoreMutation::PutJson {
                    namespace: "session".into(),
                    key: canonical.session_chat_id.clone(),
                    value: session_value,
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: "session".into(),
                    record_key: canonical.session_chat_id.clone(),
                });
            }
        }
        if let Some(authority) = intake_authority {
            if !authority.authorizes(&record) {
                return Err(Error::config(
                    "procedural_intake_authority",
                    "submission proof differs from the admitted turn",
                ));
            }
            super::super::transaction::merge_json_preconditions(
                &mut owner_preconditions,
                authority.source_preconditions.clone(),
            )?;
            super::super::transaction::merge_json_preconditions(
                &mut owner_preconditions,
                [StoreJsonPrecondition::Exact {
                    namespace: super::super::schema::PROCEDURAL_PRODUCER_HEAD_NAMESPACE.into(),
                    key: authority.current_head.binding_key.clone(),
                    value: bm_core::compact_runtime::json::to_value(&authority.current_head)
                        .map_err(|_| {
                            Error::config("procedural_intake_authority", "invalid producer head")
                        })?,
                }],
            )?;
        }
        self.commit_recall_indexed_mutations_with_intake_authority(
            "conversation.transcript.append",
            scope,
            owner_mutations,
            index_plans,
            RecallIntakePreconditions {
                json: owner_preconditions,
                blobs: perception_blob_preconditions,
            },
            intake_authority,
        )?;
        Ok(TranscriptCommitReport {
            key: record.key,
            turn_id: record.turn_id,
            sequence,
            committed: true,
            before_count,
            after_count: before_count.saturating_add(1),
            skipped_reason: None,
        })
    }

    pub(crate) fn append_authorized_canonical_turn_with_perception(
        &self,
        intent: &CanonicalTurnAppendIntent,
        authority: &crate::learning::ProceduralIntakeAuthorization,
        episodes: &[crate::store_internal::perception::PerceptionTurnEpisodeIntakeV1],
    ) -> Result<TranscriptCommitReport> {
        self.append_transcript_intake_atomic(
            &intent.transcript,
            Some(intent),
            Some(authority),
            episodes,
        )
    }

    pub(crate) fn append_canonical_turn_with_perception(
        &self,
        intent: &CanonicalTurnAppendIntent,
        episodes: &[crate::store_internal::perception::PerceptionTurnEpisodeIntakeV1],
    ) -> Result<TranscriptCommitReport> {
        self.append_transcript_intake_atomic(&intent.transcript, Some(intent), None, episodes)
    }
}
