//! Continuity capsule plane: compact work-continuation contracts.
//! 连续性 capsule 平面：保存“做到哪、为什么停、下一步是什么”的紧凑工作续接合同。

use crate::agent::ActiveWorkRecord;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::error::Result;
use crate::task_execution::{
    current_or_next_step, TaskArtifactRecord, TaskLearningRecord, TaskLearningRoute, TaskRunRecord,
};
use crate::util::truncate_content_to_max;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write as _;

use super::{
    RecallCandidate, RecallPlane, RecallQuery, RecallScoreBreakdown, RecallSelectionReport,
    SessionMessage,
};

#[cfg(feature = "sqlite-index")]
mod index;
mod planning;
#[cfg(test)]
pub(crate) use planning::apply_continuity_capsule_drafts;
pub use planning::{
    continuity_capsule_set_digest, plan_continuity_capsules, sort_continuity_capsules_by_recency,
    ContinuityCapsuleChanges,
};

pub const REL_PATH_CONTINUITY_CAPSULES: &str = "memory/continuity_capsules.json";
pub const MAX_CONTINUITY_CAPSULES: usize = 96;
pub const MAX_CONTINUITY_CAPSULES_PER_SCOPE: usize = 16;
pub const MAX_CONTINUITY_CAPSULE_BLOCK_LEN: usize = 900;

const MAX_CONTINUITY_CAPSULE_SUMMARY_CHARS: usize = 220;
const MAX_CONTINUITY_CAPSULE_OUTCOME_CHARS: usize = 180;
const MAX_CONTINUITY_CAPSULE_NEXT_STEP_CHARS: usize = 180;
const MAX_CONTINUITY_CAPSULE_REF_CHARS: usize = 96;
const MAX_CONTINUITY_CAPSULE_LIST_ITEMS: usize = 4;
const MAX_CONTINUITY_CAPSULE_RECALL_CANDIDATES: usize = 12;
const MAX_CONTINUITY_CAPSULE_RECALL_SELECTED: usize = 3;
const CONTINUITY_CAPSULE_STALE_AFTER_SECS: u64 = 14 * 24 * 60 * 60;
pub(crate) struct PostReplyContinuityInput<'a> {
    pub run: Option<&'a TaskRunRecord>,
    pub active_work: Option<&'a ActiveWorkRecord>,
    pub chat_id: &'a str,
    pub channel: &'a str,
    pub now_secs: u64,
    pub artifacts: &'a [TaskArtifactRecord],
    pub learning_records: &'a [TaskLearningRecord],
    pub summary_text: Option<&'a str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ContinuityCapsuleIndexHint {
    semantic_bonus: u32,
    reasons: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityCapsuleKind {
    TaskResolution,
    WorkSession,
    DeviceIncident,
    RelationshipEvent,
    #[default]
    HandoffState,
}

impl ContinuityCapsuleKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::TaskResolution => "task_resolution",
            Self::WorkSession => "work_session",
            Self::DeviceIncident => "device_incident",
            Self::RelationshipEvent => "relationship_event",
            Self::HandoffState => "handoff_state",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityCapsuleScopeKind {
    Board,
    Relationship,
    #[default]
    Chat,
}

impl ContinuityCapsuleScopeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Relationship => "relationship",
            Self::Chat => "chat",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityCapsuleStatus {
    #[default]
    Active,
    Done,
    Stale,
    Superseded,
}

impl ContinuityCapsuleStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Done => "done",
            Self::Stale => "stale",
            Self::Superseded => "superseded",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityCapsuleSource {
    #[default]
    PostReplyMaintenance,
    TaskCompletion,
    BoundaryFlush,
    HandoffFlush,
    RebootContinuity,
}

impl ContinuityCapsuleSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::PostReplyMaintenance => "post_reply_maintenance",
            Self::TaskCompletion => "task_completion",
            Self::BoundaryFlush => "boundary_flush",
            Self::HandoffFlush => "handoff_flush",
            Self::RebootContinuity => "reboot_continuity",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuityCapsuleDraft {
    pub kind: ContinuityCapsuleKind,
    pub scope_kind: ContinuityCapsuleScopeKind,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub source_chat_id: String,
    #[serde(default)]
    pub source_channel: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub next_step: String,
    #[serde(default)]
    pub unresolved: Vec<String>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    #[serde(default)]
    pub provenance_refs: Vec<String>,
    #[serde(default)]
    pub source: ContinuityCapsuleSource,
    #[serde(default)]
    pub status: ContinuityCapsuleStatus,
    #[serde(default)]
    pub observed_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuityCapsule {
    pub capsule_id: String,
    pub kind: ContinuityCapsuleKind,
    pub scope_kind: ContinuityCapsuleScopeKind,
    #[serde(default)]
    pub scope_id: String,
    #[serde(default)]
    pub source_chat_id: String,
    #[serde(default)]
    pub source_channel: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub next_step: String,
    #[serde(default)]
    pub unresolved: Vec<String>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    #[serde(default)]
    pub provenance_refs: Vec<String>,
    #[serde(default)]
    pub source: ContinuityCapsuleSource,
    #[serde(default)]
    pub status: ContinuityCapsuleStatus,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub observed_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

impl ContinuityCapsule {
    pub fn is_meaningful(&self) -> bool {
        !self.topic.trim().is_empty()
            && (!self.summary.trim().is_empty()
                || !self.outcome.trim().is_empty()
                || !self.next_step.trim().is_empty()
                || !self.decisions.is_empty()
                || !self.unresolved.is_empty())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContinuityCapsuleWriteOutcome {
    pub considered: usize,
    pub upserted: usize,
    pub superseded: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuityCapsuleOperatorSummary {
    pub total: usize,
    pub active: usize,
    pub done: usize,
    pub stale: usize,
    pub superseded: usize,
    pub post_reply: usize,
    pub task_completion: usize,
    pub boundary_flush: usize,
    pub handoff_flush: usize,
    pub reboot_continuity: usize,
    #[serde(default)]
    pub recent_capsules: Vec<ContinuityCapsule>,
}

pub trait ContinuityCapsuleStore: Send + Sync {
    fn upsert_many(
        &self,
        drafts: &[ContinuityCapsuleDraft],
        now_secs: u64,
    ) -> Result<ContinuityCapsuleWriteOutcome>;
    fn get(&self, capsule_id: &str) -> Result<Option<ContinuityCapsule>>;
    fn list(&self, limit: usize) -> Result<Vec<ContinuityCapsule>>;
    fn count(&self) -> Result<usize>;

    fn list_for_scope(
        &self,
        scope_kind: ContinuityCapsuleScopeKind,
        scope_id: &str,
        limit: usize,
    ) -> Result<Vec<ContinuityCapsule>> {
        let normalized_scope_id = scope_id.trim();
        if normalized_scope_id.is_empty() {
            return Ok(Vec::new());
        }
        let mut items = self.list(MAX_CONTINUITY_CAPSULES)?;
        items.retain(|capsule| {
            capsule.scope_kind == scope_kind && capsule.scope_id == normalized_scope_id
        });
        sort_continuity_capsules_by_recency(&mut items);
        items.truncate(limit.max(1));
        Ok(items)
    }
}

pub(crate) fn build_post_reply_continuity_drafts(
    input: PostReplyContinuityInput<'_>,
) -> Vec<ContinuityCapsuleDraft> {
    if let Some(run) = input.run {
        return build_task_continuity_capsule_drafts(
            run,
            input.active_work,
            input.chat_id,
            input.channel,
            input.now_secs,
            input.artifacts,
            input.learning_records,
        );
    }
    input
        .active_work
        .and_then(|record| {
            build_active_work_continuity_capsule_draft(
                record,
                input.chat_id,
                input.channel,
                input.now_secs,
                input.summary_text,
            )
        })
        .into_iter()
        .collect()
}

fn build_task_continuity_capsule_drafts(
    run: &TaskRunRecord,
    active_work: Option<&ActiveWorkRecord>,
    chat_id: &str,
    channel: &str,
    now_secs: u64,
    artifacts: &[TaskArtifactRecord],
    learning_records: &[TaskLearningRecord],
) -> Vec<ContinuityCapsuleDraft> {
    let topic = first_topic([
        active_work
            .map(|record| record.title.as_str())
            .unwrap_or(""),
        run.run.title.as_str(),
        run.plan.goal.as_str(),
    ]);
    if topic.is_empty() {
        return Vec::new();
    }
    let step = current_or_next_step(run);
    let summary = first_non_empty(&[
        active_work
            .map(|record| record.progress_summary.as_str())
            .unwrap_or(""),
        step.map(|value| value.last_result_summary.as_str())
            .unwrap_or(""),
        run.plan.goal.as_str(),
    ]);
    let is_terminal = run.run.status.is_terminal();
    let outcome = if is_terminal {
        first_non_empty(&[
            run.run.final_summary.as_str(),
            active_work
                .map(|record| record.recent_outcome.as_str())
                .unwrap_or(""),
            step.map(|value| value.last_result_summary.as_str())
                .unwrap_or(""),
        ])
    } else {
        String::new()
    };
    let next_step = if is_terminal {
        String::new()
    } else {
        first_non_empty(&[
            active_work
                .map(|record| record.next_action.as_str())
                .unwrap_or(""),
            step.map(|value| value.instruction.as_str()).unwrap_or(""),
        ])
    };
    let mut unresolved = Vec::new();
    push_compact(
        &mut unresolved,
        active_work
            .map(|record| record.blocker.as_str())
            .unwrap_or(""),
    );
    push_compact(&mut unresolved, run.run.failure_reason.as_str());
    if let Some(step) = step {
        if matches!(
            step.status,
            crate::task_execution::TaskStepStatus::Blocked
                | crate::task_execution::TaskStepStatus::Failed
        ) {
            push_compact(&mut unresolved, step.last_review_summary.as_str());
        }
    }
    let mut decisions = Vec::new();
    for record in learning_records {
        match record.route {
            TaskLearningRoute::RuntimeSkill | TaskLearningRoute::CanonicalFactual => {
                push_compact(&mut decisions, record.summary.as_str());
            }
            TaskLearningRoute::ArchivedEvidence
            | TaskLearningRoute::Pending
            | TaskLearningRoute::WorkspacePruned
            | TaskLearningRoute::Rejected => {}
        }
    }
    let mut artifact_refs = Vec::new();
    for artifact in artifacts {
        push_compact(
            &mut artifact_refs,
            format!("artifact:{}", artifact.artifact.artifact_id).as_str(),
        );
    }
    let mut provenance_refs = vec![
        "source=post_reply_maintenance".to_string(),
        format!("run={}", run.run.run_id),
        format!("run_status={:?}", run.run.status).to_ascii_lowercase(),
    ];
    if !channel.trim().is_empty() {
        provenance_refs.push(format!("channel={}", channel.trim()));
    }
    if !learning_records.is_empty() {
        provenance_refs.push(format!("learning_records={}", learning_records.len()));
    }
    vec![ContinuityCapsuleDraft {
        kind: if is_terminal {
            ContinuityCapsuleKind::TaskResolution
        } else {
            ContinuityCapsuleKind::WorkSession
        },
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: chat_id.to_string(),
        source_chat_id: chat_id.to_string(),
        source_channel: channel.to_string(),
        run_id: run.run.run_id.clone(),
        topic,
        summary,
        outcome,
        decisions,
        next_step,
        unresolved,
        artifact_refs,
        provenance_refs,
        source: if is_terminal {
            ContinuityCapsuleSource::TaskCompletion
        } else {
            ContinuityCapsuleSource::PostReplyMaintenance
        },
        status: if is_terminal {
            ContinuityCapsuleStatus::Done
        } else {
            ContinuityCapsuleStatus::Active
        },
        observed_at: run.run.updated_at.max(now_secs),
    }]
}

fn build_active_work_continuity_capsule_draft(
    active_work: &ActiveWorkRecord,
    chat_id: &str,
    channel: &str,
    now_secs: u64,
    summary_text: Option<&str>,
) -> Option<ContinuityCapsuleDraft> {
    if !active_work.continuity_open {
        return None;
    }
    let topic = first_topic([active_work.title.as_str()]);
    if topic.is_empty() {
        return None;
    }
    let mut provenance_refs = vec![
        "source=post_reply_maintenance".to_string(),
        "foreground_work".to_string(),
        format!("foreground_status={}", active_work.status.label()),
    ];
    if summary_text.is_some() {
        provenance_refs.push("summary_snapshot".to_string());
    }
    Some(ContinuityCapsuleDraft {
        kind: ContinuityCapsuleKind::HandoffState,
        scope_kind: ContinuityCapsuleScopeKind::Chat,
        scope_id: chat_id.to_string(),
        source_chat_id: chat_id.to_string(),
        source_channel: channel.to_string(),
        run_id: String::new(),
        topic,
        summary: first_non_empty(&[
            active_work.progress_summary.as_str(),
            summary_text.unwrap_or_default(),
        ]),
        outcome: String::new(),
        decisions: Vec::new(),
        next_step: first_non_empty(&[active_work.next_action.as_str()]),
        unresolved: non_empty_list(&[active_work.blocker.as_str()]),
        artifact_refs: Vec::new(),
        provenance_refs,
        source: ContinuityCapsuleSource::PostReplyMaintenance,
        status: ContinuityCapsuleStatus::Active,
        observed_at: active_work.updated_at.max(now_secs),
    })
}

pub fn render_continuity_capsule_block(
    capsules: &[ContinuityCapsule],
    max_len: usize,
) -> Option<String> {
    if capsules.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(max_len.min(MAX_CONTINUITY_CAPSULE_BLOCK_LEN));
    out.push_str("## Continuity Capsules\n");
    out.push_str("Compact continuation contracts for recent work and handoff state.\n");
    for capsule in capsules.iter().take(MAX_CONTINUITY_CAPSULE_RECALL_SELECTED) {
        let _ = writeln!(
            out,
            "- [{}|{}] {}",
            capsule.kind.label(),
            capsule.status.label(),
            capsule.topic
        );
        if !capsule.summary.is_empty() {
            let _ = writeln!(out, "  Summary: {}", capsule.summary);
        }
        if !capsule.outcome.is_empty() {
            let _ = writeln!(out, "  Outcome: {}", capsule.outcome);
        }
        if !capsule.next_step.is_empty() {
            let _ = writeln!(out, "  Next: {}", capsule.next_step);
        }
        if !capsule.unresolved.is_empty() {
            let _ = writeln!(out, "  Unresolved: {}", capsule.unresolved.join(" | "));
        }
        if !capsule.provenance_refs.is_empty() {
            let _ = writeln!(out, "  Provenance: {}", capsule.provenance_refs.join(", "));
        }
    }
    let capped = truncate_content_to_max(out.trim_end(), max_len).into_owned();
    (!capped.trim().is_empty()).then_some(capped)
}

pub fn build_continuity_capsule_operator_summary(
    store: &dyn ContinuityCapsuleStore,
) -> Result<ContinuityCapsuleOperatorSummary> {
    let entries = store.list(MAX_CONTINUITY_CAPSULES)?;
    let mut summary = ContinuityCapsuleOperatorSummary {
        total: entries.len(),
        ..ContinuityCapsuleOperatorSummary::default()
    };
    for capsule in &entries {
        match capsule.status {
            ContinuityCapsuleStatus::Active => summary.active += 1,
            ContinuityCapsuleStatus::Done => summary.done += 1,
            ContinuityCapsuleStatus::Stale => summary.stale += 1,
            ContinuityCapsuleStatus::Superseded => summary.superseded += 1,
        }
        match capsule.source {
            ContinuityCapsuleSource::PostReplyMaintenance => summary.post_reply += 1,
            ContinuityCapsuleSource::TaskCompletion => summary.task_completion += 1,
            ContinuityCapsuleSource::BoundaryFlush => summary.boundary_flush += 1,
            ContinuityCapsuleSource::HandoffFlush => summary.handoff_flush += 1,
            ContinuityCapsuleSource::RebootContinuity => summary.reboot_continuity += 1,
        }
    }
    summary.recent_capsules = entries
        .iter()
        .filter(|capsule| capsule.status != ContinuityCapsuleStatus::Superseded)
        .take(6)
        .cloned()
        .collect();
    Ok(summary)
}

pub struct ContinuityCapsuleRecallInspectionInput<'a> {
    pub store: &'a dyn ContinuityCapsuleStore,
    pub scope_kind: ContinuityCapsuleScopeKind,
    pub scope_id: &'a str,
    pub preferred_chat_id: Option<&'a str>,
    pub query: &'a str,
    pub summary_text: Option<&'a str>,
    pub recent_messages: &'a [SessionMessage],
    pub max_chars: usize,
    pub now_secs: u64,
}

pub fn inspect_continuity_capsule_recall(
    input: ContinuityCapsuleRecallInspectionInput<'_>,
) -> (RecallSelectionReport, Vec<ContinuityCapsule>) {
    let normalized_scope_id = input.scope_id.trim();
    let normalized_query = normalize_match_text(input.query);
    let terms = collect_terms(&normalized_query);
    let all_capsules = input
        .store
        .list(MAX_CONTINUITY_CAPSULES)
        .unwrap_or_default();
    let (index_hints, backend) = continuity_capsule_index_hints(
        &all_capsules,
        input.scope_kind,
        normalized_scope_id,
        &normalized_query,
        &terms,
        input.preferred_chat_id,
    );
    let mut scoped = all_capsules;
    scoped.retain(|capsule| {
        capsule.scope_kind == input.scope_kind && capsule.scope_id == normalized_scope_id
    });

    let mut scored = scoped
        .into_iter()
        .filter_map(|capsule| {
            let index_hint = index_hints.get(capsule.capsule_id.as_str());
            score_continuity_capsule(
                &capsule,
                input.preferred_chat_id,
                &normalized_query,
                &terms,
                index_hint,
                input.now_secs,
            )
            .map(|(score, reasons)| (score, reasons, capsule))
        })
        .collect::<Vec<_>>();
    scored.compact_sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.2.updated_at.cmp(&left.2.updated_at))
    });

    let selected = scored
        .iter()
        .take(MAX_CONTINUITY_CAPSULE_RECALL_SELECTED)
        .map(|(_, _, capsule)| capsule.clone())
        .collect::<Vec<_>>();
    let selected_ids = selected
        .iter()
        .map(|capsule| capsule.capsule_id.clone())
        .collect::<Vec<_>>();
    let query = RecallQuery {
        plane: RecallPlane::ContinuityCapsule,
        raw_query: input.query.trim().to_string(),
        normalized_query: truncate_content_to_max(&normalized_query, 240)
            .trim()
            .to_string(),
        preferred_chat_id: input.preferred_chat_id.map(str::to_string),
        current_channel: None,
        summary_text: input
            .summary_text
            .map(|value| {
                truncate_content_to_max(value.trim(), 220)
                    .trim()
                    .to_string()
            })
            .filter(|value| !value.is_empty()),
        recent_grounding: input
            .recent_messages
            .iter()
            .rev()
            .take(2)
            .filter_map(|message| {
                let content = truncate_content_to_max(message.content.trim(), 120)
                    .trim()
                    .to_string();
                (!content.is_empty()).then(|| format!("{}: {}", message.role, content))
            })
            .collect(),
        active_run_id: None,
        exact_lookup: None,
        requested_limit: MAX_CONTINUITY_CAPSULE_RECALL_SELECTED,
        max_chars: input.max_chars,
        notes: vec![format!(
            "scope={}{}",
            input.scope_kind.label(),
            if normalized_scope_id.is_empty() {
                String::new()
            } else {
                format!(":{normalized_scope_id}")
            }
        )],
    };
    let report = RecallSelectionReport {
        plane: RecallPlane::ContinuityCapsule,
        query,
        backend: backend.to_string(),
        candidate_count: scored.len(),
        selected_count: selected.len(),
        selected_ids,
        miss_reason: scored
            .is_empty()
            .then(|| "no_continuity_capsule_candidates".to_string()),
        selection_note: (!selected.is_empty())
            .then(|| "recent_work_continuity_contracts".to_string()),
        candidates: scored
            .into_iter()
            .take(MAX_CONTINUITY_CAPSULE_RECALL_CANDIDATES)
            .map(|(score, reasons, capsule)| {
                let selected_hit = selected
                    .iter()
                    .any(|selected_capsule| selected_capsule.capsule_id == capsule.capsule_id);
                build_continuity_capsule_candidate(capsule, selected_hit, score, reasons)
            })
            .collect(),
    };
    (report, selected)
}

fn continuity_capsule_index_hints(
    capsules: &[ContinuityCapsule],
    scope_kind: ContinuityCapsuleScopeKind,
    scope_id: &str,
    normalized_query: &str,
    terms: &[String],
    preferred_chat_id: Option<&str>,
) -> (HashMap<String, ContinuityCapsuleIndexHint>, &'static str) {
    #[cfg(feature = "sqlite-index")]
    {
        if capsules.is_empty()
            || scope_id.is_empty()
            || normalized_query.is_empty()
            || terms.is_empty()
        {
            return (HashMap::new(), "continuity_capsule_heuristic");
        }
        match index::continuity_capsule_index_hints_sqlite(
            capsules,
            scope_kind,
            scope_id,
            normalized_query,
            terms,
            preferred_chat_id,
        ) {
            Ok(hints) => (hints, "continuity_capsule_sqlite_fts_hybrid"),
            Err(error) => {
                log::debug!("[continuity_capsule] sqlite recall fallback: {}", error);
                (HashMap::new(), "continuity_capsule_heuristic")
            }
        }
    }
    #[cfg(not(feature = "sqlite-index"))]
    {
        let _ = (
            capsules,
            scope_kind,
            scope_id,
            normalized_query,
            terms,
            preferred_chat_id,
        );
        (HashMap::new(), "continuity_capsule_heuristic")
    }
}

fn build_continuity_capsule_candidate(
    capsule: ContinuityCapsule,
    selected: bool,
    total_score: u32,
    reason_fragments: Vec<String>,
) -> RecallCandidate {
    let excerpt = if !capsule.summary.is_empty() {
        capsule.summary.clone()
    } else if !capsule.outcome.is_empty() {
        capsule.outcome.clone()
    } else {
        capsule.next_step.clone()
    };
    let exact_match_score = u32::from(
        reason_fragments
            .iter()
            .any(|reason| reason.contains("exact topic overlap")),
    ) * 16;
    let lexical_score = reason_fragments
        .iter()
        .find_map(|reason| reason.strip_prefix("term_overlap="))
        .and_then(|value| value.parse::<u32>().ok())
        .map(|overlap| overlap.saturating_mul(4))
        .unwrap_or(0);
    let semantic_score = reason_fragments
        .iter()
        .find_map(|reason| reason.strip_prefix("semantic_overlap="))
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0);
    let recency_score =
        continuity_capsule_recency_score(capsule.updated_at, crate::util::current_unix_secs());
    let scope_affinity_score = u32::from(
        reason_fragments
            .iter()
            .any(|reason| reason == "same-chat provenance"),
    ) * 6;
    let governance_score = match capsule.status {
        ContinuityCapsuleStatus::Active => 6,
        ContinuityCapsuleStatus::Done => 3,
        ContinuityCapsuleStatus::Stale => 1,
        ContinuityCapsuleStatus::Superseded => 0,
    };
    RecallCandidate {
        plane: RecallPlane::ContinuityCapsule,
        owner_ref: None,
        candidate_id: capsule.capsule_id.clone(),
        title: capsule.topic,
        excerpt: truncate_content_to_max(&excerpt, 180).trim().to_string(),
        citation: capsule.provenance_refs.first().cloned(),
        source: format!("{}_{}", capsule.kind.label(), capsule.status.label()),
        observed_at: Some(capsule.updated_at),
        selected,
        score: RecallScoreBreakdown {
            lexical_score,
            semantic_score,
            exact_match_score,
            recency_score,
            confidence_score: 0,
            importance_score: (capsule.decisions.len() + capsule.unresolved.len())
                .min(MAX_CONTINUITY_CAPSULE_LIST_ITEMS) as u32,
            scope_affinity_score,
            governance_score,
            source_score: u32::from(!capsule.run_id.is_empty()) * 2,
            total_score,
            reason_fragments,
            ..RecallScoreBreakdown::default()
        },
    }
}

fn score_continuity_capsule(
    capsule: &ContinuityCapsule,
    preferred_chat_id: Option<&str>,
    normalized_query: &str,
    terms: &[String],
    index_hint: Option<&ContinuityCapsuleIndexHint>,
    now_secs: u64,
) -> Option<(u32, Vec<String>)> {
    let corpus = normalize_match_text(&format!(
        "{} {} {} {} {}",
        capsule.topic,
        capsule.summary,
        capsule.outcome,
        capsule.next_step,
        capsule.decisions.join(" ")
    ));
    let mut score = 0u32;
    let mut reasons = Vec::new();

    if let Some(chat_id) = preferred_chat_id {
        if !chat_id.trim().is_empty() && capsule.source_chat_id == chat_id.trim() {
            score = score.saturating_add(6);
            reasons.push("same-chat provenance".to_string());
        }
    }

    match capsule.status {
        ContinuityCapsuleStatus::Active => {
            score = score.saturating_add(6);
            reasons.push("active capsule".to_string());
        }
        ContinuityCapsuleStatus::Done => {
            score = score.saturating_add(3);
            reasons.push("completed capsule".to_string());
        }
        ContinuityCapsuleStatus::Stale => reasons.push("stale capsule".to_string()),
        ContinuityCapsuleStatus::Superseded => reasons.push("superseded capsule".to_string()),
    }

    let recency_score = continuity_capsule_recency_score(capsule.updated_at, now_secs);
    if recency_score > 0 {
        score = score.saturating_add(recency_score);
        reasons.push("recently updated".to_string());
    }

    if normalized_query.is_empty() {
        return Some((score.max(1), reasons));
    }

    let normalized_topic = normalize_match_text(&capsule.topic);
    if normalized_topic.contains(normalized_query) || normalized_query.contains(&normalized_topic) {
        score = score.saturating_add(16);
        reasons.push("exact topic overlap".to_string());
    }

    let overlap = terms
        .iter()
        .filter(|term| corpus.contains(term.as_str()))
        .count() as u32;
    if overlap == 0 && !reasons.iter().any(|reason| reason == "exact topic overlap") {
        return None;
    }
    if overlap > 0 {
        score = score.saturating_add(overlap.saturating_mul(4));
        reasons.push(format!("term_overlap={overlap}"));
    }
    if let Some(hint) = index_hint {
        if hint.semantic_bonus > 0 {
            score = score.saturating_add(hint.semantic_bonus);
            reasons.push(format!("semantic_overlap={}", hint.semantic_bonus));
        }
        reasons.extend(hint.reasons.iter().cloned());
    }
    Some((score, normalize_reason_fragments(reasons)))
}

fn continuity_capsule_recency_score(updated_at: u64, now_secs: u64) -> u32 {
    let age = now_secs.saturating_sub(updated_at);
    if age <= 30 * 60 {
        6
    } else if age <= 6 * 60 * 60 {
        4
    } else if age <= 24 * 60 * 60 {
        2
    } else {
        0
    }
}

fn normalize_reason_fragments(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .filter_map(|value| {
            let normalized = truncate_content_to_max(value.trim(), 96).trim().to_string();
            (!normalized.is_empty()).then_some(normalized)
        })
        .take(6)
        .collect()
}

fn push_compact(out: &mut Vec<String>, value: &str) {
    let normalized = truncate_content_to_max(value.trim(), 120)
        .trim()
        .to_string();
    if normalized.is_empty() || out.iter().any(|existing| existing == &normalized) {
        return;
    }
    if out.len() < 4 {
        out.push(normalized);
    }
}

fn non_empty_list(values: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        push_compact(&mut out, value);
    }
    out
}

pub(super) fn first_topic<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    values
        .into_iter()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_owned()
}

fn first_non_empty(values: &[&str]) -> String {
    values
        .iter()
        .find_map(|value| {
            let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
            let trimmed = truncate_content_to_max(normalized.trim(), 180)
                .trim()
                .to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .unwrap_or_default()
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

#[cfg(test)]
mod tests;
