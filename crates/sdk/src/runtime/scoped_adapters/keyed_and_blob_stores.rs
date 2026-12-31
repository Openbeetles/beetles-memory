//! Scoped adapters for active keyed/blob stores over `MemoryStorage`.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    ExecutionState, LongTermMemoryExtractionState, MemoryStore, RemindAtStore, ScopedRecordStore,
    WorldSense,
};
#[cfg(feature = "nonproduction-replay-harness")]
use bm_core::memory::{SessionMessage, SessionStore};
use bm_core::platform::{SkillMetaStore, SkillStorage, StateFs};
use bm_core::reminder::ReminderItem;
use bm_core::task::{TaskItem, TaskQuery, TaskStore};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::runtime::recall_store::evidence_and_bindings::plan_archive_blob_put;
use crate::storage::types::{MemoryStoreEvent, MemoryStoreEventKind, Mutation, WriteBatch};

use super::{
    current_unix_secs, next_event_id, stable_hash_bytes_hex, stable_hash_json,
    ScopedStoragePlatform,
};

pub(crate) fn triple_key(a: &str, b: &str, c: &str) -> String {
    format!("{a}::{b}::{c}")
}

impl StateFs for ScopedStoragePlatform {
    fn read(&self, rel_path: &str) -> Result<Option<Vec<u8>>> {
        self.storage().get_blob("state_fs", rel_path)
    }

    fn write(&self, rel_path: &str, data: &[u8]) -> Result<()> {
        self.blob_put("state_fs", rel_path, data)
    }

    fn remove(&self, rel_path: &str) -> Result<()> {
        self.blob_delete("state_fs", rel_path).map(|_| ())
    }

    fn list_dir(&self, rel_path: &str) -> Result<Vec<String>> {
        let trimmed = rel_path.trim_end_matches('/');
        let prefix = if trimmed.is_empty() {
            String::new()
        } else {
            format!("{trimmed}/")
        };
        let mut out = self.storage().with_snapshot(|snap| {
            Ok(snap
                .list_blob_keys_prefix("state_fs", &prefix)?
                .into_iter()
                .filter_map(|key| key.strip_prefix(&prefix).map(ToString::to_string))
                .collect::<Vec<_>>())
        })?;
        out.compact_sort();
        Ok(out)
    }
}

impl SkillStorage for ScopedStoragePlatform {
    fn list_names(&self) -> Result<Vec<String>> {
        self.storage()
            .with_snapshot(|snap| snap.list_blob_keys_prefix("skills", ""))
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        Ok(self.storage().get_blob("skills", name)?.unwrap_or_default())
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        self.blob_put("skills", name, content)
    }

    fn remove(&self, name: &str) -> Result<()> {
        self.blob_delete("skills", name).map(|_| ())
    }
}

impl SkillMetaStore for ScopedStoragePlatform {
    fn read_meta(&self) -> Result<(Vec<String>, Vec<String>)> {
        self.storage().with_snapshot(|snap| {
            let order = snap
                .get_json("skill_meta", "order")?
                .map(bm_core::compact_runtime::json::from_value)
                .transpose()
                .map_err(|e| Error::config("skill_meta", e.to_string()))?
                .unwrap_or_default();
            let disabled = snap
                .get_json("skill_meta", "disabled")?
                .map(bm_core::compact_runtime::json::from_value)
                .transpose()
                .map_err(|e| Error::config("skill_meta", e.to_string()))?
                .unwrap_or_default();
            Ok((order, disabled))
        })
    }

    fn write_meta(&self, order: &[String], disabled: &[String]) -> Result<()> {
        let order_val = bm_core::compact_runtime::json::to_value(order)
            .map_err(|e| Error::config("skill_meta", e.to_string()))?;
        let disabled_val = bm_core::compact_runtime::json::to_value(disabled)
            .map_err(|e| Error::config("skill_meta", e.to_string()))?;
        let ts = current_unix_secs();
        let order_ev = MemoryStoreEvent::new(
            next_event_id("put"),
            MemoryStoreEventKind::MemoryWrite,
            self.event_scope().clone(),
            ts,
        )
        .with_plane("skill_meta")
        .with_record_key("order")
        .with_content_hash(stable_hash_json(&order_val)?);
        let disabled_ev = MemoryStoreEvent::new(
            next_event_id("put"),
            MemoryStoreEventKind::MemoryWrite,
            self.event_scope().clone(),
            ts,
        )
        .with_plane("skill_meta")
        .with_record_key("disabled")
        .with_content_hash(stable_hash_json(&disabled_val)?);
        let batch = WriteBatch::new(next_event_id("tx-skill-meta"))
            .with_mutation(Mutation::PutJson {
                namespace: "skill_meta".to_string(),
                key: "order".to_string(),
                value: order_val,
            })
            .with_mutation(Mutation::PutJson {
                namespace: "skill_meta".to_string(),
                key: "disabled".to_string(),
                value: disabled_val,
            })
            .with_mutation(Mutation::AppendEvent(order_ev))
            .with_mutation(Mutation::AppendEvent(disabled_ev));
        self.storage().commit(batch)?;
        Ok(())
    }
}

impl ScopedStoragePlatform {
    fn put_archive_blob_with_index(&self, namespace: &str, key: &str, bytes: &[u8]) -> Result<()> {
        const STAGE: &str = "archive_recall_address";
        let _guard = self.lock_transaction(STAGE)?;
        let scope = self.event_scope();
        let batch = self.storage().with_snapshot(|snap| {
            let ts = current_unix_secs();
            let mut batch = WriteBatch::new(next_event_id("tx-archive-blob"));
            plan_archive_blob_put(
                snap,
                &scope.memory_space_id,
                &scope.subject_id,
                namespace,
                key,
                bytes,
                ts,
                &mut batch,
            )?;
            let blob_ev = MemoryStoreEvent::new(
                next_event_id("put-blob"),
                MemoryStoreEventKind::MemoryWrite,
                scope.clone(),
                ts,
            )
            .with_plane(namespace)
            .with_record_key(key)
            .with_content_hash(stable_hash_bytes_hex(bytes));
            batch.mutations.push(Mutation::AppendEvent(blob_ev));
            Ok(batch)
        })?;
        self.storage().commit(batch)?;
        Ok(())
    }
}

impl MemoryStore for ScopedStoragePlatform {
    fn get_memory(&self) -> Result<String> {
        Ok(self
            .storage()
            .get_blob("memory", "MEMORY.md")?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default())
    }

    fn set_memory(&self, content: &str) -> Result<()> {
        self.put_archive_blob_with_index("memory", "MEMORY.md", content.as_bytes())
    }

    fn list_daily_note_names(&self, recent_n: usize) -> Result<Vec<String>> {
        let mut names = self
            .storage()
            .with_snapshot(|snap| snap.list_blob_keys_prefix("daily", ""))?;
        names.compact_sort_by(|a, b| b.cmp(a));
        names.truncate(recent_n);
        Ok(names)
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        Ok(self
            .storage()
            .get_blob("daily", name)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default())
    }

    fn write_daily_note(&self, name: &str, content: &str) -> Result<()> {
        self.put_archive_blob_with_index("daily", name, content.as_bytes())
    }
}

trait PlatformScopedRecord: Serialize + DeserializeOwned {
    const NAMESPACE: &'static str;
}

impl PlatformScopedRecord for ExecutionState {
    const NAMESPACE: &'static str = "execution_state";
}
impl PlatformScopedRecord for LongTermMemoryExtractionState {
    const NAMESPACE: &'static str = "long_term_extraction_state";
}
impl PlatformScopedRecord for WorldSense {
    const NAMESPACE: &'static str = "world_sense";
}

impl<T: PlatformScopedRecord> ScopedRecordStore<T> for ScopedStoragePlatform {
    fn get(&self, key: &str) -> Result<Option<T>> {
        self.json_get(T::NAMESPACE, key)
    }

    fn set(&self, key: &str, value: &T) -> Result<()> {
        self.json_put(T::NAMESPACE, key, value)
    }

    fn clear(&self, key: &str) -> Result<()> {
        self.json_delete(T::NAMESPACE, key).map(|_| ())
    }
}

impl RemindAtStore for ScopedStoragePlatform {
    fn get(&self, channel: &str, chat_id: &str, id: &str) -> Result<Option<ReminderItem>> {
        self.json_get("remind_at", &triple_key(channel, chat_id, id))
    }

    fn upsert(&self, reminder: &ReminderItem) -> Result<()> {
        self.json_put(
            "remind_at",
            &triple_key(&reminder.channel, &reminder.chat_id, &reminder.id),
            reminder,
        )
    }

    fn delete(&self, channel: &str, chat_id: &str, id: &str) -> Result<bool> {
        self.json_delete("remind_at", &triple_key(channel, chat_id, id))
    }

    fn list_due(&self, now_unix_secs: u64, limit: usize) -> Result<Vec<ReminderItem>> {
        let mut items = self.json_list::<ReminderItem>("remind_at", usize::MAX)?;
        items.retain(|item| item.at_unix_secs > 0 && item.at_unix_secs <= now_unix_secs);
        items.compact_sort_by_key(|item| item.at_unix_secs);
        items.truncate(limit);
        Ok(items)
    }

    fn delete_due(&self, reminder: &ReminderItem) -> Result<bool> {
        self.json_delete(
            "remind_at",
            &triple_key(&reminder.channel, &reminder.chat_id, &reminder.id),
        )
    }

    fn next_due_at(&self) -> Result<Option<u64>> {
        let mut due_times = self
            .json_list::<ReminderItem>("remind_at", usize::MAX)?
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
    ) -> Result<Vec<ReminderItem>> {
        let mut items = self.json_list::<ReminderItem>("remind_at", usize::MAX)?;
        items.retain(|item| {
            item.channel == channel && item.chat_id == chat_id && item.at_unix_secs > now_unix_secs
        });
        items.compact_sort_by_key(|item| item.at_unix_secs);
        items.truncate(limit);
        Ok(items)
    }
}

impl TaskStore for ScopedStoragePlatform {
    fn list(&self, _channel: &str, _chat_id: &str, _query: TaskQuery) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<Option<TaskItem>> {
        Ok(None)
    }

    fn upsert(&self, _task: &TaskItem) -> Result<()> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> Result<bool> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn list_due_unnotified(&self, _now_unix_secs: u64, _limit: usize) -> Result<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn mark_due_notified(&self, _task: &TaskItem, _notified_at_unix_secs: u64) -> Result<bool> {
        Err(Error::config(
            "task",
            "legacy task namespace retired; use task_run",
        ))
    }

    fn next_due_at(&self) -> Result<Option<u64>> {
        Ok(None)
    }
}

#[cfg(feature = "nonproduction-replay-harness")]
impl SessionStore for ScopedStoragePlatform {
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
