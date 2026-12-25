//! Task-learning governance layered on top of the formal task workspace.
//! 任务学习治理层：把任务产物分流到 canonical / runtime skill / archive / workspace。
#![allow(clippy::too_many_arguments)]

#[cfg(feature = "sqlite-index")]
use crate::compact_runtime::digest::DeterministicSha256;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::error::{Error, Result};
#[cfg(test)]
use crate::memory::LongTermMemoryStore;
use crate::memory::{
    plan_governed_shared_memory, LongTermMemoryConfidence, LongTermMemoryDraft,
    LongTermMemoryEntry, LongTermMemoryFreshness, LongTermMemoryKind, LongTermMemoryReadStore,
    LongTermMemorySourceScope, LongTermMemorySourceType, MemoryStore,
    MemorySubjectVisibilityPolicy, SharedMemoryWriteSource,
};
use crate::reasoning::{
    adjudicate_skill_crystal_candidate, promote_skill_crystal_candidates,
    ExperienceCrystalDisposition, SkillCrystalCandidate,
};
use crate::skills::is_runtime_skill_name;
use crate::util::{epoch_to_ymdhms, truncate_content_to_max};
#[cfg(feature = "sqlite-index")]
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
#[cfg(feature = "sqlite-index")]
use std::path::PathBuf;

use super::{
    current_or_next_step, summarize_task_artifact_content, TaskArtifactRecord, TaskArtifactStore,
    TaskExecutionLedgerEntry, TaskExecutionLedgerStore, TaskRunRecord, TaskRunStatus, TaskRunStore,
    MAX_TASK_ARTIFACT_CONTENT_CHARS, MAX_TASK_ARTIFACT_ID_CHARS, MAX_TASK_ARTIFACT_SUMMARY_CHARS,
    MAX_TASK_OPERATOR_ARTIFACT_PREVIEW, MAX_TASK_OPERATOR_RECENT_RUNS, MAX_TASK_PROVENANCE_CHARS,
    MAX_TASK_REASON_CHARS, MAX_TASK_STEP_LIST_ITEMS, MAX_TASK_TITLE_CHARS,
};

pub const REL_DIR_TASK_LEARNING: &str = "memory/task_learning";

const MAX_TASK_LEARNING_RECORDS_PER_CHAT: usize = 64;
const MAX_TASK_LEARNING_HITS: usize = 6;
const MIN_TASK_RECALL_BLOCK_LEN: usize = 180;
#[cfg(feature = "sqlite-index")]
const REL_PATH_TASK_LEARNING_INDEX: &str = "memory/task_learning_index.sqlite3";
#[cfg(feature = "sqlite-index")]
const TASK_LEARNING_INDEX_VERSION: u32 = 1;
#[cfg(feature = "sqlite-index")]
const TASK_LEARNING_INDEX_CANDIDATE_LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskLearningKind {
    DurableFact,
    ReusableProcedure,
    EvidenceOnly,
    TransientArtifact,
}

impl TaskLearningKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::DurableFact => "durable_fact",
            Self::ReusableProcedure => "reusable_procedure",
            Self::EvidenceOnly => "evidence_only",
            Self::TransientArtifact => "transient_artifact",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskLearningRoute {
    #[default]
    Pending,
    CanonicalFactual,
    RuntimeSkill,
    ArchivedEvidence,
    WorkspacePruned,
    Rejected,
}

impl TaskLearningRoute {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::CanonicalFactual => "canonical_factual",
            Self::RuntimeSkill => "runtime_skill",
            Self::ArchivedEvidence => "archived_evidence",
            Self::WorkspacePruned => "workspace_pruned",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskLearningCandidateState {
    Observed,
    Promoted,
    Rejected,
}

impl TaskLearningCandidateState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Promoted => "promoted",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLearningDraft {
    pub topic: String,
    #[serde(default)]
    pub summary: String,
    pub content: String,
    #[serde(default)]
    pub memory_kind: Option<LongTermMemoryKind>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLearningRecord {
    pub learning_id: String,
    pub source_channel: String,
    pub source_chat_id: String,
    pub run_id: String,
    #[serde(default)]
    pub step_id: String,
    pub kind: TaskLearningKind,
    pub route: TaskLearningRoute,
    pub run_status: TaskRunStatus,
    pub topic: String,
    pub summary: String,
    pub content: String,
    #[serde(default)]
    pub memory_kind: Option<LongTermMemoryKind>,
    #[serde(default)]
    pub review_summary: String,
    #[serde(default)]
    pub source_artifact_ids: Vec<String>,
    #[serde(default)]
    pub provenance: String,
    #[serde(default)]
    pub archive_note_name: String,
    #[serde(default)]
    pub route_detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_state: Option<TaskLearningCandidateState>,
    #[serde(default)]
    pub candidate_state_updated_at: u64,
    #[serde(default)]
    pub last_failure_reason: String,
    #[serde(default)]
    pub observed_at: u64,
}

impl TaskLearningRecord {
    pub fn permits_usage_feedback(&self, channel: &str, chat_id: &str) -> bool {
        self.source_channel == channel
            && self.source_chat_id == chat_id
            && self.route != TaskLearningRoute::Rejected
    }
    pub fn canonical_content_digest(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        let bytes = crate::compact_runtime::json::to_vec(self)
            .map_err(|error| Error::config("task_learning_digest", error.to_string()))?;
        let mut hash = Sha256::new();
        hash.update(b"beetle.task-learning.record.v1\0");
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
        Ok(format!("sha256:{:x}", hash.finalize()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRecallEntryBinding {
    pub learning_id: String,
    pub learning_digest: String,
    pub rendered_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRecallBundle {
    pub rendered_text: String,
    pub entries: Vec<TaskRecallEntryBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskLearningHit {
    pub record: TaskLearningRecord,
    pub score: u32,
    pub reasons: Vec<String>,
    pub score_breakdown: TaskLearningScoreBreakdown,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskLearningRecallBackend {
    Heuristic,
    #[cfg(feature = "sqlite-index")]
    SqliteFtsHybrid,
}

impl TaskLearningRecallBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Heuristic => "task_learning_heuristic",
            #[cfg(feature = "sqlite-index")]
            Self::SqliteFtsHybrid => "task_learning_sqlite_fts_hybrid",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLearningScoreBreakdown {
    #[serde(default)]
    pub lexical_score: u32,
    #[serde(default)]
    pub semantic_score: u32,
    #[serde(default)]
    pub exact_match_score: u32,
    #[serde(default)]
    pub recency_score: u32,
    #[serde(default)]
    pub scope_affinity_score: u32,
    #[serde(default)]
    pub governance_score: u32,
    #[serde(default)]
    pub source_score: u32,
    #[serde(default)]
    pub total_score: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reason_fragments: Vec<String>,
}

#[cfg(feature = "sqlite-index")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct TaskLearningIndexSignature {
    record_count: usize,
    latest_observed_at: u64,
    digest: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLearningRouteCounts {
    #[serde(default)]
    pub pending: usize,
    #[serde(default)]
    pub canonical_factual: usize,
    #[serde(default)]
    pub runtime_skill: usize,
    #[serde(default)]
    pub archived_evidence: usize,
    #[serde(default)]
    pub workspace_pruned: usize,
    #[serde(default)]
    pub rejected: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLearningInspectionHit {
    pub learning_id: String,
    pub run_id: String,
    pub kind: TaskLearningKind,
    pub route: TaskLearningRoute,
    pub topic: String,
    pub summary: String,
    pub score: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    pub observed_at: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub route_detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_state: Option<TaskLearningCandidateState>,
    pub score_breakdown: TaskLearningScoreBreakdown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLearningOperatorRecord {
    pub learning_id: String,
    pub run_id: String,
    pub kind: TaskLearningKind,
    pub route: TaskLearningRoute,
    pub topic: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_state: Option<TaskLearningCandidateState>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_failure_reason: String,
    pub observed_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TaskLearningOperatorSnapshot {
    #[serde(default)]
    pub pending: usize,
    #[serde(default)]
    pub runtime_skill_promoted: usize,
    #[serde(default)]
    pub canonical_facts_written: usize,
    #[serde(default)]
    pub archived_evidence: usize,
    #[serde(default)]
    pub workspace_pruned: usize,
    #[serde(default)]
    pub candidate_observed: usize,
    #[serde(default)]
    pub candidate_promoted: usize,
    #[serde(default)]
    pub candidate_rejected: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_records: Vec<TaskLearningOperatorRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskLearningMaintenanceOutcome {
    pub considered: usize,
    pub updated: usize,
    pub canonical_writes: usize,
    pub runtime_skill_promotions: usize,
    pub archived_records: usize,
    pub pruned_artifacts: usize,
    pub rejected: usize,
    pub planned_long_term_entries: Vec<LongTermMemoryEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskLearningInspection {
    pub channel: String,
    pub chat_id: String,
    pub query: String,
    pub backend: String,
    pub route_counts: TaskLearningRouteCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scored_hits: Vec<TaskLearningInspectionHit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_hits: Vec<TaskLearningRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_records: Vec<TaskLearningRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskWorkspaceInspection {
    pub channel: String,
    pub chat_id: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<TaskRunRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<TaskArtifactRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ledger: Vec<TaskExecutionLedgerEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub learning_records: Vec<TaskLearningRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub storage_errors: Vec<String>,
}

pub trait TaskLearningStore: Send + Sync {
    fn get(&self, learning_id: &str) -> Result<Option<TaskLearningRecord>>;
    fn upsert(&self, record: &TaskLearningRecord) -> Result<()>;
    fn list_recent(&self, limit: usize) -> Result<Vec<TaskLearningRecord>>;
    fn list_for_chat(
        &self,
        channel: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<TaskLearningRecord>>;
    fn list_for_run(&self, run_id: &str, limit: usize) -> Result<Vec<TaskLearningRecord>>;
}

pub struct TaskLearningMaintenanceContext<'a> {
    pub task_run_store: &'a dyn TaskRunStore,
    pub task_artifact_store: &'a dyn TaskArtifactStore,
    pub task_learning_store: &'a dyn TaskLearningStore,
    pub long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub skill_storage: &'a dyn crate::platform::SkillStorage,
    pub memory_store: &'a dyn MemoryStore,
}

pub struct TaskLearningMaintenanceInput<'a> {
    pub controls: crate::memory::authorization::LearningControls,
    pub channel: &'a str,
    pub chat_id: &'a str,
    pub long_term_subject_visibility: MemorySubjectVisibilityPolicy,
    pub now_secs: u64,
}

fn inferred_task_learning_candidate_state(
    kind: TaskLearningKind,
    route: TaskLearningRoute,
) -> Option<TaskLearningCandidateState> {
    if kind != TaskLearningKind::ReusableProcedure {
        return None;
    }
    Some(match route {
        TaskLearningRoute::RuntimeSkill => TaskLearningCandidateState::Promoted,
        TaskLearningRoute::Rejected => TaskLearningCandidateState::Rejected,
        _ => TaskLearningCandidateState::Observed,
    })
}

fn resolved_task_learning_candidate_state(
    record: &TaskLearningRecord,
) -> Option<TaskLearningCandidateState> {
    record
        .candidate_state
        .or_else(|| inferred_task_learning_candidate_state(record.kind, record.route))
}

fn set_task_learning_candidate_state(
    record: &mut TaskLearningRecord,
    state: TaskLearningCandidateState,
    now_secs: u64,
    failure_reason: Option<String>,
) {
    record.candidate_state = Some(state);
    record.candidate_state_updated_at = now_secs;
    record.last_failure_reason = failure_reason.unwrap_or_default();
}

pub fn normalize_task_learning_drafts(
    drafts: &mut Vec<TaskLearningDraft>,
    stage: &'static str,
) -> Result<()> {
    let mut normalized = Vec::with_capacity(drafts.len().min(MAX_TASK_STEP_LIST_ITEMS));
    for (index, draft) in drafts.drain(..).take(MAX_TASK_STEP_LIST_ITEMS).enumerate() {
        normalized.push(normalize_task_learning_draft(draft, stage, index)?);
    }
    *drafts = normalized;
    Ok(())
}

pub fn normalize_task_learning_artifact_ids(values: &mut Vec<String>) {
    *values = values
        .drain(..)
        .filter_map(|value| {
            let normalized = normalize_inline(&value, MAX_TASK_ARTIFACT_ID_CHARS);
            (!normalized.is_empty()).then_some(normalized)
        })
        .take(MAX_TASK_STEP_LIST_ITEMS)
        .collect();
}

pub fn build_task_learning_records(
    record: &TaskRunRecord,
    step_id: &str,
    step_artifact: &TaskArtifactRecord,
    review_artifact: &TaskArtifactRecord,
    durable_facts: &[TaskLearningDraft],
    reusable_procedures: &[TaskLearningDraft],
    evidence_only: &[TaskLearningDraft],
    transient_artifact_ids: &[String],
    review_summary: &str,
    now_secs: u64,
) -> Vec<TaskLearningRecord> {
    let mut out = Vec::new();
    let mut sequence = 1usize;
    for draft in durable_facts {
        out.push(build_task_learning_record(
            record,
            step_id,
            TaskLearningKind::DurableFact,
            draft,
            &[
                step_artifact.artifact.artifact_id.clone(),
                review_artifact.artifact.artifact_id.clone(),
            ],
            review_summary,
            sequence,
            now_secs,
        ));
        sequence = sequence.saturating_add(1);
    }
    for draft in reusable_procedures {
        out.push(build_task_learning_record(
            record,
            step_id,
            TaskLearningKind::ReusableProcedure,
            draft,
            &[
                step_artifact.artifact.artifact_id.clone(),
                review_artifact.artifact.artifact_id.clone(),
            ],
            review_summary,
            sequence,
            now_secs,
        ));
        sequence = sequence.saturating_add(1);
    }
    for draft in evidence_only {
        out.push(build_task_learning_record(
            record,
            step_id,
            TaskLearningKind::EvidenceOnly,
            draft,
            &[
                step_artifact.artifact.artifact_id.clone(),
                review_artifact.artifact.artifact_id.clone(),
            ],
            review_summary,
            sequence,
            now_secs,
        ));
        sequence = sequence.saturating_add(1);
    }
    for artifact_id in transient_artifact_ids {
        let draft = TaskLearningDraft {
            topic: format!("transient_{}_{}", record.run.run_id, artifact_id),
            summary: format!(
                "Transient artifact {} should be pruned after review",
                artifact_id
            ),
            content: format!(
                "Artifact {} from run {} / step {} was marked transient by the reviewer and should not be promoted into durable memory.",
                artifact_id, record.run.run_id, step_id
            ),
            memory_kind: None,
        };
        out.push(build_task_learning_record(
            record,
            step_id,
            TaskLearningKind::TransientArtifact,
            &draft,
            std::slice::from_ref(artifact_id),
            review_summary,
            sequence,
            now_secs,
        ));
        sequence = sequence.saturating_add(1);
    }
    out
}

pub fn run_task_learning_maintenance(
    ctx: TaskLearningMaintenanceContext<'_>,
    input: TaskLearningMaintenanceInput<'_>,
) -> Result<TaskLearningMaintenanceOutcome> {
    let all_chat_records = ctx.task_learning_store.list_for_chat(
        input.channel,
        input.chat_id,
        MAX_TASK_LEARNING_RECORDS_PER_CHAT,
    )?;
    if all_chat_records.is_empty() {
        return Ok(TaskLearningMaintenanceOutcome::default());
    }

    let pending = all_chat_records
        .iter()
        .filter(|record| {
            record.route == TaskLearningRoute::Pending
                && match record.kind {
                    TaskLearningKind::DurableFact => input.controls.learn_facts,
                    TaskLearningKind::ReusableProcedure => input.controls.learn_procedures,
                    TaskLearningKind::TransientArtifact | TaskLearningKind::EvidenceOnly => true,
                }
        })
        .cloned()
        .collect::<Vec<_>>();
    if pending.is_empty() {
        return Ok(TaskLearningMaintenanceOutcome::default());
    }

    let mut outcome = TaskLearningMaintenanceOutcome {
        considered: pending.len(),
        ..TaskLearningMaintenanceOutcome::default()
    };
    let mut by_run = HashMap::<String, Vec<TaskLearningRecord>>::new();
    for record in pending {
        by_run
            .entry(record.run_id.clone())
            .or_default()
            .push(record);
    }

    for (run_id, records) in by_run {
        let Some(run) = ctx.task_run_store.get(&run_id)? else {
            continue;
        };
        if !run.run.status.is_terminal() {
            continue;
        }
        let all_run_records = ctx
            .task_learning_store
            .list_for_run(&run_id, MAX_TASK_LEARNING_RECORDS_PER_CHAT)?;
        let archive_note_name = if all_run_records
            .iter()
            .any(|record| record.kind != TaskLearningKind::TransientArtifact)
        {
            resolve_task_learning_archive_note_name(&run, &all_run_records)
        } else {
            String::new()
        };
        let archive_citation = if archive_note_name.is_empty() {
            String::new()
        } else {
            format!("daily_note:{archive_note_name}")
        };
        let mut promoted_topics = HashSet::<String>::new();

        for mut record in records {
            let route_before = record.route;
            match record.kind {
                TaskLearningKind::DurableFact => {
                    let draft = build_task_learning_factual_draft(
                        &record,
                        &archive_citation,
                        &input.long_term_subject_visibility,
                    );
                    let plan = plan_governed_shared_memory(
                        ctx.long_term_memory_store,
                        &[draft],
                        input.now_secs,
                        SharedMemoryWriteSource::TaskLearning,
                    )?;
                    let write = plan.outcome;
                    if write.accepted > 0 {
                        record.route = TaskLearningRoute::CanonicalFactual;
                        record.route_detail = "accepted by shared factual governance".to_string();
                        outcome.canonical_writes = outcome
                            .canonical_writes
                            .saturating_add(write.changed.max(1));
                        outcome
                            .planned_long_term_entries
                            .extend(plan.accepted_entries);
                    } else {
                        record.route = TaskLearningRoute::Rejected;
                        record.route_detail = write
                            .reports
                            .first()
                            .map(|report| report.detail.clone())
                            .unwrap_or_else(|| {
                                "shared factual governance rejected the draft".to_string()
                            });
                        outcome.rejected = outcome.rejected.saturating_add(1);
                    }
                }
                TaskLearningKind::ReusableProcedure => {
                    let distinct_runs = count_distinct_procedure_runs(&all_chat_records, &record);
                    let crystal_candidate =
                        build_skill_crystal_candidate(&record, &archive_citation);
                    let existing_runtime_skill_names = ctx
                        .skill_storage
                        .list_names()?
                        .into_iter()
                        .filter(|name| is_runtime_skill_name(name))
                        .collect::<Vec<_>>();
                    let adjudication = adjudicate_skill_crystal_candidate(
                        &crystal_candidate,
                        distinct_runs,
                        &existing_runtime_skill_names,
                    );
                    match adjudication.disposition {
                        ExperienceCrystalDisposition::Promote => {
                            let write_outcome = promote_skill_crystal_candidates(
                                ctx.skill_storage,
                                std::slice::from_ref(&crystal_candidate),
                                Some(&record.source_chat_id),
                                record.observed_at,
                            )?;
                            if write_outcome.accepted > 0 {
                                outcome.runtime_skill_promotions = outcome
                                    .runtime_skill_promotions
                                    .saturating_add(write_outcome.changed.max(1));
                                record.route = TaskLearningRoute::RuntimeSkill;
                                record.route_detail = if let Some(target) =
                                    adjudication.merge_target_name.as_deref()
                                {
                                    format!("{}; merge_target={}", adjudication.detail, target)
                                } else {
                                    adjudication.detail.clone()
                                };
                                set_task_learning_candidate_state(
                                    &mut record,
                                    TaskLearningCandidateState::Promoted,
                                    input.now_secs,
                                    None,
                                );
                                promoted_topics.insert(normalize_learning_match_key(
                                    &record.topic,
                                    &record.summary,
                                ));
                            } else {
                                let failure_reason = write_outcome
                                    .reports
                                    .first()
                                    .map(|report| report.reason.label().to_string())
                                    .unwrap_or_else(|| {
                                        "runtime_skill_governance_rejected".to_string()
                                    });
                                record.route = TaskLearningRoute::ArchivedEvidence;
                                record.route_detail = write_outcome
                                    .reports
                                    .first()
                                    .map(|report| {
                                        format!(
                                            "experience crystal adjudication rejected: runtime-skill governance rejected the write ({})",
                                            report.reason.label()
                                        )
                                    })
                                    .unwrap_or_else(|| {
                                        "experience crystal adjudication rejected: runtime-skill governance rejected the write".to_string()
                                    });
                                set_task_learning_candidate_state(
                                    &mut record,
                                    TaskLearningCandidateState::Rejected,
                                    input.now_secs,
                                    Some(failure_reason),
                                );
                                outcome.archived_records =
                                    outcome.archived_records.saturating_add(1);
                            }
                        }
                        ExperienceCrystalDisposition::Observe => {
                            record.route = TaskLearningRoute::ArchivedEvidence;
                            record.route_detail = adjudication.detail.clone();
                            set_task_learning_candidate_state(
                                &mut record,
                                TaskLearningCandidateState::Observed,
                                input.now_secs,
                                None,
                            );
                            outcome.archived_records = outcome.archived_records.saturating_add(1);
                        }
                        ExperienceCrystalDisposition::Reject => {
                            record.route = TaskLearningRoute::ArchivedEvidence;
                            record.route_detail = adjudication.detail.clone();
                            set_task_learning_candidate_state(
                                &mut record,
                                TaskLearningCandidateState::Rejected,
                                input.now_secs,
                                Some(adjudication.reason_code.clone()),
                            );
                            outcome.archived_records = outcome.archived_records.saturating_add(1);
                        }
                    }
                }
                TaskLearningKind::EvidenceOnly => {
                    record.route = TaskLearningRoute::ArchivedEvidence;
                    record.route_detail = "retained as archive evidence only".to_string();
                    outcome.archived_records = outcome.archived_records.saturating_add(1);
                }
                TaskLearningKind::TransientArtifact => {
                    let mut pruned = 0usize;
                    for artifact_id in &record.source_artifact_ids {
                        pruned += usize::from(
                            ctx.task_artifact_store
                                .delete(&record.run_id, artifact_id)?,
                        );
                    }
                    record.route = TaskLearningRoute::WorkspacePruned;
                    record.route_detail = if pruned > 0 {
                        format!("pruned {} transient workspace artifact(s)", pruned)
                    } else {
                        "transient artifact already absent from workspace".to_string()
                    };
                    outcome.pruned_artifacts = outcome.pruned_artifacts.saturating_add(pruned);
                }
            }
            record.run_status = run.run.status;
            if record.kind != TaskLearningKind::TransientArtifact {
                record.archive_note_name = archive_note_name.clone();
            }
            if route_before != record.route || record.archive_note_name.is_empty() {
                outcome.updated = outcome.updated.saturating_add(1);
            }
            ctx.task_learning_store.upsert(&record)?;
        }

        if !promoted_topics.is_empty() {
            for mut existing in all_chat_records.clone() {
                if existing.kind != TaskLearningKind::ReusableProcedure {
                    continue;
                }
                let key = normalize_learning_match_key(&existing.topic, &existing.summary);
                if !promoted_topics.contains(&key)
                    || existing.route == TaskLearningRoute::RuntimeSkill
                {
                    continue;
                }
                existing.route = TaskLearningRoute::RuntimeSkill;
                if existing.route_detail.is_empty() {
                    existing.route_detail =
                        "matched a later promoted procedure for the same topic".to_string();
                }
                set_task_learning_candidate_state(
                    &mut existing,
                    TaskLearningCandidateState::Promoted,
                    input.now_secs,
                    None,
                );
                if existing.archive_note_name.is_empty() {
                    existing.archive_note_name = archive_note_name.clone();
                }
                ctx.task_learning_store.upsert(&existing)?;
            }
        }

        if !archive_note_name.is_empty() {
            let refreshed_run_records = ctx
                .task_learning_store
                .list_for_run(&run_id, MAX_TASK_LEARNING_RECORDS_PER_CHAT)?;
            write_task_learning_archive_note(
                ctx.memory_store,
                &run,
                &refreshed_run_records,
                &archive_note_name,
            )?;
        }
    }

    Ok(outcome)
}

pub fn retrieve_task_learning_hits(
    store: &dyn TaskLearningStore,
    channel: &str,
    chat_id: &str,
    active_run_id: Option<&str>,
    query: &str,
    limit: usize,
) -> Vec<TaskLearningHit> {
    retrieve_task_learning_hits_with_backend(store, channel, chat_id, active_run_id, query, limit).0
}

pub(crate) fn retrieve_task_learning_hits_with_backend(
    store: &dyn TaskLearningStore,
    channel: &str,
    chat_id: &str,
    active_run_id: Option<&str>,
    query: &str,
    limit: usize,
) -> (Vec<TaskLearningHit>, TaskLearningRecallBackend) {
    let normalized_query = normalize_match_text(query);
    let terms = collect_terms(&normalized_query);
    let records = store
        .list_for_chat(channel, chat_id, MAX_TASK_LEARNING_RECORDS_PER_CHAT)
        .unwrap_or_default();
    let (index_hints, backend) =
        task_learning_index_hints(&records, &normalized_query, &terms, active_run_id);
    let mut hits = records
        .into_iter()
        .filter(|record| record.permits_usage_feedback(channel, chat_id))
        .filter_map(|record| {
            let index_hint = index_hints.get(record.learning_id.as_str());
            score_task_learning_record(
                record,
                active_run_id,
                &normalized_query,
                &terms,
                index_hint,
                crate::util::current_unix_secs(),
            )
        })
        .collect::<Vec<_>>();
    hits.compact_sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.record.observed_at.cmp(&a.record.observed_at))
            .then_with(|| a.record.learning_id.cmp(&b.record.learning_id))
    });
    hits.truncate(limit.min(MAX_TASK_LEARNING_HITS));
    (hits, backend)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TaskLearningIndexHint {
    semantic_bonus: u32,
    reasons: Vec<String>,
}

fn task_learning_index_hints(
    records: &[TaskLearningRecord],
    normalized_query: &str,
    terms: &[String],
    active_run_id: Option<&str>,
) -> (
    HashMap<String, TaskLearningIndexHint>,
    TaskLearningRecallBackend,
) {
    #[cfg(feature = "sqlite-index")]
    {
        if records.is_empty() || normalized_query.is_empty() || terms.is_empty() {
            return (HashMap::new(), TaskLearningRecallBackend::Heuristic);
        }
        match task_learning_index_hints_sqlite(records, normalized_query, terms, active_run_id) {
            Ok(hints) => (hints, TaskLearningRecallBackend::SqliteFtsHybrid),
            Err(error) => {
                log::debug!("[task_learning] sqlite recall fallback: {}", error);
                (HashMap::new(), TaskLearningRecallBackend::Heuristic)
            }
        }
    }
    #[cfg(not(feature = "sqlite-index"))]
    {
        let _ = (records, normalized_query, terms, active_run_id);
        (HashMap::new(), TaskLearningRecallBackend::Heuristic)
    }
}

#[cfg(feature = "sqlite-index")]
fn task_learning_index_hints_sqlite(
    records: &[TaskLearningRecord],
    normalized_query: &str,
    terms: &[String],
    active_run_id: Option<&str>,
) -> Result<HashMap<String, TaskLearningIndexHint>> {
    let signature = build_task_learning_index_signature(records);
    let Some(path) = task_learning_index_path(&signature)? else {
        return Err(Error::config(
            "task_learning_index",
            "sqlite index state dir is not configured",
        ));
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io("task_learning_index", e))?;
    }
    let mut conn =
        Connection::open(path).map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    ensure_task_learning_sqlite_schema(&conn)?;
    if task_learning_sqlite_needs_rebuild(&conn, &signature)? {
        task_learning_sqlite_rebuild(&mut conn, records, &signature)?;
    }
    query_task_learning_hints_sqlite(&conn, normalized_query, terms, active_run_id)
}

#[cfg(feature = "sqlite-index")]
fn build_task_learning_index_signature(
    records: &[TaskLearningRecord],
) -> TaskLearningIndexSignature {
    let mut hasher = DeterministicSha256::with_domain("task_learning_index_v1");
    hasher.write_usize(records.len());
    let mut latest_observed_at = 0u64;
    for record in records {
        hasher.write_str(&record.learning_id);
        hasher.write_str(&record.source_channel);
        hasher.write_str(&record.source_chat_id);
        hasher.write_str(&record.run_id);
        hasher.write_str(&record.step_id);
        hasher.write_str(record.kind.label());
        hasher.write_str(record.route.label());
        hasher.write_str(&record.topic);
        hasher.write_str(&record.summary);
        hasher.write_str(&record.content);
        hasher.write_opt_str(record.memory_kind.as_ref().map(LongTermMemoryKind::label));
        hasher.write_str(&record.review_summary);
        hasher.write_str_slice(&record.source_artifact_ids);
        hasher.write_str(&record.provenance);
        hasher.write_str(&record.archive_note_name);
        hasher.write_str(&record.route_detail);
        hasher.write_u64(record.observed_at);
        latest_observed_at = latest_observed_at.max(record.observed_at);
    }
    TaskLearningIndexSignature {
        record_count: records.len(),
        latest_observed_at,
        digest: hasher.finish_u64(),
    }
}

#[cfg(feature = "sqlite-index")]
fn task_learning_index_path(_signature: &TaskLearningIndexSignature) -> Result<Option<PathBuf>> {
    Ok(crate::platform::sqlite_index_state_dir()?
        .map(|root| root.join(REL_PATH_TASK_LEARNING_INDEX)))
}

#[cfg(feature = "sqlite-index")]
fn ensure_task_learning_sqlite_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_learning_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS task_learning_documents (
            learning_id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            route TEXT NOT NULL,
            topic TEXT NOT NULL,
            summary TEXT NOT NULL,
            content TEXT NOT NULL,
            review_summary TEXT NOT NULL,
            provenance TEXT NOT NULL,
            route_detail TEXT NOT NULL,
            archive_note_name TEXT NOT NULL,
            observed_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_task_learning_documents_run
            ON task_learning_documents(run_id);
        CREATE INDEX IF NOT EXISTS idx_task_learning_documents_observed
            ON task_learning_documents(observed_at);
        CREATE VIRTUAL TABLE IF NOT EXISTS task_learning_documents_fts USING fts5(
            learning_id UNINDEXED,
            topic,
            summary,
            content,
            review_summary,
            provenance,
            route_detail,
            archive_note_name,
            tokenize='unicode61 remove_diacritics 2'
        );",
    )
    .map_err(|e| Error::config("task_learning_index", e.to_string()))
}

#[cfg(feature = "sqlite-index")]
fn task_learning_sqlite_needs_rebuild(
    conn: &Connection,
    signature: &TaskLearningIndexSignature,
) -> Result<bool> {
    let version = conn
        .query_row(
            "SELECT value FROM task_learning_meta WHERE key = 'version'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    if version.as_deref() != Some(&TASK_LEARNING_INDEX_VERSION.to_string()) {
        return Ok(true);
    }
    let stored_signature = conn
        .query_row(
            "SELECT value FROM task_learning_meta WHERE key = 'signature'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    let Some(stored_signature) = stored_signature else {
        return Ok(true);
    };
    let parsed =
        crate::compact_runtime::json::from_str::<TaskLearningIndexSignature>(&stored_signature)
            .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    Ok(parsed != *signature)
}

#[cfg(feature = "sqlite-index")]
fn task_learning_sqlite_rebuild(
    conn: &mut Connection,
    records: &[TaskLearningRecord],
    signature: &TaskLearningIndexSignature,
) -> Result<()> {
    let tx = conn
        .transaction()
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    tx.execute("DELETE FROM task_learning_documents_fts", [])
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    tx.execute("DELETE FROM task_learning_documents", [])
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    for record in records {
        tx.execute(
            "INSERT INTO task_learning_documents (
                learning_id, run_id, kind, route, topic, summary, content, review_summary,
                provenance, route_detail, archive_note_name, observed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                record.learning_id,
                record.run_id,
                record.kind.label(),
                record.route.label(),
                record.topic,
                record.summary,
                record.content,
                record.review_summary,
                record.provenance,
                record.route_detail,
                record.archive_note_name,
                record.observed_at as i64,
            ],
        )
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
        let rowid = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO task_learning_documents_fts(
                rowid, learning_id, topic, summary, content, review_summary, provenance,
                route_detail, archive_note_name
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                rowid,
                record.learning_id,
                record.topic,
                record.summary,
                record.content,
                record.review_summary,
                record.provenance,
                record.route_detail,
                record.archive_note_name,
            ],
        )
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    }
    tx.execute(
        "INSERT INTO task_learning_meta(key, value) VALUES('version', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![TASK_LEARNING_INDEX_VERSION.to_string()],
    )
    .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    tx.execute(
        "INSERT INTO task_learning_meta(key, value) VALUES('signature', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![crate::compact_runtime::json::to_string(signature)
            .map_err(|e| Error::config("task_learning_index", e.to_string()))?],
    )
    .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    tx.commit()
        .map_err(|e| Error::config("task_learning_index", e.to_string()))
}

#[cfg(feature = "sqlite-index")]
fn query_task_learning_hints_sqlite(
    conn: &Connection,
    normalized_query: &str,
    terms: &[String],
    active_run_id: Option<&str>,
) -> Result<HashMap<String, TaskLearningIndexHint>> {
    let Some(match_expr) = task_learning_match_expression(normalized_query, terms) else {
        return Ok(HashMap::new());
    };
    let mut stmt = conn
        .prepare(
            "SELECT d.learning_id, d.run_id, d.route, bm25(
                    task_learning_documents_fts, 6.0, 3.0, 2.5, 1.8, 1.5, 1.2, 1.0
             ) AS rank
             FROM task_learning_documents_fts
             JOIN task_learning_documents d ON d.rowid = task_learning_documents_fts.rowid
             WHERE task_learning_documents_fts MATCH ?1
             ORDER BY CASE
                    WHEN ?2 IS NOT NULL AND d.run_id = ?2 THEN 0
                    ELSE 1
                 END ASC,
                 CASE
                    WHEN d.route = 'runtime_skill' THEN 0
                    WHEN d.route = 'canonical_factual' THEN 1
                    ELSE 2
                 END ASC,
                 rank ASC,
                 d.observed_at DESC
             LIMIT ?3",
        )
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    let rows = stmt
        .query_map(
            params![
                match_expr,
                active_run_id
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
                TASK_LEARNING_INDEX_CANDIDATE_LIMIT as i64,
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, f64>(3)?,
                ))
            },
        )
        .map_err(|e| Error::config("task_learning_index", e.to_string()))?;
    let mut hints = HashMap::new();
    for (idx, row) in rows.enumerate() {
        let (learning_id, run_id, _route, _rank) =
            row.map_err(|e| Error::config("task_learning_index", e.to_string()))?;
        let semantic_bonus = match idx {
            0 => 18,
            1 => 15,
            2 => 12,
            3 => 9,
            4..=7 => 6,
            _ => 3,
        };
        let same_run = active_run_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_some_and(|value| value == run_id);
        let mut reasons = vec!["indexed task-learning hit".to_string()];
        if same_run {
            reasons.push("indexed same-run prior".to_string());
        }
        hints.insert(
            learning_id,
            TaskLearningIndexHint {
                semantic_bonus: semantic_bonus + u32::from(same_run) * 3,
                reasons,
            },
        );
    }
    Ok(hints)
}

#[cfg(feature = "sqlite-index")]
fn task_learning_match_expression(normalized_query: &str, terms: &[String]) -> Option<String> {
    let mut parts = Vec::new();
    if normalized_query.contains(' ') {
        parts.push(format!("\"{}\"", normalized_query.replace('"', "\"\"")));
    }
    for term in terms {
        let escaped = term.replace('"', "\"\"");
        if escaped.trim().is_empty() {
            continue;
        }
        parts.push(format!("\"{}\"", escaped));
    }
    parts.compact_sort();
    parts.dedup();
    (!parts.is_empty()).then(|| parts.join(" OR "))
}

pub fn build_task_recall_bundle(
    active_run: &TaskRunRecord,
    store: &dyn TaskLearningStore,
    channel: &str,
    chat_id: &str,
    query: &str,
    max_len: usize,
) -> Option<TaskRecallBundle> {
    if max_len < MIN_TASK_RECALL_BLOCK_LEN {
        return None;
    }
    let step_title = current_or_next_step(active_run)
        .map(|step| step.title.as_str())
        .unwrap_or("");
    let composed_query = [query.trim(), active_run.plan.goal.trim(), step_title.trim()]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let (hits, backend) = retrieve_task_learning_hits_with_backend(
        store,
        channel,
        chat_id,
        Some(&active_run.run.run_id),
        &composed_query,
        3,
    );
    if hits.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut entries = Vec::new();
    for hit in hits {
        let line = format!("I learned from earlier work: {}", hit.record.summary.trim());
        let separator = usize::from(!out.is_empty());
        if out.len() + separator + line.len() > max_len {
            break;
        }
        if separator != 0 {
            out.push('\n');
        }
        out.push_str(&line);
        entries.push(TaskRecallEntryBinding {
            learning_id: hit.record.learning_id.clone(),
            learning_digest: hit.record.canonical_content_digest().ok()?,
            rendered_text: line,
        });
    }
    if entries.is_empty() {
        return None;
    }
    let _ = backend; // Retrieval backend remains in the inspection report, not the subject text.
    Some(TaskRecallBundle {
        rendered_text: out.trim_end().to_string(),
        entries,
    })
}

pub fn build_task_learning_operator_snapshot(
    task_learning_store: &dyn TaskLearningStore,
) -> Result<TaskLearningOperatorSnapshot> {
    let mut snapshot = TaskLearningOperatorSnapshot::default();
    for record in task_learning_store.list_recent(MAX_TASK_LEARNING_RECORDS_PER_CHAT)? {
        match resolved_task_learning_candidate_state(&record) {
            Some(TaskLearningCandidateState::Observed) => {
                snapshot.candidate_observed = snapshot.candidate_observed.saturating_add(1);
            }
            Some(TaskLearningCandidateState::Promoted) => {
                snapshot.candidate_promoted = snapshot.candidate_promoted.saturating_add(1);
            }
            Some(TaskLearningCandidateState::Rejected) => {
                snapshot.candidate_rejected = snapshot.candidate_rejected.saturating_add(1);
            }
            None => {}
        }
        match record.route {
            TaskLearningRoute::Pending => snapshot.pending = snapshot.pending.saturating_add(1),
            TaskLearningRoute::RuntimeSkill => {
                snapshot.runtime_skill_promoted = snapshot.runtime_skill_promoted.saturating_add(1);
            }
            TaskLearningRoute::CanonicalFactual => {
                snapshot.canonical_facts_written =
                    snapshot.canonical_facts_written.saturating_add(1);
            }
            TaskLearningRoute::ArchivedEvidence => {
                snapshot.archived_evidence = snapshot.archived_evidence.saturating_add(1);
            }
            TaskLearningRoute::WorkspacePruned => {
                snapshot.workspace_pruned = snapshot.workspace_pruned.saturating_add(1);
            }
            TaskLearningRoute::Rejected => {}
        }
        let candidate_state = resolved_task_learning_candidate_state(&record);
        snapshot.recent_records.push(TaskLearningOperatorRecord {
            learning_id: record.learning_id,
            run_id: record.run_id,
            kind: record.kind,
            route: record.route,
            topic: record.topic,
            summary: record.summary,
            candidate_state,
            last_failure_reason: record.last_failure_reason,
            observed_at: record.observed_at,
        });
    }
    snapshot
        .recent_records
        .compact_sort_by_key(|record| Reverse(record.observed_at));
    snapshot
        .recent_records
        .truncate(MAX_TASK_OPERATOR_ARTIFACT_PREVIEW);
    Ok(snapshot)
}

pub fn render_task_learning_operator_text(snapshot: &TaskLearningOperatorSnapshot) -> String {
    let mut out = String::from("task_learning:\n");
    out.push_str(&format!(
        "  pending: {}\n  runtime_skill_promoted: {}\n  canonical_facts_written: {}\n  archived_evidence: {}\n  workspace_pruned: {}\n  candidate_observed: {}\n  candidate_promoted: {}\n  candidate_rejected: {}\n",
        snapshot.pending,
        snapshot.runtime_skill_promoted,
        snapshot.canonical_facts_written,
        snapshot.archived_evidence,
        snapshot.workspace_pruned,
        snapshot.candidate_observed,
        snapshot.candidate_promoted,
        snapshot.candidate_rejected,
    ));
    if snapshot.recent_records.is_empty() {
        out.push_str("  recent_records: none\n");
        return out;
    }
    out.push_str("  recent_records:\n");
    for record in &snapshot.recent_records {
        out.push_str(&format!(
            "    - {} | {} | {} | {} | {} | candidate_state={} | failure={}\n",
            record.learning_id,
            record.run_id,
            record.kind.label(),
            record.route.label(),
            record.summary,
            record
                .candidate_state
                .map(TaskLearningCandidateState::label)
                .unwrap_or("-"),
            if record.last_failure_reason.is_empty() {
                "-"
            } else {
                record.last_failure_reason.as_str()
            }
        ));
    }
    out
}

pub fn inspect_task_learning(
    store: &dyn TaskLearningStore,
    channel: &str,
    chat_id: &str,
    query: &str,
) -> TaskLearningInspection {
    let recent_records = store
        .list_for_chat(channel, chat_id, MAX_TASK_LEARNING_RECORDS_PER_CHAT)
        .unwrap_or_default();
    let route_counts = build_task_learning_route_counts(&recent_records);
    let (hits, backend) =
        retrieve_task_learning_hits_with_backend(store, channel, chat_id, None, query, 6);
    let scored_hits = hits
        .iter()
        .map(task_learning_inspection_hit)
        .collect::<Vec<_>>();
    let related_hits = hits.into_iter().map(|hit| hit.record).collect::<Vec<_>>();
    TaskLearningInspection {
        channel: channel.to_string(),
        chat_id: chat_id.to_string(),
        query: query.trim().to_string(),
        backend: backend.label().to_string(),
        route_counts,
        scored_hits,
        related_hits,
        recent_records,
    }
}

pub fn render_task_learning_inspection_markdown(inspection: &TaskLearningInspection) -> String {
    let mut out = String::from("# Task Learning Inspection\n\n");
    out.push_str(&format!(
        "- channel: {}\n- chat_id: {}\n- query: {}\n- backend: {}\n",
        inspection.channel,
        inspection.chat_id,
        if inspection.query.is_empty() {
            "<empty>"
        } else {
            inspection.query.as_str()
        },
        inspection.backend
    ));
    out.push_str(&format!(
        "- routes: pending={} canonical_factual={} runtime_skill={} archived_evidence={} workspace_pruned={} rejected={}\n",
        inspection.route_counts.pending,
        inspection.route_counts.canonical_factual,
        inspection.route_counts.runtime_skill,
        inspection.route_counts.archived_evidence,
        inspection.route_counts.workspace_pruned,
        inspection.route_counts.rejected,
    ));
    out.push_str("\n## Related Hits\n");
    if inspection.scored_hits.is_empty() {
        out.push_str("- No related task-learning hits.\n");
    } else {
        for hit in &inspection.scored_hits {
            out.push_str(&format!(
                "- [{} / {}] {} | route={} | candidate_state={} | run={} | score={}\n",
                hit.kind.label(),
                hit.topic,
                truncate_content_to_max(hit.summary.trim(), 140),
                hit.route.label(),
                hit.candidate_state
                    .map(TaskLearningCandidateState::label)
                    .unwrap_or("-"),
                hit.run_id,
                hit.score,
            ));
            if !hit.reasons.is_empty() {
                out.push_str(&format!("  why: {}\n", hit.reasons.join(", ")));
            }
            if !hit.route_detail.is_empty() {
                out.push_str(&format!("  route_detail: {}\n", hit.route_detail));
            }
        }
    }
    out.push_str("\n## Recent Records\n");
    if inspection.recent_records.is_empty() {
        out.push_str("- No task-learning records for this chat.\n");
    } else {
        for record in &inspection.recent_records {
            out.push_str(&format!(
                "- {} | {} | {} | route={} | candidate_state={} | artifacts={}\n",
                record.learning_id,
                record.kind.label(),
                truncate_content_to_max(record.summary.trim(), 120),
                record.route.label(),
                resolved_task_learning_candidate_state(record)
                    .map(TaskLearningCandidateState::label)
                    .unwrap_or("-"),
                if record.source_artifact_ids.is_empty() {
                    "-".to_string()
                } else {
                    record.source_artifact_ids.join(", ")
                }
            ));
            if !record.route_detail.is_empty() {
                out.push_str(&format!("  why: {}\n", record.route_detail));
            }
        }
    }
    out.trim_end().to_string()
}

fn build_task_learning_route_counts(records: &[TaskLearningRecord]) -> TaskLearningRouteCounts {
    let mut counts = TaskLearningRouteCounts::default();
    for record in records {
        match record.route {
            TaskLearningRoute::Pending => counts.pending = counts.pending.saturating_add(1),
            TaskLearningRoute::CanonicalFactual => {
                counts.canonical_factual = counts.canonical_factual.saturating_add(1);
            }
            TaskLearningRoute::RuntimeSkill => {
                counts.runtime_skill = counts.runtime_skill.saturating_add(1);
            }
            TaskLearningRoute::ArchivedEvidence => {
                counts.archived_evidence = counts.archived_evidence.saturating_add(1);
            }
            TaskLearningRoute::WorkspacePruned => {
                counts.workspace_pruned = counts.workspace_pruned.saturating_add(1);
            }
            TaskLearningRoute::Rejected => counts.rejected = counts.rejected.saturating_add(1),
        }
    }
    counts
}

fn task_learning_inspection_hit(hit: &TaskLearningHit) -> TaskLearningInspectionHit {
    TaskLearningInspectionHit {
        learning_id: hit.record.learning_id.clone(),
        run_id: hit.record.run_id.clone(),
        kind: hit.record.kind,
        route: hit.record.route,
        topic: hit.record.topic.clone(),
        summary: hit.record.summary.clone(),
        score: hit.score,
        reasons: hit.reasons.clone(),
        observed_at: hit.record.observed_at,
        route_detail: hit.record.route_detail.clone(),
        candidate_state: resolved_task_learning_candidate_state(&hit.record),
        score_breakdown: hit.score_breakdown.clone(),
    }
}

pub fn inspect_task_workspace(
    task_run_store: &dyn TaskRunStore,
    task_artifact_store: &dyn TaskArtifactStore,
    task_execution_ledger_store: &dyn TaskExecutionLedgerStore,
    task_learning_store: &dyn TaskLearningStore,
    channel: &str,
    chat_id: &str,
    run_id: Option<&str>,
) -> TaskWorkspaceInspection {
    let mut storage_errors = Vec::new();
    let mut run = None;
    if let Some(run_id) = run_id {
        match task_run_store.get(run_id) {
            Ok(found) => run = found,
            Err(error) => storage_errors.push(format!("task_run_read:{error}")),
        }
    }
    if run.is_none() {
        match task_run_store.list_active_for_chat(channel, chat_id, 1) {
            Ok(mut runs) => {
                run = runs.drain(..).next();
            }
            Err(error) => storage_errors.push(format!("task_run_active_lookup:{error}")),
        }
    }
    if run.is_none() {
        match task_run_store.list_recent(MAX_TASK_OPERATOR_RECENT_RUNS) {
            Ok(runs) => {
                run = runs.into_iter().find(|record| {
                    record.run.source_channel == channel && record.run.source_chat_id == chat_id
                });
            }
            Err(error) => storage_errors.push(format!("task_run_recent_lookup:{error}")),
        }
    }
    let resolved_run_id = run
        .as_ref()
        .map(|record| record.run.run_id.clone())
        .unwrap_or_default();
    let artifacts = if resolved_run_id.is_empty() {
        Vec::new()
    } else {
        match task_artifact_store.list_for_run(&resolved_run_id, MAX_TASK_LEARNING_RECORDS_PER_CHAT)
        {
            Ok(records) => records,
            Err(error) => {
                storage_errors.push(format!("task_artifact_list:{error}"));
                Vec::new()
            }
        }
    };
    let ledger = if resolved_run_id.is_empty() {
        Vec::new()
    } else {
        match task_execution_ledger_store.list(&resolved_run_id, MAX_TASK_LEARNING_RECORDS_PER_CHAT)
        {
            Ok(records) => records,
            Err(error) => {
                storage_errors.push(format!("task_execution_ledger_list:{error}"));
                Vec::new()
            }
        }
    };
    let learning_records = if resolved_run_id.is_empty() {
        Vec::new()
    } else {
        match task_learning_store.list_for_run(&resolved_run_id, MAX_TASK_LEARNING_RECORDS_PER_CHAT)
        {
            Ok(records) => records,
            Err(error) => {
                storage_errors.push(format!("task_learning_list:{error}"));
                Vec::new()
            }
        }
    };
    TaskWorkspaceInspection {
        channel: channel.to_string(),
        chat_id: chat_id.to_string(),
        run_id: resolved_run_id,
        run,
        artifacts,
        ledger,
        learning_records,
        storage_errors,
    }
}

pub fn render_task_workspace_inspection_markdown(inspection: &TaskWorkspaceInspection) -> String {
    let mut out = String::from("# Task Workspace Inspection\n\n");
    out.push_str(&format!(
        "- channel: {}\n- chat_id: {}\n- run_id: {}\n",
        inspection.channel,
        inspection.chat_id,
        if inspection.run_id.is_empty() {
            "<none>"
        } else {
            inspection.run_id.as_str()
        }
    ));
    out.push_str("\n## Workspace\n");
    if !inspection.storage_errors.is_empty() {
        out.push_str("\n## Storage Errors\n");
        for error in &inspection.storage_errors {
            out.push_str(&format!("- {error}\n"));
        }
    }
    if let Some(run) = inspection.run.as_ref() {
        if let Some(block) = super::render_task_workspace_block(run, &inspection.artifacts, 1400) {
            out.push_str(block.trim());
            out.push('\n');
        }
    } else if inspection.storage_errors.is_empty() {
        out.push_str("- No matching task run.\n");
    } else {
        out.push_str("- Task workspace unavailable because one or more backing stores failed.\n");
    }
    out.push_str("\n## Ledger\n");
    if inspection.ledger.is_empty() {
        out.push_str("- No ledger entries.\n");
    } else {
        for entry in &inspection.ledger {
            out.push_str(&format!(
                "- #{} {:?} [{}] {}\n",
                entry.sequence, entry.kind, entry.step_id, entry.message
            ));
        }
    }
    out.push_str("\n## Task Learning\n");
    if inspection.learning_records.is_empty() {
        out.push_str("- No task-learning records.\n");
    } else {
        for record in &inspection.learning_records {
            out.push_str(&format!(
                "- {} | {} | route={} | {}\n",
                record.learning_id,
                record.kind.label(),
                record.route.label(),
                record.summary
            ));
        }
    }
    out.trim_end().to_string()
}

fn normalize_task_learning_draft(
    mut draft: TaskLearningDraft,
    stage: &'static str,
    index: usize,
) -> Result<TaskLearningDraft> {
    draft.topic = normalize_inline(&draft.topic, MAX_TASK_TITLE_CHARS);
    if draft.topic.is_empty() {
        return Err(Error::config(
            stage,
            format!("learning draft {} topic must not be empty", index + 1),
        ));
    }
    draft.summary = normalize_multiline(&draft.summary, MAX_TASK_ARTIFACT_SUMMARY_CHARS);
    draft.content = normalize_multiline(&draft.content, MAX_TASK_ARTIFACT_CONTENT_CHARS);
    if draft.content.is_empty() {
        return Err(Error::config(
            stage,
            format!("learning draft {} content must not be empty", index + 1),
        ));
    }
    if draft.summary.is_empty() {
        draft.summary = summarize_task_artifact_content(&draft.content);
    }
    Ok(draft)
}

fn build_task_learning_record(
    record: &TaskRunRecord,
    step_id: &str,
    kind: TaskLearningKind,
    draft: &TaskLearningDraft,
    source_artifact_ids: &[String],
    review_summary: &str,
    sequence: usize,
    now_secs: u64,
) -> TaskLearningRecord {
    TaskLearningRecord {
        learning_id: format!("{}_{}_l{:02}", record.run.run_id, step_id, sequence),
        source_channel: record.run.source_channel.clone(),
        source_chat_id: record.run.source_chat_id.clone(),
        run_id: record.run.run_id.clone(),
        step_id: step_id.to_string(),
        kind,
        route: TaskLearningRoute::Pending,
        run_status: record.run.status,
        topic: draft.topic.clone(),
        summary: draft.summary.clone(),
        content: draft.content.clone(),
        memory_kind: draft.memory_kind.clone(),
        review_summary: truncate_content_to_max(review_summary.trim(), MAX_TASK_REASON_CHARS)
            .into_owned(),
        source_artifact_ids: source_artifact_ids.to_vec(),
        provenance: truncate_content_to_max(
            &format!(
                "run={} step={} artifacts={}",
                record.run.run_id,
                step_id,
                source_artifact_ids.join(",")
            ),
            MAX_TASK_PROVENANCE_CHARS,
        )
        .into_owned(),
        archive_note_name: String::new(),
        route_detail: String::new(),
        candidate_state: inferred_task_learning_candidate_state(kind, TaskLearningRoute::Pending),
        candidate_state_updated_at: now_secs,
        last_failure_reason: String::new(),
        observed_at: now_secs,
    }
}

fn build_task_learning_factual_draft(
    record: &TaskLearningRecord,
    archive_citation: &str,
    subject_visibility: &MemorySubjectVisibilityPolicy,
) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind: record
            .memory_kind
            .clone()
            .unwrap_or(LongTermMemoryKind::Task),
        topic: record.topic.clone(),
        content: record.content.clone(),
        keywords: collect_terms(&normalize_match_text(&format!(
            "{} {}",
            record.topic, record.summary
        ))),
        privacy: crate::memory::MemoryPrivacyClass::SharedWithSubject,
        source_chat_id: Some(record.source_chat_id.clone()),
        source_type: Some(LongTermMemorySourceType::SystemRuntime),
        source_scope: Some(LongTermMemorySourceScope::User),
        subject_visibility: subject_visibility.clone(),
        provenance: crate::memory::LongTermMemoryProvenance {
            source_authority: crate::memory::MemoryEvidenceAuthority::RuntimeObservation,
            semantic_judgment_source: Some(
                crate::memory::MemorySemanticJudgmentSource::RuntimeGate,
            ),
        },
        confidence: Some(LongTermMemoryConfidence::High),
        freshness: Some(LongTermMemoryFreshness::Dynamic),
        stale_hint: None,
        supporting_citations: if archive_citation.trim().is_empty() {
            Vec::new()
        } else {
            vec![archive_citation.to_string()]
        },
        canonical_entities: Vec::new(),
        evidence_count: Some(record.source_artifact_ids.len().max(1) as u32),
        observed_at: Some(record.observed_at),
        source_revision: None,
        governed_evidence_refs: Vec::new(),
    }
}

fn build_skill_crystal_candidate(
    record: &TaskLearningRecord,
    archive_citation: &str,
) -> SkillCrystalCandidate {
    let reusable_macro = record
        .content
        .lines()
        .map(str::trim)
        .map(|line| {
            line.trim_start_matches(|ch: char| {
                ch.is_ascii_digit() || matches!(ch, '.' | ')' | '-' | '*' | ' ')
            })
            .trim()
            .to_string()
        })
        .filter(|line| !line.is_empty())
        .take(8)
        .collect::<Vec<_>>();
    let mut evidence_refs = record
        .source_artifact_ids
        .iter()
        .map(|artifact_id| format!("task_artifact:{artifact_id}"))
        .collect::<Vec<_>>();
    if !archive_citation.trim().is_empty() {
        evidence_refs.push(archive_citation.to_string());
    }
    SkillCrystalCandidate {
        topic: record.topic.clone(),
        title: record.topic.replace('_', " "),
        summary: record.summary.clone(),
        reusable_macro,
        evidence_refs,
        success_score: 80,
        reuse_score: 80,
        promotion_readiness: 80,
        requires_adjudication: true,
    }
}

fn resolve_task_learning_archive_note_name(
    run: &TaskRunRecord,
    all_run_records: &[TaskLearningRecord],
) -> String {
    all_run_records
        .iter()
        .find_map(|record| {
            (!record.archive_note_name.trim().is_empty()).then(|| record.archive_note_name.clone())
        })
        .unwrap_or_else(|| task_learning_note_name(run.run.created_at, &run.run.run_id))
}

fn write_task_learning_archive_note(
    memory_store: &dyn MemoryStore,
    run: &TaskRunRecord,
    all_run_records: &[TaskLearningRecord],
    note_name: &str,
) -> Result<()> {
    let content = render_task_learning_archive_note(run, all_run_records);
    memory_store.write_daily_note(note_name, &content)
}

fn render_task_learning_archive_note(
    run: &TaskRunRecord,
    records: &[TaskLearningRecord],
) -> String {
    let mut out = String::new();
    out.push_str("<!-- beetle:task-learning-archive -->\n");
    out.push_str(&format!(
        "# Task learning archive for {}\n\nRun id: {}\nChannel/chat: {}/{}\nStatus: {:?}\nTitle: {}\nGoal: {}\n\n",
        run.run.run_id,
        run.run.run_id,
        run.run.source_channel,
        run.run.source_chat_id,
        run.run.status,
        run.run.title,
        run.plan.goal
    ));
    for record in records {
        if record.kind == TaskLearningKind::TransientArtifact {
            continue;
        }
        out.push_str(&format!(
            "## {} [{}]\nSummary: {}\nRoute: {}\nArtifacts: {}\n\n{}\n\n",
            record.topic,
            record.kind.label(),
            record.summary,
            record.route.label(),
            if record.source_artifact_ids.is_empty() {
                "-".to_string()
            } else {
                record.source_artifact_ids.join(", ")
            },
            record.content
        ));
    }
    out.trim_end().to_string()
}

fn task_learning_note_name(observed_at: u64, run_id: &str) -> String {
    let (year, month, day, _, _, _) = epoch_to_ymdhms(observed_at);
    format!("{year:04}-{month:02}-{day:02}-task-{run_id}.md")
}

fn count_distinct_procedure_runs(
    records: &[TaskLearningRecord],
    target: &TaskLearningRecord,
) -> usize {
    let key = normalize_learning_match_key(&target.topic, &target.summary);
    records
        .iter()
        .filter(|record| {
            record.kind == TaskLearningKind::ReusableProcedure
                && record.route != TaskLearningRoute::Rejected
                && normalize_learning_match_key(&record.topic, &record.summary) == key
        })
        .map(|record| record.run_id.clone())
        .collect::<HashSet<_>>()
        .len()
}

fn score_task_learning_record(
    record: TaskLearningRecord,
    active_run_id: Option<&str>,
    normalized_query: &str,
    terms: &[String],
    index_hint: Option<&TaskLearningIndexHint>,
    now_secs: u64,
) -> Option<TaskLearningHit> {
    if record.summary.trim().is_empty() && record.content.trim().is_empty() {
        return None;
    }
    let corpus = normalize_match_text(&format!(
        "{} {} {} {} {}",
        record.topic, record.summary, record.content, record.review_summary, record.provenance
    ));
    let normalized_topic = normalize_match_text(&record.topic);
    let normalized_summary = normalize_match_text(&record.summary);
    let normalized_provenance = normalize_match_text(&record.provenance);
    let mut lexical_score = 0u32;
    let mut exact_match_score = 0u32;
    let semantic_score = index_hint.map(|hint| hint.semantic_bonus).unwrap_or(0);
    let mut scope_affinity_score = 0u32;
    let governance_score = match record.route {
        TaskLearningRoute::RuntimeSkill => 6,
        TaskLearningRoute::CanonicalFactual => 5,
        TaskLearningRoute::ArchivedEvidence => 2,
        TaskLearningRoute::Pending
        | TaskLearningRoute::WorkspacePruned
        | TaskLearningRoute::Rejected => 0,
    };
    let mut source_score = 0u32;
    let mut reasons = Vec::new();
    if let Some(run_id) = active_run_id {
        if run_id == record.run_id {
            scope_affinity_score = scope_affinity_score.saturating_add(8);
            reasons.push("same active run".to_string());
        }
    }
    if !normalized_query.is_empty() {
        if normalized_topic == normalized_query
            || (!normalized_topic.is_empty()
                && (normalized_query.contains(&normalized_topic)
                    || normalized_topic.contains(normalized_query)))
        {
            exact_match_score = exact_match_score.saturating_add(12);
            reasons.push("exact topic overlap".to_string());
        }
        if normalized_summary == normalized_query {
            exact_match_score = exact_match_score.saturating_add(6);
            reasons.push("exact summary overlap".to_string());
        }
        let mut overlap = 0u32;
        for term in terms {
            if normalized_topic.contains(term) {
                lexical_score = lexical_score.saturating_add(8);
                overlap = overlap.saturating_add(1);
            }
            if normalized_summary.contains(term) {
                lexical_score = lexical_score.saturating_add(6);
                overlap = overlap.saturating_add(1);
            }
            if normalized_provenance.contains(term) {
                lexical_score = lexical_score.saturating_add(3);
                overlap = overlap.saturating_add(1);
            }
            if corpus.contains(term.as_str()) {
                lexical_score = lexical_score.saturating_add(2);
            }
        }
        if overlap == 0 && exact_match_score == 0 && semantic_score == 0 {
            return None;
        }
        if overlap > 0 {
            reasons.push(format!("term_overlap={overlap}"));
        }
    } else {
        lexical_score = lexical_score.saturating_add(1);
        reasons.push("recent task learning".to_string());
    }
    if let Some(hint) = index_hint {
        reasons.extend(hint.reasons.iter().cloned());
    }
    let recency_score = task_learning_recency_score(record.observed_at, now_secs);
    if recency_score > 0 {
        reasons.push("recent learning".to_string());
    }
    if !record.source_artifact_ids.is_empty() {
        source_score = source_score.saturating_add(record.source_artifact_ids.len().min(3) as u32);
        reasons.push("artifact provenance".to_string());
    }
    if !record.archive_note_name.trim().is_empty() {
        source_score = source_score.saturating_add(2);
        reasons.push("archived note citation".to_string());
    }
    match record.route {
        TaskLearningRoute::RuntimeSkill => reasons.push("promoted procedure".to_string()),
        TaskLearningRoute::CanonicalFactual => reasons.push("canonical factual write".to_string()),
        TaskLearningRoute::ArchivedEvidence => reasons.push("archived evidence".to_string()),
        TaskLearningRoute::Pending
        | TaskLearningRoute::WorkspacePruned
        | TaskLearningRoute::Rejected => {}
    }
    let total_score = lexical_score
        .saturating_add(semantic_score)
        .saturating_add(exact_match_score)
        .saturating_add(recency_score)
        .saturating_add(scope_affinity_score)
        .saturating_add(governance_score)
        .saturating_add(source_score);
    Some(TaskLearningHit {
        record,
        score: total_score,
        reasons: normalize_task_learning_reasons(reasons.clone()),
        score_breakdown: TaskLearningScoreBreakdown {
            lexical_score,
            semantic_score,
            exact_match_score,
            recency_score,
            scope_affinity_score,
            governance_score,
            source_score,
            total_score,
            reason_fragments: normalize_task_learning_reasons(reasons),
        },
    })
}

fn task_learning_recency_score(observed_at: u64, now_secs: u64) -> u32 {
    let age = now_secs.saturating_sub(observed_at);
    if age <= 86_400 {
        5
    } else if age <= 7 * 86_400 {
        3
    } else if age <= 30 * 86_400 {
        1
    } else {
        0
    }
}

fn normalize_task_learning_reasons(reasons: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::new();
    for reason in reasons {
        let trimmed = reason.trim();
        if trimmed.is_empty() || normalized.iter().any(|existing| existing == trimmed) {
            continue;
        }
        normalized.push(trimmed.to_string());
    }
    normalized
}

fn normalize_learning_match_key(topic: &str, summary: &str) -> String {
    normalize_match_text(&format!("{topic} {summary}"))
}

fn normalize_match_text(input: &str) -> String {
    input
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&ch) {
                ch.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn collect_terms(normalized: &str) -> Vec<String> {
    let mut terms = normalized
        .split_whitespace()
        .filter(|term| term.len() >= 2 || term.chars().count() >= 2)
        .map(str::to_string)
        .collect::<Vec<_>>();
    terms.truncate(12);
    terms
}

fn normalize_multiline(value: &str, max_chars: usize) -> String {
    truncate_content_to_max(value.trim(), max_chars)
        .trim()
        .to_string()
}

fn normalize_inline(value: &str, max_chars: usize) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests;
