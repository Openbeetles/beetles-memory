use super::llm::parse_self_runtime_decision;

use super::*;

use crate::error::Result as BeetleResult;

use crate::memory::{
    ContinuityCapsule, ContinuityCapsuleDraft, ContinuityCapsuleSource, ContinuityCapsuleStore,
    LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemorySlot, MemoryStore, MemorySystemKind,
};

use crate::platform::SkillStorage;

use crate::task::{TaskItem, TaskQuery};

use crate::task_execution::{
    TaskArtifactRecord, TaskArtifactStore, TaskLearningKind, TaskLearningRecord, TaskLearningRoute,
    TaskLearningStore, TaskPlan, TaskRun, TaskRunKind, TaskRunRecord, TaskRunStatus, TaskRunStore,
};

use crate::{
    llm::{LlmResponse, StopReason},
    platform::ResponseBody,
};

use serde_json::json;

use std::collections::HashMap;

use std::sync::{atomic::AtomicUsize, atomic::Ordering, Mutex};

#[derive(Default)]
struct PlanningWriteSpy {
    writes: AtomicUsize,
    values: Mutex<HashMap<String, serde_json::Value>>,
    garden: Mutex<HashMap<String, crate::memory::PrivateGardenDoc>>,
    capsules: Mutex<Vec<ContinuityCapsule>>,
    learning: Mutex<HashMap<String, TaskLearningRecord>>,
    task_runs: Mutex<HashMap<String, TaskRunRecord>>,
    artifacts: Mutex<HashMap<String, TaskArtifactRecord>>,
    skills: Mutex<HashMap<String, Vec<u8>>>,
    notes: Mutex<HashMap<String, String>>,
    relationship_reads: Mutex<Vec<(String, String)>>,
}

impl PlanningWriteSpy {
    fn key(owner: &str, scope_id: &str) -> String {
        format!("{owner}:{scope_id}")
    }

    fn seed<T: Serialize>(&self, owner: &str, scope_id: &str, value: &T) {
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                Self::key(owner, scope_id),
                serde_json::to_value(value).expect("serialize planning spy seed"),
            );
    }

    fn get_typed<T: serde::de::DeserializeOwned>(
        &self,
        owner: &str,
        scope_id: &str,
    ) -> BeetleResult<Option<T>> {
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&Self::key(owner, scope_id))
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| crate::error::Error::config("planning_spy", error.to_string()))
    }

    fn set_typed<T: Serialize>(&self, owner: &str, scope_id: &str, value: &T) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                Self::key(owner, scope_id),
                serde_json::to_value(value).map_err(|error| {
                    crate::error::Error::config("planning_spy", error.to_string())
                })?,
            );
        Ok(())
    }

    fn clear_typed(&self, owner: &str, scope_id: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&Self::key(owner, scope_id));
        Ok(())
    }
}

trait SpyRecord: Serialize + serde::de::DeserializeOwned {
    const OWNER: &'static str;
}

impl SpyRecord for crate::memory::SelfModel {
    const OWNER: &'static str = "self_model";
}
impl SpyRecord for crate::memory::SelfAuthoredCore {
    const OWNER: &'static str = "self_authored_core";
}
impl SpyRecord for crate::memory::CoreRevisionLedger {
    const OWNER: &'static str = "core_revision_ledger";
}
impl SpyRecord for crate::memory::WorldSense {
    const OWNER: &'static str = "world_sense";
}
impl SpyRecord for crate::memory::OuterVoice {
    const OWNER: &'static str = "outer_voice";
}
impl SpyRecord for crate::memory::AutonomyStrategy {
    const OWNER: &'static str = "autonomy_strategy";
}
impl SpyRecord for crate::memory::InnerLife {
    const OWNER: &'static str = "inner_life";
}
impl SpyRecord for crate::memory::SelfContinuity {
    const OWNER: &'static str = "self_continuity";
}
impl SpyRecord for crate::memory::FeltSignificance {
    const OWNER: &'static str = "felt_significance";
}
impl SpyRecord for crate::memory::TemperamentContinuity {
    const OWNER: &'static str = "temperament_continuity";
}
impl SpyRecord for crate::memory::InnerConflict {
    const OWNER: &'static str = "inner_conflict";
}
impl SpyRecord for crate::memory::PrivateDocWorkspace {
    const OWNER: &'static str = "private_doc";
}
impl SpyRecord for crate::memory::MentalPrivacyState {
    const OWNER: &'static str = "mental_privacy";
}
impl SpyRecord for crate::memory::RelationshipConstitution {
    const OWNER: &'static str = "relationship_constitution";
}
impl SpyRecord for crate::memory::RelationshipPortfolio {
    const OWNER: &'static str = "relationship_portfolio";
}
impl SpyRecord for crate::memory::RelationshipTopology {
    const OWNER: &'static str = "relationship_topology";
}
impl SpyRecord for crate::memory::ExecutionState {
    const OWNER: &'static str = "execution_state";
}

impl<T: SpyRecord> ScopedRecordStore<T> for PlanningWriteSpy {
    fn get(&self, scope_id: &str) -> BeetleResult<Option<T>> {
        self.get_typed(T::OWNER, scope_id)
    }

    fn set(&self, scope_id: &str, value: &T) -> BeetleResult<()> {
        self.set_typed(T::OWNER, scope_id, value)
    }

    fn clear(&self, scope_id: &str) -> BeetleResult<()> {
        self.clear_typed(T::OWNER, scope_id)
    }
}

impl TurnLedgerStore for PlanningWriteSpy {
    fn get(&self, scope_id: &str) -> BeetleResult<Option<crate::memory::TurnLedger>> {
        self.get_typed("turn_ledger", scope_id)
    }

    fn set(&self, scope_id: &str, value: &crate::memory::TurnLedger) -> BeetleResult<()> {
        self.set_typed("turn_ledger", scope_id, value)
    }

    fn clear(&self, scope_id: &str) -> BeetleResult<()> {
        self.clear_typed("turn_ledger", scope_id)
    }
}

impl SessionStore for PlanningWriteSpy {
    fn append(&self, _chat_id: &str, _role: &str, _content: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn load_recent(
        &self,
        _chat_id: &str,
        _n: usize,
    ) -> BeetleResult<Vec<crate::memory::SessionMessage>> {
        Ok(Vec::new())
    }

    fn clear(&self, _chat_id: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn list_chat_ids(&self) -> BeetleResult<Vec<String>> {
        Ok(Vec::new())
    }
}

impl SessionSummaryStore for PlanningWriteSpy {
    fn get(&self, _chat_id: &str) -> BeetleResult<Option<String>> {
        Ok(None)
    }

    fn set(&self, _chat_id: &str, _summary: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl TurnContinuityEvidenceStore for PlanningWriteSpy {
    fn append(
        &self,
        _chat_id: &str,
        _evidence: &crate::memory::TurnContinuityEvidence,
    ) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn clear(&self, _chat_id: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn list_recent(
        &self,
        _chat_id: &str,
        _limit: usize,
    ) -> BeetleResult<Vec<crate::memory::TurnContinuityEvidence>> {
        Ok(Vec::new())
    }

    fn recent_persona_evidence(
        &self,
        chat_id: &str,
    ) -> BeetleResult<Option<crate::memory::RecentPersonaEvidence>> {
        self.get_typed("recent_persona_evidence", chat_id)
    }

    fn recent_subject_persona_evidence(
        &self,
        subject_id: &str,
    ) -> BeetleResult<Option<crate::memory::RecentPersonaEvidence>> {
        self.get_typed("subject_persona_evidence", subject_id)
    }
}

impl crate::memory::LongTermMemoryStore for PlanningWriteSpy {
    fn upsert_many(&self, _drafts: &[LongTermMemoryDraft], _now_secs: u64) -> BeetleResult<usize> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }

    fn recall(
        &self,
        _query: &str,
        _source_chat_id: Option<&str>,
        _limit: usize,
    ) -> BeetleResult<Vec<LongTermMemoryEntry>> {
        Ok(Vec::new())
    }

    fn get(&self, _id: &str) -> BeetleResult<Option<LongTermMemoryEntry>> {
        Ok(None)
    }

    fn list(&self, _limit: usize) -> BeetleResult<Vec<LongTermMemoryEntry>> {
        Ok(Vec::new())
    }

    fn delete(&self, _id: &str) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }

    fn delete_slot(&self, _slot: &LongTermMemorySlot) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }

    fn count(&self) -> BeetleResult<usize> {
        Ok(0)
    }
}

impl ContinuityCapsuleStore for PlanningWriteSpy {
    fn upsert_many(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> BeetleResult<crate::memory::ContinuityCapsuleWriteOutcome> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        let mut entries = self
            .capsules
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Ok(crate::memory::apply_continuity_capsule_drafts(
            &mut entries,
            drafts,
            now_secs,
        ))
    }

    fn get(&self, capsule_id: &str) -> BeetleResult<Option<ContinuityCapsule>> {
        Ok(self
            .capsules
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .find(|capsule| capsule.capsule_id == capsule_id)
            .cloned())
    }

    fn list(&self, limit: usize) -> BeetleResult<Vec<ContinuityCapsule>> {
        Ok(self
            .capsules
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    fn count(&self) -> BeetleResult<usize> {
        Ok(self
            .capsules
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len())
    }
}

impl PrivateGardenStore for PlanningWriteSpy {
    fn list(
        &self,
        _mounted_subject_id: &str,
        limit: usize,
    ) -> BeetleResult<Vec<crate::memory::PrivateGardenDocRecord>> {
        let mut records = self
            .garden
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .map(|document| crate::memory::PrivateGardenDocRecord {
                path: document.path.clone(),
                updated_at: document.updated_at,
                revision: document.revision,
                bytes: document.content.len(),
                preview: crate::memory::build_private_garden_preview(&document.content),
            })
            .collect::<Vec<_>>();
        records.truncate(limit);
        Ok(records)
    }

    fn read(
        &self,
        _mounted_subject_id: &str,
        doc_path: &str,
    ) -> BeetleResult<Option<crate::memory::PrivateGardenDoc>> {
        Ok(self
            .garden
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(doc_path)
            .cloned())
    }

    fn write(
        &self,
        _mounted_subject_id: &str,
        doc_path: &str,
        content: &str,
        now_secs: u64,
    ) -> BeetleResult<crate::memory::PrivateGardenDocRecord> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        let document = crate::memory::PrivateGardenDoc {
            path: doc_path.to_string(),
            content: content.to_string(),
            updated_at: now_secs,
            revision: 1,
        };
        self.garden
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(doc_path.to_string(), document.clone());
        Ok(crate::memory::PrivateGardenDocRecord {
            path: document.path,
            updated_at: document.updated_at,
            revision: document.revision,
            bytes: document.content.len(),
            preview: crate::memory::build_private_garden_preview(&document.content),
        })
    }

    fn move_doc(
        &self,
        _mounted_subject_id: &str,
        from_path: &str,
        to_path: &str,
        now_secs: u64,
    ) -> BeetleResult<Option<crate::memory::PrivateGardenDocRecord>> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        let mut docs = self
            .garden
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(mut document) = docs.remove(from_path) else {
            return Ok(None);
        };
        document.path = to_path.to_string();
        document.updated_at = now_secs;
        document.revision = document.revision.saturating_add(1);
        docs.insert(to_path.to_string(), document.clone());
        Ok(Some(crate::memory::PrivateGardenDocRecord {
            path: document.path,
            updated_at: document.updated_at,
            revision: document.revision,
            bytes: document.content.len(),
            preview: crate::memory::build_private_garden_preview(&document.content),
        }))
    }

    fn delete(&self, _mounted_subject_id: &str, doc_path: &str) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .garden
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(doc_path)
            .is_some())
    }
}

impl MemoryStore for PlanningWriteSpy {
    fn get_memory(&self) -> BeetleResult<String> {
        Ok(self
            .values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get("legacy_memory")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    fn set_memory(&self, content: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.values
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert("legacy_memory".to_string(), json!(content));
        Ok(())
    }

    fn list_daily_note_names(&self, recent_n: usize) -> BeetleResult<Vec<String>> {
        let mut names = self
            .notes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        names.sort_by(|left, right| right.cmp(left));
        names.truncate(recent_n);
        Ok(names)
    }

    fn get_daily_note(&self, name: &str) -> BeetleResult<String> {
        Ok(self
            .notes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    fn write_daily_note(&self, name: &str, content: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.notes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(name.to_string(), content.to_string());
        Ok(())
    }
}

impl SkillStorage for PlanningWriteSpy {
    fn list_names(&self) -> BeetleResult<Vec<String>> {
        Ok(self
            .skills
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .keys()
            .cloned()
            .collect())
    }

    fn read(&self, name: &str) -> BeetleResult<Vec<u8>> {
        Ok(self
            .skills
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    fn write(&self, name: &str, content: &[u8]) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.skills
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(name.to_string(), content.to_vec());
        Ok(())
    }

    fn remove(&self, name: &str) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.skills
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(name);
        Ok(())
    }
}

impl RemindAtStore for PlanningWriteSpy {
    fn get(
        &self,
        _channel: &str,
        _chat_id: &str,
        _id: &str,
    ) -> BeetleResult<Option<crate::reminder::ReminderItem>> {
        Ok(None)
    }

    fn upsert(&self, _reminder: &crate::reminder::ReminderItem) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }

    fn list_due(
        &self,
        _now_unix_secs: u64,
        _limit: usize,
    ) -> BeetleResult<Vec<crate::reminder::ReminderItem>> {
        Ok(Vec::new())
    }

    fn delete_due(&self, _reminder: &crate::reminder::ReminderItem) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }

    fn list_upcoming(
        &self,
        _channel: &str,
        _chat_id: &str,
        _now_unix_secs: u64,
        _limit: usize,
    ) -> BeetleResult<Vec<crate::reminder::ReminderItem>> {
        Ok(Vec::new())
    }
}

impl crate::task::TaskStore for PlanningWriteSpy {
    fn list(
        &self,
        _channel: &str,
        _chat_id: &str,
        _query: TaskQuery,
    ) -> BeetleResult<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn get(&self, _channel: &str, _chat_id: &str, _id: &str) -> BeetleResult<Option<TaskItem>> {
        Ok(None)
    }

    fn upsert(&self, _task: &TaskItem) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn delete(&self, _channel: &str, _chat_id: &str, _id: &str) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }

    fn list_due_unnotified(
        &self,
        _now_unix_secs: u64,
        _limit: usize,
    ) -> BeetleResult<Vec<TaskItem>> {
        Ok(Vec::new())
    }

    fn mark_due_notified(
        &self,
        _task: &TaskItem,
        _notified_at_unix_secs: u64,
    ) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }
}

impl TaskRunStore for PlanningWriteSpy {
    fn get(&self, run_id: &str) -> BeetleResult<Option<TaskRunRecord>> {
        Ok(self
            .task_runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(run_id)
            .cloned())
    }

    fn upsert(&self, record: &TaskRunRecord) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.task_runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(record.run.run_id.clone(), record.clone());
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> BeetleResult<Vec<TaskRunRecord>> {
        Ok(self
            .task_runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .take(limit)
            .cloned()
            .collect())
    }

    fn list_active_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> BeetleResult<Vec<TaskRunRecord>> {
        Ok(self
            .task_runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .filter(|record| {
                record.run.source_channel == channel
                    && record.run.source_chat_id == chat_id
                    && !record.run.status.is_terminal()
            })
            .take(limit)
            .cloned()
            .collect())
    }
}

impl TaskArtifactStore for PlanningWriteSpy {
    fn put(&self, record: &TaskArtifactRecord) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.artifacts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(record.artifact.artifact_id.clone(), record.clone());
        Ok(())
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> BeetleResult<Vec<TaskArtifactRecord>> {
        Ok(self
            .artifacts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .filter(|record| record.artifact.run_id == run_id)
            .take(limit)
            .cloned()
            .collect())
    }

    fn delete(&self, _run_id: &str, artifact_id: &str) -> BeetleResult<bool> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .artifacts
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(artifact_id)
            .is_some())
    }
}

impl TaskLearningStore for PlanningWriteSpy {
    fn get(&self, learning_id: &str) -> BeetleResult<Option<TaskLearningRecord>> {
        Ok(self
            .learning
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(learning_id)
            .cloned())
    }

    fn upsert(&self, record: &TaskLearningRecord) -> BeetleResult<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.learning
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(record.learning_id.clone(), record.clone());
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> BeetleResult<Vec<TaskLearningRecord>> {
        Ok(self
            .learning
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .take(limit)
            .cloned()
            .collect())
    }

    fn list_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> BeetleResult<Vec<TaskLearningRecord>> {
        Ok(self
            .learning
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .filter(|record| record.source_channel == channel && record.source_chat_id == chat_id)
            .take(limit)
            .cloned()
            .collect())
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> BeetleResult<Vec<TaskLearningRecord>> {
        Ok(self
            .learning
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .filter(|record| record.run_id == run_id)
            .take(limit)
            .cloned()
            .collect())
    }
}

struct PlanningNullHttp;

impl LlmHttpClient for PlanningNullHttp {
    fn do_post(
        &mut self,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: &[u8],
    ) -> BeetleResult<(u16, ResponseBody)> {
        panic!("planning test LLM must not use the HTTP transport")
    }
}

struct PlanningHoldLlm;

struct InitialSubjectModelLlm {
    model_calls: AtomicUsize,
    response: &'static str,
}

impl LlmClient for InitialSubjectModelLlm {
    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        system: &str,
        messages: &[Message],
        _tools: Option<&[crate::llm::ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> BeetleResult<LlmResponse> {
        let content = if system == crate::memory::SELF_MODEL_SYSTEM_PROMPT {
            self.model_calls.fetch_add(1, Ordering::SeqCst);
            let prompt = &messages[0].content;
            assert!(prompt.contains("truth_before_comfort"));
            for excluded in [
                "TASK_SENTINEL",
                "TOOL_SENTINEL",
                "RAW_TURN_SENTINEL",
                "Recent Transcript",
                "Shared Factual Grounding",
            ] {
                assert!(
                    !prompt.contains(excluded),
                    "initial model received {excluded}"
                );
            }
            self.response
        } else {
            "{}"
        };
        Ok(LlmResponse {
            content: content.into(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

impl LlmClient for PlanningHoldLlm {
    fn chat(
        &self,
        _http: &mut dyn LlmHttpClient,
        _system: &str,
        _messages: &[Message],
        _tools: Option<&[crate::llm::ToolSpec]>,
        _tool_choice: ToolChoicePolicy,
    ) -> BeetleResult<LlmResponse> {
        Ok(LlmResponse {
            content: "{}".to_string(),
            stop_reason: StopReason::EndTurn,
            tool_calls: None,
        })
    }
}

fn sample_self_state() -> SelfState {
    SelfState {
        memory_space: crate::memory::SelfMemorySpaceState {
            kernel_chars_used: 900,
            kernel_chars_limit: 1000,
            garden_docs_used: 6,
            garden_docs_limit: 8,
            garden_bytes_used: 800,
            garden_bytes_limit: 1024,
            bottleneck: SelfMemorySpaceBottleneck::Kernel,
            pressure: SelfMemorySpacePressure::Tight,
            governance_posture: crate::memory::SelfMemoryGovernancePosture::Prune,
            recent_activity: crate::memory::SelfMemorySpaceActivity::Growing,
            last_internal_change_at: 10,
        },
        inner_state: crate::memory::SelfInnerState {
            inner_life_chars_used: 80,
            inner_life_chars_limit: 240,
            self_continuity_chars_used: 80,
            self_continuity_chars_limit: 240,
        },
        autonomy: crate::memory::SelfAutonomyState {
            last_user_turn_at: 10,
            last_autonomy_run_at: 20,
            status: crate::memory::SelfAutonomyStatus::Active,
            health_score: 90,
            strategy_chars_used: 120,
            strategy_chars_limit: 512,
            strategy_mode: "consolidate".to_string(),
            strategy_focus: "trim drift".to_string(),
            self_model_tendency: AutonomyGovernanceTendency::Retain,
            private_docs_tendency: AutonomyGovernanceTendency::Compress,
            private_garden_tendency: AutonomyGovernanceTendency::Cleanup,
            idle_enabled: true,
            idle_interval_secs: 900,
        },
    }
}

impl SubjectSoulRelationshipRuntimeReadStore for PlanningWriteSpy {
    fn get(
        &self,
        mounted_subject_id: &str,
        relationship_id: &str,
    ) -> Result<Option<SubjectSoulRelationshipRuntimeInputV1>> {
        self.relationship_reads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((mounted_subject_id.to_string(), relationship_id.to_string()));
        self.get_typed("relationship_runtime_input", relationship_id)
    }
}

fn planning_test_context(stores: &PlanningWriteSpy) -> SelfRuntimeContext<'_> {
    SelfRuntimeContext {
        learning: crate::memory::authorization::SubjectLearningScope::fixture("test"),
        mounted_subject_id: "agent:test",
        active_relationship_id: None,
        perceptions: &[],
        resource_snapshot: None,
        host_environment: None,
        system_event_watermark: None,
        memory_system_kind: MemorySystemKind::LinuxFull,
        session_store: stores,
        memory_store: stores,
        session_summary_store: stores,
        execution_state_store: stores,
        long_term_memory_store: stores,
        continuity_capsule_store: stores,
        self_model_store: stores,
        self_authored_core_store: stores,
        core_revision_ledger_store: stores,
        relationship_constitutional_read_store: stores,
        private_doc_store: stores,
        private_garden_store: stores,
        inner_life_store: stores,
        self_continuity_store: stores,
        felt_significance_store: stores,
        temperament_continuity_store: stores,
        inner_conflict_store: stores,
        relationship_portfolio_store: stores,
        relationship_topology_store: stores,
        world_sense_store: stores,
        autonomy_strategy_store: stores,
        outer_voice_store: stores,
        mental_privacy_store: stores,
        remind_store: stores,
        task_store: stores,
        task_run_store: stores,
        task_artifact_store: stores,
        task_learning_store: stores,
        turn_continuity_evidence_store: stores,
        turn_ledger_store: stores,
        skill_storage: stores,
    }
}

fn stable_relationship_persona_evidence() -> crate::memory::RecentPersonaEvidence {
    crate::memory::RecentPersonaEvidence {
        sampled_turns: 4,
        meaningful_turns: 4,
        // This Core planning fixture represents two established relationship
        // signals: an observed governance order and a bounded posture. Values
        // belonging to the subject must not supply the relationship signal.
        repeated_priority_order: [
            "self_authored_core",
            "boundary",
            "user_contract",
            "relationship",
            "task",
            "resources",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        repeated_relationship_posture: "warm but bounded".to_string(),
        updated_at: 99,
        ..crate::memory::RecentPersonaEvidence::default()
    }
}

fn active_relationship_runtime_input(
    relationship_id: &str,
) -> SubjectSoulRelationshipRuntimeInputV1 {
    let clauses = crate::memory::RelationshipSourceClausesV1 {
        disclosure_ceiling: crate::memory::RelationshipDisclosureCeilingV1::GovernedSummary,
        access_constraints: Vec::new(),
        truth_commitments: vec!["be truthful".to_string()],
        mutual_boundary_commitments: Vec::new(),
        repair_commitments: Vec::new(),
    };
    let mut contribution = crate::memory::RelationshipSourceContributionV1 {
        contributor_subject_id: "human:test".to_string(),
        clauses: clauses.clone(),
        provenance: crate::memory::RelationshipSourceProvenanceV1 {
            source: crate::memory::RelationshipSourceAuthorityKindV1::HumanRelationshipCommitment,
            source_subject_id: "human:test".to_string(),
            source_asserted_at: Some(1),
            recorded_at: 1,
            evidence_digest: "a".repeat(64),
        },
        contribution_digest: String::new(),
    };
    contribution
        .refresh_digest()
        .expect("relationship contribution digest");
    let mut source = crate::memory::RelationshipSourceConstitutionV1 {
        schema_version: crate::memory::SUBJECT_SOUL_SCHEMA_VERSION,
        memory_space_id: "space:test".to_string(),
        relationship_id: relationship_id.to_string(),
        mounted_subject_id: "agent:test".to_string(),
        counterparty_subject_ids: vec!["human:test".to_string()],
        revision: 1,
        supersedes_revision: None,
        state: crate::memory::RelationshipSourceStateV1::Active,
        clauses,
        contributions: vec![contribution],
        content_digest: String::new(),
    };
    source.refresh_digest().expect("relationship source digest");
    SubjectSoulRelationshipRuntimeInputV1 {
        source,
        current_material: None,
        stored_projection: None,
    }
}

fn sample_distillation_snapshot() -> PersonaDistillationSnapshot {
    PersonaDistillationSnapshot {
        private_material_at: 20,
        boundary_state_at: 18,
        world_context_at: 17,
        world_sense_at: 16,
        autonomy_strategy_at: 17,
        subject_persona_evidence_at: 19,
        recent_persona_evidence_at: 19,
        self_model_at: 10,
        self_authored_core_at: 9,
        self_continuity_at: 10,
        outer_voice_at: 9,
        has_inner_life: true,
        has_world_sense: true,
        has_autonomy_strategy: true,
        has_subject_persona_evidence: true,
        has_recent_persona_evidence: true,
    }
}

#[derive(Default)]
struct StubTaskLearningStore {
    records: Mutex<HashMap<String, TaskLearningRecord>>,
}

impl StubTaskLearningStore {
    fn with_records(records: Vec<TaskLearningRecord>) -> Self {
        let map = records
            .into_iter()
            .map(|record| (record.learning_id.clone(), record))
            .collect();
        Self {
            records: Mutex::new(map),
        }
    }
}

impl TaskLearningStore for StubTaskLearningStore {
    fn get(&self, learning_id: &str) -> BeetleResult<Option<TaskLearningRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(learning_id)
            .cloned())
    }

    fn upsert(&self, record: &TaskLearningRecord) -> BeetleResult<()> {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(record.learning_id.clone(), record.clone());
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> BeetleResult<Vec<TaskLearningRecord>> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect::<Vec<_>>();
        records.sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> BeetleResult<Vec<TaskLearningRecord>> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|record| record.source_channel == channel && record.source_chat_id == chat_id)
            .cloned()
            .collect::<Vec<_>>();
        records.sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> BeetleResult<Vec<TaskLearningRecord>> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|record| record.run_id == run_id)
            .cloned()
            .collect::<Vec<_>>();
        records.sort_by_key(|record| std::cmp::Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }
}

struct StubTaskRunStore {
    records: HashMap<String, TaskRunRecord>,
}

impl StubTaskRunStore {
    fn new(records: Vec<TaskRunRecord>) -> Self {
        Self {
            records: records
                .into_iter()
                .map(|record| (record.run.run_id.clone(), record))
                .collect(),
        }
    }
}

impl TaskRunStore for StubTaskRunStore {
    fn get(&self, run_id: &str) -> BeetleResult<Option<TaskRunRecord>> {
        Ok(self.records.get(run_id).cloned())
    }

    fn upsert(&self, _record: &TaskRunRecord) -> BeetleResult<()> {
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> BeetleResult<Vec<TaskRunRecord>> {
        let mut records = self.records.values().cloned().collect::<Vec<_>>();
        records.sort_by_key(|record| std::cmp::Reverse(record.run.updated_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_active_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> BeetleResult<Vec<TaskRunRecord>> {
        let mut records = self
            .records
            .values()
            .filter(|record| {
                record.run.source_channel == channel
                    && record.run.source_chat_id == chat_id
                    && record.run.status.is_active()
            })
            .cloned()
            .collect::<Vec<_>>();
        records.sort_by_key(|record| std::cmp::Reverse(record.run.updated_at));
        records.truncate(limit);
        Ok(records)
    }
}

#[derive(Default)]
struct StubTaskArtifactStore;

impl TaskArtifactStore for StubTaskArtifactStore {
    fn put(&self, _record: &TaskArtifactRecord) -> BeetleResult<()> {
        Ok(())
    }

    fn list_for_run(&self, _run_id: &str, _limit: usize) -> BeetleResult<Vec<TaskArtifactRecord>> {
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct StubLongTermMemoryStore {
    drafts: Mutex<Vec<LongTermMemoryDraft>>,
}

#[derive(Default)]
pub(super) struct StubContinuityCapsuleStore {
    entries: Mutex<Vec<ContinuityCapsule>>,
}

impl ContinuityCapsuleStore for StubContinuityCapsuleStore {
    fn upsert_many(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> BeetleResult<crate::memory::ContinuityCapsuleWriteOutcome> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Ok(crate::memory::apply_continuity_capsule_drafts(
            &mut entries,
            drafts,
            now_secs,
        ))
    }

    fn get(&self, capsule_id: &str) -> BeetleResult<Option<ContinuityCapsule>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|entry| entry.capsule_id == capsule_id)
            .cloned())
    }

    fn list(&self, limit: usize) -> BeetleResult<Vec<ContinuityCapsule>> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    fn count(&self) -> BeetleResult<usize> {
        Ok(self.entries.lock().unwrap_or_else(|e| e.into_inner()).len())
    }
}

impl crate::memory::LongTermMemoryStore for StubLongTermMemoryStore {
    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], _now_secs: u64) -> BeetleResult<usize> {
        self.drafts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(drafts);
        Ok(drafts.len())
    }

    fn recall(
        &self,
        _query: &str,
        _source_chat_id: Option<&str>,
        _limit: usize,
    ) -> BeetleResult<Vec<LongTermMemoryEntry>> {
        Ok(Vec::new())
    }

    fn get(&self, _id: &str) -> BeetleResult<Option<LongTermMemoryEntry>> {
        Ok(None)
    }

    fn list(&self, _limit: usize) -> BeetleResult<Vec<LongTermMemoryEntry>> {
        Ok(Vec::new())
    }

    fn delete(&self, _id: &str) -> BeetleResult<bool> {
        Ok(false)
    }

    fn delete_slot(&self, _slot: &LongTermMemorySlot) -> BeetleResult<bool> {
        Ok(false)
    }

    fn count(&self) -> BeetleResult<usize> {
        Ok(self.drafts.lock().unwrap_or_else(|e| e.into_inner()).len())
    }
}

#[derive(Default)]
struct StubSkillStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl SkillStorage for StubSkillStorage {
    fn list_names(&self) -> BeetleResult<Vec<String>> {
        Ok(self
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect())
    }

    fn read(&self, name: &str) -> BeetleResult<Vec<u8>> {
        Ok(self
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    fn write(&self, name: &str, content: &[u8]) -> BeetleResult<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), content.to_vec());
        Ok(())
    }

    fn remove(&self, name: &str) -> BeetleResult<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        Ok(())
    }
}

#[derive(Default)]
struct StubMemoryStore;

impl MemoryStore for StubMemoryStore {
    fn get_memory(&self) -> BeetleResult<String> {
        Ok(String::new())
    }

    fn set_memory(&self, _content: &str) -> BeetleResult<()> {
        Ok(())
    }

    fn list_daily_note_names(&self, _recent_n: usize) -> BeetleResult<Vec<String>> {
        Ok(Vec::new())
    }

    fn get_daily_note(&self, _name: &str) -> BeetleResult<String> {
        Ok(String::new())
    }

    fn write_daily_note(&self, _name: &str, _content: &str) -> BeetleResult<()> {
        Ok(())
    }
}

fn sample_task_run_record(run_id: &str, status: TaskRunStatus, now_secs: u64) -> TaskRunRecord {
    TaskRunRecord {
        run: TaskRun {
            run_id: run_id.to_string(),
            kind: TaskRunKind::TaskExecution,
            source_channel: "chat_channel".to_string(),
            source_chat_id: "chat-1".to_string(),
            user_request: "Summarize the fix path".to_string(),
            title: "release fix".to_string(),
            status,
            current_step_id: "s1".to_string(),
            planner_reason: String::new(),
            final_summary: String::new(),
            failure_reason: String::new(),
            plan_revision: 1,
            created_at: now_secs,
            updated_at: now_secs,
            finished_at: now_secs,
        },
        plan: TaskPlan {
            goal: "finish release recovery".to_string(),
            completion_definition: "root cause and stable procedure recorded".to_string(),
            risk_notes: Vec::new(),
            ordered_steps: Vec::new(),
        },
    }
}

fn sample_task_learning_record(
    learning_id: &str,
    run_id: &str,
    kind: TaskLearningKind,
    route: TaskLearningRoute,
    topic: &str,
    summary: &str,
    content: &str,
    observed_at: u64,
) -> TaskLearningRecord {
    TaskLearningRecord {
        learning_id: learning_id.to_string(),
        source_channel: "chat_channel".to_string(),
        source_chat_id: "chat-1".to_string(),
        run_id: run_id.to_string(),
        step_id: "s1".to_string(),
        kind,
        route,
        run_status: TaskRunStatus::Completed,
        topic: topic.to_string(),
        summary: summary.to_string(),
        content: content.to_string(),
        memory_kind: Some(crate::memory::LongTermMemoryKind::Task),
        review_summary: "review accepted".to_string(),
        source_artifact_ids: vec!["a1".to_string(), "a2".to_string()],
        provenance: "self_runtime".to_string(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: match kind {
            TaskLearningKind::ReusableProcedure => match route {
                TaskLearningRoute::RuntimeSkill => {
                    Some(crate::task_execution::TaskLearningCandidateState::Promoted)
                }
                TaskLearningRoute::Rejected => {
                    Some(crate::task_execution::TaskLearningCandidateState::Rejected)
                }
                _ => Some(crate::task_execution::TaskLearningCandidateState::Observed),
            },
            _ => None,
        },
        candidate_state_updated_at: observed_at,
        last_failure_reason: String::new(),
        observed_at,
    }
}

fn sample_loaded_self_runtime_state() -> LoadedSelfRuntimeState {
    LoadedSelfRuntimeState {
        load_health: SelfRuntimeLoadHealth::default(),
        summary_text: None,
        execution_state: None,
        self_model: None,
        self_authored_core: None,
        core_revision_ledger: None,
        core_revision_governance: CoreRevisionGovernanceDigest::default(),
        private_docs: None,
        private_garden_docs: Vec::new(),
        inner_life: None,
        self_continuity: None,
        subject_shell: None,
        felt_significance: None,
        temperament_continuity: None,
        inner_conflict: None,
        relationship_portfolio: None,
        relationship_topology: None,
        relationship_constitutional_input: None,
        relationship_constitution: None,
        world_sense: None,
        autonomy_strategy: None,
        outer_voice: None,
        mental_privacy_state: None,
        recent_persona_evidence: None,
        subject_persona_evidence: None,
        sandbox_probe_text: None,
        active_relationship_scope_id: "rel:chat_channel:chat-1".to_string(),
        active_relationship_channel: "chat_channel".to_string(),
        prior_user_channel: "chat_channel".to_string(),
        world_snapshot: crate::memory::WorldSnapshot {
            now_secs: 42,
            perceptions: Vec::new(),
            user_local_time: None,
            interaction_mode: "chat".to_string(),
            activity_rhythm: "active".to_string(),
            situational_pull: "coding".to_string(),
            resource_tension: "normal".to_string(),
            pressure: Some(PressureLevel::Normal),
            memory_available_bytes: None,
            storage_used_bytes: None,
            storage_total_bytes: None,
            network_online: None,
            host_user_idle_secs: None,
            active_agent_tasks: None,
            inbound_depth: None,
            outbound_depth: None,
            audio_recording: None,
            audio_playing: None,
            source_channel: "chat_channel".to_string(),
            open_tasks: 0,
            in_progress_tasks: 0,
            due_tasks: 0,
            high_priority_tasks: 0,
            upcoming_reminders: 0,
            next_reminder_at: 0,
            conversation_idle_secs: Some(0),
            autonomy_idle_secs: Some(0),
            system_event_watermark: None,
        },
        recent: Vec::new(),
    }
}

mod continuity;
mod part1;
mod part2;
mod review;
mod world_events;
