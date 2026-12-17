use super::*;

impl StorePlatform {
    pub(crate) fn task_run_owner_key_for(&self, subject_id: &str, run_id: &str) -> String {
        crate::store_internal::unified_transcript::scoped_task_run_key(
            &self.config.event_scope.memory_space_id,
            subject_id,
            run_id,
        )
    }

    pub(crate) fn task_artifact_owner_key_for(
        &self,
        subject_id: &str,
        run_id: &str,
        artifact_id: &str,
    ) -> String {
        crate::store_internal::unified_transcript::scoped_task_artifact_key(
            &self.config.event_scope.memory_space_id,
            subject_id,
            run_id,
            artifact_id,
        )
    }

    pub(crate) fn task_learning_owner_key_for(
        &self,
        subject_id: &str,
        learning_id: &str,
    ) -> String {
        crate::store_internal::unified_transcript::scoped_task_learning_key(
            &self.config.event_scope.memory_space_id,
            subject_id,
            learning_id,
        )
    }

    pub(crate) fn task_run_upsert_for_subject(
        &self,
        subject_id: &str,
        record: &TaskRunRecord,
    ) -> Result<()> {
        let _transaction_guard = self.lock_transaction("active_task_run_by_chat_index_upsert")?;
        let owner_key = self.task_run_owner_key_for(subject_id, &record.run.run_id);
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
        scope.subject_id = subject_id.to_string();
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

    pub(crate) fn task_run_list_active_for_chat_subject(
        &self,
        subject_id: &str,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskRunRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let subject_prefix = self.task_run_owner_key_for(subject_id, "");
        let subject_prefix = subject_prefix
            .rsplit_once("run")
            .map(|(head, _)| head)
            .unwrap_or("");
        let index_key = ActiveTaskRunByChatIndex::build(
            1,
            &self.config.event_scope.memory_space_id,
            channel,
            chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (Some(index), _) =
            self.load_typed_recall_index::<ActiveTaskRunByChatIndex>(&index_key)?
        else {
            return Ok(Vec::new());
        };
        let mut records = Vec::with_capacity(index.entries.len());
        for entry in &index.entries {
            if !subject_prefix.is_empty() && !entry.key.starts_with(subject_prefix) {
                continue;
            }
            if let Some(record) = self.json_get::<TaskRunRecord>("task_run", &entry.key)? {
                if record.run.source_channel == channel
                    && record.run.source_chat_id == chat_id
                    && record.run.status.is_active()
                {
                    records.push(record);
                }
            }
        }
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.run.updated_at));
        records.truncate(limit);
        Ok(records)
    }

    pub(crate) fn task_artifact_put_for_subject(
        &self,
        subject_id: &str,
        record: &TaskArtifactRecord,
    ) -> Result<()> {
        self.json_put(
            "task_artifact",
            &self.task_artifact_owner_key_for(
                subject_id,
                &record.artifact.run_id,
                &record.artifact.artifact_id,
            ),
            record,
        )
    }

    pub(crate) fn task_artifact_list_for_run_subject(
        &self,
        subject_id: &str,
        run_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskArtifactRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let prefix = crate::store_internal::unified_transcript::scoped_task_artifact_prefix(
            &self.config.event_scope.memory_space_id,
            subject_id,
            run_id,
        );
        let keys = self.engine.list_json_keys_by_prefix_window(
            "task_artifact",
            &prefix,
            None,
            usize::MAX,
        )?;
        let mut records = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(record) = self.json_get::<TaskArtifactRecord>("task_artifact", &key)? {
                if record.artifact.run_id == run_id {
                    records.push(record);
                }
            }
        }
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.artifact.created_at));
        records.truncate(limit);
        Ok(records)
    }
}

impl TaskRunStore for StorePlatform {
    fn get(&self, run_id: &str) -> Result<Option<TaskRunRecord>> {
        let key = self.task_run_owner_key_for(&self.config.event_scope.subject_id, run_id);
        self.json_get("task_run", &key)
    }

    fn upsert(&self, record: &TaskRunRecord) -> Result<()> {
        self.task_run_upsert_for_subject(&self.config.event_scope.subject_id, record)
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskRunRecord>> {
        let prefix = self.task_run_owner_key_for(&self.config.event_scope.subject_id, "");
        let prefix = prefix
            .rsplit_once("run")
            .map(|(head, _)| head)
            .unwrap_or("");
        let keys =
            self.engine
                .list_json_keys_by_prefix_window("task_run", prefix, None, usize::MAX)?;
        let mut records = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(rec) = self.json_get::<TaskRunRecord>("task_run", &key)? {
                records.push(rec);
            }
        }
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
        self.task_run_list_active_for_chat_subject(
            &self.config.event_scope.subject_id,
            channel,
            chat_id,
            limit,
        )
    }
}

impl TaskArtifactStore for StorePlatform {
    fn put(&self, record: &TaskArtifactRecord) -> Result<()> {
        self.task_artifact_put_for_subject(&self.config.event_scope.subject_id, record)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskArtifactRecord>> {
        self.task_artifact_list_for_run_subject(&self.config.event_scope.subject_id, run_id, limit)
    }

    fn delete(&self, run_id: &str, artifact_id: &str) -> Result<bool> {
        self.json_delete(
            "task_artifact",
            &self.task_artifact_owner_key_for(
                &self.config.event_scope.subject_id,
                run_id,
                artifact_id,
            ),
        )
    }
}

impl TaskLearningStore for StorePlatform {
    fn get(&self, learning_id: &str) -> Result<Option<TaskLearningRecord>> {
        let key =
            self.task_learning_owner_key_for(&self.config.event_scope.subject_id, learning_id);
        self.json_get("task_learning", &key)
    }

    fn upsert(&self, record: &TaskLearningRecord) -> Result<()> {
        let _transaction_guard = self.lock_transaction("task_learning_by_chat_index_upsert")?;
        let owner_key = self
            .task_learning_owner_key_for(&self.config.event_scope.subject_id, &record.learning_id);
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
        let prefix = self.task_learning_owner_key_for(&self.config.event_scope.subject_id, "");
        let prefix = prefix
            .rsplit_once("learning")
            .map(|(head, _)| head)
            .unwrap_or("");
        let keys = self.engine.list_json_keys_by_prefix_window(
            "task_learning",
            prefix,
            None,
            usize::MAX,
        )?;
        let mut records = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(rec) = self.json_get::<TaskLearningRecord>("task_learning", &key)? {
                records.push(rec);
            }
        }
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
        if limit == 0 {
            return Ok(Vec::new());
        }
        let subject_prefix =
            self.task_learning_owner_key_for(&self.config.event_scope.subject_id, "");
        let subject_prefix = subject_prefix
            .rsplit_once("learning")
            .map(|(head, _)| head)
            .unwrap_or("");
        let index_key = TaskLearningByChatIndex::build(
            1,
            &self.config.event_scope.memory_space_id,
            channel,
            chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        let (Some(index), _) =
            self.load_typed_recall_index::<TaskLearningByChatIndex>(&index_key)?
        else {
            return Ok(Vec::new());
        };
        let mut records = Vec::with_capacity(index.entries.len());
        for entry in &index.entries {
            if !subject_prefix.is_empty() && !entry.key.starts_with(subject_prefix) {
                continue;
            }
            if let Some(record) =
                self.json_get::<TaskLearningRecord>("task_learning", &entry.key)?
            {
                if record.source_channel == channel && record.source_chat_id == chat_id {
                    records.push(record);
                }
            }
        }
        records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = TaskLearningStore::list_recent(self, usize::MAX)?;
        records.retain(|record| record.run_id == run_id);
        records.truncate(limit);
        Ok(records)
    }
}
