use super::*;
use crate::error::Result;
use crate::memory::{
    LongTermMemoryDraft, LongTermMemoryEntry, LongTermMemoryKind, LongTermMemorySlot,
    LongTermMemoryStore, MemoryStore,
};
use crate::platform::SkillStorage;
use crate::skills::{build_runtime_skill_recall_block, runtime_skill_name_for_topic};
use crate::task_execution::{TaskArtifactRecord, TaskRun, TaskRunKind, TaskRunStore};
use std::collections::HashMap;
use std::sync::Mutex;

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
    fn get(&self, learning_id: &str) -> Result<Option<TaskLearningRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(learning_id)
            .cloned())
    }

    fn upsert(&self, record: &TaskLearningRecord) -> Result<()> {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(record.learning_id.clone(), record.clone());
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect::<Vec<_>>();
        records.compact_sort_by_key(|record| Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|record| record.source_channel == channel && record.source_chat_id == chat_id)
            .cloned()
            .collect::<Vec<_>>();
        records.compact_sort_by_key(|record| Reverse(record.observed_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskLearningRecord>> {
        let mut records = self
            .records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|record| record.run_id == run_id)
            .cloned()
            .collect::<Vec<_>>();
        records.compact_sort_by_key(|record| Reverse(record.observed_at));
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
    fn get(&self, run_id: &str) -> Result<Option<TaskRunRecord>> {
        Ok(self.records.get(run_id).cloned())
    }

    fn upsert(&self, _record: &TaskRunRecord) -> Result<()> {
        Ok(())
    }

    fn list_recent(&self, limit: usize) -> Result<Vec<TaskRunRecord>> {
        let mut records = self.records.values().cloned().collect::<Vec<_>>();
        records.compact_sort_by_key(|record| Reverse(record.run.updated_at));
        records.truncate(limit);
        Ok(records)
    }

    fn list_active_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskRunRecord>> {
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
        records.compact_sort_by_key(|record| Reverse(record.run.updated_at));
        records.truncate(limit);
        Ok(records)
    }
}

#[derive(Default)]
struct StubTaskArtifactStore {
    deleted: Mutex<Vec<(String, String)>>,
}

impl TaskArtifactStore for StubTaskArtifactStore {
    fn put(&self, _record: &TaskArtifactRecord) -> Result<()> {
        Ok(())
    }

    fn list_for_run(&self, _run_id: &str, _limit: usize) -> Result<Vec<TaskArtifactRecord>> {
        Ok(Vec::new())
    }

    fn delete(&self, run_id: &str, artifact_id: &str) -> Result<bool> {
        self.deleted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((run_id.to_string(), artifact_id.to_string()));
        Ok(true)
    }
}

#[derive(Default)]
struct StubLongTermMemoryStore {
    drafts: Mutex<Vec<LongTermMemoryDraft>>,
}

impl LongTermMemoryStore for StubLongTermMemoryStore {
    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], _now_secs: u64) -> Result<usize> {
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
    ) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(Vec::new())
    }

    fn get(&self, _id: &str) -> Result<Option<LongTermMemoryEntry>> {
        Ok(None)
    }

    fn list(&self, _limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(Vec::new())
    }

    fn delete(&self, _id: &str) -> Result<bool> {
        Ok(false)
    }

    fn delete_slot(&self, _slot: &LongTermMemorySlot) -> Result<bool> {
        Ok(false)
    }

    fn count(&self) -> Result<usize> {
        Ok(self.drafts.lock().unwrap_or_else(|e| e.into_inner()).len())
    }
}

#[derive(Default)]
struct StubSkillStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl SkillStorage for StubSkillStorage {
    fn list_names(&self) -> Result<Vec<String>> {
        Ok(self
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect())
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        Ok(self
            .files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), content.to_vec());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<()> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        Ok(())
    }
}

#[derive(Default)]
struct StubMemoryStore {
    notes: Mutex<HashMap<String, String>>,
}

impl MemoryStore for StubMemoryStore {
    fn get_memory(&self) -> Result<String> {
        Ok(String::new())
    }

    fn set_memory(&self, _content: &str) -> Result<()> {
        Ok(())
    }

    fn list_daily_note_names(&self, _recent_n: usize) -> Result<Vec<String>> {
        Ok(self
            .notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect())
    }

    fn get_daily_note(&self, name: &str) -> Result<String> {
        Ok(self
            .notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    fn write_daily_note(&self, name: &str, content: &str) -> Result<()> {
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), content.to_string());
        Ok(())
    }
}

fn make_run_record(run_id: &str, status: TaskRunStatus, now_secs: u64) -> TaskRunRecord {
    TaskRunRecord {
        run: TaskRun {
            run_id: run_id.to_string(),
            kind: TaskRunKind::TaskExecution,
            source_channel: "chat_channel".to_string(),
            source_chat_id: "chat-1".to_string(),
            user_request: "Finish the migration".to_string(),
            title: "Migration task".to_string(),
            status,
            current_step_id: "s01".to_string(),
            planner_reason: "complex task".to_string(),
            final_summary: String::new(),
            failure_reason: String::new(),
            plan_revision: 1,
            created_at: now_secs,
            updated_at: now_secs,
            finished_at: now_secs,
        },
        plan: crate::task_execution::TaskPlan {
            goal: "Finish the migration".to_string(),
            completion_definition: "All required artifacts are produced".to_string(),
            risk_notes: Vec::new(),
            ordered_steps: vec![crate::task_execution::TaskStep {
                step_id: "s01".to_string(),
                title: "Inspect previous outcomes".to_string(),
                instruction: "Review prior work".to_string(),
                status: crate::task_execution::TaskStepStatus::Passed,
                tool_budget: 2,
                retry_budget: 1,
                expected_artifacts: Vec::new(),
                review_criteria: Vec::new(),
                attempt_count: 1,
                last_result_summary: String::new(),
                last_review_summary: String::new(),
                started_at: now_secs,
                finished_at: now_secs,
            }],
        },
    }
}

fn make_learning_record(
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
        step_id: "s01".to_string(),
        kind,
        route,
        run_status: TaskRunStatus::Completed,
        topic: topic.to_string(),
        summary: summary.to_string(),
        content: content.to_string(),
        memory_kind: Some(LongTermMemoryKind::Fact),
        review_summary: "reviewed".to_string(),
        source_artifact_ids: vec!["a01".to_string()],
        provenance: "run=tr001 step=s01 artifacts=a01".to_string(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: inferred_task_learning_candidate_state(kind, route),
        candidate_state_updated_at: observed_at,
        last_failure_reason: String::new(),
        observed_at,
    }
}

#[test]
fn task_learning_draft_requires_topic_and_content() {
    let err = normalize_task_learning_drafts(
        &mut vec![TaskLearningDraft {
            topic: String::new(),
            summary: String::new(),
            content: String::new(),
            memory_kind: None,
        }],
        "task_learning",
    )
    .unwrap_err();
    assert_eq!(err.stage(), "task_learning");
}

#[test]
fn task_learning_note_name_uses_run_date() {
    assert_eq!(
        task_learning_note_name(crate::util::ymdhms_to_epoch(2026, 4, 6, 8, 0, 0), "tr001"),
        "2026-04-06-task-tr001.md"
    );
}

#[test]
fn task_recall_bundle_includes_ranked_learning_hits() {
    let active_run = make_run_record("tr_active", TaskRunStatus::Running, 1_800_000_000);
    let store = StubTaskLearningStore::with_records(vec![
        make_learning_record(
            "tl1",
            "tr_old_1",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::RuntimeSkill,
            "apply_release_patch",
            "Previous successful release fix path",
            "1. inspect release diff\n2. patch rollback guards\n3. verify logs",
            1_800_000_010,
        ),
        make_learning_record(
            "tl2",
            "tr_old_2",
            TaskLearningKind::EvidenceOnly,
            TaskLearningRoute::ArchivedEvidence,
            "release_blocker",
            "Previous blocker evidence",
            "The last release failed because the guard missed a missing artifact.",
            1_800_000_000,
        ),
    ]);

    let bundle = build_task_recall_bundle(
        &active_run,
        &store,
        "chat_channel",
        "chat-1",
        "Need the release fix path",
        520,
    )
    .expect("task recall bundle should be built");

    assert!(bundle
        .rendered_text
        .contains("I learned from earlier work:"));
    assert!(!bundle.rendered_text.contains("## Task Recall Bundle"));
    assert!(!bundle.rendered_text.contains("runtime_skill"));
    assert!(!bundle.rendered_text.contains("route="));
    assert!(!bundle.entries.is_empty());
    for entry in &bundle.entries {
        assert!(bundle.rendered_text.contains(&entry.rendered_text));
        let record = store.get(&entry.learning_id).unwrap().unwrap();
        assert_eq!(
            entry.learning_digest,
            record.canonical_content_digest().unwrap()
        );
    }
    let first = &bundle.entries[0];
    let first_offset = bundle.rendered_text.find(&first.rendered_text).unwrap();
    let partial = build_task_recall_bundle(
        &active_run,
        &store,
        "chat_channel",
        "chat-1",
        "Need the release fix path",
        first_offset + first.rendered_text.len() - 1,
    );
    assert!(
        partial.is_none_or(|bundle| !bundle
            .entries
            .iter()
            .any(|entry| entry.learning_id == first.learning_id)),
        "a partially rendered entry cannot authorize usage feedback"
    );
    let mut changed = store.get(&first.learning_id).unwrap().unwrap();
    changed.content.push_str(" changed factual source");
    assert_ne!(
        first.learning_digest,
        changed.canonical_content_digest().unwrap()
    );
}

#[test]
fn task_learning_inspection_surfaces_route_counts_and_scored_hits() {
    let store = StubTaskLearningStore::with_records(vec![
        make_learning_record(
            "tl1",
            "tr_old_1",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::RuntimeSkill,
            "apply_release_patch",
            "Previous successful release fix path",
            "1. inspect release diff\n2. patch rollback guards\n3. verify logs",
            1_800_000_010,
        ),
        make_learning_record(
            "tl2",
            "tr_old_2",
            TaskLearningKind::DurableFact,
            TaskLearningRoute::CanonicalFactual,
            "release_root_cause",
            "The blocker came from a missing artifact guard",
            "Root cause: artifact guard was missing in the release pipeline.",
            1_800_000_000,
        ),
        make_learning_record(
            "tl3",
            "tr_old_3",
            TaskLearningKind::EvidenceOnly,
            TaskLearningRoute::ArchivedEvidence,
            "release_blocker",
            "Previous blocker evidence",
            "Observed warning logs and artifact mismatches during the failed rollout.",
            1_799_999_990,
        ),
    ]);

    let inspection = inspect_task_learning(
        &store,
        "chat_channel",
        "chat-1",
        "Need the release fix path",
    );

    assert_eq!(inspection.backend, "task_learning_heuristic");
    assert_eq!(inspection.route_counts.runtime_skill, 1);
    assert_eq!(inspection.route_counts.canonical_factual, 1);
    assert_eq!(inspection.route_counts.archived_evidence, 1);
    assert_eq!(inspection.related_hits.len(), inspection.scored_hits.len());
    assert!(inspection
        .scored_hits
        .iter()
        .any(|hit| hit.topic == "apply_release_patch"
            && hit
                .reasons
                .iter()
                .any(|reason| reason.contains("promoted procedure"))));
    assert!(inspection
        .scored_hits
        .iter()
        .any(|hit| hit.topic == "release_root_cause" && hit.score_breakdown.governance_score >= 5));

    // Content-only / review-summary-only corpus hits must still be recalled without FTS5 sidecar.
    let corpus_only = inspect_task_learning(
        &store,
        "chat_channel",
        "chat-1",
        "artifact mismatches rollout",
    );
    assert_eq!(corpus_only.backend, "task_learning_heuristic");
    assert!(
        corpus_only
            .scored_hits
            .iter()
            .any(|hit| hit.topic == "release_blocker" && hit.score_breakdown.lexical_score > 0),
        "content-only match must remain recallable in heuristic mode"
    );
}

#[test]
fn retrieve_task_learning_hits_prefers_same_run_and_exact_topic() {
    let store = StubTaskLearningStore::with_records(vec![
        make_learning_record(
            "tl_same_run",
            "tr_active",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::RuntimeSkill,
            "apply_release_patch",
            "Best matching release patch path",
            "1. inspect release diff\n2. patch rollback guards\n3. verify logs",
            1_800_000_020,
        ),
        make_learning_record(
            "tl_other_run",
            "tr_old",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::RuntimeSkill,
            "release_followup",
            "Another release task pattern",
            "Verify follow-up artifacts and logs.",
            1_800_000_030,
        ),
    ]);

    let hits = retrieve_task_learning_hits(
        &store,
        "chat_channel",
        "chat-1",
        Some("tr_active"),
        "apply_release_patch",
        4,
    );

    assert_eq!(hits[0].record.learning_id, "tl_same_run");
    assert!(hits[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("same active run")));
    assert!(hits[0]
        .reasons
        .iter()
        .any(|reason| reason.contains("exact topic overlap")));
}

#[test]
fn task_learning_maintenance_routes_pending_records_across_all_destinations() {
    let now_secs = crate::util::ymdhms_to_epoch(2026, 4, 6, 9, 0, 0);
    let run = make_run_record("tr001", TaskRunStatus::Completed, now_secs);
    let prior_procedure = make_learning_record(
        "tl_old_proc",
        "tr000",
        TaskLearningKind::ReusableProcedure,
        TaskLearningRoute::ArchivedEvidence,
        "apply_release_patch",
        "Stable release patch sequence",
        "1. inspect release diff\n2. patch rollback guards\n3. verify logs",
        now_secs.saturating_sub(60),
    );
    let pending_fact = make_learning_record(
        "tl_fact",
        "tr001",
        TaskLearningKind::DurableFact,
        TaskLearningRoute::Pending,
        "release_root_cause",
        "The failure came from a missing artifact guard",
        "Root cause: the release pipeline skipped an artifact presence guard.",
        now_secs,
    );
    let pending_procedure = make_learning_record(
        "tl_proc",
        "tr001",
        TaskLearningKind::ReusableProcedure,
        TaskLearningRoute::Pending,
        "apply_release_patch",
        "Stable release patch sequence",
        "1. inspect release diff\n2. patch rollback guards\n3. verify logs",
        now_secs,
    );
    let pending_evidence = make_learning_record(
        "tl_ev",
        "tr001",
        TaskLearningKind::EvidenceOnly,
        TaskLearningRoute::Pending,
        "release_observation",
        "Observed deployment output",
        "Observed warning logs and artifact mismatches during the failed rollout.",
        now_secs,
    );
    let mut pending_transient = make_learning_record(
        "tl_transient",
        "tr001",
        TaskLearningKind::TransientArtifact,
        TaskLearningRoute::Pending,
        "transient_tr001_a09",
        "Scratch output that should be pruned",
        "Temporary scratch content.",
        now_secs,
    );
    pending_transient.memory_kind = None;
    pending_transient.source_artifact_ids = vec!["a09".to_string()];

    let learning_store = StubTaskLearningStore::with_records(vec![
        prior_procedure.clone(),
        pending_fact.clone(),
        pending_procedure.clone(),
        pending_evidence.clone(),
        pending_transient.clone(),
    ]);
    let task_run_store = StubTaskRunStore::new(vec![
        make_run_record(
            "tr000",
            TaskRunStatus::Completed,
            now_secs.saturating_sub(60),
        ),
        run.clone(),
    ]);
    let task_artifact_store = StubTaskArtifactStore::default();
    let long_term_memory_store = StubLongTermMemoryStore::default();
    let skill_storage = StubSkillStorage::default();
    let memory_store = StubMemoryStore::default();

    let outcome = run_task_learning_maintenance(
        TaskLearningMaintenanceContext {
            task_run_store: &task_run_store,
            task_artifact_store: &task_artifact_store,
            task_learning_store: &learning_store,
            long_term_memory_store: &long_term_memory_store,
            skill_storage: &skill_storage,
            memory_store: &memory_store,
        },
        TaskLearningMaintenanceInput {
            controls: crate::memory::authorization::LearningControls::STANDARD,
            channel: "chat_channel",
            chat_id: "chat-1",
            long_term_subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                "agent:test".into(),
            ]),
            now_secs,
        },
    )
    .expect("task learning maintenance should succeed");

    assert_eq!(outcome.considered, 4);
    assert_eq!(outcome.canonical_writes, 1);
    assert_eq!(outcome.runtime_skill_promotions, 1);
    assert_eq!(outcome.archived_records, 1);
    assert_eq!(outcome.pruned_artifacts, 1);

    let fact = learning_store
        .get("tl_fact")
        .expect("fact read")
        .expect("fact exists");
    assert_eq!(fact.route, TaskLearningRoute::CanonicalFactual);
    assert!(!fact.archive_note_name.is_empty());

    let procedure = learning_store
        .get("tl_proc")
        .expect("proc read")
        .expect("proc exists");
    assert_eq!(procedure.route, TaskLearningRoute::RuntimeSkill);
    assert_eq!(
        procedure.candidate_state,
        Some(TaskLearningCandidateState::Promoted)
    );

    let prior_promoted = learning_store
        .get("tl_old_proc")
        .expect("prior proc read")
        .expect("prior proc exists");
    assert_eq!(prior_promoted.route, TaskLearningRoute::RuntimeSkill);
    assert_eq!(
        prior_promoted.candidate_state,
        Some(TaskLearningCandidateState::Promoted)
    );

    let evidence = learning_store
        .get("tl_ev")
        .expect("evidence read")
        .expect("evidence exists");
    assert_eq!(evidence.route, TaskLearningRoute::ArchivedEvidence);

    let transient = learning_store
        .get("tl_transient")
        .expect("transient read")
        .expect("transient exists");
    assert_eq!(transient.route, TaskLearningRoute::WorkspacePruned);

    let deleted = task_artifact_store
        .deleted
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert_eq!(deleted, vec![("tr001".to_string(), "a09".to_string())]);

    assert_eq!(outcome.planned_long_term_entries.len(), 1);
    assert_eq!(
        outcome.planned_long_term_entries[0].topic,
        "release_root_cause"
    );
    assert!(long_term_memory_store
        .drafts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty());

    let skill_names = skill_storage.list_names().expect("skill names");
    assert!(skill_names
        .iter()
        .any(|name| name == &runtime_skill_name_for_topic("apply_release_patch")));
    let recall_block = build_runtime_skill_recall_block(
        &skill_storage,
        "Need the release patch flow again",
        Some("chat-1"),
        now_secs.saturating_add(120),
        420,
    )
    .expect("runtime skill recall block should exist after promotion");
    assert!(recall_block.contains("release patch"));

    let note_names = memory_store.list_daily_note_names(8).expect("note names");
    assert_eq!(note_names.len(), 1);
    let note_body = memory_store
        .get_daily_note(&note_names[0])
        .expect("note body should load");
    assert!(note_body.contains("Task learning archive for tr001"));
    assert!(note_body.contains("release_root_cause"));
    assert!(note_body.contains("apply_release_patch"));
}

#[test]
fn task_learning_maintenance_archives_weak_procedure_when_skill_governance_rejects_it() {
    let now_secs = crate::util::ymdhms_to_epoch(2026, 4, 6, 10, 0, 0);
    let run = make_run_record("tr101", TaskRunStatus::Completed, now_secs);
    let prior_procedure = make_learning_record(
        "tl_old_proc_weak",
        "tr100",
        TaskLearningKind::ReusableProcedure,
        TaskLearningRoute::ArchivedEvidence,
        "owner_timezone",
        "Timezone note",
        "Owner timezone is Asia/Shanghai.",
        now_secs.saturating_sub(60),
    );
    let pending_procedure = make_learning_record(
        "tl_proc_weak",
        "tr101",
        TaskLearningKind::ReusableProcedure,
        TaskLearningRoute::Pending,
        "owner_timezone",
        "Timezone note",
        "Owner timezone is Asia/Shanghai.",
        now_secs,
    );
    let learning_store =
        StubTaskLearningStore::with_records(vec![prior_procedure, pending_procedure]);
    let task_run_store = StubTaskRunStore::new(vec![
        make_run_record(
            "tr100",
            TaskRunStatus::Completed,
            now_secs.saturating_sub(60),
        ),
        run,
    ]);
    let task_artifact_store = StubTaskArtifactStore::default();
    let long_term_memory_store = StubLongTermMemoryStore::default();
    let skill_storage = StubSkillStorage::default();
    let memory_store = StubMemoryStore::default();

    let outcome = run_task_learning_maintenance(
        TaskLearningMaintenanceContext {
            task_run_store: &task_run_store,
            task_artifact_store: &task_artifact_store,
            task_learning_store: &learning_store,
            long_term_memory_store: &long_term_memory_store,
            skill_storage: &skill_storage,
            memory_store: &memory_store,
        },
        TaskLearningMaintenanceInput {
            controls: crate::memory::authorization::LearningControls::STANDARD,
            channel: "chat_channel",
            chat_id: "chat-1",
            long_term_subject_visibility: MemorySubjectVisibilityPolicy::OnlySubjects(vec![
                "agent:test".into(),
            ]),
            now_secs,
        },
    )
    .expect("task learning maintenance should succeed");

    assert_eq!(outcome.runtime_skill_promotions, 0);
    assert_eq!(outcome.archived_records, 1);
    let procedure = learning_store
        .get("tl_proc_weak")
        .expect("proc read")
        .expect("proc exists");
    assert_eq!(procedure.route, TaskLearningRoute::ArchivedEvidence);
    assert_eq!(
        procedure.candidate_state,
        Some(TaskLearningCandidateState::Rejected)
    );
    assert!(procedure
        .route_detail
        .contains("experience crystal adjudication rejected"));
    assert_eq!(procedure.last_failure_reason, "weak_procedure");
    assert!(skill_storage.list_names().unwrap().is_empty());
}

#[test]
fn task_learning_operator_snapshot_surfaces_candidate_lifecycle_counts() {
    let store = StubTaskLearningStore::with_records(vec![
        make_learning_record(
            "tl_observed",
            "tr_observed",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::ArchivedEvidence,
            "draft_release_fix",
            "Observed procedure candidate",
            "1. inspect\n2. compare outputs",
            1_800_000_000,
        ),
        make_learning_record(
            "tl_promoted",
            "tr_promoted",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::RuntimeSkill,
            "stable_release_fix",
            "Promoted procedure candidate",
            "1. inspect diff\n2. patch\n3. verify",
            1_800_000_010,
        ),
        make_learning_record(
            "tl_rejected",
            "tr_rejected",
            TaskLearningKind::ReusableProcedure,
            TaskLearningRoute::Rejected,
            "weak_fact_like_note",
            "Rejected procedure candidate",
            "Owner timezone is Asia/Shanghai.",
            1_800_000_020,
        ),
    ]);

    let snapshot = build_task_learning_operator_snapshot(&store).expect("snapshot");

    assert_eq!(snapshot.candidate_observed, 1);
    assert_eq!(snapshot.candidate_promoted, 1);
    assert_eq!(snapshot.candidate_rejected, 1);
    assert!(snapshot.recent_records.iter().any(|record| {
        record.learning_id == "tl_promoted"
            && record.candidate_state == Some(TaskLearningCandidateState::Promoted)
    }));
}

#[test]
fn inspect_task_workspace_surfaces_storage_errors_instead_of_faking_empty_workspace() {
    let now_secs = crate::util::ymdhms_to_epoch(2026, 4, 17, 10, 0, 0);
    let run_store = StubTaskRunStore::new(vec![make_run_record(
        "tr_workspace",
        TaskRunStatus::Running,
        now_secs,
    )]);

    struct FailingArtifactStore;
    impl TaskArtifactStore for FailingArtifactStore {
        fn put(&self, _record: &TaskArtifactRecord) -> Result<()> {
            Ok(())
        }
        fn list_for_run(&self, _run_id: &str, _limit: usize) -> Result<Vec<TaskArtifactRecord>> {
            Err(Error::config(
                "task_artifact_read",
                "artifact store unreadable",
            ))
        }
        fn delete(&self, _run_id: &str, _artifact_id: &str) -> Result<bool> {
            Ok(false)
        }
    }

    struct FailingLedgerStore;
    impl TaskExecutionLedgerStore for FailingLedgerStore {
        fn append(&self, _run_id: &str, _entry: &TaskExecutionLedgerEntry) -> Result<()> {
            Ok(())
        }
        fn list(&self, _run_id: &str, _limit: usize) -> Result<Vec<TaskExecutionLedgerEntry>> {
            Err(Error::config(
                "task_execution_ledger_read",
                "ledger unreadable",
            ))
        }
    }

    struct FailingLearningStore;
    impl TaskLearningStore for FailingLearningStore {
        fn get(&self, _learning_id: &str) -> Result<Option<TaskLearningRecord>> {
            Ok(None)
        }
        fn upsert(&self, _record: &TaskLearningRecord) -> Result<()> {
            Ok(())
        }
        fn list_recent(&self, _limit: usize) -> Result<Vec<TaskLearningRecord>> {
            Ok(Vec::new())
        }
        fn list_for_chat(
            &self,
            _channel: &str,
            _chat_id: &str,
            _limit: usize,
        ) -> Result<Vec<TaskLearningRecord>> {
            Ok(Vec::new())
        }
        fn list_for_run(&self, _run_id: &str, _limit: usize) -> Result<Vec<TaskLearningRecord>> {
            Err(Error::config(
                "task_learning_read",
                "learning store unreadable",
            ))
        }
    }

    let inspection = inspect_task_workspace(
        &run_store,
        &FailingArtifactStore,
        &FailingLedgerStore,
        &FailingLearningStore,
        "chat_channel",
        "chat-1",
        Some("tr_workspace"),
    );

    assert_eq!(inspection.run_id, "tr_workspace");
    assert!(inspection.run.is_some());
    assert_eq!(inspection.artifacts.len(), 0);
    assert_eq!(inspection.ledger.len(), 0);
    assert_eq!(inspection.learning_records.len(), 0);
    assert!(inspection
        .storage_errors
        .iter()
        .any(|value| value.contains("task_artifact_list:")));
    assert!(inspection
        .storage_errors
        .iter()
        .any(|value| value.contains("task_execution_ledger_list:")));
    assert!(inspection
        .storage_errors
        .iter()
        .any(|value| value.contains("task_learning_list:")));
    let markdown = render_task_workspace_inspection_markdown(&inspection);
    assert!(markdown.contains("## Storage Errors"));
    assert!(markdown.contains("task_execution_ledger_list:"));
}
