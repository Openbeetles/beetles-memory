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
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> Result<()> {
        Err(Error::config(
            "session",
            "legacy session namespace retired; use conversation_transcript_turn",
        ))
    }

    fn append_batch(&self, _chat_id: &str, _messages: &[SessionMessage]) -> Result<()> {
        Err(Error::config(
            "session",
            "legacy session namespace retired; use conversation_transcript_turn",
        ))
    }

    fn load_recent(&self, _chat_id: &str, _n: usize) -> Result<Vec<SessionMessage>> {
        Ok(Vec::new())
    }

    fn message_count(&self, _chat_id: &str) -> Result<usize> {
        Ok(0)
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        Ok(())
    }

    fn list_chat_ids(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

impl StorePlatform {
    pub(super) fn plan_conversation_meta_external_thread_upsert(
        &self,
        key: &ConversationKey,
        subject_id: &str,
        external_thread_id: &str,
        now_secs: u64,
    ) -> Result<Option<(StoreMutation, StoreJsonPrecondition)>> {
        use crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE;
        let meta_key = ConversationMeta::storage_key_for(key, subject_id);
        let raw_before = self
            .engine
            .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?;
        let ts = now_secs.max(1);
        let next = match raw_before.as_ref() {
            Some(existing_val) => {
                let mut meta: ConversationMeta = bm_core::compact_runtime::json::from_value(
                    existing_val.clone(),
                )
                .map_err(|error| Error::config(CONVERSATION_META_NAMESPACE, error.to_string()))?;
                if meta.external_thread_id.as_deref() == Some(external_thread_id) {
                    return Ok(None);
                }
                meta.external_thread_id = Some(external_thread_id.to_string());
                meta.revision = meta.revision.saturating_add(1);
                meta.updated_at = meta.updated_at.max(ts);
                meta
            }
            None => ConversationMeta {
                source_scope: None,
                key: key.clone(),
                mounted_subject_id: subject_id.to_string(),
                title: None,
                external_thread_id: Some(external_thread_id.to_string()),
                lifecycle: bm_core::memory::ConversationLifecycleState::Active,
                active_turn_id: None,
                last_execution_observation_turn_id: None,
                last_turn_seq: 0,
                last_settled_turn_seq: 0,
                last_item_seq: 0,
                revision: 1,
                created_at: ts,
                updated_at: ts,
            },
        };
        next.validate()?;
        let value = bm_core::compact_runtime::json::to_value(&next)
            .map_err(|error| Error::config(CONVERSATION_META_NAMESPACE, error.to_string()))?;
        let precondition = match raw_before {
            Some(value) => StoreJsonPrecondition::Exact {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
                value,
            },
            None => StoreJsonPrecondition::Absent {
                namespace: CONVERSATION_META_NAMESPACE.to_string(),
                key: meta_key.clone(),
            },
        };
        let mutation = StoreMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key.clone(),
            value,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_META_NAMESPACE.to_string(),
            record_key: meta_key,
        };
        Ok(Some((mutation, precondition)))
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
        use crate::store_internal::unified_transcript::{
            CONVERSATION_META_NAMESPACE, CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
            CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        };
        let turn_key =
            TranscriptTurnHeader::storage_key_for(&record.key, &record.subject, &record.turn_id);
        let (_, head, _) = self.load_conversation_recall_manifest(&record.key, &record.subject)?;
        if let Some(head) = head.as_ref() {
            self.validate_conversation_manifest_subject(head, &record.subject)?;
        }
        let before_count = head
            .as_ref()
            .map(|head| usize::try_from(head.turn_count).unwrap_or(usize::MAX))
            .unwrap_or(0);
        if let Some(value) = self
            .engine
            .get_json_value(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &turn_key)?
        {
            let existing_header =
                bm_core::compact_runtime::json::from_value::<TranscriptTurnHeader>(value).map_err(
                    |error| Error::config("conversation_transcript_page", error.to_string()),
                )?;
            let head = head.as_ref().ok_or_else(|| {
                Error::config(
                    "conversation_transcript_head",
                    "transcript owner exists without its required head",
                )
            })?;
            let page_id = Self::conversation_page_for_sequence(existing_header.turn_seq)?;
            let headers = self.load_validated_conversation_page_headers(
                &record.key,
                &record.subject,
                head,
                page_id,
            )?;
            if !headers
                .iter()
                .any(|candidate| candidate == &existing_header)
            {
                return Err(Error::config(
                    "conversation_transcript_page",
                    "transcript owner exists without its required page binding",
                ));
            }
            let existing = self.load_and_project_turn_record(&existing_header)?;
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
            if let Some(alias) = intent
                .conversation_alias
                .as_ref()
                .filter(|alias| alias.chat_id != alias.conversation_id)
            {
                let alias_key = ConversationKey::new(
                    &alias.memory_space_id,
                    &alias.channel_id,
                    &alias.conversation_id,
                )?;
                let meta_key =
                    ConversationMeta::storage_key_for(&alias_key, &alias.mounted_subject_id);
                let stored = self
                    .engine
                    .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?
                    .map(bm_core::compact_runtime::json::from_value::<ConversationMeta>)
                    .transpose()
                    .map_err(|error| Error::config("conversation_meta", error.to_string()))?;
                if stored
                    .as_ref()
                    .and_then(|meta| meta.external_thread_id.as_deref())
                    != Some(alias.chat_id.as_str())
                {
                    return Err(Error::config(
                        "conversation_transcript_query_repair_required",
                        "idempotent transcript retry is missing its exact conversation metadata",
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
        let budget = self
            .current_runtime_budget(current_unix_secs())
            .transcript_governance_budget;
        let meta_key = ConversationMeta::storage_key_for(&record.key, &record.subject);
        let raw_meta = self
            .engine
            .get_json_value(CONVERSATION_META_NAMESPACE, &meta_key)?;
        let external_thread_id = intent
            .conversation_alias
            .as_ref()
            .filter(|alias| alias.chat_id != alias.conversation_id)
            .map(|alias| alias.chat_id.as_str());
        let mut meta = match &raw_meta {
            Some(raw) => {
                bm_core::compact_runtime::json::from_value::<ConversationMeta>(raw.clone())
                    .map_err(|error| Error::config("conversation_meta", error.to_string()))?
            }
            None => ConversationMeta {
                source_scope: record.source_scope.clone(),
                key: record.key.clone(),
                mounted_subject_id: record.subject.clone(),
                title: None,
                external_thread_id: external_thread_id.map(str::to_owned),
                lifecycle: bm_core::memory::ConversationLifecycleState::Active,
                active_turn_id: None,
                last_execution_observation_turn_id: None,
                last_turn_seq: 0,
                last_settled_turn_seq: 0,
                last_item_seq: 0,
                revision: 0,
                created_at: record.created_at.max(1),
                updated_at: record.updated_at.max(1),
            },
        };
        meta.check_turn_owner(record.source_scope.as_deref())?;
        if meta.active_turn_id.is_some() {
            return Err(Error::conflict(
                "conversation_transcript_append",
                "open_turn_in_progress",
            ));
        }
        if let Some(ext) = external_thread_id {
            meta.external_thread_id = Some(ext.to_string());
        }
        let start_item_seq = meta.last_item_seq.saturating_add(1);
        let (mut header, items, blobs) = bm_core::memory::canonical_turn_to_v33_records(
            &record,
            sequence,
            start_item_seq,
            &budget,
        )?;
        let settlement = self.plan_v33_settled_closure(
            &record.subject,
            &record.key,
            &mut [super::unified_transcript_ops::SettledTurnClosureInput {
                header: &mut header,
                items: &items,
                staged_blobs: &blobs,
            }],
            &budget,
            None,
        )?;
        record.factual_admission_revision = header.factual_admission_revision;

        meta.last_turn_seq = meta.last_turn_seq.max(header.turn_seq);
        meta.last_settled_turn_seq = meta.last_settled_turn_seq.max(header.turn_seq);
        meta.last_item_seq = meta.last_item_seq.max(header.last_item_seq);
        if header.execution_observation.is_some() {
            meta.last_execution_observation_turn_id = Some(header.turn_id.clone());
        }
        meta.revision = meta.revision.saturating_add(1);
        meta.updated_at = meta.updated_at.max(record.updated_at.max(1));
        meta.validate()?;

        let mut owner_mutations = Vec::new();
        for blob in &blobs {
            owner_mutations.push(StoreMutation::PutBlob {
                namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                key: blob.blob_key.clone(),
                value: blob.bytes.clone(),
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.to_string(),
                record_key: blob.blob_key.clone(),
            });
        }
        for item in &items {
            let item_key = item.storage_key();
            owner_mutations.push(StoreMutation::PutJson {
                namespace: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                key: item_key.clone(),
                value: bm_core::compact_runtime::json::to_value(item)
                    .map_err(|e| Error::config("conversation_transcript_item", e.to_string()))?,
                event_kind: MemoryStoreEventKind::MemoryWrite,
                plane: CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE.to_string(),
                record_key: item_key,
            });
        }
        owner_mutations.push(StoreMutation::PutJson {
            namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            key: turn_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&header)
                .map_err(|e| Error::config("conversation_transcript_turn", e.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
            record_key: turn_key.clone(),
        });
        owner_mutations.push(StoreMutation::PutJson {
            namespace: CONVERSATION_META_NAMESPACE.to_string(),
            key: meta_key.clone(),
            value: bm_core::compact_runtime::json::to_value(&meta)
                .map_err(|e| Error::config("conversation_meta", e.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: CONVERSATION_META_NAMESPACE.to_string(),
            record_key: meta_key.clone(),
        });
        owner_mutations.extend(settlement.owner_mutations);
        let (perception_mutations, perception_preconditions, perception_blob_preconditions) =
            crate::store_internal::perception::plan_perception_episode_intake(
                self,
                &record,
                perception_episodes,
            )?;
        owner_mutations.extend(perception_mutations);

        let mut scope = self.recall_scope();
        scope
            .memory_space_id
            .clone_from(&record.key.memory_space_id);
        scope.subject_id.clone_from(&record.subject);
        scope.channel.clone_from(&record.key.channel_id);
        scope.conversation_id = Some(record.key.conversation_id.clone());
        let mut owner_preconditions = vec![
            StoreJsonPrecondition::Absent {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                key: turn_key,
            },
            match raw_meta {
                Some(value) => StoreJsonPrecondition::Exact {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key,
                    value,
                },
                None => StoreJsonPrecondition::Absent {
                    namespace: CONVERSATION_META_NAMESPACE.to_string(),
                    key: meta_key,
                },
            },
        ];
        super::super::transaction::merge_json_preconditions(
            &mut owner_preconditions,
            settlement.extra_preconditions,
        )?;
        super::super::transaction::merge_json_preconditions(
            &mut owner_preconditions,
            perception_preconditions,
        )?;
        let index_plans = settlement.index_plans;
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
