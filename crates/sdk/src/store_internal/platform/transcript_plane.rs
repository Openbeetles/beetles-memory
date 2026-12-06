#![allow(unused_imports)]
use super::*;

#[cfg(feature = "nonproduction-replay-harness")]
impl StorePlatform {
    pub fn session_store(&self) -> Arc<dyn SessionStore> {
        Arc::new(self.clone())
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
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
        let message_id = format!(
            "msg_{}",
            stable_hash_hex(&(
                chat_id,
                role,
                content,
                messages.len(),
                now_secs,
                current_unix_nanos(),
            )),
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
        let manifest_key = ArchiveRecallAddress::key(
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            RecallIndexAddressKind::Json,
            "session",
            chat_id,
        )?;
        let (previous, _) = self.load_typed_recall_index::<ArchiveRecallAddress>(&manifest_key)?;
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
        let manifest_key = ArchiveRecallAddress::key(
            &self.config.event_scope.memory_space_id,
            &self.config.event_scope.subject_id,
            RecallIndexAddressKind::Json,
            "session",
            chat_id,
        )?;
        let (previous, _) = self.load_typed_recall_index::<ArchiveRecallAddress>(&manifest_key)?;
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
            || catalog_head.turn_count != owner_head.turn_count
        {
            return Err(Error::config(
                "conversation_transcript_query_repair_required",
                "transcript catalog head identity differs from its owner head",
            ));
        }
        self.load_query_keyring(&record.key.memory_space_id)?;
        self.verify_turn_message_rows(record)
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
        use crate::store_internal::transcript_query::CatalogAccumulator;
        let mut catalog = previous
            .map(CatalogAccumulator::from_head)
            .unwrap_or_default();
        catalog.add(record)?;
        // An append leaves cursors pinned to their earlier sequence bound usable.
        catalog.finish(manifest, previous.map_or(1, |head| head.content_generation))
    }

    pub(super) fn transcript_catalog_head_from_records(
        manifest: &ConversationRecallManifest,
        records: &[TranscriptTurnRecord],
    ) -> Result<ConversationCatalogHead> {
        let mut catalog = crate::store_internal::transcript_query::CatalogAccumulator::default();
        for record in records {
            catalog.add(record)?;
        }
        catalog.finish(manifest, manifest.revision)
    }

    pub(super) fn plan_transcript_query_indexes(
        &self,
        record: &TranscriptTurnRecord,
        head: &ConversationCatalogHead,
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        let mut plans = self.plan_catalog_updates(std::slice::from_ref(head))?;
        if let Some(keyring) = self.plan_query_keyring(&record.key.memory_space_id)? {
            plans.push(keyring);
        }
        self.plan_message_rows(None, record, &mut plans)?;
        Ok(plans)
    }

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
        let mut plans = self.plan_catalog_updates(heads)?;
        for (before, after) in changed {
            self.plan_message_rows(Some(before), after, &mut plans)?;
        }
        Ok(plans)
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
            if canonical.observed_turn_count != before_count {
                return Err(Error::conflict(
                    "canonical_turn_intake",
                    "the conversation advanced before its turn could be committed",
                ));
            }
            scope.chat_id.clone_from(&record.session_chat_id);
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
