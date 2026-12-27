//! All 10 read-only `bm-core` store trait implementations on `RecallReadView`.

use std::cmp::Reverse;

use bm_core::agent::{ActiveWorkRecord, ActiveWorkStore};
use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    filter_and_rank_long_term_entries, sort_continuity_capsules_by_recency, ContinuityCapsule,
    ContinuityCapsuleDraft, ContinuityCapsuleScopeKind, ContinuityCapsuleStore,
    ContinuityCapsuleWriteOutcome, GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef,
    LongTermMemoryEntry, LongTermMemoryQuery, LongTermMemoryReadStore, MemoryStore,
    SessionSummaryStore, TranscriptTurnHeader, TurnLedger, TurnLedgerStore,
};
use bm_core::platform::SkillStorage;
use bm_core::task_execution::{TaskLearningRecord, TaskLearningStore, TaskRunRecord, TaskRunStore};
use bm_core::{Error, Result};

use crate::runtime::transcript_store::compaction::{
    stored_checkpoint_matches_live_state, StoredCheckpoint,
};
use crate::storage::schema::{
    COMPACTION_CHECKPOINT_NAMESPACE, CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};

use super::view::RecallReadView;

impl SessionSummaryStore for RecallReadView {
    fn get(&self, chat_id: &str) -> Result<Option<String>> {
        Ok(self.get_with_count(chat_id)?.map(|(summary, _)| summary))
    }

    fn set(&self, _chat_id: &str, _summary: &str) -> Result<()> {
        self.reject_write()
    }

    fn get_with_count(&self, chat_id: &str) -> Result<Option<(String, usize)>> {
        let checkpoints = self.json_docs::<StoredCheckpoint>(COMPACTION_CHECKPOINT_NAMESPACE)?;
        let mut live = Vec::new();
        for stored in checkpoints {
            if (stored.chat_id == chat_id || stored.checkpoint.key.conversation_id == chat_id)
                && stored_checkpoint_matches_live_state(&stored, &mut |ns, key| {
                    Ok(self.json_value(ns, key).cloned())
                })?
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
        let headers =
            self.json_docs::<TranscriptTurnHeader>(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)?;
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
        sort_continuity_capsules_by_recency(&mut values);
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
        Ok(filter_and_rank_long_term_entries(
            entries,
            query,
            source_chat_id,
            bm_core::util::current_unix_secs(),
            Some(limit),
        ))
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        let owner_ref =
            GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, id.to_string());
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
