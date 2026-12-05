#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::platform::SkillStorage;
use crate::skills::{
    get_skill_content, runtime_skill_name_for_topic, write_skill, RuntimeSkillWrite,
    MAX_SKILL_CONTENT_LEN,
};
use crate::util::{
    collect_retrieval_terms, looks_like_raw_payload_text, normalize_retrieval_text,
    procedural_text_signal_count, trigram_overlap_score, truncate_content_to_max,
};
#[cfg(feature = "sqlite-index")]
use rusqlite::{params, Connection, OptionalExtension};
#[cfg(feature = "sqlite-index")]
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "sqlite-index")]
use std::hash::{Hash, Hasher};
#[cfg(feature = "sqlite-index")]
use std::path::PathBuf;

const RUNTIME_SKILL_MARKER: &str = "<!-- beetle:runtime-skill -->";
const MAX_RUNTIME_SKILL_HITS: usize = 4;
const MAX_RUNTIME_SKILL_CITATIONS: usize = 8;
const MIN_RUNTIME_SKILL_BLOCK_LEN: usize = 180;
const RUNTIME_SKILL_STALE_AFTER_SECS: u64 = 90 * 86_400;
const RUNTIME_SKILL_DUPLICATE_SIMILARITY: u32 = 16;
const MAX_RUNTIME_SKILL_GENOME_NODES: usize = 8;
const MAX_RUNTIME_SKILL_STRATEGY_DIFFS: usize = 8;
const MAX_RUNTIME_SKILL_DOCTRINE_RECORDS: usize = 6;
const MAX_RUNTIME_SKILL_GENOME_RECORDS: usize = 6;
#[cfg(feature = "sqlite-index")]
const RUNTIME_SKILL_INDEX_VERSION: u32 = 1;
#[cfg(feature = "sqlite-index")]
const RUNTIME_SKILL_INDEX_CANDIDATE_LIMIT: usize = 24;
#[cfg(feature = "sqlite-index")]
const REL_PATH_RUNTIME_SKILL_INDEX: &str = "memory/runtime_skill_index.sqlite3";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RuntimeSkillRecallBackend {
    #[default]
    Heuristic,
    #[cfg(feature = "sqlite-index")]
    SqliteFtsHybrid,
}

impl RuntimeSkillRecallBackend {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Heuristic => "runtime_skill_hybrid",
            #[cfg(feature = "sqlite-index")]
            Self::SqliteFtsHybrid => "runtime_skill_sqlite_fts_hybrid",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RuntimeSkillRecallResult {
    pub hits: Vec<RuntimeSkillHit>,
    pub backend: RuntimeSkillRecallBackend,
}

#[cfg(feature = "sqlite-index")]
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct RuntimeSkillIndexSignature {
    record_count: usize,
    latest_updated_at: u64,
    digest: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RuntimeSkillIndexHint {
    semantic_bonus: u32,
    reasons: Vec<String>,
}

const MAX_RUNTIME_SKILL_OPERATOR_RECORDS: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillStatus {
    #[default]
    Active,
    Stale,
    LowValue,
    Retired,
}

impl RuntimeSkillStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Stale => "stale",
            Self::LowValue => "low_value",
            Self::Retired => "retired",
        }
    }

    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "stale" => Self::Stale,
            "low_value" | "low-value" | "low value" => Self::LowValue,
            "retired" => Self::Retired,
            _ => Self::Active,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillOrigin {
    #[default]
    RuntimeLearned,
}

impl RuntimeSkillOrigin {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RuntimeLearned => "runtime_learned",
        }
    }

    fn parse(value: &str) -> Self {
        let _ = value;
        Self::RuntimeLearned
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillGenomeDisposition {
    #[default]
    Active,
    Superseded,
    Retired,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillGenomeNode {
    pub node_id: String,
    pub strategy_digest: String,
    pub recorded_at: u64,
    pub summary: String,
    pub disposition: RuntimeSkillGenomeDisposition,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillStrategyDiffKind {
    #[default]
    SummaryRevision,
    ProcedureRefinement,
    DoctrineRevision,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillStrategyDiff {
    pub recorded_at: u64,
    pub from_node_id: String,
    pub to_node_id: String,
    pub change_kind: RuntimeSkillStrategyDiffKind,
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillDoctrineClauseRecord {
    pub source_skill_name: String,
    pub topic: String,
    pub clause: String,
    pub validated_success_count: u32,
    pub revision_pending: bool,
    pub evidence_ref_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillDoctrineSnapshot {
    pub total_clauses: usize,
    pub stable_clauses: usize,
    pub revision_pending_clauses: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_clauses: Vec<RuntimeSkillDoctrineClauseRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillGenomeLineageRecord {
    pub skill_name: String,
    pub topic: String,
    pub title: String,
    pub status: RuntimeSkillStatus,
    pub lineage_depth: usize,
    pub diff_events: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_transition_at: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillGenomeSnapshot {
    pub total_lineages: usize,
    pub active_lineages: usize,
    pub retired_lineages: usize,
    pub total_diff_events: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_lineages: Vec<RuntimeSkillGenomeLineageRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeSkillGovernanceOutcome {
    pub merged: usize,
    pub pruned: usize,
    pub stale_marked: usize,
    pub low_value_marked: usize,
    pub retired_marked: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillReuseOutcome {
    #[default]
    Neutral,
    Succeeded,
    Mismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillWriteSource {
    ReplayHarness,
    Extraction,
    TaskLearning,
    ProgrammableReasoning,
}

impl RuntimeSkillWriteSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReplayHarness => "replay_harness",
            Self::Extraction => "extraction",
            Self::TaskLearning => "task_learning",
            Self::ProgrammableReasoning => "programmable_reasoning",
        }
    }

    pub const fn origin(self) -> RuntimeSkillOrigin {
        match self {
            Self::ReplayHarness
            | Self::Extraction
            | Self::TaskLearning
            | Self::ProgrammableReasoning => RuntimeSkillOrigin::RuntimeLearned,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillWriteAction {
    #[default]
    Accepted,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSkillWriteReason {
    ProceduralMemory,
    EmptyOrInvalid,
    RawPayloadOrLog,
    WeakProcedure,
}

impl RuntimeSkillWriteReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::ProceduralMemory => "procedural_memory",
            Self::EmptyOrInvalid => "empty_or_invalid",
            Self::RawPayloadOrLog => "raw_payload_or_log",
            Self::WeakProcedure => "weak_procedure",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillWriteItemReport {
    pub source: RuntimeSkillWriteSource,
    pub action: RuntimeSkillWriteAction,
    pub reason: RuntimeSkillWriteReason,
    pub topic: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeSkillWriteOutcome {
    pub source: RuntimeSkillWriteSource,
    pub submitted: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub changed: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reports: Vec<RuntimeSkillWriteItemReport>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeSkillStorageMutation {
    Upsert { name: String, content: Vec<u8> },
    Delete { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillWritePlan {
    pub outcome: RuntimeSkillWriteOutcome,
    pub mutations: Vec<RuntimeSkillStorageMutation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillRecord {
    pub name: String,
    pub origin: RuntimeSkillOrigin,
    pub title: String,
    pub topic: String,
    pub summary: String,
    pub procedure: String,
    pub citations: Vec<String>,
    pub source_chat_id: Option<String>,
    pub observed_at: u64,
    pub updated_at: u64,
    pub last_used_at: Option<u64>,
    pub use_count: u32,
    pub quality_score: u8,
    pub status: RuntimeSkillStatus,
    pub validated_success_count: u32,
    pub mismatch_count: u32,
    pub revision_count: u32,
    pub revision_pending: bool,
    pub last_outcome_at: Option<u64>,
    pub last_outcome_note: String,
    pub supersedes: Vec<String>,
    pub component_topics: Vec<String>,
    pub genome_lineage: Vec<RuntimeSkillGenomeNode>,
    pub strategy_diffs: Vec<RuntimeSkillStrategyDiff>,
    pub retired_at: Option<u64>,
    pub retirement_reason: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct RuntimeSkillOperatorRecord {
    pub name: String,
    pub title: String,
    pub topic: String,
    pub status: RuntimeSkillStatus,
    pub quality_score: u8,
    pub use_count: u32,
    pub validated_success_count: u32,
    pub mismatch_count: u32,
    pub revision_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome_at: Option<u64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_outcome_note: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct RuntimeSkillOperatorSummary {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub stale: usize,
    #[serde(default)]
    pub low_value: usize,
    #[serde(default)]
    pub retired: usize,
    #[serde(default)]
    pub validated: usize,
    #[serde(default)]
    pub revision_pending: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_records: Vec<RuntimeSkillOperatorRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeSkillRecallScoreBreakdown {
    pub lexical_score: u32,
    pub semantic_score: u32,
    pub exact_match_score: u32,
    pub recency_score: u32,
    pub confidence_score: u32,
    pub importance_score: u32,
    pub scope_affinity_score: u32,
    pub governance_score: u32,
    pub source_score: u32,
    pub total_score: u32,
    pub reason_fragments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSkillHit {
    pub record: RuntimeSkillRecord,
    pub score: u32,
    pub reasons: Vec<String>,
    pub score_breakdown: RuntimeSkillRecallScoreBreakdown,
}

#[derive(Clone, Debug)]
struct RuntimeSkillUpsertInput {
    name: String,
    origin: RuntimeSkillOrigin,
    title: String,
    topic: String,
    summary: String,
    procedure: String,
    citations: Vec<String>,
    source_chat_id: Option<String>,
    observed_at: u64,
    updated_at: u64,
}

pub fn is_runtime_skill_name(name: &str) -> bool {
    name.starts_with("runtime_skill__")
}

pub fn retrieve_runtime_skill_hits(
    storage: &dyn SkillStorage,
    query: &str,
    preferred_chat_id: Option<&str>,
    now_secs: u64,
    limit: usize,
) -> Vec<RuntimeSkillHit> {
    retrieve_runtime_skill_hits_with_backend(storage, query, preferred_chat_id, now_secs, limit)
        .hits
}

pub fn build_runtime_skill_operator_summary(
    storage: &dyn SkillStorage,
) -> RuntimeSkillOperatorSummary {
    let mut records = list_runtime_skill_records(storage);
    let mut summary = RuntimeSkillOperatorSummary {
        total: records.len(),
        ..RuntimeSkillOperatorSummary::default()
    };
    for record in &records {
        match record.status {
            RuntimeSkillStatus::Active => summary.active = summary.active.saturating_add(1),
            RuntimeSkillStatus::Stale => summary.stale = summary.stale.saturating_add(1),
            RuntimeSkillStatus::LowValue => {
                summary.low_value = summary.low_value.saturating_add(1);
            }
            RuntimeSkillStatus::Retired => {
                summary.retired = summary.retired.saturating_add(1);
            }
        }
        if record.validated_success_count > 0 {
            summary.validated = summary.validated.saturating_add(1);
        }
        if record.revision_pending {
            summary.revision_pending = summary.revision_pending.saturating_add(1);
        }
    }
    records.compact_sort_by(|a, b| {
        b.last_outcome_at
            .cmp(&a.last_outcome_at)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| {
                b.validated_success_count
                    .cmp(&a.validated_success_count)
                    .then_with(|| b.use_count.cmp(&a.use_count))
            })
            .then_with(|| a.name.cmp(&b.name))
    });
    summary.recent_records = records
        .into_iter()
        .take(MAX_RUNTIME_SKILL_OPERATOR_RECORDS)
        .map(|record| RuntimeSkillOperatorRecord {
            name: record.name,
            title: record.title,
            topic: record.topic,
            status: record.status,
            quality_score: record.quality_score,
            use_count: record.use_count,
            validated_success_count: record.validated_success_count,
            mismatch_count: record.mismatch_count,
            revision_pending: record.revision_pending,
            last_outcome_at: record.last_outcome_at,
            last_outcome_note: record.last_outcome_note,
            updated_at: record.updated_at,
        })
        .collect();
    summary
}

pub fn build_runtime_skill_doctrine_snapshot(
    storage: &dyn SkillStorage,
) -> RuntimeSkillDoctrineSnapshot {
    let mut clauses = list_runtime_skill_records(storage)
        .into_iter()
        .filter_map(runtime_skill_doctrine_clause_from_record)
        .collect::<Vec<_>>();
    clauses.compact_sort_by(|a, b| {
        b.validated_success_count
            .cmp(&a.validated_success_count)
            .then_with(|| a.revision_pending.cmp(&b.revision_pending))
            .then_with(|| b.evidence_ref_count.cmp(&a.evidence_ref_count))
            .then_with(|| a.source_skill_name.cmp(&b.source_skill_name))
    });
    let total_clauses = clauses.len();
    let stable_clauses = clauses
        .iter()
        .filter(|record| !record.revision_pending)
        .count();
    let revision_pending_clauses = clauses
        .iter()
        .filter(|record| record.revision_pending)
        .count();
    clauses.truncate(MAX_RUNTIME_SKILL_DOCTRINE_RECORDS);
    RuntimeSkillDoctrineSnapshot {
        total_clauses,
        stable_clauses,
        revision_pending_clauses,
        recent_clauses: clauses,
    }
}

pub fn build_runtime_skill_genome_snapshot(
    storage: &dyn SkillStorage,
) -> RuntimeSkillGenomeSnapshot {
    let mut records = list_runtime_skill_records(storage);
    let total_lineages = records.len();
    let active_lineages = records
        .iter()
        .filter(|record| record.status != RuntimeSkillStatus::Retired)
        .count();
    let retired_lineages = records
        .iter()
        .filter(|record| record.status == RuntimeSkillStatus::Retired)
        .count();
    let total_diff_events = records
        .iter()
        .map(|record| record.strategy_diffs.len())
        .sum();
    records.compact_sort_by(|a, b| {
        runtime_skill_last_transition_at(b)
            .cmp(&runtime_skill_last_transition_at(a))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.name.cmp(&b.name))
    });
    let recent_lineages = records
        .into_iter()
        .take(MAX_RUNTIME_SKILL_GENOME_RECORDS)
        .map(|record| {
            let active_node_id =
                active_runtime_skill_genome_node(&record).map(|node| node.node_id.clone());
            let last_transition_at = runtime_skill_last_transition_at(&record);
            let lineage_depth = runtime_skill_effective_lineage(&record).len();
            let diff_events = record.strategy_diffs.len();
            RuntimeSkillGenomeLineageRecord {
                active_node_id,
                last_transition_at,
                skill_name: record.name,
                topic: record.topic,
                title: record.title,
                status: record.status,
                lineage_depth,
                diff_events,
            }
        })
        .collect();
    RuntimeSkillGenomeSnapshot {
        total_lineages,
        active_lineages,
        retired_lineages,
        total_diff_events,
        recent_lineages,
    }
}

pub(crate) fn retrieve_runtime_skill_hits_with_backend(
    storage: &dyn SkillStorage,
    query: &str,
    preferred_chat_id: Option<&str>,
    now_secs: u64,
    limit: usize,
) -> RuntimeSkillRecallResult {
    let normalized_query = normalize_runtime_skill_text(query);
    if normalized_query.is_empty() || normalized_query.chars().count() < 2 {
        return RuntimeSkillRecallResult::default();
    }
    let terms = collect_runtime_skill_terms(&normalized_query);
    let records = list_runtime_skill_records(storage);
    let (index_hints, backend) =
        runtime_skill_index_hints(&records, &normalized_query, &terms, preferred_chat_id);
    let mut hits = records
        .into_iter()
        .filter_map(|record| {
            let index_hint = index_hints.get(record.name.as_str());
            score_runtime_skill_record(
                record,
                &normalized_query,
                &terms,
                index_hint,
                preferred_chat_id,
                now_secs,
            )
        })
        .collect::<Vec<_>>();
    hits.compact_sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| {
                b.score_breakdown
                    .semantic_score
                    .cmp(&a.score_breakdown.semantic_score)
            })
            .then_with(|| b.record.quality_score.cmp(&a.record.quality_score))
            .then_with(|| b.record.last_used_at.cmp(&a.record.last_used_at))
            .then_with(|| b.record.updated_at.cmp(&a.record.updated_at))
            .then_with(|| a.record.name.cmp(&b.record.name))
    });
    let mut selected = Vec::with_capacity(limit.min(MAX_RUNTIME_SKILL_HITS));
    let mut seen_topics = Vec::new();
    for hit in hits {
        if selected.len() >= limit.min(MAX_RUNTIME_SKILL_HITS) {
            break;
        }
        let key =
            normalize_runtime_skill_text(&format!("{} {}", hit.record.topic, hit.record.summary));
        if !key.is_empty()
            && seen_topics.iter().any(|existing: &String| {
                existing == &key || existing.contains(&key) || key.contains(existing)
            })
        {
            continue;
        }
        if !key.is_empty() {
            seen_topics.push(key);
        }
        selected.push(hit);
    }
    RuntimeSkillRecallResult {
        hits: selected,
        backend,
    }
}

pub fn build_runtime_skill_recall_block(
    storage: &dyn SkillStorage,
    query: &str,
    preferred_chat_id: Option<&str>,
    now_secs: u64,
    max_chars: usize,
) -> Option<String> {
    if max_chars < MIN_RUNTIME_SKILL_BLOCK_LEN {
        return None;
    }
    let mut hits = retrieve_runtime_skill_hits(storage, query, preferred_chat_id, now_secs, 3);
    if hits.is_empty() {
        hits = fallback_runtime_skill_hits(storage, preferred_chat_id, now_secs, 2);
    }
    if hits.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut appended = 0usize;
    if let Some(composition_line) = build_runtime_skill_composition_line(&hits, query, max_chars) {
        if out
            .len()
            .saturating_add(composition_line.len())
            .saturating_add(1)
            <= max_chars
        {
            out.push_str(&composition_line);
            out.push('\n');
        }
    }
    for hit in &hits {
        let line = format!(
            "I can draw on an earlier method, {}: {}",
            hit.record.title.trim(),
            hit.record.summary.trim()
        );
        let separator = usize::from(!out.is_empty());
        if out.len() + separator + line.len() > max_chars {
            break;
        }
        if separator != 0 {
            out.push('\n');
        }
        out.push_str(&line);
        appended = appended.saturating_add(1);
    }
    if appended == 0 {
        None
    } else {
        Some(out.trim_end().to_string())
    }
}

#[cfg(test)]
pub(crate) fn record_runtime_skill_outcomes(
    storage: &dyn SkillStorage,
    skill_names: &[String],
    outcome: RuntimeSkillReuseOutcome,
    now_secs: u64,
    outcome_note: &str,
) -> crate::error::Result<usize> {
    if matches!(outcome, RuntimeSkillReuseOutcome::Neutral) || skill_names.is_empty() {
        return Ok(0);
    }
    let mut changed = 0usize;
    for skill_name in skill_names {
        let Some(content) = get_skill_content(storage, skill_name) else {
            continue;
        };
        let Some(mut record) = parse_runtime_skill_record(skill_name, &content) else {
            continue;
        };
        let note = truncate_content_to_max(outcome_note.trim(), 160).into_owned();
        match outcome {
            RuntimeSkillReuseOutcome::Neutral => {}
            RuntimeSkillReuseOutcome::Succeeded => {
                record.validated_success_count = record.validated_success_count.saturating_add(1);
                record.revision_pending = false;
            }
            RuntimeSkillReuseOutcome::Mismatch => {
                record.mismatch_count = record.mismatch_count.saturating_add(1);
                record.revision_count = record.revision_count.saturating_add(1);
                record.revision_pending = true;
            }
        }
        record.last_outcome_at = Some(now_secs);
        record.last_outcome_note = note;
        record.updated_at = record.updated_at.max(now_secs);
        record.quality_score = compute_runtime_skill_quality(&record);
        write_runtime_skill_record(storage, &record)?;
        changed = changed.saturating_add(1);
    }
    if changed > 0 {
        super::capability_atoms::sync_capability_atoms_from_runtime_skills(storage, now_secs)?;
    }
    Ok(changed)
}

/// Classifies runtime skill write shapes without reading or mutating skill storage.
pub fn govern_runtime_skill_write_shapes(
    writes: &[RuntimeSkillWrite],
    source: RuntimeSkillWriteSource,
) -> RuntimeSkillWriteOutcome {
    let mut outcome = RuntimeSkillWriteOutcome {
        source,
        submitted: writes.len(),
        accepted: 0,
        rejected: 0,
        changed: 0,
        reports: Vec::new(),
    };
    for write in writes {
        match inspect_runtime_skill_write_shape(write, source) {
            Ok(()) => {
                outcome.accepted = outcome.accepted.saturating_add(1);
                outcome.reports.push(RuntimeSkillWriteItemReport {
                    source,
                    action: RuntimeSkillWriteAction::Accepted,
                    reason: RuntimeSkillWriteReason::ProceduralMemory,
                    topic: write.topic.trim().to_string(),
                    detail: format!("accepted runtime skill write shape via {}", source.label()),
                });
            }
            Err(report) => {
                outcome.rejected = outcome.rejected.saturating_add(1);
                outcome
                    .reports
                    .push(RuntimeSkillWriteItemReport { source, ..report });
            }
        }
    }
    outcome
}

pub(crate) fn write_governed_runtime_skills(
    storage: &dyn SkillStorage,
    writes: &[RuntimeSkillWrite],
    source: RuntimeSkillWriteSource,
) -> crate::error::Result<RuntimeSkillWriteOutcome> {
    let mut outcome = RuntimeSkillWriteOutcome {
        source,
        submitted: writes.len(),
        accepted: 0,
        rejected: 0,
        changed: 0,
        reports: Vec::new(),
    };
    for write in writes {
        let topic = write.topic.trim().to_string();
        let (reason, detail) = match inspect_runtime_skill_write_shape(write, source) {
            Ok(()) => {
                let changed = upsert_runtime_skill_inner(storage, write, source.origin(), false)?;
                outcome.accepted = outcome.accepted.saturating_add(1);
                outcome.changed = outcome.changed.saturating_add(usize::from(changed));
                outcome.reports.push(RuntimeSkillWriteItemReport {
                    source,
                    action: RuntimeSkillWriteAction::Accepted,
                    reason: RuntimeSkillWriteReason::ProceduralMemory,
                    topic,
                    detail: format!("accepted as runtime skill via {}", source.label()),
                });
                continue;
            }
            Err(report) => (report.reason, report.detail),
        };
        outcome.rejected = outcome.rejected.saturating_add(1);
        outcome.reports.push(RuntimeSkillWriteItemReport {
            source,
            action: RuntimeSkillWriteAction::Rejected,
            reason,
            topic,
            detail,
        });
    }
    if outcome.accepted > 0 {
        super::capability_atoms::sync_capability_atoms_from_runtime_skills(
            storage,
            crate::util::current_unix_secs(),
        )?;
    }
    Ok(outcome)
}

pub fn plan_governed_runtime_skills(
    storage: &dyn SkillStorage,
    writes: &[RuntimeSkillWrite],
    source: RuntimeSkillWriteSource,
) -> crate::error::Result<RuntimeSkillWritePlan> {
    let planning_storage = PlanningSkillStorage::new(storage);
    let outcome = write_governed_runtime_skills(&planning_storage, writes, source)?;
    Ok(RuntimeSkillWritePlan {
        outcome,
        mutations: planning_storage.into_mutations(),
    })
}

struct PlanningSkillStorage<'a> {
    base: &'a dyn SkillStorage,
    changes: std::sync::Mutex<BTreeMap<String, Option<Vec<u8>>>>,
}

impl<'a> PlanningSkillStorage<'a> {
    fn new(base: &'a dyn SkillStorage) -> Self {
        Self {
            base,
            changes: std::sync::Mutex::new(BTreeMap::new()),
        }
    }

    fn into_mutations(self) -> Vec<RuntimeSkillStorageMutation> {
        self.changes
            .into_inner()
            .unwrap_or_default()
            .into_iter()
            .map(|(name, value)| match value {
                Some(content) => RuntimeSkillStorageMutation::Upsert { name, content },
                None => RuntimeSkillStorageMutation::Delete { name },
            })
            .collect()
    }
}

impl SkillStorage for PlanningSkillStorage<'_> {
    fn list_names(&self) -> crate::error::Result<Vec<String>> {
        let mut names = self.base.list_names()?.into_iter().collect_btree_set();
        for (name, value) in self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
        {
            if value.is_some() {
                names.insert(name.clone());
            } else {
                names.remove(name);
            }
        }
        Ok(names.into_iter().collect())
    }

    fn read(&self, name: &str) -> crate::error::Result<Vec<u8>> {
        if let Some(value) = self
            .changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(name)
        {
            return Ok(value.clone().unwrap_or_default());
        }
        self.base.read(name)
    }

    fn write(&self, name: &str, content: &[u8]) -> crate::error::Result<()> {
        self.changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(name.to_string(), Some(content.to_vec()));
        Ok(())
    }

    fn remove(&self, name: &str) -> crate::error::Result<()> {
        self.changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(name.to_string(), None);
        Ok(())
    }
}

pub(crate) fn govern_runtime_skills(
    storage: &dyn SkillStorage,
    now_secs: u64,
) -> crate::error::Result<RuntimeSkillGovernanceOutcome> {
    let mut records = list_runtime_skill_records(storage);
    if records.is_empty() {
        return Ok(RuntimeSkillGovernanceOutcome::default());
    }
    let mut outcome = RuntimeSkillGovernanceOutcome::default();
    let mut changed_records = std::collections::HashMap::<String, RuntimeSkillRecord>::new();
    let mut removed_names = Vec::new();

    records.compact_sort_by(|a, b| a.name.cmp(&b.name));
    let mut consumed = vec![false; records.len()];
    for idx in 0..records.len() {
        if consumed[idx] {
            continue;
        }
        let mut group = vec![records[idx].clone()];
        consumed[idx] = true;
        for other_idx in (idx + 1)..records.len() {
            if consumed[other_idx] {
                continue;
            }
            if runtime_skill_similarity(&records[idx], &records[other_idx])
                < RUNTIME_SKILL_DUPLICATE_SIMILARITY
            {
                continue;
            }
            group.push(records[other_idx].clone());
            consumed[other_idx] = true;
        }
        let canonical = select_canonical_runtime_skill_index(&group);
        let merged = merge_runtime_skill_group(group, canonical);
        for superseded in &merged.supersedes {
            if superseded != &merged.name {
                removed_names.push(superseded.clone());
                outcome.merged = outcome.merged.saturating_add(1);
            }
        }
        let governed = apply_runtime_skill_status(merged, now_secs, &mut outcome);
        if should_prune_runtime_skill(&governed, now_secs) {
            removed_names.push(governed.name.clone());
            outcome.pruned = outcome.pruned.saturating_add(1);
            continue;
        }
        changed_records.insert(governed.name.clone(), governed);
    }

    for record in changed_records.values() {
        write_runtime_skill_record(storage, record)?;
    }
    removed_names.compact_sort();
    removed_names.dedup();
    for name in removed_names {
        let _ = storage.remove(&name);
    }
    super::capability_atoms::sync_capability_atoms_from_runtime_skills(storage, now_secs)?;
    Ok(outcome)
}

fn fallback_runtime_skill_hits(
    storage: &dyn SkillStorage,
    preferred_chat_id: Option<&str>,
    now_secs: u64,
    limit: usize,
) -> Vec<RuntimeSkillHit> {
    let mut hits = list_runtime_skill_records(storage)
        .into_iter()
        .filter_map(|record| {
            if should_prune_runtime_skill(&record, now_secs)
                || matches!(record.status, RuntimeSkillStatus::Retired)
            {
                return None;
            }
            let mut reasons = vec!["fallback procedural memory".to_string()];
            let scope_affinity_score = preferred_chat_id
                .filter(|chat_id| record.source_chat_id.as_deref() == Some(*chat_id))
                .map(|_| 4)
                .unwrap_or(0);
            if scope_affinity_score > 0 {
                reasons.push("same-chat provenance".to_string());
            }
            let recency_score = record
                .last_used_at
                .filter(|last_used_at| now_secs.saturating_sub(*last_used_at) <= 30 * 86_400)
                .map(|_| 4)
                .unwrap_or(0);
            if recency_score > 0 {
                reasons.push("recently reused".to_string());
            }
            if runtime_skill_is_stale(&record, now_secs) {
                reasons.push("stale".to_string());
            }
            if matches!(record.status, RuntimeSkillStatus::LowValue) {
                reasons.push("low-value".to_string());
            }
            if record.validated_success_count > 0 {
                reasons.push("validated reuse evidence".to_string());
            }
            if record.revision_pending {
                reasons.push("revision pending".to_string());
            }
            let confidence_score =
                (record.quality_score / 8) as u32 + runtime_skill_validated_bonus(&record);
            let importance_score = record.use_count.min(6).saturating_mul(2);
            let governance_score = runtime_skill_governance_score(
                &record,
                match record.status {
                    RuntimeSkillStatus::Active => 4,
                    RuntimeSkillStatus::Stale => 1,
                    RuntimeSkillStatus::LowValue | RuntimeSkillStatus::Retired => 0,
                },
            );
            let source_score = record.citations.len().min(3) as u32 * 2;
            let breakdown = RuntimeSkillRecallScoreBreakdown {
                lexical_score: 0,
                semantic_score: 0,
                exact_match_score: 0,
                recency_score,
                confidence_score,
                importance_score,
                scope_affinity_score,
                governance_score,
                source_score,
                total_score: recency_score
                    .saturating_add(confidence_score)
                    .saturating_add(importance_score)
                    .saturating_add(scope_affinity_score)
                    .saturating_add(governance_score)
                    .saturating_add(source_score),
                reason_fragments: reasons.clone(),
            };
            Some(RuntimeSkillHit {
                record,
                score: breakdown.total_score,
                reasons,
                score_breakdown: breakdown,
            })
        })
        .collect::<Vec<_>>();
    hits.compact_sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.record.quality_score.cmp(&a.record.quality_score))
            .then_with(|| b.record.updated_at.cmp(&a.record.updated_at))
            .then_with(|| a.record.name.cmp(&b.record.name))
    });
    hits.truncate(limit.min(MAX_RUNTIME_SKILL_HITS));
    hits
}

#[cfg(test)]
pub(crate) fn upsert_runtime_skill(
    storage: &dyn SkillStorage,
    write: &RuntimeSkillWrite,
) -> crate::error::Result<bool> {
    upsert_runtime_skill_inner(storage, write, RuntimeSkillOrigin::RuntimeLearned, true)
}

fn upsert_runtime_skill_inner(
    storage: &dyn SkillStorage,
    write: &RuntimeSkillWrite,
    origin: RuntimeSkillOrigin,
    sync_atoms: bool,
) -> crate::error::Result<bool> {
    let mut input = RuntimeSkillUpsertInput {
        name: if write.name.trim().is_empty() {
            runtime_skill_name_for_topic(&write.topic)
        } else {
            write.name.trim().to_string()
        },
        title: if write.title.trim().is_empty() {
            write.topic.trim().replace('_', " ")
        } else {
            write.title.trim().to_string()
        },
        origin,
        topic: write.topic.trim().to_string(),
        summary: write.summary.trim().to_string(),
        procedure: write.content.trim().to_string(),
        citations: normalize_citations(&write.citations),
        source_chat_id: write
            .source_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        observed_at: write.observed_at,
        updated_at: write.observed_at.max(crate::util::current_unix_secs()),
    };
    if input.summary.is_empty() {
        input.summary = build_runtime_skill_summary(&input.procedure);
    }
    let existing = get_skill_content(storage, &input.name)
        .and_then(|content| parse_runtime_skill_record(&input.name, &content));
    let all_records = list_runtime_skill_records(storage);
    let canonical_name = find_canonical_runtime_skill_name(&all_records, &input);
    let existing = canonical_name
        .as_deref()
        .and_then(|name| {
            get_skill_content(storage, name)
                .and_then(|content| parse_runtime_skill_record(name, &content))
        })
        .or(existing);
    if let Some(canonical_name) = canonical_name {
        input.name = canonical_name;
    }
    let record = merge_runtime_skill_record(existing.as_ref(), input);
    let rendered = render_runtime_skill_record(&record);
    let changed = get_skill_content(storage, &record.name)
        .map(|existing| existing.trim() != rendered.trim())
        .unwrap_or(true);
    if !changed {
        return Ok(false);
    }
    if rendered.len() > MAX_SKILL_CONTENT_LEN {
        return Err(crate::error::Error::config(
            "runtime_skill",
            format!(
                "content length {} exceeds {}",
                rendered.len(),
                MAX_SKILL_CONTENT_LEN
            ),
        ));
    }
    write_skill(storage, &record.name, &rendered)?;
    if sync_atoms {
        super::capability_atoms::sync_capability_atoms_from_runtime_skills(
            storage,
            crate::util::current_unix_secs(),
        )?;
    }
    Ok(true)
}

/// Retention decisions need every citation or an error if an owner cannot be read.
pub(crate) fn visit_runtime_skill_citations(
    storage: &dyn SkillStorage,
    visit: &mut dyn FnMut(&[String]),
) -> crate::Result<()> {
    for name in storage.list_names()? {
        if !is_runtime_skill_name(&name) {
            continue;
        }
        let bytes = storage.read(&name)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|e| crate::Error::config("skill_citations", e.to_string()))?;
        let record = parse_runtime_skill_record(&name, text).ok_or_else(|| {
            crate::Error::config_code("skill_citations", "invalid_runtime_skill_record")
        })?;
        visit(&record.citations);
    }
    Ok(())
}

pub fn list_runtime_skill_records(storage: &dyn SkillStorage) -> Vec<RuntimeSkillRecord> {
    let mut out = Vec::new();
    for name in crate::skills::list_skill_names(storage) {
        if !is_runtime_skill_name(&name) {
            continue;
        }
        let Some(content) = get_skill_content(storage, &name) else {
            continue;
        };
        let Some(record) = parse_runtime_skill_record(&name, &content) else {
            continue;
        };
        out.push(record);
    }
    out
}

fn runtime_skill_index_hints(
    records: &[RuntimeSkillRecord],
    normalized_query: &str,
    terms: &[String],
    preferred_chat_id: Option<&str>,
) -> (
    std::collections::HashMap<String, RuntimeSkillIndexHint>,
    RuntimeSkillRecallBackend,
) {
    #[cfg(feature = "sqlite-index")]
    {
        if records.is_empty() || normalized_query.is_empty() || terms.is_empty() {
            return (
                std::collections::HashMap::new(),
                RuntimeSkillRecallBackend::Heuristic,
            );
        }
        match runtime_skill_index_hints_sqlite(records, normalized_query, terms, preferred_chat_id)
        {
            Ok(hints) => (hints, RuntimeSkillRecallBackend::SqliteFtsHybrid),
            Err(error) => {
                log::debug!("[runtime_skill] sqlite recall fallback: {}", error);
                (
                    std::collections::HashMap::new(),
                    RuntimeSkillRecallBackend::Heuristic,
                )
            }
        }
    }
    #[cfg(not(feature = "sqlite-index"))]
    {
        let _ = (records, normalized_query, terms, preferred_chat_id);
        (
            std::collections::HashMap::new(),
            RuntimeSkillRecallBackend::Heuristic,
        )
    }
}

#[cfg(feature = "sqlite-index")]
fn runtime_skill_index_hints_sqlite(
    records: &[RuntimeSkillRecord],
    normalized_query: &str,
    terms: &[String],
    preferred_chat_id: Option<&str>,
) -> crate::error::Result<std::collections::HashMap<String, RuntimeSkillIndexHint>> {
    let signature = build_runtime_skill_index_signature(records);
    let Some(path) = runtime_skill_index_path(&signature)? else {
        return Err(crate::error::Error::config(
            "runtime_skill_index",
            "sqlite index state dir is not configured",
        ));
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| crate::error::Error::io("runtime_skill_index", e))?;
    }
    let mut conn = Connection::open(path)
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    ensure_runtime_skill_sqlite_schema(&conn)?;
    if runtime_skill_sqlite_needs_rebuild(&conn, &signature)? {
        runtime_skill_sqlite_rebuild(&mut conn, records, &signature)?;
    }
    query_runtime_skill_hints_sqlite(&conn, normalized_query, terms, preferred_chat_id)
}

#[cfg(feature = "sqlite-index")]
fn build_runtime_skill_index_signature(
    records: &[RuntimeSkillRecord],
) -> RuntimeSkillIndexSignature {
    let mut hasher = DefaultHasher::new();
    let mut latest_updated_at = 0u64;
    for record in records {
        record.name.hash(&mut hasher);
        record.title.hash(&mut hasher);
        record.topic.hash(&mut hasher);
        record.summary.hash(&mut hasher);
        record.procedure.hash(&mut hasher);
        record.citations.hash(&mut hasher);
        record.source_chat_id.hash(&mut hasher);
        record.origin.label().hash(&mut hasher);
        record.observed_at.hash(&mut hasher);
        record.updated_at.hash(&mut hasher);
        record.last_used_at.hash(&mut hasher);
        record.use_count.hash(&mut hasher);
        record.quality_score.hash(&mut hasher);
        record.status.label().hash(&mut hasher);
        record.supersedes.hash(&mut hasher);
        record.component_topics.hash(&mut hasher);
        latest_updated_at = latest_updated_at.max(record.updated_at.max(record.observed_at));
    }
    RuntimeSkillIndexSignature {
        record_count: records.len(),
        latest_updated_at,
        digest: hasher.finish(),
    }
}

#[cfg(feature = "sqlite-index")]
fn runtime_skill_index_path(
    _signature: &RuntimeSkillIndexSignature,
) -> crate::error::Result<Option<PathBuf>> {
    Ok(crate::platform::sqlite_index_state_dir()?
        .map(|root| root.join(REL_PATH_RUNTIME_SKILL_INDEX)))
}

#[cfg(feature = "sqlite-index")]
fn ensure_runtime_skill_sqlite_schema(conn: &Connection) -> crate::error::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS runtime_skill_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS runtime_skill_documents (
            name TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            topic TEXT NOT NULL,
            summary TEXT NOT NULL,
            procedure TEXT NOT NULL,
            citations TEXT NOT NULL,
            component_topics TEXT NOT NULL,
            source_chat_id TEXT,
            observed_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            last_used_at INTEGER,
            use_count INTEGER NOT NULL,
            quality_score INTEGER NOT NULL,
            status TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_runtime_skill_documents_chat
            ON runtime_skill_documents(source_chat_id);
        CREATE INDEX IF NOT EXISTS idx_runtime_skill_documents_updated
            ON runtime_skill_documents(updated_at);
        CREATE VIRTUAL TABLE IF NOT EXISTS runtime_skill_documents_fts USING fts5(
            name UNINDEXED,
            title,
            topic,
            summary,
            procedure,
            citations,
            component_topics,
            tokenize='unicode61 remove_diacritics 2'
        );",
    )
    .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))
}

#[cfg(feature = "sqlite-index")]
fn runtime_skill_sqlite_needs_rebuild(
    conn: &Connection,
    signature: &RuntimeSkillIndexSignature,
) -> crate::error::Result<bool> {
    let version = conn
        .query_row(
            "SELECT value FROM runtime_skill_meta WHERE key = 'version'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    if version.as_deref() != Some(&RUNTIME_SKILL_INDEX_VERSION.to_string()) {
        return Ok(true);
    }
    let stored_signature = conn
        .query_row(
            "SELECT value FROM runtime_skill_meta WHERE key = 'signature'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    let Some(stored_signature) = stored_signature else {
        return Ok(true);
    };
    let parsed =
        crate::compact_runtime::json::from_str::<RuntimeSkillIndexSignature>(&stored_signature)
            .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    Ok(parsed != *signature)
}

#[cfg(feature = "sqlite-index")]
fn runtime_skill_sqlite_rebuild(
    conn: &mut Connection,
    records: &[RuntimeSkillRecord],
    signature: &RuntimeSkillIndexSignature,
) -> crate::error::Result<()> {
    let tx = conn
        .transaction()
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    tx.execute("DELETE FROM runtime_skill_documents_fts", [])
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    tx.execute("DELETE FROM runtime_skill_documents", [])
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    for record in records {
        let citations = record.citations.join("\n");
        let component_topics = record.component_topics.join("\n");
        tx.execute(
            "INSERT INTO runtime_skill_documents (
                name, title, topic, summary, procedure, citations, component_topics,
                source_chat_id, observed_at, updated_at, last_used_at, use_count,
                quality_score, status
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                record.name,
                record.title,
                record.topic,
                record.summary,
                record.procedure,
                citations,
                component_topics,
                record.source_chat_id,
                record.observed_at as i64,
                record.updated_at as i64,
                record.last_used_at.map(|value| value as i64),
                record.use_count as i64,
                record.quality_score as i64,
                record.status.label(),
            ],
        )
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
        let rowid = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO runtime_skill_documents_fts(
                rowid, name, title, topic, summary, procedure, citations, component_topics
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                rowid,
                record.name,
                record.title,
                record.topic,
                record.summary,
                record.procedure,
                record.citations.join(" "),
                record.component_topics.join(" "),
            ],
        )
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    }
    tx.execute(
        "INSERT INTO runtime_skill_meta(key, value) VALUES('version', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![RUNTIME_SKILL_INDEX_VERSION.to_string()],
    )
    .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    tx.execute(
        "INSERT INTO runtime_skill_meta(key, value) VALUES('signature', ?1)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![crate::compact_runtime::json::to_string(signature)
            .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?],
    )
    .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    tx.commit()
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))
}

#[cfg(feature = "sqlite-index")]
fn query_runtime_skill_hints_sqlite(
    conn: &Connection,
    normalized_query: &str,
    terms: &[String],
    preferred_chat_id: Option<&str>,
) -> crate::error::Result<std::collections::HashMap<String, RuntimeSkillIndexHint>> {
    let Some(match_expr) = runtime_skill_match_expression(normalized_query, terms) else {
        return Ok(std::collections::HashMap::new());
    };
    let mut stmt = conn
        .prepare(
            "SELECT d.name, d.source_chat_id, bm25(
                    runtime_skill_documents_fts, 5.0, 6.0, 2.5, 1.2, 1.0, 2.0
             ) AS rank
             FROM runtime_skill_documents_fts
             JOIN runtime_skill_documents d ON d.rowid = runtime_skill_documents_fts.rowid
             WHERE runtime_skill_documents_fts MATCH ?1
             ORDER BY CASE
                    WHEN ?2 IS NOT NULL AND d.source_chat_id = ?2 THEN 0
                    ELSE 1
                 END ASC,
                 rank ASC,
                 d.updated_at DESC
             LIMIT ?3",
        )
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    let rows = stmt
        .query_map(
            params![
                match_expr,
                preferred_chat_id
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
                RUNTIME_SKILL_INDEX_CANDIDATE_LIMIT as i64,
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, f64>(2)?,
                ))
            },
        )
        .map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
    let mut hints = std::collections::HashMap::new();
    for (idx, row) in rows.enumerate() {
        let (name, source_chat_id, _rank) =
            row.map_err(|e| crate::error::Error::config("runtime_skill_index", e.to_string()))?;
        let semantic_bonus = match idx {
            0 => 18,
            1 => 14,
            2 => 11,
            3 => 9,
            4..=7 => 7,
            _ => 5,
        };
        let same_chat = preferred_chat_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            == source_chat_id.as_deref();
        let mut reasons = vec!["indexed recall hit".to_string()];
        if same_chat {
            reasons.push("indexed same-chat prior".to_string());
        }
        hints.insert(
            name,
            RuntimeSkillIndexHint {
                semantic_bonus: semantic_bonus + u32::from(same_chat) * 2,
                reasons,
            },
        );
    }
    Ok(hints)
}

#[cfg(feature = "sqlite-index")]
fn runtime_skill_match_expression(normalized_query: &str, terms: &[String]) -> Option<String> {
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

fn parse_runtime_skill_json_section<T>(
    sections: &std::collections::HashMap<String, String>,
    key: &str,
) -> Option<T>
where
    T: serde::de::DeserializeOwned,
{
    let raw = sections.get(key)?.trim();
    if raw.is_empty() {
        return None;
    }
    crate::compact_runtime::json::from_str(raw).ok()
}

fn runtime_skill_strategy_digest(summary: &str, procedure: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    normalize_runtime_skill_text(summary).hash(&mut hasher);
    normalize_runtime_skill_text(procedure).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn runtime_skill_summary_excerpt(summary: &str, procedure: &str) -> String {
    let summary = summary.trim();
    if !summary.is_empty() {
        return truncate_content_to_max(summary, 120).into_owned();
    }
    truncate_content_to_max(procedure.trim(), 120).into_owned()
}

fn runtime_skill_genome_node_id(skill_name: &str, digest: &str) -> String {
    format!(
        "{}@{}",
        skill_name.trim(),
        digest.chars().take(10).collect::<String>()
    )
}

fn build_runtime_skill_genome_node(
    skill_name: &str,
    summary: &str,
    procedure: &str,
    recorded_at: u64,
    disposition: RuntimeSkillGenomeDisposition,
) -> RuntimeSkillGenomeNode {
    let strategy_digest = runtime_skill_strategy_digest(summary, procedure);
    RuntimeSkillGenomeNode {
        node_id: runtime_skill_genome_node_id(skill_name, &strategy_digest),
        strategy_digest,
        recorded_at,
        summary: runtime_skill_summary_excerpt(summary, procedure),
        disposition,
    }
}

fn runtime_skill_effective_lineage(record: &RuntimeSkillRecord) -> Vec<RuntimeSkillGenomeNode> {
    if !record.genome_lineage.is_empty() {
        return record.genome_lineage.clone();
    }
    vec![build_runtime_skill_genome_node(
        &record.name,
        &record.summary,
        &record.procedure,
        record.updated_at.max(record.observed_at),
        match record.status {
            RuntimeSkillStatus::Retired => RuntimeSkillGenomeDisposition::Retired,
            _ => RuntimeSkillGenomeDisposition::Active,
        },
    )]
}

fn active_runtime_skill_genome_node(record: &RuntimeSkillRecord) -> Option<RuntimeSkillGenomeNode> {
    runtime_skill_effective_lineage(record)
        .into_iter()
        .rev()
        .find(|node| node.disposition == RuntimeSkillGenomeDisposition::Active)
}

pub(crate) fn runtime_skill_last_transition_at(record: &RuntimeSkillRecord) -> Option<u64> {
    let lineage_transition_at = runtime_skill_effective_lineage(record)
        .into_iter()
        .map(|node| node.recorded_at)
        .max()
        .unwrap_or(0);
    let transition_at = lineage_transition_at
        .max(record.retired_at.unwrap_or(0))
        .max(record.last_outcome_at.unwrap_or(0))
        .max(record.updated_at.max(record.observed_at));
    (transition_at > 0).then_some(transition_at)
}

pub(crate) fn runtime_skill_doctrine_event_at(record: &RuntimeSkillRecord) -> Option<u64> {
    let doctrine_diff_at = record
        .strategy_diffs
        .iter()
        .filter(|diff| {
            !matches!(
                diff.change_kind,
                RuntimeSkillStrategyDiffKind::ProcedureRefinement
            )
        })
        .map(|diff| diff.recorded_at)
        .max();
    record
        .last_outcome_at
        .map(|outcome_at| doctrine_diff_at.map_or(outcome_at, |diff_at| diff_at.max(outcome_at)))
        .or(doctrine_diff_at)
        .or(Some(record.observed_at).filter(|value| *value > 0))
        .or(Some(record.updated_at).filter(|value| *value > 0))
}

pub(crate) fn runtime_skill_genome_event_at(record: &RuntimeSkillRecord) -> Option<u64> {
    record
        .strategy_diffs
        .last()
        .map(|diff| diff.recorded_at)
        .or(record.retired_at)
        .or_else(|| {
            runtime_skill_effective_lineage(record)
                .into_iter()
                .map(|node| node.recorded_at)
                .max()
        })
        .or(Some(record.observed_at).filter(|value| *value > 0))
        .or(Some(record.updated_at).filter(|value| *value > 0))
}

fn runtime_skill_doctrine_clause_from_record(
    record: RuntimeSkillRecord,
) -> Option<RuntimeSkillDoctrineClauseRecord> {
    if matches!(record.status, RuntimeSkillStatus::Retired) {
        return None;
    }
    if record.summary.trim().is_empty() {
        return None;
    }
    if record.validated_success_count == 0 && record.use_count == 0 {
        return None;
    }
    Some(RuntimeSkillDoctrineClauseRecord {
        source_skill_name: record.name,
        topic: record.topic,
        clause: truncate_content_to_max(record.summary.trim(), 180).into_owned(),
        validated_success_count: record.validated_success_count,
        revision_pending: record.revision_pending,
        evidence_ref_count: record.citations.len(),
    })
}

fn build_runtime_skill_strategy_diff(
    previous: &RuntimeSkillRecord,
    next: &RuntimeSkillRecord,
    from_node_id: &str,
    to_node_id: &str,
    recorded_at: u64,
) -> RuntimeSkillStrategyDiff {
    let summary_changed = normalize_runtime_skill_text(&previous.summary)
        != normalize_runtime_skill_text(&next.summary);
    let procedure_changed = normalize_runtime_skill_text(&previous.procedure)
        != normalize_runtime_skill_text(&next.procedure);
    let change_kind = match (summary_changed, procedure_changed) {
        (true, true) => RuntimeSkillStrategyDiffKind::DoctrineRevision,
        (false, true) => RuntimeSkillStrategyDiffKind::ProcedureRefinement,
        _ => RuntimeSkillStrategyDiffKind::SummaryRevision,
    };
    let summary = match change_kind {
        RuntimeSkillStrategyDiffKind::DoctrineRevision => {
            "summary and procedure changed under the same canonical strategy".to_string()
        }
        RuntimeSkillStrategyDiffKind::ProcedureRefinement => {
            "procedure changed while the canonical doctrine stayed stable".to_string()
        }
        RuntimeSkillStrategyDiffKind::SummaryRevision => {
            "summary changed while the procedure stayed stable".to_string()
        }
    };
    RuntimeSkillStrategyDiff {
        recorded_at,
        from_node_id: from_node_id.to_string(),
        to_node_id: to_node_id.to_string(),
        change_kind,
        summary,
    }
}

fn parse_runtime_skill_record(name: &str, content: &str) -> Option<RuntimeSkillRecord> {
    if !content.trim_start().starts_with(RUNTIME_SKILL_MARKER) {
        return None;
    }
    let mut lines = content.lines();
    let marker = lines.next()?;
    if marker.trim() != RUNTIME_SKILL_MARKER {
        return None;
    }
    let title = lines
        .next()
        .map(str::trim)
        .and_then(|line| line.strip_prefix('#'))
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let mut meta = std::collections::HashMap::<String, String>::new();
    let mut section_lines = Vec::new();
    let mut seen_meta = false;
    for line in &mut lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if seen_meta {
                break;
            }
            continue;
        }
        if trimmed.starts_with("## ") {
            section_lines.push(line.to_string());
            break;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        seen_meta = true;
        meta.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    section_lines.extend(lines.map(str::to_string));
    let sections = collect_runtime_skill_sections(&section_lines.join("\n"));
    let topic = meta.get("topic")?.trim().to_string();
    let summary = sections
        .get("summary")
        .cloned()
        .unwrap_or_else(|| meta.get("summary").cloned().unwrap_or_default())
        .trim()
        .to_string();
    let procedure = sections
        .get("procedure")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    if topic.is_empty() || procedure.is_empty() {
        return None;
    }
    let citations = sections
        .get("provenance")
        .map(|value| {
            value
                .lines()
                .filter_map(|line| {
                    let trimmed = line.trim().trim_start_matches("- ").trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                })
                .take(MAX_RUNTIME_SKILL_CITATIONS)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let source_chat_id = meta
        .get("source chat")
        .or_else(|| meta.get("source_chat"))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let origin = meta
        .get("origin")
        .map(|value| RuntimeSkillOrigin::parse(value))
        .unwrap_or_default();
    let observed_at = meta
        .get("observed at")
        .or_else(|| meta.get("observed_at"))
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let updated_at = meta
        .get("updated at")
        .or_else(|| meta.get("updated_at"))
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(observed_at);
    let last_used_at = meta
        .get("last used at")
        .or_else(|| meta.get("last_used_at"))
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0);
    let retired_at = meta
        .get("retired at")
        .or_else(|| meta.get("retired_at"))
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0);
    let use_count = meta
        .get("use count")
        .or_else(|| meta.get("use_count"))
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0);
    let quality_score = meta
        .get("quality")
        .and_then(|value| value.parse::<u8>().ok())
        .unwrap_or_else(|| {
            compute_runtime_skill_quality(&RuntimeSkillRecord {
                name: name.to_string(),
                origin,
                title: title.clone(),
                topic: topic.clone(),
                summary: summary.clone(),
                procedure: procedure.clone(),
                citations: citations.clone(),
                source_chat_id: source_chat_id.clone(),
                observed_at,
                updated_at,
                last_used_at,
                use_count,
                quality_score: 0,
                status: RuntimeSkillStatus::Active,
                validated_success_count: meta
                    .get("validated success count")
                    .or_else(|| meta.get("validated_success_count"))
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(0),
                mismatch_count: meta
                    .get("mismatch count")
                    .or_else(|| meta.get("mismatch_count"))
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(0),
                revision_count: meta
                    .get("revision count")
                    .or_else(|| meta.get("revision_count"))
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(0),
                revision_pending: meta
                    .get("revision pending")
                    .or_else(|| meta.get("revision_pending"))
                    .map(|value| matches!(value.trim(), "true" | "1" | "yes"))
                    .unwrap_or(false),
                last_outcome_at: meta
                    .get("last outcome at")
                    .or_else(|| meta.get("last_outcome_at"))
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|value| *value > 0),
                last_outcome_note: meta
                    .get("last outcome note")
                    .or_else(|| meta.get("last_outcome_note"))
                    .cloned()
                    .unwrap_or_default(),
                supersedes: Vec::new(),
                component_topics: vec![topic.clone()],
                genome_lineage: parse_runtime_skill_json_section(&sections, "genome lineage")
                    .unwrap_or_default(),
                strategy_diffs: parse_runtime_skill_json_section(&sections, "strategy diff ledger")
                    .unwrap_or_default(),
                retired_at,
                retirement_reason: meta
                    .get("retirement reason")
                    .or_else(|| meta.get("retirement_reason"))
                    .cloned()
                    .unwrap_or_default(),
            })
        });
    let mut component_topics = meta
        .get("components")
        .or_else(|| meta.get("component_topics"))
        .map(|value| parse_list_field(value))
        .unwrap_or_default();
    if !component_topics.iter().any(|candidate| candidate == &topic) {
        component_topics.push(topic.clone());
    }
    component_topics.compact_sort();
    component_topics.dedup();
    Some(RuntimeSkillRecord {
        name: name.to_string(),
        origin,
        title,
        topic,
        summary,
        procedure,
        citations,
        source_chat_id,
        observed_at,
        updated_at,
        last_used_at,
        use_count,
        quality_score,
        status: meta
            .get("status")
            .map(|value| RuntimeSkillStatus::parse(value))
            .unwrap_or(RuntimeSkillStatus::Active),
        validated_success_count: meta
            .get("validated success count")
            .or_else(|| meta.get("validated_success_count"))
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(0),
        mismatch_count: meta
            .get("mismatch count")
            .or_else(|| meta.get("mismatch_count"))
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(0),
        revision_count: meta
            .get("revision count")
            .or_else(|| meta.get("revision_count"))
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(0),
        revision_pending: meta
            .get("revision pending")
            .or_else(|| meta.get("revision_pending"))
            .map(|value| matches!(value.trim(), "true" | "1" | "yes"))
            .unwrap_or(false),
        last_outcome_at: meta
            .get("last outcome at")
            .or_else(|| meta.get("last_outcome_at"))
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value > 0),
        last_outcome_note: meta
            .get("last outcome note")
            .or_else(|| meta.get("last_outcome_note"))
            .cloned()
            .unwrap_or_default(),
        supersedes: meta
            .get("supersedes")
            .map(|value| parse_list_field(value))
            .unwrap_or_default(),
        component_topics,
        genome_lineage: parse_runtime_skill_json_section(&sections, "genome lineage")
            .unwrap_or_default(),
        strategy_diffs: parse_runtime_skill_json_section(&sections, "strategy diff ledger")
            .unwrap_or_default(),
        retired_at,
        retirement_reason: meta
            .get("retirement reason")
            .or_else(|| meta.get("retirement_reason"))
            .cloned()
            .unwrap_or_default(),
    })
}

pub fn runtime_skill_owner_updated_at(name: &str, content: &[u8]) -> Option<u64> {
    let content = std::str::from_utf8(content).ok()?;
    let updated_at = parse_runtime_skill_record(name, content)?.updated_at;
    (updated_at > 0).then_some(updated_at)
}

#[cfg(test)]
mod tests;

mod scoring_and_format;
#[allow(unused_imports)]
use self::scoring_and_format::apply_runtime_skill_status;
#[allow(unused_imports)]
use self::scoring_and_format::build_runtime_skill_composition_line;
#[allow(unused_imports)]
use self::scoring_and_format::build_runtime_skill_summary;
#[allow(unused_imports)]
use self::scoring_and_format::collect_runtime_skill_sections;
#[allow(unused_imports)]
use self::scoring_and_format::collect_runtime_skill_terms;
#[allow(unused_imports)]
use self::scoring_and_format::compute_runtime_skill_quality;
#[allow(unused_imports)]
use self::scoring_and_format::find_canonical_runtime_skill_name;
#[allow(unused_imports)]
use self::scoring_and_format::inspect_runtime_skill_procedure_shape;
#[allow(unused_imports)]
use self::scoring_and_format::inspect_runtime_skill_write_shape;
#[allow(unused_imports)]
use self::scoring_and_format::merge_runtime_skill_group;
#[allow(unused_imports)]
use self::scoring_and_format::merge_runtime_skill_record;
#[allow(unused_imports)]
use self::scoring_and_format::normalize_citations;
#[allow(unused_imports)]
use self::scoring_and_format::normalize_runtime_skill_text;
#[allow(unused_imports)]
use self::scoring_and_format::normalized_runtime_skill_identity;
#[allow(unused_imports)]
use self::scoring_and_format::parse_list_field;
#[allow(unused_imports)]
use self::scoring_and_format::render_runtime_skill_record;
#[allow(unused_imports)]
use self::scoring_and_format::runtime_skill_governance_score;
#[allow(unused_imports)]
use self::scoring_and_format::runtime_skill_is_stale;
#[allow(unused_imports)]
use self::scoring_and_format::runtime_skill_rank;
#[allow(unused_imports)]
use self::scoring_and_format::runtime_skill_similarity;
#[allow(unused_imports)]
use self::scoring_and_format::runtime_skill_validated_bonus;
#[allow(unused_imports)]
use self::scoring_and_format::score_runtime_skill_record;
#[allow(unused_imports)]
use self::scoring_and_format::score_runtime_skill_record_breakdown;
#[allow(unused_imports)]
use self::scoring_and_format::select_canonical_runtime_skill_index;
#[allow(unused_imports)]
use self::scoring_and_format::should_prune_runtime_skill;
#[allow(unused_imports)]
pub use self::scoring_and_format::validate_runtime_skill_method_shape;
#[allow(unused_imports)]
use self::scoring_and_format::write_runtime_skill_record;
