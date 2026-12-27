//! Scoped adapters for `TaskRunStore`, `TaskArtifactStore`, and `TaskLearningStore`,
//! maintaining `ActiveTaskRunByChatIndex` and `TaskLearningByChatIndex` atomically.

use bm_core::compact_runtime::json::{from_value_ref, to_value};
use bm_core::compact_runtime::CompactSortExt;
use bm_core::task_execution::{
    TaskArtifactRecord, TaskArtifactStore, TaskLearningRecord, TaskLearningStore, TaskRunRecord,
    TaskRunStore,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::recall_store::evidence_and_bindings::append_recall_owner_scope_binding_closure;
use crate::runtime::recall_store::index::{
    decode_typed_recall_index, next_entry_revision, remove_recall_index_address,
    replace_recall_index_address, ActiveTaskRunByChatIndex, RecallIndexAddress,
    RecallIndexAddressKind, TaskLearningByChatIndex, TypedRecallIndex,
};
use crate::runtime::transcript_store::keys::{
    scoped_task_artifact_key, scoped_task_artifact_prefix, scoped_task_learning_key,
    scoped_task_run_key,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::types::{
    MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition, StoreEventScope, WriteBatch,
};

use super::{
    current_unix_secs, next_event_id, push_exact_json_precondition, stable_hash_json,
    ScopedStoragePlatform,
};

pub(super) fn load_typed_index_in_snapshot<T: TypedRecallIndex>(
    snap: &dyn StorageSnapshot,
    key: &str,
) -> Result<(Option<T>, Option<Value>)> {
    let Some(raw) = snap.get_json(T::NAMESPACE, key)? else {
        return Ok((None, None));
    };
    let index = decode_typed_recall_index::<T>(key, raw.clone())?;
    Ok((Some(index), Some(raw)))
}

pub(super) fn append_write_events_for_mutations(
    mutations: &mut Vec<Mutation>,
    preconditions: &[Precondition],
    scope: &StoreEventScope,
    tx_ts: u64,
) -> Result<()> {
    let mut events = Vec::new();
    for m in mutations.iter() {
        match m {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                events.push(
                    MemoryStoreEvent::new(
                        next_event_id("put"),
                        MemoryStoreEventKind::MemoryWrite,
                        scope.clone(),
                        tx_ts,
                    )
                    .with_plane(namespace)
                    .with_record_key(key)
                    .with_content_hash(stable_hash_json(value)?),
                );
            }
            Mutation::DeleteJson { namespace, key } => {
                let mut ev = MemoryStoreEvent::new(
                    next_event_id("del"),
                    MemoryStoreEventKind::MemoryDelete,
                    scope.clone(),
                    tx_ts,
                )
                .with_plane(namespace)
                .with_record_key(key);
                if let Some(expected) = preconditions.iter().find_map(|p| match p {
                    Precondition::JsonExact {
                        namespace: ns,
                        key: k,
                        expected,
                    } if ns == namespace && k == key => Some(expected),
                    _ => None,
                }) {
                    ev = ev.with_content_hash(stable_hash_json(expected)?);
                }
                events.push(ev);
            }
            _ => {}
        }
    }
    for ev in events {
        mutations.push(Mutation::AppendEvent(ev));
    }
    Ok(())
}

impl ScopedStoragePlatform {
    pub(crate) fn task_run_owner_key_for(&self, subject_id: &str, run_id: &str) -> String {
        scoped_task_run_key(&self.event_scope().memory_space_id, subject_id, run_id)
    }

    pub(crate) fn task_artifact_owner_key_for(
        &self,
        subject_id: &str,
        run_id: &str,
        artifact_id: &str,
    ) -> String {
        scoped_task_artifact_key(
            &self.event_scope().memory_space_id,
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
        scoped_task_learning_key(&self.event_scope().memory_space_id, subject_id, learning_id)
    }

    pub(crate) fn task_run_upsert_for_subject(
        &self,
        subject_id: &str,
        record: &TaskRunRecord,
    ) -> Result<()> {
        const STAGE: &str = "active_task_run_by_chat_index";
        let _guard = self.lock_transaction("active_task_run_by_chat_index_upsert")?;
        let owner_key = self.task_run_owner_key_for(subject_id, &record.run.run_id);
        let value = to_value(record).map_err(|e| Error::config(STAGE, e.to_string()))?;
        let space = &self.event_scope().memory_space_id;

        let batch = self.storage().with_snapshot(|snap| {
            let prev_raw = snap.get_json("task_run", &owner_key)?;
            let previous_record: Option<TaskRunRecord> = prev_raw
                .as_ref()
                .map(from_value_ref)
                .transpose()
                .map_err(|e| Error::config(STAGE, e.to_string()))?;
            let mut preconditions = Vec::new();
            let mut mutations = vec![Mutation::PutJson {
                namespace: "task_run".to_string(),
                key: owner_key.clone(),
                value: value.clone(),
            }];
            push_exact_json_precondition(&mut preconditions, "task_run", &owner_key, prev_raw)?;

            let mut moved_chat = false;
            if let Some(prev) = previous_record.as_ref().filter(|prev| {
                prev.run.source_channel != record.run.source_channel
                    || prev.run.source_chat_id != record.run.source_chat_id
            }) {
                moved_chat = true;
                let old_key = ActiveTaskRunByChatIndex::build(
                    1,
                    space,
                    &prev.run.source_channel,
                    &prev.run.source_chat_id,
                    std::iter::empty(),
                )?
                .physical_key;
                let (old, before) =
                    load_typed_index_in_snapshot::<ActiveTaskRunByChatIndex>(snap, &old_key)?;
                let old = old.ok_or_else(|| {
                    Error::config(STAGE, "task run exists without its prior chat index")
                })?;
                let next = ActiveTaskRunByChatIndex::build(
                    old.revision.saturating_add(1),
                    space,
                    &prev.run.source_channel,
                    &prev.run.source_chat_id,
                    remove_recall_index_address(
                        &old.entries,
                        RecallIndexAddressKind::Json,
                        "task_run",
                        &owner_key,
                    ),
                )?;
                push_exact_json_precondition(
                    &mut preconditions,
                    ActiveTaskRunByChatIndex::NAMESPACE,
                    &old_key,
                    before,
                )?;
                mutations.push(Mutation::PutJson {
                    namespace: ActiveTaskRunByChatIndex::NAMESPACE.to_string(),
                    key: old_key,
                    value: to_value(next).map_err(|e| Error::config(STAGE, e.to_string()))?,
                });
            }

            let new_key = ActiveTaskRunByChatIndex::build(
                1,
                space,
                &record.run.source_channel,
                &record.run.source_chat_id,
                std::iter::empty(),
            )?
            .physical_key;
            let (current, before) =
                load_typed_index_in_snapshot::<ActiveTaskRunByChatIndex>(snap, &new_key)?;
            if previous_record.is_some() && !moved_chat && current.is_none() {
                return Err(Error::config(
                    STAGE,
                    "task run exists without its required chat index",
                ));
            }
            let current_entries = current
                .as_ref()
                .map_or(&[][..], |idx| idx.entries.as_slice());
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
                    .map_or(1, |idx| idx.revision.saturating_add(1)),
                space,
                &record.run.source_channel,
                &record.run.source_chat_id,
                entries,
            )?;
            push_exact_json_precondition(
                &mut preconditions,
                ActiveTaskRunByChatIndex::NAMESPACE,
                &new_key,
                before,
            )?;
            mutations.push(Mutation::PutJson {
                namespace: ActiveTaskRunByChatIndex::NAMESPACE.to_string(),
                key: new_key,
                value: to_value(next).map_err(|e| Error::config(STAGE, e.to_string()))?,
            });

            let mut scope = self.event_scope().clone();
            scope.subject_id = subject_id.to_string();
            scope.channel.clone_from(&record.run.source_channel);
            scope.chat_id.clone_from(&record.run.source_chat_id);
            let mut batch = WriteBatch::new(next_event_id("tx-task-run"));
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            append_recall_owner_scope_binding_closure(snap, space, subject_id, &mut batch)?;
            append_write_events_for_mutations(
                &mut batch.mutations,
                &batch.preconditions,
                &scope,
                current_unix_secs(),
            )?;
            Ok(batch)
        })?;
        self.storage().commit(batch)?;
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
            &self.event_scope().memory_space_id,
            channel,
            chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        self.storage().with_snapshot(|snap| {
            let (Some(index), _) =
                load_typed_index_in_snapshot::<ActiveTaskRunByChatIndex>(snap, &index_key)?
            else {
                return Ok(Vec::new());
            };
            let mut records = Vec::with_capacity(index.entries.len());
            for entry in &index.entries {
                if !subject_prefix.is_empty() && !entry.key.starts_with(subject_prefix) {
                    continue;
                }
                if let Some(raw) = snap.get_json("task_run", &entry.key)? {
                    let record: TaskRunRecord = from_value_ref(&raw).map_err(|e| {
                        Error::config("active_task_run_by_chat_index", e.to_string())
                    })?;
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
        })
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
        let prefix =
            scoped_task_artifact_prefix(&self.event_scope().memory_space_id, subject_id, run_id);
        self.storage().with_snapshot(|snap| {
            let rows = snap.list_json_prefix("task_artifact", &prefix)?;
            let mut records = Vec::with_capacity(rows.len());
            for (_, raw) in rows {
                let record: TaskArtifactRecord = from_value_ref(&raw)
                    .map_err(|e| Error::config("task_artifact", e.to_string()))?;
                if record.artifact.run_id == run_id {
                    records.push(record);
                }
            }
            records.compact_sort_by_key(|record| std::cmp::Reverse(record.artifact.created_at));
            records.truncate(limit);
            Ok(records)
        })
    }
}

impl TaskRunStore for ScopedStoragePlatform {
    fn get(&self, run_id: &str) -> Result<Option<TaskRunRecord>> {
        let key = self.task_run_owner_key_for(&self.event_scope().subject_id, run_id);
        self.json_get("task_run", &key)
    }

    fn upsert(&self, record: &TaskRunRecord) -> Result<()> {
        self.task_run_upsert_for_subject(&self.event_scope().subject_id, record)
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskRunRecord>> {
        let prefix = self.task_run_owner_key_for(&self.event_scope().subject_id, "");
        let prefix = prefix
            .rsplit_once("run")
            .map(|(head, _)| head)
            .unwrap_or("");
        self.storage().with_snapshot(|snap| {
            let rows = snap.list_json_prefix("task_run", prefix)?;
            let mut records = Vec::with_capacity(rows.len());
            for (_, raw) in rows {
                let rec: TaskRunRecord =
                    from_value_ref(&raw).map_err(|e| Error::config("task_run", e.to_string()))?;
                records.push(rec);
            }
            records.compact_sort_by_key(|record| std::cmp::Reverse(record.run.updated_at));
            records.truncate(limit);
            Ok(records)
        })
    }

    fn list_active_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskRunRecord>> {
        self.task_run_list_active_for_chat_subject(
            &self.event_scope().subject_id,
            channel,
            chat_id,
            limit,
        )
    }
}

impl TaskArtifactStore for ScopedStoragePlatform {
    fn put(&self, record: &TaskArtifactRecord) -> Result<()> {
        self.task_artifact_put_for_subject(&self.event_scope().subject_id, record)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskArtifactRecord>> {
        self.task_artifact_list_for_run_subject(&self.event_scope().subject_id, run_id, limit)
    }

    fn delete(&self, run_id: &str, artifact_id: &str) -> Result<bool> {
        self.json_delete(
            "task_artifact",
            &self.task_artifact_owner_key_for(&self.event_scope().subject_id, run_id, artifact_id),
        )
    }
}

impl TaskLearningStore for ScopedStoragePlatform {
    fn get(&self, learning_id: &str) -> Result<Option<TaskLearningRecord>> {
        let key = self.task_learning_owner_key_for(&self.event_scope().subject_id, learning_id);
        self.json_get("task_learning", &key)
    }

    fn upsert(&self, record: &TaskLearningRecord) -> Result<()> {
        const STAGE: &str = "task_learning_by_chat_index";
        let _guard = self.lock_transaction("task_learning_by_chat_index_upsert")?;
        let owner_key =
            self.task_learning_owner_key_for(&self.event_scope().subject_id, &record.learning_id);
        let value = to_value(record).map_err(|e| Error::config(STAGE, e.to_string()))?;
        let space = &self.event_scope().memory_space_id;

        let batch = self.storage().with_snapshot(|snap| {
            let prev_raw = snap.get_json("task_learning", &owner_key)?;
            let previous_record: Option<TaskLearningRecord> = prev_raw
                .as_ref()
                .map(from_value_ref)
                .transpose()
                .map_err(|e| Error::config(STAGE, e.to_string()))?;
            let mut preconditions = Vec::new();
            let mut mutations = vec![Mutation::PutJson {
                namespace: "task_learning".to_string(),
                key: owner_key.clone(),
                value: value.clone(),
            }];
            push_exact_json_precondition(
                &mut preconditions,
                "task_learning",
                &owner_key,
                prev_raw,
            )?;

            let mut moved_chat = false;
            if let Some(prev) = previous_record.as_ref().filter(|prev| {
                prev.source_channel != record.source_channel
                    || prev.source_chat_id != record.source_chat_id
            }) {
                moved_chat = true;
                let old_key = TaskLearningByChatIndex::build(
                    1,
                    space,
                    &prev.source_channel,
                    &prev.source_chat_id,
                    std::iter::empty(),
                )?
                .physical_key;
                let (old, before) =
                    load_typed_index_in_snapshot::<TaskLearningByChatIndex>(snap, &old_key)?;
                let old = old.ok_or_else(|| {
                    Error::config(STAGE, "task learning exists without its prior chat index")
                })?;
                let next = TaskLearningByChatIndex::build(
                    old.revision.saturating_add(1),
                    space,
                    &prev.source_channel,
                    &prev.source_chat_id,
                    remove_recall_index_address(
                        &old.entries,
                        RecallIndexAddressKind::Json,
                        "task_learning",
                        &owner_key,
                    ),
                )?;
                push_exact_json_precondition(
                    &mut preconditions,
                    TaskLearningByChatIndex::NAMESPACE,
                    &old_key,
                    before,
                )?;
                mutations.push(Mutation::PutJson {
                    namespace: TaskLearningByChatIndex::NAMESPACE.to_string(),
                    key: old_key,
                    value: to_value(next).map_err(|e| Error::config(STAGE, e.to_string()))?,
                });
            }

            let new_key = TaskLearningByChatIndex::build(
                1,
                space,
                &record.source_channel,
                &record.source_chat_id,
                std::iter::empty(),
            )?
            .physical_key;
            let (current, before) =
                load_typed_index_in_snapshot::<TaskLearningByChatIndex>(snap, &new_key)?;
            if previous_record.is_some() && !moved_chat && current.is_none() {
                return Err(Error::config(
                    STAGE,
                    "task learning exists without its required chat index",
                ));
            }
            let current_entries = current
                .as_ref()
                .map_or(&[][..], |idx| idx.entries.as_slice());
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
                    .map_or(1, |idx| idx.revision.saturating_add(1)),
                space,
                &record.source_channel,
                &record.source_chat_id,
                replace_recall_index_address(current_entries, address),
            )?;
            push_exact_json_precondition(
                &mut preconditions,
                TaskLearningByChatIndex::NAMESPACE,
                &new_key,
                before,
            )?;
            mutations.push(Mutation::PutJson {
                namespace: TaskLearningByChatIndex::NAMESPACE.to_string(),
                key: new_key,
                value: to_value(next).map_err(|e| Error::config(STAGE, e.to_string()))?,
            });

            let mut scope = self.event_scope().clone();
            scope.channel.clone_from(&record.source_channel);
            scope.chat_id.clone_from(&record.source_chat_id);
            let mut batch = WriteBatch::new(next_event_id("tx-task-learning"));
            batch.preconditions = preconditions;
            batch.mutations = mutations;
            append_recall_owner_scope_binding_closure(snap, space, &scope.subject_id, &mut batch)?;
            append_write_events_for_mutations(
                &mut batch.mutations,
                &batch.preconditions,
                &scope,
                current_unix_secs(),
            )?;
            Ok(batch)
        })?;
        self.storage().commit(batch)?;
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let prefix = self.task_learning_owner_key_for(&self.event_scope().subject_id, "");
        let prefix = prefix
            .rsplit_once("learning")
            .map(|(head, _)| head)
            .unwrap_or("");
        self.storage().with_snapshot(|snap| {
            let rows = snap.list_json_prefix("task_learning", prefix)?;
            let mut records = Vec::with_capacity(rows.len());
            for (_, raw) in rows {
                let rec: TaskLearningRecord = from_value_ref(&raw)
                    .map_err(|e| Error::config("task_learning", e.to_string()))?;
                records.push(rec);
            }
            records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
            records.truncate(limit);
            Ok(records)
        })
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
        let subject_prefix = self.task_learning_owner_key_for(&self.event_scope().subject_id, "");
        let subject_prefix = subject_prefix
            .rsplit_once("learning")
            .map(|(head, _)| head)
            .unwrap_or("");
        let index_key = TaskLearningByChatIndex::build(
            1,
            &self.event_scope().memory_space_id,
            channel,
            chat_id,
            std::iter::empty(),
        )?
        .physical_key;
        self.storage().with_snapshot(|snap| {
            let (Some(index), _) =
                load_typed_index_in_snapshot::<TaskLearningByChatIndex>(snap, &index_key)?
            else {
                return Ok(Vec::new());
            };
            let mut records = Vec::with_capacity(index.entries.len());
            for entry in &index.entries {
                if !subject_prefix.is_empty() && !entry.key.starts_with(subject_prefix) {
                    continue;
                }
                if let Some(raw) = snap.get_json("task_learning", &entry.key)? {
                    let record: TaskLearningRecord = from_value_ref(&raw)
                        .map_err(|e| Error::config("task_learning_by_chat_index", e.to_string()))?;
                    if record.source_channel == channel && record.source_chat_id == chat_id {
                        records.push(record);
                    }
                }
            }
            records.compact_sort_by_key(|record| std::cmp::Reverse(record.observed_at));
            records.truncate(limit);
            Ok(records)
        })
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = TaskLearningStore::list_recent(self, usize::MAX)?;
        records.retain(|record| record.run_id == run_id);
        records.truncate(limit);
        Ok(records)
    }
}
