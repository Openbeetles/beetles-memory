#![allow(unused_imports)]
use super::*;

impl RecallReadView {
    /// CAS the exact immutable source closure consumed by a governed mutation.
    /// Values never leave the trusted Store/SDK boundary.
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn json_preconditions(&self) -> Vec<crate::StoreJsonPrecondition> {
        self.json
            .iter()
            .map(|((namespace, key), value)| match value {
                Some(value) => crate::StoreJsonPrecondition::Exact {
                    namespace: namespace.clone(),
                    key: key.clone(),
                    value: value.clone(),
                },
                None => crate::StoreJsonPrecondition::Absent {
                    namespace: namespace.clone(),
                    key: key.clone(),
                },
            })
            .collect()
    }

    pub(crate) fn agent_tool_experience_scope(
        &self,
        memory_space_id: &str,
        owning_scope: &AgentToolExperienceOwningScopeV1,
    ) -> Option<&MaterializedAgentToolExperienceScopeClosure> {
        self.agent_tool_experience_scope_closures
            .get(&(memory_space_id.to_string(), owning_scope.clone()))
    }

    #[cfg(feature = "nonproduction-replay-harness")]
    pub(crate) fn retained_long_term_counterfactual_inputs(
        &self,
    ) -> Result<
        Vec<(
            LongTermMemoryVersionMaterial,
            Option<LongTermMemoryControlRevision>,
        )>,
    > {
        let mut materials =
            BTreeMap::<GovernedOwnerRevisionRef, Box<LongTermMemoryVersionMaterial>>::new();
        let mut controls =
            BTreeMap::<GovernedOwnerRevisionRef, Box<LongTermMemoryControlRevision>>::new();
        for closure in self.long_term_owner_closures.values() {
            for material in closure
                .owner_materials
                .iter()
                .chain(&closure.dependency_materials)
            {
                insert_exact(
                    &mut materials,
                    material.owner_revision_ref(),
                    Box::new(material.clone()),
                    "P8 retained material",
                )?;
            }
            for control in &closure.control_revisions {
                insert_exact(
                    &mut controls,
                    control.transition.predecessor.clone(),
                    Box::new(control.clone()),
                    "P8 retained control revision",
                )?;
            }
        }
        Ok(materials
            .into_iter()
            .map(|(revision_ref, material)| {
                let control = controls.remove(&revision_ref).map(|value| *value);
                (*material, control)
            })
            .collect())
    }

    #[allow(
        dead_code,
        reason = "typed RuntimeSkill read substrate consumed by the next production runtime step"
    )]
    pub(crate) fn runtime_skill_scope(
        &self,
        memory_space_id: &str,
        owning_scope: &RuntimeSkillOwningScope,
    ) -> Option<&MaterializedRuntimeSkillScopeClosure> {
        self.runtime_skill_scope_closures
            .get(&(memory_space_id.to_string(), owning_scope.clone()))
    }

    pub(crate) fn runtime_skill_premise_evidence(
        &self,
        evidence_ref: &GovernedOwnerRevisionRef,
    ) -> Option<bool> {
        self.runtime_skill_premise_evidence
            .get(evidence_ref)
            .copied()
    }

    pub(crate) fn runtime_skill_task_evidence_present(
        &self,
        source: PremiseTypedSource,
        safe_ref: &str,
        memory_space_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<bool> {
        if !matches!(
            source,
            PremiseTypedSource::TaskRun | PremiseTypedSource::TaskLearning
        ) {
            return Err(Error::config(
                "recall_runtime_skill_task_evidence",
                "unsupported task evidence source",
            ));
        }
        Ok(self
            .runtime_skill_task_evidence
            .get(&(source, safe_ref.to_string()))
            .is_some_and(|binding| {
                binding
                    == &(
                        memory_space_id.to_string(),
                        channel_id.to_string(),
                        chat_id.to_string(),
                    )
            }))
    }

    pub(crate) fn current_long_term_projections(
        &self,
        max_retained_revisions_per_owner: usize,
    ) -> Result<BTreeMap<GovernedMemoryOwnerRef, Box<LongTermCurrentRecallAuthority>>> {
        let mut verified_roots = BTreeMap::new();
        self.long_term_owner_closures
            .iter()
            .map(|(owner_ref, closure)| {
                let root_key = (
                    Arc::as_ptr(&closure.scope_manifest) as usize,
                    closure.head.memory_space_id.as_str(),
                    closure.head.factual_owner_id.as_str(),
                );
                let verified_scope = match verified_roots.get(&root_key).copied() {
                    Some(verified) => verified,
                    None => {
                        let verified = validate_long_term_scope_manifest_root(
                            &closure.scope_manifest,
                            &closure.head.memory_space_id,
                            &closure.head.factual_owner_id,
                        )?;
                        verified_roots.insert(root_key, verified);
                        verified
                    }
                };
                let authority = build_long_term_current_recall_authority_with_verified_scope(
                    verified_scope,
                    &closure.head,
                    &closure.owner_materials,
                    &closure.dependency_heads,
                    &closure.dependency_materials,
                    &closure.control_revisions,
                    max_retained_revisions_per_owner,
                )?;
                Ok((owner_ref.clone(), Box::new(authority)))
            })
            .try_collect_btree_map()
    }

    pub(crate) fn json_value(&self, namespace: &str, key: &str) -> Option<&serde_json::Value> {
        self.json
            .get(&(namespace.to_string(), key.to_string()))
            .and_then(Option::as_ref)
    }

    pub(crate) fn json<T: DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        self.json_value(namespace, key)
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value).map_err(|error| {
                    Error::config(
                        "recall_read_view",
                        format!("invalid typed JSON at {namespace}/{key}: {error}"),
                    )
                })
            })
            .transpose()
    }

    pub(crate) fn json_docs<T: DeserializeOwned>(&self, namespace: &str) -> Result<Vec<T>> {
        self.json
            .iter()
            .filter_map(|((observed_namespace, _), value)| {
                (observed_namespace == namespace)
                    .then_some(value.as_ref())
                    .flatten()
            })
            .cloned()
            .map(|value| {
                bm_core::compact_runtime::json::from_value(value)
                    .map_err(|error| Error::config("recall_read_view", error.to_string()))
            })
            .collect()
    }

    pub(crate) fn json_docs_by_keys(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> Result<Vec<RecallReadJsonDoc>> {
        let mut seen = BTreeSet::new();
        Ok(keys
            .iter()
            .filter(|key| seen.insert((*key).clone()))
            .filter_map(|key| {
                self.json_value(namespace, key)
                    .cloned()
                    .map(|value| RecallReadJsonDoc {
                        key: key.clone(),
                        value,
                    })
            })
            .collect())
    }

    pub(crate) fn blob(&self, namespace: &str, key: &str) -> Option<&[u8]> {
        self.blobs
            .get(&(namespace.to_string(), key.to_string()))
            .and_then(Option::as_deref)
    }

    fn current_long_term_entry_from_closure(
        &self,
        closure: &MaterializedLongTermOwnerClosure,
    ) -> Result<Option<LongTermMemoryEntry>> {
        if closure.head.terminal_transition_ref.is_some() {
            return Ok(None);
        }
        let materials = closure
            .owner_materials
            .iter()
            .chain(&closure.dependency_materials)
            .cloned()
            .collect::<Vec<_>>();
        let transitions = closure
            .control_revisions
            .iter()
            .map(|revision| revision.transition.clone())
            .collect::<Vec<_>>();
        let entry = select_long_term_version_current(
            &closure.head,
            &materials,
            &transitions,
            closure.owner_materials.len().max(1),
        )?
        .material
        .to_current_projection()
        .and_then(|entry| {
            crate::runtime::governed_indexes::project_long_term_evidence(self, &entry, &[])
        })?;
        Ok(Some(entry))
    }

    pub(super) fn current_long_term_entries(&self) -> Result<Vec<LongTermMemoryEntry>> {
        self.long_term_owner_closures
            .values()
            .filter_map(|closure| {
                self.current_long_term_entry_from_closure(closure)
                    .transpose()
            })
            .collect()
    }

    pub(super) fn reject_write<T>(&self) -> Result<T> {
        Err(Error::config(
            "recall_read_view",
            "materialized recall view is immutable",
        ))
    }
}

#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(super) fn insert_exact<K, V>(
    values: &mut BTreeMap<K, V>,
    key: K,
    value: V,
    kind: &'static str,
) -> Result<()>
where
    K: Ord,
    V: PartialEq,
{
    if values.get(&key).is_some_and(|existing| existing != &value) {
        return Err(Error::config(
            "governed_historical_recall",
            format!("duplicate {kind} differs across the pinned closure"),
        ));
    }
    values.entry(key).or_insert(value);
    Ok(())
}

impl SessionSummaryStore for RecallReadView {
    fn get(&self, chat_id: &str) -> Result<Option<String>> {
        Ok(self.get_with_count(chat_id)?.map(|(summary, _)| summary))
    }

    fn set(&self, _chat_id: &str, _summary: &str) -> Result<()> {
        self.reject_write()
    }

    fn get_with_count(&self, chat_id: &str) -> Result<Option<(String, usize)>> {
        let checkpoints = self.json_docs::<crate::store_internal::compaction::StoredCheckpoint>(
            crate::store_internal::compaction::CHECKPOINT,
        )?;
        let mut live = Vec::new();
        for stored in checkpoints {
            if (stored.chat_id == chat_id || stored.checkpoint.key.conversation_id == chat_id)
                && crate::store_internal::compaction::stored_checkpoint_matches_live_state(
                    &stored,
                    &mut |ns, key| Ok(self.json_value(ns, key).cloned()),
                )?
            {
                live.push(stored);
            }
        }
        let matched = live
            .into_iter()
            .max_by_key(|stored| stored.checkpoint.created_at);
        Ok(matched.map(|stored| {
            let count = usize::try_from(
                stored
                    .checkpoint
                    .through_item_seq
                    .max(stored.checkpoint.through_sequence),
            )
            .unwrap_or(usize::MAX);
            (stored.checkpoint.summary, count)
        }))
    }
}

impl MemoryStore for RecallReadView {
    fn get_memory(&self) -> Result<String> {
        Ok(self
            .blob("memory", "MEMORY.md")
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default())
    }

    fn set_memory(&self, _content: &str) -> Result<()> {
        self.reject_write()
    }

    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>> {
        let mut names = self
            .blobs
            .iter()
            .filter_map(|((namespace, key), value)| {
                (namespace == "daily" && value.is_some()).then_some(key.clone())
            })
            .collect::<Vec<_>>();
        names.compact_sort_by(|left, right| right.cmp(left));
        names.truncate(recent_n);
        Ok(names)
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        Ok(self
            .blob("daily", name)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default())
    }

    fn write_daily_note(&self, _name: &str, _content: &str) -> Result<()> {
        self.reject_write()
    }
}

impl ActiveWorkStore for RecallReadView {
    fn get(&self, chat_id: &str) -> Result<Option<ActiveWorkRecord>> {
        let Some(channel) = self
            .archive_catalog
            .as_ref()
            .map(|scope| scope.channel.as_str())
        else {
            return Ok(None);
        };
        let runs = TaskRunStore::list_active_for_chat(self, channel, chat_id, 1)?;
        Ok(runs.first().and_then(ActiveWorkRecord::from_task_run))
    }

    fn set(&self, _chat_id: &str, _record: &ActiveWorkRecord) -> Result<()> {
        self.reject_write()
    }
}

impl TurnLedgerStore for RecallReadView {
    fn get(&self, chat_id: &str) -> Result<Option<TurnLedger>> {
        let headers = self.json_docs::<bm_core::memory::TranscriptTurnHeader>(
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
        )?;
        let channel = self
            .archive_catalog
            .as_ref()
            .map(|scope| scope.channel.as_str());
        let latest = headers
            .into_iter()
            .filter_map(|header| header.execution_observation)
            .filter(|obs| {
                (obs.relationship_id.as_deref() == Some(chat_id)
                    || obs.key.conversation_id == chat_id)
                    && channel.is_none_or(|ch| obs.key.channel_id == ch)
            })
            .max_by_key(|obs| (obs.observed_at, obs.turn_seq));
        Ok(latest.map(|obs| *obs.ledger))
    }

    fn set(&self, _chat_id: &str, _ledger: &TurnLedger) -> Result<()> {
        self.reject_write()
    }

    fn clear(&self, _chat_id: &str) -> Result<()> {
        self.reject_write()
    }
}

impl SkillStorage for RecallReadView {
    fn list_names(&self) -> Result<Vec<String>> {
        Ok(self
            .blobs
            .iter()
            .filter_map(|((namespace, key), value)| {
                (namespace == "skills" && value.is_some()).then_some(key.clone())
            })
            .collect())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        self.blob("skills", name)
            .map(ToOwned::to_owned)
            .ok_or_else(|| Error::config("recall_read_view", "runtime skill is not materialized"))
    }

    fn write(&self, _name: &str, _content: &[u8]) -> Result<()> {
        self.reject_write()
    }

    fn remove(&self, _name: &str) -> Result<()> {
        self.reject_write()
    }
}

impl ContinuityCapsuleStore for RecallReadView {
    fn upsert_many(
        &self,
        _drafts: &[ContinuityCapsuleDraft],
        _now_secs: u64,
    ) -> Result<ContinuityCapsuleWriteOutcome> {
        self.reject_write()
    }

    fn get(&self, capsule_id: &str) -> Result<Option<ContinuityCapsule>> {
        let namespace = "continuity_capsule";
        self.json
            .range((namespace.to_owned(), String::new())..)
            .take_while(|((ns, _), _)| ns == namespace)
            .filter_map(|(_, value)| value.as_ref())
            .find(|value| {
                value.get("capsule_id").and_then(serde_json::Value::as_str) == Some(capsule_id)
            })
            .map(|value| {
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| Error::config("recall_read_view", error.to_string()))
            })
            .transpose()
    }

    fn list(&self, limit: usize) -> Result<Vec<ContinuityCapsule>> {
        let mut values = self.json_docs::<ContinuityCapsule>("continuity_capsule")?;
        bm_core::memory::sort_continuity_capsules_by_recency(&mut values);
        values.truncate(limit);
        Ok(values)
    }

    fn count(&self) -> Result<usize> {
        Ok(self
            .json_docs::<ContinuityCapsule>("continuity_capsule")?
            .len())
    }

    fn list_for_scope(
        &self,
        scope_kind: ContinuityCapsuleScopeKind,
        scope_id: &str,
        limit: usize,
    ) -> Result<Vec<ContinuityCapsule>> {
        let mut values = ContinuityCapsuleStore::list(self, usize::MAX)?;
        values.retain(|capsule| capsule.scope_kind == scope_kind && capsule.scope_id == scope_id);
        values.truncate(limit.max(1));
        Ok(values)
    }
}

impl TaskRunStore for RecallReadView {
    fn get(&self, run_id: &str) -> Result<Option<TaskRunRecord>> {
        if let Some(direct) = self.json::<TaskRunRecord>("task_run", run_id)? {
            return Ok(Some(direct));
        }
        Ok(self
            .json_docs::<TaskRunRecord>("task_run")?
            .into_iter()
            .find(|record| record.run.run_id == run_id))
    }

    fn upsert(&self, _record: &TaskRunRecord) -> Result<()> {
        self.reject_write()
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskRunRecord>> {
        let mut values = self.json_docs::<TaskRunRecord>("task_run")?;
        values.compact_sort_by_key(|record| Reverse(record.run.updated_at));
        values.truncate(limit);
        Ok(values)
    }

    fn list_active_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskRunRecord>> {
        let mut values = TaskRunStore::list_recent(self, usize::MAX)?;
        values.retain(|record| {
            record.run.source_channel == channel
                && record.run.source_chat_id == chat_id
                && record.run.status.is_active()
        });
        values.truncate(limit);
        Ok(values)
    }
}

impl TaskLearningStore for RecallReadView {
    fn get(&self, learning_id: &str) -> Result<Option<TaskLearningRecord>> {
        if let Some(direct) = self.json::<TaskLearningRecord>("task_learning", learning_id)? {
            return Ok(Some(direct));
        }
        Ok(self
            .json_docs::<TaskLearningRecord>("task_learning")?
            .into_iter()
            .find(|record| record.learning_id == learning_id))
    }

    fn upsert(&self, _record: &TaskLearningRecord) -> Result<()> {
        self.reject_write()
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut values = self.json_docs::<TaskLearningRecord>("task_learning")?;
        values.compact_sort_by_key(|record| Reverse(record.observed_at));
        values.truncate(limit);
        Ok(values)
    }

    fn list_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskLearningRecord>> {
        let mut values = TaskLearningStore::list_recent(self, usize::MAX)?;
        values
            .retain(|record| record.source_channel == channel && record.source_chat_id == chat_id);
        values.truncate(limit);
        Ok(values)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut values = TaskLearningStore::list_recent(self, usize::MAX)?;
        values.retain(|record| record.run_id == run_id);
        values.truncate(limit);
        Ok(values)
    }
}

impl LongTermMemoryReadStore for RecallReadView {
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        let entries = LongTermMemoryReadStore::list(self, usize::MAX)?;
        Ok(bm_core::memory::filter_and_rank_long_term_entries(
            entries,
            query,
            source_chat_id,
            bm_core::util::current_unix_secs(),
            Some(limit),
        ))
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        let owner_ref = GovernedMemoryOwnerRef::new(
            bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
            id.to_string(),
        );
        let Some(closure) = self.long_term_owner_closures.get(&owner_ref) else {
            return Ok(None);
        };
        Ok(self
            .current_long_term_entry_from_closure(closure)?
            .filter(|entry| entry.id == id))
    }

    fn query(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(query.filter_sort_entries(
            LongTermMemoryReadStore::list(self, usize::MAX)?,
            bm_core::util::current_unix_secs(),
        ))
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        let mut entries = self.current_long_term_entries()?;
        entries.compact_sort_by_key(|entry| Reverse(entry.updated_at));
        entries.truncate(limit);
        Ok(entries)
    }

    fn count(&self) -> Result<usize> {
        Ok(self.current_long_term_entries()?.len())
    }
}

impl RecallReadView {
    fn project_turn_from_header(
        &self,
        header: &bm_core::memory::TranscriptTurnHeader,
    ) -> Result<TranscriptTurnRecord> {
        let mut items = Vec::new();
        if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
            for seq in header.first_item_seq..=header.last_item_seq {
                let item_key = bm_core::memory::TranscriptItemRecord::storage_key_for(
                    &header.key,
                    &header.mounted_subject_id,
                    seq,
                );
                if let Some(item) = self.json::<bm_core::memory::TranscriptItemRecord>(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                    &item_key,
                )? {
                    if item.turn_id == header.turn_id {
                        items.push(item);
                    }
                }
            }
        }
        bm_core::memory::project_settled_turn_record(header, &items, |blob_key| {
            Ok(self
                .blob(
                    crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                    blob_key,
                )
                .map(|bytes| bytes.to_vec()))
        })
    }

    fn materialized_transcript_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        page_id: u64,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        let mut records = Vec::new();
        let page_id_string = format!("{page_id:020}");
        let page_key = ConversationTranscriptPageIndex::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            &page_id_string,
            std::iter::empty(),
        )?
        .physical_key;
        let page = self
            .json::<ConversationTranscriptPageIndex>(
                ConversationTranscriptPageIndex::NAMESPACE,
                &page_key,
            )?
            .ok_or_else(|| {
                Error::config(
                    "recall_read_view",
                    "conversation head references a missing transcript page",
                )
            })?;
        page.validate()?;
        for entry in page.entries {
            let header = self
                .json::<bm_core::memory::TranscriptTurnHeader>(&entry.namespace, &entry.key)?
                .ok_or_else(|| {
                    Error::config(
                        "recall_read_view",
                        "transcript page references a missing turn",
                    )
                })?;
            if header.key != *key || header.mounted_subject_id != mounted_subject_id {
                return Err(Error::config(
                    "recall_read_view",
                    "conversation transcript owner differs from requested subject",
                ));
            }
            records.push(self.project_turn_from_header(&header)?);
        }
        records.compact_sort_by_key(|record| record.sequence);
        Ok(records)
    }
}

impl ConversationTranscriptStore for RecallReadView {
    fn canonical_conversation_counts(
        &self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<(usize, usize)> {
        use crate::store_internal::transcript_query::{
            catalog_head_key, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        };
        let head = self.json::<bm_core::memory::ConversationCatalogHead>(
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &catalog_head_key(key, subject),
        )?;
        Ok(head.map_or((0, 0), |head| {
            (
                usize::try_from(head.turn_count).unwrap_or(usize::MAX),
                usize::try_from(head.message_count).unwrap_or(usize::MAX),
            )
        }))
    }

    fn append_canonical_turn_intent(
        &self,
        _intent: &bm_core::memory::CanonicalTurnAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.reject_write()
    }

    fn append_turn_intent(
        &self,
        _intent: &TranscriptAppendIntent,
    ) -> Result<TranscriptCommitReport> {
        self.reject_write()
    }

    fn remember_conversation_alias(&self, _alias: &TranscriptConversationAlias) -> Result<()> {
        self.reject_write()
    }

    fn resolve_conversation_alias(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<Option<String>> {
        let metas = self.json_docs::<bm_core::memory::ConversationMeta>(
            crate::store_internal::unified_transcript::CONVERSATION_META_NAMESPACE,
        )?;
        let matched = metas
            .into_iter()
            .filter(|meta| {
                meta.key.memory_space_id == memory_space_id
                    && meta.mounted_subject_id == mounted_subject_id
                    && meta.key.channel_id == channel_id
                    && meta.external_thread_id.as_deref() == Some(chat_id)
            })
            .max_by(|a, b| {
                a.updated_at
                    .cmp(&b.updated_at)
                    .then_with(|| a.key.conversation_id.cmp(&b.key.conversation_id))
            });
        Ok(matched.map(|meta| meta.key.conversation_id))
    }

    fn get_turn(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> Result<Option<TranscriptTurnRecord>> {
        let Some(header) = self.json::<bm_core::memory::TranscriptTurnHeader>(
            crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
            &bm_core::memory::TranscriptTurnHeader::storage_key_for(
                key,
                mounted_subject_id,
                turn_id,
            ),
        )?
        else {
            return Ok(None);
        };
        if header.turn_phase.is_open() {
            return Ok(None);
        }
        self.project_turn_from_header(&header).map(Some)
    }

    fn list_turns(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        let physical_key = ConversationRecallManifest::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            0,
            0,
        )?
        .physical_key;
        let Some(head) = self.json::<ConversationRecallManifest>(
            ConversationRecallManifest::NAMESPACE,
            &physical_key,
        )?
        else {
            return Ok(Vec::new());
        };
        head.validate()?;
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
        let page_size = u64::try_from(CONVERSATION_TRANSCRIPT_PAGE_SIZE).unwrap_or(u64::MAX);
        let first_page = first_sequence.saturating_sub(1) / page_size;
        let mut records = Vec::new();
        for page_id in first_page..head.page_count {
            records.extend(
                self.materialized_transcript_page(key, mounted_subject_id, page_id)?
                    .into_iter()
                    .filter(|r| r.sequence >= first_sequence),
            );
        }
        records.compact_sort_by_key(|record| record.sequence);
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
        let physical_key = ConversationRecallManifest::build(
            1,
            &key.memory_space_id,
            mounted_subject_id,
            &key.channel_id,
            &key.conversation_id,
            0,
            0,
        )?
        .physical_key;
        let head = self.json::<ConversationRecallManifest>(
            ConversationRecallManifest::NAMESPACE,
            &physical_key,
        )?;
        let Some(head) = head else {
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        };
        use crate::store_internal::transcript_query::{
            catalog_head_key, TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        };
        let catalog = self
            .json::<bm_core::memory::ConversationCatalogHead>(
                TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                &catalog_head_key(key, mounted_subject_id),
            )?
            .ok_or_else(|| {
                Error::config("recall_read_view", "pinned transcript has no catalog head")
            })?;
        if !catalog.may_contain(scope) {
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        }
        let limit = catalog.recent_visible_message_limit(view, limit);
        let page_count = head.page_count;
        crate::store_internal::transcript_window::recent_session_slice(
            key,
            scope,
            view,
            limit,
            page_count,
            |page| self.materialized_transcript_page(key, mounted_subject_id, page),
        )
    }

    fn list_conversation_catalog(
        &self,
        subject: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage> {
        let heads = self.archive_candidate_heads(subject, query)?;
        if !self
            .archive_catalog
            .as_ref()
            .is_some_and(|catalog| catalog.complete && catalog.heads.len() <= query.limit)
        {
            return Err(Error::config(
                "store_catalog_read_session",
                "complete directory exceeds the materialized archive window",
            ));
        }
        Ok(ConversationCatalogCandidatePage {
            heads,
            has_more: false,
            next_cursor: None,
        })
    }

    fn archive_candidate_heads(
        &self,
        subject: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        query.validate()?;
        let catalog = self.archive_catalog.as_ref().ok_or_else(|| {
            Error::config(
                "store_catalog_read_session",
                "archive window was not materialized",
            )
        })?;
        if catalog.space != query.memory_space_id
            || catalog.subject != subject
            || Some(catalog.channel.as_str()) != query.channel_id.as_deref()
            || query.cursor.is_some()
            || query.lifecycle != bm_core::memory::TranscriptCatalogLifecycle::ActiveAndArchived
        {
            return Err(Error::config(
                "store_catalog_read_session",
                "archive window does not match the governed scope",
            ));
        }
        Ok(catalog.heads.iter().take(query.limit).cloned().collect())
    }

    fn query_transcript_timeline(
        &self,
        _mounted_subject_id: &str,
        _query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage> {
        Err(Error::config(
            "recall_read_view",
            "timeline candidates require the Store query-index read owner",
        ))
    }

    fn search_transcript(
        &self,
        _mounted_subject_id: &str,
        _query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        Err(Error::config(
            "recall_read_view",
            "search candidates require the Store query-index read owner",
        ))
    }

    fn query_transcript_activity(
        &self,
        _mounted_subject_id: &str,
        _query: &TranscriptActivityQuery,
    ) -> Result<TranscriptActivityCandidateReport> {
        Err(Error::config(
            "recall_read_view",
            "activity candidates require the Store query-index read owner",
        ))
    }

    fn turn_count(&self, key: &ConversationKey, mounted_subject_id: &str) -> Result<usize> {
        self.canonical_conversation_counts(key, mounted_subject_id)
            .map(|(turns, _)| turns)
    }

    fn list_turns_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<TranscriptTurnPage> {
        let records = self.list_turns(key, mounted_subject_id, usize::MAX)?;
        let start = cursor
            .map(|cursor| {
                cursor.parse::<usize>().map_err(|_| {
                    Error::config("recall_read_view", "bounded transcript cursor is invalid")
                })
            })
            .transpose()?
            .unwrap_or(0);
        let end = start.saturating_add(limit.max(1)).min(records.len());
        Ok(TranscriptTurnPage {
            key: key.clone(),
            turns: records[start..end].to_vec(),
            next_cursor: (end < records.len()).then(|| end.to_string()),
            has_more: end < records.len(),
        })
    }

    fn upsert_transcript_attrs(
        &self,
        _key: &ConversationKey,
        _mounted_subject_id: &str,
        _attrs: &[TranscriptAttrEnvelope],
    ) -> Result<TranscriptAttrWriteReport> {
        self.reject_write()
    }

    fn list_transcript_attrs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<TranscriptAttrEnvelope>> {
        let mut attrs = self.json_docs::<TranscriptAttrEnvelope>("conversation_transcript_attr")?;
        attrs.retain(|attr| {
            attr.target.key == *key && turn_id.is_none_or(|turn_id| attr.target.turn_id == turn_id)
        });
        for attr in &attrs {
            let turn = self
                .get_turn(key, mounted_subject_id, &attr.target.turn_id)?
                .ok_or_else(|| {
                    Error::config(
                        "recall_read_view",
                        "transcript attr target owner is missing",
                    )
                })?;
            attr.validate_for_record(&turn)?;
        }
        attrs.compact_sort_by(|left, right| left.attr_id.cmp(&right.attr_id));
        Ok(attrs)
    }

    fn append_derived_memory_ref(
        &self,
        _key: &ConversationKey,
        _derived: &DerivedMemoryRef,
    ) -> Result<()> {
        self.reject_write()
    }

    fn list_derived_memory_refs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<DerivedMemoryRef>> {
        let mut refs = self.json_docs::<DerivedMemoryRef>("conversation_transcript_derived_ref")?;
        refs.retain(|derived| {
            derived.source.memory_space_id == key.memory_space_id
                && derived.source.channel_id == key.channel_id
                && derived.source.conversation_id == key.conversation_id
                && turn_id.is_none_or(|turn_id| derived.source.turn_id == turn_id)
        });
        for derived in &refs {
            let owner = derived
                .subject_id
                .as_deref()
                .or(derived.source.subject_id.as_deref());
            if owner != Some(mounted_subject_id)
                || derived
                    .subject_id
                    .as_deref()
                    .zip(derived.source.subject_id.as_deref())
                    .is_some_and(|(owner, source_owner)| owner != source_owner)
            {
                return Err(Error::config(
                    "recall_read_view",
                    "transcript derived owner differs from requested subject",
                ));
            }
        }
        Ok(refs)
    }

    fn apply_lifecycle_request(
        &self,
        _mounted_subject_id: &str,
        _request: &TranscriptLifecycleRequest,
    ) -> Result<TranscriptLifecycleReport> {
        self.reject_write()
    }

    fn redacted_replay(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
        view: TranscriptReplayView,
    ) -> Result<RedactedTranscriptSlice> {
        let records = self.list_turns(key, mounted_subject_id, limit)?;
        let attrs = self.list_transcript_attrs(key, mounted_subject_id, None)?;
        Ok(RedactedTranscriptSlice::from_records_with_attrs(
            key.clone(),
            view,
            &records,
            &attrs,
        ))
    }
}
