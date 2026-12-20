//! 长期记忆提取调度与轻量状态。
//! Long-term memory extraction scheduling and lightweight state.
#![allow(clippy::too_many_arguments)]

use crate::bus::IngressKind;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::error::Error;
use crate::error::Result;
use crate::llm::{LlmClient, LlmHttpClient, Message, ToolChoicePolicy};
use crate::orchestrator::PressureLevel;
use crate::platform::SkillStorage;
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
use crate::skills::write_governed_runtime_skills;
use crate::skills::{
    plan_governed_runtime_skills, RuntimeSkillStorageMutation, RuntimeSkillWrite,
    RuntimeSkillWriteAction, RuntimeSkillWriteSource,
};
use crate::util::{scrub_credentials, truncate_content_to_max};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::{
    build_archive_evidence_block,
    llm_json::{parse_strict_llm_json_payload, LlmJsonPayload},
    memory_policy, plan_governed_shared_memory, render_long_term_memory_block,
    run_memory_governance_kernel, search_archive_records, ArchiveRecordSource, ArchiveSearchHit,
    ArchiveSearchQuery, LongTermExtractionPolicy, LongTermMemoryConfidence, LongTermMemoryDraft,
    LongTermMemoryEntry, LongTermMemoryFreshness, LongTermMemoryKind, LongTermMemoryProvenance,
    LongTermMemoryReadStore, LongTermMemorySlot, LongTermMemorySourceScope,
    LongTermMemorySourceType, LongTermMemoryStaleHint, MemoryEvidenceAuthority,
    MemoryGovernanceContext, MemoryGovernanceInput, MemoryProfile, MemorySemanticJudgmentSource,
    MemoryStore, MemorySubjectVisibilityPolicy, SessionMessage, SessionStore, SessionSummaryStore,
    SharedMemoryWriteAction, SharedMemoryWriteSource, TurnLedgerStore, MAX_LONG_TERM_MEMORY_ITEMS,
};
#[cfg(any(test, feature = "nonproduction-replay-harness"))]
use super::{write_governed_shared_memory, LongTermMemoryStore};

/// 长期记忆提取状态存储路径（相对状态根）。
pub const REL_PATH_LONG_TERM_EXTRACTION_STATES: &str = "memory/long_term_extraction_states.json";
pub const LONG_TERM_MEMORY_EXTRACTION_SYSTEM_PROMPT: &str = "You extract durable memory updates for a personal AI assistant. Return JSON only: an array of objects. Each object must contain plane plus topic. plane must be factual, skill, or ignore. Use factual for canonical shared facts: durable user profile facts, stable preferences, durable constraints, ongoing project/task state, and durable external facts. Use skill for procedural experience, operating routines, tool-use know-how, setup playbooks, or reusable workflows that should not pollute canonical factual memory. Use ignore when nothing durable should be written. For plane=factual, also provide op, kind, source_authority, and optionally content and keywords. For plane=factual upserts, emit 4 to 8 short retrieval anchor keywords (2 to 4 Chinese characters or short English terms, each <= 24 UTF-8 bytes) that bridge future queries without verbatim wording: prioritize hypernyms/scenarios (e.g., 过敏 -> 忌口, 饮食限制, 聚餐点菜), colloquial synonyms (e.g., 免费开源 -> 省钱, 低成本, 免费替代), and bilingual or technical equivalents (e.g., OOM -> 爆内存, 内存溢出; rustls -> 证书); avoid copying verbatim phrases already in content and avoid generic filler words (e.g., 生活, 问题, 喜欢). source_authority must be one of user_asserted, model_inferred, runtime_observation, world_observation, program_memory_canonical, archive_evidence, assistant_utterance, assistant_self_claim, external_content, private_garden_internal, or legacy_transcript. op must be upsert or delete. kind must be one of preference, profile, relationship, project, task, constraint, fact. Reuse an existing factual topic whenever the same durable slot is being updated or corrected. For plane=skill, provide content and optional skill_summary; content should be a compact reusable procedure, not a transcript. For plane=ignore, no extra fields are needed. Do not store greetings, one-off troubleshooting steps as factual memory, short acknowledgements, temporary moods, assistant-only claims, secrets, credentials, raw tool payloads, copied log fragments, or long external document excerpts. Factual upserts from assistant_utterance, assistant_self_claim, private_garden_internal, external_content, or legacy_transcript will be rejected by policy; route user-granted relationship or naming preferences as user_asserted, and label derived conclusions as model_inferred. Treat archive evidence sources as supporting records rather than canonical memory: they may justify a durable conclusion, but they are not themselves a fact slot. Prefer newer transcript evidence over older archive fragments when they disagree. When project/task context shifts, update the existing active factual slot instead of creating a parallel near-duplicate slot. Use the provided session summary, existing long-term memory, and archive evidence as grounding when deciding whether to upsert, delete, reroute to skill, or ignore. Keep only the highest-value durable changes, at most 4 items. If there is nothing durable to add, update, or delete, return [].";
/// 共享策略允许的 recent 消息窗口上限；实际运行值由 MemoryProfile 决定。
pub const LONG_TERM_MEMORY_EXTRACTION_RECENT_N: usize = 10;
/// 单次提取允许的动作数上限；实际运行值由 MemoryProfile 决定。
pub const LONG_TERM_MEMORY_EXTRACTION_BATCH: usize = 4;
const LONG_TERM_MEMORY_ARCHIVE_RECONCILE_LIMIT: usize = 4;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LongTermMemoryExtractionState {
    #[serde(default)]
    pub dirty_since_count: usize,
    #[serde(default)]
    pub dirty_turns: u8,
    #[serde(default)]
    pub last_requested_at_count: usize,
    #[serde(default)]
    pub last_processed_at_count: usize,
    #[serde(default)]
    pub pending: bool,
}

impl LongTermMemoryExtractionState {
    pub fn has_dirty_work(&self) -> bool {
        self.dirty_since_count > 0 && self.dirty_turns > 0
    }

    fn mark_dirty(&mut self, after_count: usize) {
        if self.dirty_since_count == 0 {
            self.dirty_since_count = after_count;
        }
        self.dirty_turns = self.dirty_turns.saturating_add(1);
    }
}

pub trait LongTermMemoryExtractionStateStore: Send + Sync {
    fn get(&self, chat_id: &str) -> Result<Option<LongTermMemoryExtractionState>>;
    fn set(&self, chat_id: &str, state: &LongTermMemoryExtractionState) -> Result<()>;
    fn clear(&self, chat_id: &str) -> Result<()>;
}

#[derive(Clone, Copy)]
pub struct LongTermMemoryExtractionTurnInput<'a> {
    pub ingress: IngressKind,
    pub channel: &'a str,
    pub user_content: &'a str,
    pub reply_content: &'a str,
    pub after_count: usize,
    pub pressure: PressureLevel,
    pub external_content_used: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermMemoryExtractionTurnDecision {
    pub next_state: LongTermMemoryExtractionState,
    pub should_enqueue: bool,
}

impl LongTermExtractionPolicy {
    fn is_eligible_turn(self, input: LongTermMemoryExtractionTurnInput<'_>) -> bool {
        if input.ingress != IngressKind::User || input.channel == "cron" {
            return false;
        }
        if input.pressure != PressureLevel::Normal {
            return false;
        }
        if input.external_content_used {
            return false;
        }
        !input.user_content.trim().is_empty() && !input.reply_content.trim().is_empty()
    }
}

pub fn evaluate_long_term_memory_extraction_turn(
    input: LongTermMemoryExtractionTurnInput<'_>,
    state: Option<&LongTermMemoryExtractionState>,
    profile: MemoryProfile,
) -> LongTermMemoryExtractionTurnDecision {
    let policy = memory_policy(profile).long_term_extraction;
    let mut next_state = state.cloned().unwrap_or_default();
    if !policy.is_eligible_turn(input) {
        return LongTermMemoryExtractionTurnDecision {
            next_state,
            should_enqueue: false,
        };
    }
    next_state.mark_dirty(input.after_count);
    let should_enqueue = !next_state.pending && next_state.has_dirty_work();
    LongTermMemoryExtractionTurnDecision {
        next_state,
        should_enqueue,
    }
}

pub fn mark_long_term_memory_extraction_requested(
    state: &LongTermMemoryExtractionState,
    after_count: usize,
) -> LongTermMemoryExtractionState {
    let mut next_state = state.clone();
    next_state.pending = true;
    next_state.last_requested_at_count = next_state.last_requested_at_count.max(after_count);
    next_state
}

pub fn mark_long_term_memory_extraction_processed(
    state: Option<&LongTermMemoryExtractionState>,
    after_count: usize,
) -> LongTermMemoryExtractionState {
    let mut next_state = state.cloned().unwrap_or_default();
    next_state.pending = false;
    next_state.dirty_since_count = 0;
    next_state.dirty_turns = 0;
    next_state.last_processed_at_count = next_state.last_processed_at_count.max(after_count);
    next_state
}

pub fn mark_long_term_memory_extraction_deferred(
    state: Option<&LongTermMemoryExtractionState>,
) -> LongTermMemoryExtractionState {
    let mut next_state = state.cloned().unwrap_or_default();
    next_state.pending = false;
    next_state
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParsedLongTermMemoryExtraction {
    pub upserts: Vec<LongTermMemoryDraft>,
    pub deletes: Vec<LongTermMemorySlot>,
    pub skill_writes: Vec<RuntimeSkillWrite>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct LongTermMemoryExtractionApplyReport {
    pub changed: usize,
    pub deleted_slots: Vec<LongTermMemorySlot>,
    pub deleted_entry_ids: Vec<String>,
    pub rejected_deletions: Vec<(String, super::LongTermMemoryEntryRejection)>,
    pub rejected_causal_upserts: Vec<super::SharedMemoryWriteReason>,
    pub accepted_upserts: Vec<LongTermMemoryDraft>,
    pub accepted_entries: Vec<LongTermMemoryEntry>,
    pub accepted_skill_writes: Vec<RuntimeSkillWrite>,
    pub planned_skill_mutations: Vec<RuntimeSkillStorageMutation>,
}

#[derive(Deserialize)]
struct LongTermMemoryExtractionItem {
    #[serde(default)]
    plane: Option<String>,
    #[serde(default = "default_long_term_memory_extraction_op")]
    op: String,
    #[serde(default)]
    kind: Option<LongTermMemoryKind>,
    topic: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    source_chat_id: Option<String>,
    #[serde(default)]
    source_type: Option<LongTermMemorySourceType>,
    #[serde(default)]
    source_scope: Option<LongTermMemorySourceScope>,
    #[serde(default)]
    confidence: Option<super::LongTermMemoryConfidence>,
    #[serde(default)]
    freshness: Option<LongTermMemoryFreshness>,
    #[serde(default)]
    stale_hint: Option<LongTermMemoryStaleHint>,
    #[serde(default)]
    skill_summary: String,
    #[serde(default)]
    source_authority: Option<MemoryEvidenceAuthority>,
}

enum ParsedLongTermMemoryAction {
    Upsert(LongTermMemoryDraft),
    Delete(LongTermMemorySlot),
    Skill(RuntimeSkillWrite),
}

fn default_long_term_memory_extraction_op() -> String {
    "upsert".to_string()
}

pub fn build_long_term_memory_extraction_input(
    store: &dyn LongTermMemoryReadStore,
    chat_id: &str,
    recent: &[SessionMessage],
    session_summary: Option<&str>,
    factual_governance_brief: Option<&str>,
    archive_evidence: Option<&str>,
    profile: MemoryProfile,
) -> String {
    let policy = memory_policy(profile).long_term_extraction;
    let include_thick_grounding = long_term_memory_extraction_uses_thick_grounding(profile);
    let transcript = build_long_term_memory_extraction_transcript(recent, policy);
    let existing_memory = store
        .recall(
            &transcript,
            Some(chat_id),
            policy.batch_size.min(LONG_TERM_MEMORY_EXTRACTION_BATCH),
        )
        .ok()
        .and_then(|entries| {
            build_extraction_existing_memory_grounding(&entries, policy.existing_memory_max_len)
        });

    let mut input = String::with_capacity(2300);
    if let Some(summary) = session_summary
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        input.push_str("## Session summary\n");
        input.push_str(summary);
        input.push_str("\n\n");
    }

    if let Some(memory) = existing_memory {
        input.push_str(&memory);
        input.push_str("\n\n");
    }

    let factual_governance_brief = if include_thick_grounding {
        factual_governance_brief
    } else {
        None
    };
    if let Some(factual_governance_brief) = factual_governance_brief
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        input.push_str(factual_governance_brief);
        input.push_str("\n\n");
    }

    let archive_evidence = if include_thick_grounding {
        archive_evidence
    } else {
        None
    };
    if let Some(archive_evidence) = archive_evidence
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        input.push_str(archive_evidence);
        input.push_str("\n\n");
    }

    input.push_str("## Recent conversation\n");
    input.push_str(transcript.trim());
    input
}

fn long_term_memory_extraction_uses_thick_grounding(profile: MemoryProfile) -> bool {
    matches!(profile, MemoryProfile::Standard)
}

fn build_extraction_existing_memory_grounding(
    entries: &[LongTermMemoryEntry],
    max_len: usize,
) -> Option<String> {
    let mut out = String::new();
    out.push_str("## Existing memory slots\n");
    for entry in entries {
        let mut meta = vec![
            entry.source_type.label().to_string(),
            entry.confidence.label().to_string(),
            entry.source_scope.label().to_string(),
        ];
        if !matches!(entry.freshness, LongTermMemoryFreshness::Stable) {
            meta.push(entry.freshness.label().to_string());
        }
        if let Some(label) = entry.stale_hint.label() {
            meta.push(label.to_string());
        }
        if entry.evidence_count > 0 || !entry.supporting_citations.is_empty() {
            meta.push(format!(
                "evidence={}",
                entry
                    .evidence_count
                    .max(entry.supporting_citations.len() as u32)
            ));
        }
        if let Some(citation) = entry.supporting_citations.first() {
            let suffix = entry.supporting_citations.len().saturating_sub(1);
            if suffix > 0 {
                meta.push(format!("cite={} +{}", citation, suffix));
            } else {
                meta.push(format!("cite={}", citation));
            }
        }
        let line = format!(
            "- {}.{} => {} ({})",
            entry.kind.label(),
            entry.topic,
            entry.content,
            meta.join("; ")
        );
        if out.len().saturating_add(line.len()).saturating_add(1) > max_len {
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    if out.trim() == "## Existing memory slots" {
        render_long_term_memory_block(entries, max_len)
    } else {
        Some(out.trim_end().to_string())
    }
}

pub fn parse_long_term_memory_extraction_response(
    raw: &str,
    chat_id: &str,
    subject_visibility: &MemorySubjectVisibilityPolicy,
) -> ParsedLongTermMemoryExtraction {
    if subject_visibility.validate_canonical().is_err() {
        return ParsedLongTermMemoryExtraction::default();
    }
    let trimmed = raw.trim();
    let json_slice = if trimmed.starts_with('[') {
        trimmed
    } else {
        match (trimmed.find('['), trimmed.rfind(']')) {
            (Some(start), Some(end)) if start < end => &trimmed[start..=end],
            _ => return ParsedLongTermMemoryExtraction::default(),
        }
    };
    let parsed = crate::compact_runtime::json::from_str::<Vec<serde_json::Value>>(json_slice)
        .unwrap_or_default();
    let mut actions = Vec::with_capacity(parsed.len().min(LONG_TERM_MEMORY_EXTRACTION_BATCH));
    let mut slot_indexes =
        HashMap::with_capacity(parsed.len().min(LONG_TERM_MEMORY_EXTRACTION_BATCH));
    for item in parsed {
        let Ok(mut parsed_item) =
            crate::compact_runtime::json::from_value::<LongTermMemoryExtractionItem>(item)
        else {
            continue;
        };
        let plane = parsed_item
            .plane
            .as_deref()
            .map(str::trim)
            .map(|value| value.to_ascii_lowercase());
        if matches!(plane.as_deref(), Some("ignore")) {
            continue;
        }
        let action = match parsed_item.op.trim().to_ascii_lowercase().as_str() {
            _ if matches!(plane.as_deref(), Some("skill")) => {
                ParsedLongTermMemoryAction::Skill(RuntimeSkillWrite {
                    name: crate::skills::runtime_skill_name_for_topic(&parsed_item.topic),
                    topic: parsed_item.topic.clone(),
                    title: parsed_item.topic.replace('_', " "),
                    summary: truncate_content_to_max(
                        if parsed_item.skill_summary.trim().is_empty() {
                            parsed_item.content.trim()
                        } else {
                            parsed_item.skill_summary.trim()
                        },
                        160,
                    )
                    .into_owned(),
                    content: parsed_item.content,
                    citations: Vec::new(),
                    source_chat_id: parsed_item
                        .source_chat_id
                        .or_else(|| Some(chat_id.to_string())),
                    observed_at: 0,
                })
            }
            "delete" => {
                let Some(kind) = parsed_item.kind else {
                    continue;
                };
                ParsedLongTermMemoryAction::Delete(LongTermMemorySlot {
                    scope: subject_visibility.private_scope().cloned().map(Box::new),
                    kind,
                    topic: parsed_item.topic,
                })
            }
            "upsert" => {
                let Some(kind) = parsed_item.kind else {
                    continue;
                };
                if !factual_source_authority_allows_upsert(parsed_item.source_authority) {
                    continue;
                }
                let source_authority = parsed_item
                    .source_authority
                    .expect("validated factual source authority");
                if parsed_item.source_chat_id.is_none() {
                    parsed_item.source_chat_id = Some(chat_id.to_string());
                }
                ParsedLongTermMemoryAction::Upsert(LongTermMemoryDraft {
                    kind,
                    topic: parsed_item.topic,
                    content: parsed_item.content,
                    keywords: parsed_item.keywords,
                    privacy: super::MemoryPrivacyClass::SharedWithSubject,
                    source_chat_id: parsed_item.source_chat_id,
                    source_type: parsed_item
                        .source_type
                        .or(Some(LongTermMemorySourceType::Conversation)),
                    source_scope: parsed_item.source_scope,
                    subject_visibility: subject_visibility.clone(),
                    provenance: LongTermMemoryProvenance {
                        source_authority,
                        semantic_judgment_source: Some(MemorySemanticJudgmentSource::LlmGovernance),
                    },
                    confidence: parsed_item.confidence,
                    freshness: parsed_item.freshness,
                    stale_hint: parsed_item.stale_hint,
                    supporting_citations: Vec::new(),
                    canonical_entities: Vec::new(),
                    evidence_count: None,
                    observed_at: None,
                    source_revision: None,
                    governed_evidence_refs: Vec::new(),
                })
            }
            _ => continue,
        };
        let slot_id = match &action {
            ParsedLongTermMemoryAction::Upsert(draft) => draft.stable_id(),
            ParsedLongTermMemoryAction::Delete(slot) => slot.stable_id(),
            ParsedLongTermMemoryAction::Skill(write) => Some(format!("skill:{}", write.name)),
        };
        let Some(slot_id) = slot_id else {
            continue;
        };
        if let Some(existing_idx) = slot_indexes.get(&slot_id).copied() {
            actions[existing_idx] = action;
        } else {
            slot_indexes.insert(slot_id, actions.len());
            actions.push(action);
        }
        if actions.len() >= LONG_TERM_MEMORY_EXTRACTION_BATCH {
            break;
        }
    }
    let mut upserts = Vec::with_capacity(actions.len());
    let mut deletes = Vec::with_capacity(actions.len());
    let mut skill_writes = Vec::with_capacity(actions.len());
    for action in actions {
        match action {
            ParsedLongTermMemoryAction::Upsert(draft) => upserts.push(draft),
            ParsedLongTermMemoryAction::Delete(slot) => deletes.push(slot),
            ParsedLongTermMemoryAction::Skill(write) => skill_writes.push(write),
        }
    }
    ParsedLongTermMemoryExtraction {
        upserts,
        deletes,
        skill_writes,
    }
}

pub fn parse_long_term_memory_extraction_response_strict(
    raw: &str,
    chat_id: &str,
    subject_visibility: &MemorySubjectVisibilityPolicy,
) -> Result<ParsedLongTermMemoryExtraction> {
    subject_visibility.validate_canonical()?;
    let values = match parse_strict_llm_json_payload(raw) {
        LlmJsonPayload::Value(serde_json::Value::Array(values)) => values,
        LlmJsonPayload::Absent | LlmJsonPayload::Null | LlmJsonPayload::Value(_) => {
            return Err(Error::malformed_model_output(
                "long_term_memory_extraction_output",
                "expected_json_array",
            ));
        }
    };
    if values.len() > LONG_TERM_MEMORY_EXTRACTION_BATCH {
        return Err(Error::malformed_model_output(
            "long_term_memory_extraction_output",
            "batch_limit_exceeded",
        ));
    }
    const ALLOWED_KEYS: &[&str] = &[
        "plane",
        "op",
        "kind",
        "topic",
        "content",
        "keywords",
        "source_chat_id",
        "source_type",
        "source_scope",
        "confidence",
        "freshness",
        "stale_hint",
        "skill_summary",
        "source_authority",
    ];
    for value in &values {
        let object = value.as_object().ok_or_else(|| {
            Error::malformed_model_output("long_term_memory_extraction_output", "item_not_object")
        })?;
        if object
            .keys()
            .any(|key| !ALLOWED_KEYS.contains(&key.as_str()))
        {
            return Err(Error::malformed_model_output(
                "long_term_memory_extraction_output",
                "unknown_field",
            ));
        }
        let item =
            crate::compact_runtime::json::from_value::<LongTermMemoryExtractionItem>(value.clone())
                .map_err(|_| {
                    Error::malformed_model_output(
                        "long_term_memory_extraction_output",
                        "invalid_item_schema",
                    )
                })?;
        if item.topic.trim().is_empty() {
            return Err(Error::malformed_model_output(
                "long_term_memory_extraction_output",
                "empty_topic",
            ));
        }
        match item.plane.as_deref().map(str::trim) {
            Some("factual") => {
                if !object.contains_key("op")
                    || !matches!(item.op.trim(), "upsert" | "delete")
                    || item.kind.is_none()
                    || item.source_authority.is_none()
                    || (item.op.trim() == "upsert" && item.content.trim().is_empty())
                    || (item.op.trim() == "upsert"
                        && !factual_source_authority_allows_upsert(item.source_authority))
                {
                    return Err(Error::malformed_model_output(
                        "long_term_memory_extraction_output",
                        "incomplete_factual_item",
                    ));
                }
            }
            Some("skill") if !item.content.trim().is_empty() => {}
            Some("ignore") => {}
            _ => {
                return Err(Error::malformed_model_output(
                    "long_term_memory_extraction_output",
                    "unsupported_plane",
                ));
            }
        }
    }
    let normalized = crate::compact_runtime::json::to_string(&values).map_err(|_| {
        Error::malformed_model_output("long_term_memory_extraction_output", "normalization_failed")
    })?;
    Ok(parse_long_term_memory_extraction_response(
        &normalized,
        chat_id,
        subject_visibility,
    ))
}

fn factual_source_authority_allows_upsert(authority: Option<MemoryEvidenceAuthority>) -> bool {
    matches!(
        authority,
        Some(
            MemoryEvidenceAuthority::UserAsserted
                | MemoryEvidenceAuthority::ModelInferred
                | MemoryEvidenceAuthority::RuntimeObservation
                | MemoryEvidenceAuthority::WorldObservation
                | MemoryEvidenceAuthority::ProgramMemoryCanonical
                | MemoryEvidenceAuthority::ArchiveEvidence
        )
    )
}

fn build_draft_archive_reconcile_query(
    draft: &LongTermMemoryDraft,
    recent: &[SessionMessage],
    session_summary: Option<&str>,
) -> String {
    let mut parts = Vec::with_capacity(4);
    parts.push(format!("{} {}", draft.topic, draft.content));
    if !draft.keywords.is_empty() {
        parts.push(draft.keywords.join(" "));
    }
    if let Some(summary) = session_summary
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        parts.push(truncate_content_to_max(summary, 160).to_string());
    }
    if let Some(user_message) = recent
        .iter()
        .rev()
        .find(|message| message.role.eq_ignore_ascii_case("user"))
        .map(|message| message.content.trim())
        .filter(|value| !value.is_empty())
    {
        parts.push(truncate_content_to_max(user_message, 160).to_string());
    }
    parts.join("\n")
}

fn archive_hit_affinity_score(draft: &LongTermMemoryDraft, hit: &ArchiveSearchHit) -> u32 {
    let mut score = 0u32;
    let draft_terms = collect_affinity_terms(draft);
    let hit_text = normalize_match_text(&format!(
        "{} {} {} {}",
        hit.title,
        hit.excerpt,
        hit.citation,
        hit.cues.join(" ")
    ));
    let draft_topic = normalize_match_text(&draft.topic);
    let draft_content = normalize_match_text(&draft.content);
    if !draft_topic.is_empty() && hit_text.contains(&draft_topic) {
        score = score.saturating_add(6);
    }
    if !draft_content.is_empty()
        && (hit_text.contains(&draft_content)
            || long_text_contains(&draft_content, &hit_text)
            || long_text_contains(&hit_text, &draft_content))
    {
        score = score.saturating_add(8);
    }
    let overlap = draft_terms
        .iter()
        .filter(|term| hit_text.contains(term.as_str()))
        .count()
        .min(4) as u32;
    score
        .saturating_add(overlap.saturating_mul(2))
        .saturating_add(hit.score / 10)
}

fn select_archive_reconcile_hits(
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    draft: &LongTermMemoryDraft,
    recent: &[SessionMessage],
    session_summary: Option<&str>,
    chat_id: &str,
) -> Vec<ArchiveSearchHit> {
    let query = build_draft_archive_reconcile_query(draft, recent, session_summary);
    if query.trim().is_empty() {
        return Vec::new();
    }
    let mut hits = search_archive_records(
        session_store,
        memory_store,
        turn_ledger_store,
        ArchiveSearchQuery {
            query: &query,
            preferred_chat_id: Some(chat_id),
            chat_id_filter: None,
            sources: &[
                ArchiveRecordSource::Transcript,
                ArchiveRecordSource::DailyNote,
                ArchiveRecordSource::TurnLog,
            ],
            limit: LONG_TERM_MEMORY_ARCHIVE_RECONCILE_LIMIT,
        },
    )
    .unwrap_or_default()
    .into_iter()
    .filter_map(|hit| {
        let affinity = archive_hit_affinity_score(draft, &hit);
        (affinity >= 6).then_some((hit, affinity))
    })
    .collect::<Vec<_>>();
    hits.compact_sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.0.score.cmp(&a.0.score))
            .then_with(|| b.0.observed_at.cmp(&a.0.observed_at))
    });
    hits.into_iter()
        .map(|(hit, _)| hit)
        .take(LONG_TERM_MEMORY_ARCHIVE_RECONCILE_LIMIT)
        .collect()
}

fn enrich_drafts_with_archive_evidence(
    drafts: &mut [LongTermMemoryDraft],
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    chat_id: &str,
    recent: &[SessionMessage],
    session_summary: Option<&str>,
    _now_secs: u64,
) {
    for draft in drafts {
        let hits = select_archive_reconcile_hits(
            session_store,
            memory_store,
            turn_ledger_store,
            draft,
            recent,
            session_summary,
            chat_id,
        );
        if hits.is_empty() {
            continue;
        }
        let support_count = hits
            .iter()
            .filter(|hit| archive_hit_supports_draft(draft, hit))
            .count();
        let conflict_count = hits
            .iter()
            .filter(|hit| archive_hit_conflicts_draft(draft, hit))
            .count();
        let mut citations = Vec::with_capacity(hits.len());
        for hit in hits {
            if citations.iter().any(|existing| existing == &hit.citation) {
                continue;
            }
            citations.push(hit.citation);
        }
        if citations.is_empty() {
            continue;
        }
        draft.supporting_citations = citations;
        draft.evidence_count = Some(draft.supporting_citations.len() as u32);
        if support_count >= 3 {
            elevate_draft_confidence(draft, LongTermMemoryConfidence::High);
        } else if support_count >= 1 {
            elevate_draft_confidence(draft, LongTermMemoryConfidence::Medium);
        }
        if conflict_count > support_count && conflict_count > 0 {
            lower_draft_confidence(draft, LongTermMemoryConfidence::Low);
            draft
                .stale_hint
                .get_or_insert(LongTermMemoryStaleHint::ReviewBeforeUse);
        }
        if draft.freshness.is_none() {
            draft.freshness = Some(match draft.kind {
                LongTermMemoryKind::Project | LongTermMemoryKind::Task => {
                    LongTermMemoryFreshness::Dynamic
                }
                _ => LongTermMemoryFreshness::Stable,
            });
        }
    }
}

fn archive_hit_supports_draft(draft: &LongTermMemoryDraft, hit: &ArchiveSearchHit) -> bool {
    archive_hit_affinity_score(draft, hit) >= 10
}

fn archive_hit_conflicts_draft(draft: &LongTermMemoryDraft, hit: &ArchiveSearchHit) -> bool {
    let draft_topic = normalize_match_text(&draft.topic);
    let draft_terms = collect_affinity_terms(draft);
    let hit_text = normalize_match_text(&format!(
        "{} {} {}",
        hit.title,
        hit.excerpt,
        hit.cues.join(" ")
    ));
    let topic_overlap = !draft_topic.is_empty() && hit_text.contains(&draft_topic);
    let term_overlap = draft_terms
        .iter()
        .filter(|term| hit_text.contains(term.as_str()))
        .count();
    topic_overlap && term_overlap <= 1 && archive_hit_affinity_score(draft, hit) < 10
}

fn elevate_draft_confidence(draft: &mut LongTermMemoryDraft, target: LongTermMemoryConfidence) {
    let next = match (
        draft.confidence.unwrap_or(LongTermMemoryConfidence::Low),
        target,
    ) {
        (LongTermMemoryConfidence::High, _) | (_, LongTermMemoryConfidence::Low) => {
            draft.confidence.unwrap_or(target)
        }
        (LongTermMemoryConfidence::Medium, LongTermMemoryConfidence::High) => {
            LongTermMemoryConfidence::High
        }
        (LongTermMemoryConfidence::Low, desired) => desired,
        (existing, _) => existing,
    };
    draft.confidence = Some(next);
}

fn lower_draft_confidence(draft: &mut LongTermMemoryDraft, target: LongTermMemoryConfidence) {
    let next = match (
        draft.confidence.unwrap_or(LongTermMemoryConfidence::Medium),
        target,
    ) {
        (_, LongTermMemoryConfidence::High) => LongTermMemoryConfidence::High,
        (LongTermMemoryConfidence::Low, _) => LongTermMemoryConfidence::Low,
        (LongTermMemoryConfidence::Medium, LongTermMemoryConfidence::Low)
        | (LongTermMemoryConfidence::High, LongTermMemoryConfidence::Low) => {
            LongTermMemoryConfidence::Low
        }
        (existing, _) => existing,
    };
    draft.confidence = Some(next);
}

#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(crate) fn apply_long_term_memory_extraction(
    store: &dyn LongTermMemoryStore,
    skill_storage: &dyn SkillStorage,
    extraction: &ParsedLongTermMemoryExtraction,
    now_secs: u64,
) -> Result<usize> {
    Ok(
        apply_long_term_memory_extraction_with_report(store, skill_storage, extraction, now_secs)?
            .changed,
    )
}

#[cfg(any(test, feature = "nonproduction-replay-harness"))]
pub(crate) fn apply_long_term_memory_extraction_with_report(
    store: &dyn LongTermMemoryStore,
    skill_storage: &dyn SkillStorage,
    extraction: &ParsedLongTermMemoryExtraction,
    now_secs: u64,
) -> Result<LongTermMemoryExtractionApplyReport> {
    let mut changed = 0usize;
    let mut deleted_slots = Vec::new();
    for slot in &extraction.deletes {
        if store.delete_slot(slot)? {
            changed += 1;
            deleted_slots.push(slot.clone());
        }
    }
    let mut accepted_upserts = Vec::new();
    if !extraction.upserts.is_empty() {
        let outcome = write_governed_shared_memory(
            store,
            &extraction.upserts,
            now_secs,
            SharedMemoryWriteSource::Extraction,
        )?;
        changed += outcome.changed;
        let accepted = outcome
            .reports
            .iter()
            .filter(|report| report.action == SharedMemoryWriteAction::Accepted)
            .map(|report| (report.kind.clone(), report.topic.clone()))
            .collect::<HashSet<_>>();
        accepted_upserts.extend(
            extraction
                .upserts
                .iter()
                .filter_map(LongTermMemoryDraft::normalized)
                .filter(|draft| accepted.contains(&(draft.kind.clone(), draft.topic.clone()))),
        );
    }
    for slot in accepted_upsert_superseded_slots(
        &store.list(MAX_LONG_TERM_MEMORY_ITEMS)?,
        &accepted_upserts,
    ) {
        if store.delete_slot(&slot)? {
            changed += 1;
            deleted_slots.push(slot);
        }
    }
    let mut accepted_skill_writes = Vec::new();
    if !extraction.skill_writes.is_empty() {
        let outcome = write_governed_runtime_skills(
            skill_storage,
            &extraction.skill_writes,
            RuntimeSkillWriteSource::Extraction,
        )?;
        changed += outcome.changed;
        let accepted_topics = outcome
            .reports
            .iter()
            .filter(|report| report.action == RuntimeSkillWriteAction::Accepted)
            .map(|report| report.topic.trim().to_string())
            .collect::<HashSet<_>>();
        accepted_skill_writes.extend(
            extraction
                .skill_writes
                .iter()
                .filter(|write| accepted_topics.contains(write.topic.trim()))
                .cloned(),
        );
    }
    Ok(LongTermMemoryExtractionApplyReport {
        changed,
        deleted_slots,
        accepted_upserts,
        accepted_skill_writes,
        ..LongTermMemoryExtractionApplyReport::default()
    })
}

pub fn plan_long_term_memory_extraction_with_report(
    store: &dyn LongTermMemoryReadStore,
    skill_storage: &dyn SkillStorage,
    extraction: &ParsedLongTermMemoryExtraction,
    now_secs: u64,
) -> Result<LongTermMemoryExtractionApplyReport> {
    let mut report = LongTermMemoryExtractionApplyReport::default();
    if !extraction.upserts.is_empty() {
        let plan = plan_governed_shared_memory(
            store,
            &extraction.upserts,
            now_secs,
            SharedMemoryWriteSource::Extraction,
        )?;
        report.changed = report.changed.saturating_add(plan.outcome.changed);
        report.rejected_causal_upserts = plan
            .outcome
            .reports
            .iter()
            .filter_map(|item| {
                matches!(
                    item.reason,
                    super::SharedMemoryWriteReason::SourcePredatesExplicitControl
                        | super::SharedMemoryWriteReason::FactualSourceAuthorityRequired
                )
                .then_some(item.reason)
            })
            .collect();
        report.accepted_upserts = plan.accepted_drafts;
        report.accepted_entries = plan.accepted_entries;
    }
    let mut deletion_slots = extraction.deletes.clone();
    deletion_slots.extend(accepted_upsert_superseded_slots(
        &store.list(MAX_LONG_TERM_MEMORY_ITEMS)?,
        &report.accepted_upserts,
    ));
    let mut visited = HashSet::new();
    for slot in &deletion_slots {
        if !visited.insert(slot.stable_id()) {
            continue;
        }
        let Some(entry) = store.get_slot(slot)? else {
            continue;
        };
        if let Err(reason) = super::validate_long_term_factual_admission(
            entry.control_barrier_scope_revision,
            store.factual_deletion_admission_revision(&entry)?,
        ) {
            report.rejected_deletions.push((entry.id, reason));
            continue;
        }
        report.deleted_slots.push(slot.clone());
        report.deleted_entry_ids.push(entry.id);
        report.changed = report.changed.saturating_add(1);
    }
    if !extraction.skill_writes.is_empty() {
        let plan = plan_governed_runtime_skills(
            skill_storage,
            &extraction.skill_writes,
            RuntimeSkillWriteSource::Extraction,
        )?;
        report.changed = report.changed.saturating_add(plan.outcome.changed);
        let accepted_topics = plan
            .outcome
            .reports
            .iter()
            .filter(|item| item.action == RuntimeSkillWriteAction::Accepted)
            .map(|item| item.topic.trim().to_string())
            .collect::<HashSet<_>>();
        report.accepted_skill_writes = extraction
            .skill_writes
            .iter()
            .filter(|write| accepted_topics.contains(write.topic.trim()))
            .cloned()
            .collect();
        report.planned_skill_mutations = plan.mutations;
    }
    Ok(report)
}

pub fn prepare_long_term_memory_extraction(
    store: &dyn LongTermMemoryReadStore,
    extraction: &ParsedLongTermMemoryExtraction,
    chat_id: &str,
) -> ParsedLongTermMemoryExtraction {
    let existing_entries = store.list(MAX_LONG_TERM_MEMORY_ITEMS).unwrap_or_default();
    let mut upsert_slots = HashMap::with_capacity(extraction.upserts.len());
    let mut protected_slots = HashSet::with_capacity(extraction.upserts.len());
    let mut upserts = Vec::with_capacity(extraction.upserts.len());
    let mut skill_writes = Vec::with_capacity(
        extraction
            .skill_writes
            .len()
            .saturating_add(extraction.upserts.len()),
    );
    let mut skill_names = HashMap::with_capacity(skill_writes.len());
    for draft in &extraction.upserts {
        let routed = super::route_long_term_draft(draft);
        if let Some(write) = routed.skill_write {
            if let Some(existing_idx) = skill_names.get(&write.name).copied() {
                skill_writes[existing_idx] = write;
            } else {
                skill_names.insert(write.name.clone(), skill_writes.len());
                skill_writes.push(write);
            }
            continue;
        }
        let Some(mut normalized) = routed.factual_draft else {
            continue;
        };
        if !should_keep_durable_draft(&normalized) {
            continue;
        }
        if let Some(entry) = resolve_existing_slot_match(&existing_entries, &normalized, chat_id) {
            normalized.topic = entry.topic.clone();
        }
        let Some(slot_id) = normalized.stable_id() else {
            continue;
        };
        protected_slots.insert(slot_id.clone());
        if should_skip_redundant_upsert(&normalized, &existing_entries) {
            continue;
        }
        if let Some(index) = upsert_slots.get(&slot_id).copied() {
            upserts[index] = normalized;
        } else {
            upsert_slots.insert(slot_id, upserts.len());
            upserts.push(normalized);
        }
    }
    for write in &extraction.skill_writes {
        if let Some(existing_idx) = skill_names.get(&write.name).copied() {
            skill_writes[existing_idx] = write.clone();
        } else {
            skill_names.insert(write.name.clone(), skill_writes.len());
            skill_writes.push(write.clone());
        }
    }

    let mut deletes = Vec::with_capacity(extraction.deletes.len().saturating_add(upserts.len()));
    let mut delete_slots = HashMap::with_capacity(extraction.deletes.len());
    for slot in &extraction.deletes {
        let Some(normalized) = slot.normalized() else {
            continue;
        };
        let Some(slot_id) = normalized.stable_id() else {
            continue;
        };
        if protected_slots.contains(&slot_id) {
            continue;
        }
        if delete_slots.contains_key(&slot_id) {
            continue;
        }
        delete_slots.insert(slot_id, deletes.len());
        deletes.push(normalized);
    }

    ParsedLongTermMemoryExtraction {
        upserts,
        deletes,
        skill_writes,
    }
}

fn accepted_upsert_superseded_slots(
    existing_entries: &[LongTermMemoryEntry],
    accepted_upserts: &[LongTermMemoryDraft],
) -> Vec<LongTermMemorySlot> {
    let mut deletes = Vec::new();
    let mut delete_slots = HashMap::new();
    for draft in accepted_upserts {
        let Some(draft_slot_id) = draft.stable_id() else {
            continue;
        };
        let primary_entry = existing_entries
            .iter()
            .find(|entry| entry_slot_id(entry).as_deref() == Some(draft_slot_id.as_str()));
        for entry in existing_entries {
            if entry.subject_visibility != draft.subject_visibility
                || !should_delete_superseded_entry(
                    entry,
                    draft,
                    primary_entry,
                    &draft_slot_id,
                    draft.source_chat_id.as_deref().unwrap_or(""),
                )
            {
                continue;
            }
            let slot = LongTermMemorySlot {
                scope: entry
                    .subject_visibility
                    .private_scope()
                    .cloned()
                    .map(Box::new),
                kind: entry.kind.clone(),
                topic: entry.topic.clone(),
            };
            let Some(slot_id) = slot.stable_id() else {
                continue;
            };
            if delete_slots.contains_key(&slot_id) {
                continue;
            }
            delete_slots.insert(slot_id, deletes.len());
            deletes.push(slot);
        }
    }

    deletes
}

fn resolve_existing_slot_match<'a>(
    existing_entries: &'a [LongTermMemoryEntry],
    draft: &LongTermMemoryDraft,
    chat_id: &str,
) -> Option<&'a LongTermMemoryEntry> {
    let current_slot_id = draft.stable_id();
    if let Some(existing) = existing_entries
        .iter()
        .find(|entry| current_slot_id.as_deref() == entry_slot_id(entry).as_deref())
    {
        return Some(existing);
    }
    if let Some(existing) = resolve_singleton_active_context_slot(existing_entries, draft, chat_id)
    {
        return Some(existing);
    }
    let mut best: Option<(&LongTermMemoryEntry, u32)> = None;
    for existing in existing_entries {
        if existing.kind != draft.kind || existing.subject_visibility != draft.subject_visibility {
            continue;
        }
        let score = draft_entry_affinity_score(draft, existing, chat_id);
        if score < 8 {
            continue;
        }
        match best {
            Some((_, best_score)) if best_score >= score => {}
            _ => best = Some((existing, score)),
        }
    }
    best.map(|(entry, _)| entry)
}

fn resolve_singleton_active_context_slot<'a>(
    existing_entries: &'a [LongTermMemoryEntry],
    draft: &LongTermMemoryDraft,
    chat_id: &str,
) -> Option<&'a LongTermMemoryEntry> {
    if !matches!(
        draft.kind,
        LongTermMemoryKind::Project | LongTermMemoryKind::Task
    ) {
        return None;
    }
    let mut candidates = existing_entries.iter().filter(|entry| {
        entry.subject_visibility == draft.subject_visibility
            && entry.kind == draft.kind
            && entry_matches_chat_scope(entry, draft, chat_id)
    });
    let first = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    Some(first)
}

fn should_keep_durable_draft(draft: &LongTermMemoryDraft) -> bool {
    let content = draft.content.trim();
    if content.is_empty() {
        return false;
    }
    if content_contains_sensitive_material(content) {
        return false;
    }
    if !content.chars().any(|ch| ch.is_alphanumeric() || is_cjk(ch)) {
        return false;
    }

    let normalized_content = normalize_match_text(content);
    if normalized_content.is_empty() {
        return false;
    }
    if normalized_content == normalize_match_text(&draft.topic) {
        return false;
    }
    if normalized_content
        .chars()
        .all(|ch| ch.is_ascii_digit() || ch.is_whitespace())
    {
        return false;
    }
    if allows_short_cjk_preference_or_constraint(draft, content) {
        return true;
    }

    let non_space_chars = content.chars().filter(|ch| !ch.is_whitespace()).count();
    let term_count = collect_terms_from_text(content).len();
    let min_chars = minimum_durable_content_chars(&draft.kind);
    let min_terms = minimum_durable_term_count(&draft.kind);
    if non_space_chars < min_chars {
        return false;
    }
    if term_count < min_terms && draft.keywords.is_empty() {
        return false;
    }
    true
}

fn content_contains_sensitive_material(content: &str) -> bool {
    scrub_credentials(content) != content
}

fn minimum_durable_content_chars(kind: &LongTermMemoryKind) -> usize {
    match kind {
        LongTermMemoryKind::Profile | LongTermMemoryKind::Relationship => 2,
        LongTermMemoryKind::Preference | LongTermMemoryKind::Constraint => 4,
        LongTermMemoryKind::Fact => 6,
        LongTermMemoryKind::Project | LongTermMemoryKind::Task => 8,
    }
}

fn minimum_durable_term_count(kind: &LongTermMemoryKind) -> usize {
    match kind {
        LongTermMemoryKind::Profile | LongTermMemoryKind::Relationship => 1,
        LongTermMemoryKind::Preference
        | LongTermMemoryKind::Project
        | LongTermMemoryKind::Task
        | LongTermMemoryKind::Constraint => 2,
        LongTermMemoryKind::Fact => 1,
    }
}

fn allows_short_cjk_preference_or_constraint(draft: &LongTermMemoryDraft, content: &str) -> bool {
    if !matches!(
        draft.kind,
        LongTermMemoryKind::Preference | LongTermMemoryKind::Constraint
    ) {
        return false;
    }
    let mut cjk_chars = 0usize;
    for ch in content.chars() {
        if ch.is_whitespace() || ch.is_ascii_punctuation() {
            continue;
        }
        if !is_cjk(ch) {
            return false;
        }
        cjk_chars += 1;
    }
    (3..=8).contains(&cjk_chars)
}

fn should_delete_superseded_entry(
    entry: &LongTermMemoryEntry,
    draft: &LongTermMemoryDraft,
    primary_entry: Option<&LongTermMemoryEntry>,
    draft_slot_id: &str,
    chat_id: &str,
) -> bool {
    if entry.kind != draft.kind {
        return false;
    }
    if entry_slot_id(entry).as_deref() == Some(draft_slot_id) {
        return false;
    }
    if !entry_matches_chat_scope(entry, draft, chat_id) {
        return false;
    }
    let Some(primary_entry) = primary_entry else {
        return false;
    };
    if !entries_are_parallel_duplicates(primary_entry, entry) {
        return false;
    }
    draft_entry_affinity_score(draft, entry, chat_id) >= 8
}

fn entry_slot_id(entry: &LongTermMemoryEntry) -> Option<String> {
    LongTermMemorySlot {
        scope: entry
            .subject_visibility
            .private_scope()
            .cloned()
            .map(Box::new),
        kind: entry.kind.clone(),
        topic: entry.topic.clone(),
    }
    .stable_id()
}

fn entry_matches_chat_scope(
    entry: &LongTermMemoryEntry,
    draft: &LongTermMemoryDraft,
    chat_id: &str,
) -> bool {
    entry_scope_rank(entry, draft, chat_id) > 0
}

fn entry_scope_rank(entry: &LongTermMemoryEntry, draft: &LongTermMemoryDraft, chat_id: &str) -> u8 {
    let target_chat = draft.source_chat_id.as_deref().unwrap_or(chat_id);
    match entry.source_chat_id.as_deref() {
        Some(source_chat_id) if source_chat_id == target_chat => 2,
        None => 1,
        _ => 0,
    }
}

fn entries_are_parallel_duplicates(
    primary: &LongTermMemoryEntry,
    candidate: &LongTermMemoryEntry,
) -> bool {
    if primary.kind != candidate.kind {
        return false;
    }
    if entry_slot_id(primary) == entry_slot_id(candidate) {
        return false;
    }
    let primary_content = normalize_match_text(&primary.content);
    let candidate_content = normalize_match_text(&candidate.content);
    if primary_content.is_empty() || candidate_content.is_empty() {
        return false;
    }
    if primary_content == candidate_content {
        return true;
    }
    long_text_contains(&primary_content, &candidate_content)
        || long_text_contains(&candidate_content, &primary_content)
}

fn should_skip_redundant_upsert(
    draft: &LongTermMemoryDraft,
    existing_entries: &[LongTermMemoryEntry],
) -> bool {
    if !draft.supporting_citations.is_empty() || draft.evidence_count.unwrap_or(0) > 0 {
        return false;
    }
    let Some(slot_id) = draft.stable_id() else {
        return true;
    };
    let Some(existing) = existing_entries
        .iter()
        .find(|entry| entry_slot_id(entry).as_deref() == Some(slot_id.as_str()))
    else {
        return false;
    };
    let content_matches =
        normalize_match_text(&draft.content) == normalize_match_text(&existing.content);
    if !content_matches {
        return false;
    }
    draft.keywords.iter().all(|keyword| {
        existing.keywords.iter().any(|existing_keyword| {
            normalize_match_text(existing_keyword) == normalize_match_text(keyword)
        })
    })
}

fn draft_entry_affinity_score(
    draft: &LongTermMemoryDraft,
    entry: &LongTermMemoryEntry,
    chat_id: &str,
) -> u32 {
    let mut score = 0u32;
    let draft_topic = normalize_match_text(&draft.topic);
    let entry_topic = normalize_match_text(&entry.topic);
    let draft_content = normalize_match_text(&draft.content);
    let entry_content = normalize_match_text(&entry.content);
    if !draft_topic.is_empty() && draft_topic == entry_topic {
        score = score.saturating_add(6);
    }
    if !draft_content.is_empty() && draft_content == entry_content {
        score = score.saturating_add(8);
    } else if long_text_contains(&draft_content, &entry_content)
        || long_text_contains(&entry_content, &draft_content)
    {
        score = score.saturating_add(5);
    }

    let draft_terms = collect_affinity_terms(draft);
    let entry_terms = collect_entry_affinity_terms(entry);
    let overlap = draft_terms
        .iter()
        .filter(|term| entry_terms.contains(*term))
        .count()
        .min(4) as u32;
    score = score.saturating_add(overlap.saturating_mul(2));
    if entry.source_chat_id.as_deref() == draft.source_chat_id.as_deref()
        || entry.source_chat_id.as_deref() == Some(chat_id)
    {
        score = score.saturating_add(2);
    } else if entry.source_chat_id.is_none() {
        score = score.saturating_add(1);
    }
    score
}

fn collect_affinity_terms(draft: &LongTermMemoryDraft) -> Vec<String> {
    let mut out = collect_terms_from_text(&draft.topic);
    extend_unique_terms(&mut out, collect_terms_from_text(&draft.content));
    for keyword in &draft.keywords {
        extend_unique_terms(&mut out, collect_terms_from_text(keyword));
    }
    out
}

fn collect_entry_affinity_terms(entry: &LongTermMemoryEntry) -> Vec<String> {
    let mut out = collect_terms_from_text(&entry.topic);
    extend_unique_terms(&mut out, collect_terms_from_text(&entry.content));
    for keyword in &entry.keywords {
        extend_unique_terms(&mut out, collect_terms_from_text(keyword));
    }
    out
}

fn extend_unique_terms(target: &mut Vec<String>, terms: Vec<String>) {
    for term in terms {
        if target.iter().any(|existing| existing == &term) {
            continue;
        }
        target.push(term);
    }
}

fn collect_terms_from_text(input: &str) -> Vec<String> {
    let normalized = normalize_match_text(input);
    let mut out = Vec::new();
    for segment in normalized.split_whitespace() {
        push_term(&mut out, segment);
        if segment.chars().all(is_cjk) {
            let chars: Vec<char> = segment.chars().collect();
            for width in [2usize, 3usize] {
                if chars.len() < width {
                    continue;
                }
                for window in chars.windows(width) {
                    let candidate: String = window.iter().collect();
                    push_term(&mut out, &candidate);
                }
            }
        }
    }
    out
}

fn push_term(out: &mut Vec<String>, term: &str) {
    let trimmed = term.trim();
    if trimmed.len() < 2 || out.iter().any(|existing| existing == trimmed) {
        return;
    }
    out.push(trimmed.to_string());
}

fn normalize_match_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars() {
        if ch.is_alphanumeric() || is_cjk(ch) {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn long_text_contains(haystack: &str, needle: &str) -> bool {
    haystack.chars().count() >= 8 && needle.chars().count() >= 8 && haystack.contains(needle)
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0xF900..=0xFAFF
            | 0x2F800..=0x2FA1F
    )
}

pub trait LongTermMemoryDraftAdmissionPolicy: Send + Sync {
    fn accepts_long_term_draft(&self, draft: &LongTermMemoryDraft) -> bool;
}

pub struct LongTermMemoryRefreshContext<'a> {
    pub memory_store: &'a dyn MemoryStore,
    pub session_store: &'a dyn SessionStore,
    pub session_summary_store: &'a dyn SessionSummaryStore,
    pub canonical_turn_only: bool,
    pub long_term_memory_store: &'a dyn LongTermMemoryReadStore,
    pub extraction_state_store: &'a dyn LongTermMemoryExtractionStateStore,
    pub turn_ledger_store: &'a dyn TurnLedgerStore,
    pub skill_storage: &'a dyn SkillStorage,
    pub source_scope: super::PrivateFactScope,
    pub draft_admission_policy: Option<&'a dyn LongTermMemoryDraftAdmissionPolicy>,
}

pub enum LongTermMemoryRefreshOutcome {
    Deferred {
        previous_state: Option<LongTermMemoryExtractionState>,
        next_state: LongTermMemoryExtractionState,
    },
    Processed {
        previous_state: Option<LongTermMemoryExtractionState>,
        next_state: LongTermMemoryExtractionState,
        changed_count: usize,
        apply_report: LongTermMemoryExtractionApplyReport,
    },
    Failed {
        previous_state: Option<LongTermMemoryExtractionState>,
        next_state: LongTermMemoryExtractionState,
        error: Error,
    },
}

impl LongTermMemoryRefreshOutcome {
    pub fn persist(&self, store: &dyn LongTermMemoryExtractionStateStore, chat_id: &str) {
        let (previous_state, next_state) = match self {
            Self::Deferred {
                previous_state,
                next_state,
            }
            | Self::Processed {
                previous_state,
                next_state,
                ..
            }
            | Self::Failed {
                previous_state,
                next_state,
                ..
            } => (previous_state.as_ref(), next_state),
        };
        persist_long_term_memory_extraction_state(store, chat_id, previous_state, next_state);
    }
}

pub fn run_long_term_memory_refresh(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: LongTermMemoryRefreshContext<'_>,
    chat_id: &str,
    pressure: PressureLevel,
    profile: MemoryProfile,
) -> LongTermMemoryRefreshOutcome {
    run_long_term_memory_refresh_inner(http, llm, ctx, chat_id, pressure, profile, false)
}

pub fn run_long_term_memory_refresh_strict(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: LongTermMemoryRefreshContext<'_>,
    chat_id: &str,
    pressure: PressureLevel,
    profile: MemoryProfile,
) -> LongTermMemoryRefreshOutcome {
    run_long_term_memory_refresh_inner(http, llm, ctx, chat_id, pressure, profile, true)
}

fn run_long_term_memory_refresh_inner(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: LongTermMemoryRefreshContext<'_>,
    chat_id: &str,
    pressure: PressureLevel,
    profile: MemoryProfile,
    strict_model_contract: bool,
) -> LongTermMemoryRefreshOutcome {
    let previous_state = ctx.extraction_state_store.get(chat_id).ok().flatten();
    if pressure != PressureLevel::Normal {
        return LongTermMemoryRefreshOutcome::Deferred {
            next_state: mark_long_term_memory_extraction_deferred(previous_state.as_ref()),
            previous_state,
        };
    }

    match extract_long_term_memory(http, llm, &ctx, chat_id, profile, strict_model_contract) {
        Ok(apply_report) => {
            let after_count = ctx.session_store.message_count(chat_id).unwrap_or(0);
            let changed_count = apply_report.changed;
            LongTermMemoryRefreshOutcome::Processed {
                next_state: mark_long_term_memory_extraction_processed(
                    previous_state.as_ref(),
                    after_count,
                ),
                previous_state,
                changed_count,
                apply_report,
            }
        }
        Err(error) => LongTermMemoryRefreshOutcome::Failed {
            next_state: mark_long_term_memory_extraction_deferred(previous_state.as_ref()),
            previous_state,
            error,
        },
    }
}

fn build_long_term_memory_extraction_transcript(
    recent: &[SessionMessage],
    policy: LongTermExtractionPolicy,
) -> String {
    let mut transcript = String::with_capacity(1536);
    for message in recent {
        let scrubbed = scrub_credentials(&message.content);
        let preview = truncate_content_to_max(&scrubbed, policy.transcript_preview_chars);
        let authority = MemoryEvidenceAuthority::for_role(&message.role);
        let _ = writeln!(
            transcript,
            "{} [source_authority={}]: {}",
            message.role.to_uppercase(),
            authority.label(),
            preview.as_ref()
        );
    }
    transcript
}

fn extract_long_term_memory(
    http: &mut dyn LlmHttpClient,
    llm: &(dyn LlmClient + Send + Sync),
    ctx: &LongTermMemoryRefreshContext<'_>,
    chat_id: &str,
    profile: MemoryProfile,
    strict_model_contract: bool,
) -> Result<LongTermMemoryExtractionApplyReport> {
    let policy = memory_policy(profile).long_term_extraction;
    let recent = ctx
        .session_store
        .load_recent(chat_id, policy.recent_message_count)?;
    if recent.len() < 2 {
        return Ok(LongTermMemoryExtractionApplyReport::default());
    }
    let session_summary = if ctx.canonical_turn_only {
        None
    } else {
        ctx.session_summary_store.get(chat_id).ok().flatten()
    };
    let archive_query = recent
        .iter()
        .rev()
        .find(|message| message.role.eq_ignore_ascii_case("user"))
        .map(|message| message.content.as_str())
        .unwrap_or("");
    let include_thick_grounding =
        !ctx.canonical_turn_only && long_term_memory_extraction_uses_thick_grounding(profile);
    let archive_evidence = if include_thick_grounding {
        build_archive_evidence_block(
            ctx.session_store,
            ctx.memory_store,
            ctx.turn_ledger_store,
            chat_id,
            archive_query,
            memory_policy(profile)
                .long_term_recall
                .block_max_len_cap
                .min(768),
            profile,
        )
    } else {
        None
    };
    let governance_extraction_brief = if include_thick_grounding {
        run_memory_governance_kernel(
            MemoryGovernanceContext {
                session_store: ctx.session_store,
                long_term_memory_store: ctx.long_term_memory_store,
                memory_store: ctx.memory_store,
                turn_ledger_store: ctx.turn_ledger_store,
            },
            MemoryGovernanceInput {
                chat_id,
                query_hint: archive_query,
                summary_text: session_summary.as_deref(),
                recent: &recent,
                max_len: memory_policy(profile)
                    .long_term_recall
                    .block_max_len_cap
                    .min(768),
                profile,
                external_content_used: false,
            },
        )
        .extraction_brief
    } else {
        None
    };
    let messages = [Message {
        role: Cow::Borrowed("user"),
        content: build_long_term_memory_extraction_input(
            ctx.long_term_memory_store,
            chat_id,
            &recent,
            session_summary.as_deref(),
            governance_extraction_brief.as_deref(),
            archive_evidence.as_deref(),
            profile,
        ),
    }];
    let response = llm.chat(
        http,
        LONG_TERM_MEMORY_EXTRACTION_SYSTEM_PROMPT,
        &messages,
        None,
        ToolChoicePolicy::Auto,
    )?;
    let now_secs = crate::util::current_unix_secs();
    response.require_complete_text("long_term_extraction_output")?;
    let visibility = MemorySubjectVisibilityPolicy::Private(Box::new(ctx.source_scope.clone()));
    let mut parsed = if strict_model_contract {
        parse_long_term_memory_extraction_response_strict(
            response.content.trim(),
            chat_id,
            &visibility,
        )?
    } else {
        parse_long_term_memory_extraction_response(response.content.trim(), chat_id, &visibility)
    };
    let source_revision = ctx.session_store.message_count(chat_id).unwrap_or(0) as u64;
    for draft in &mut parsed.upserts {
        draft.observed_at.get_or_insert(now_secs);
        if source_revision > 0 {
            draft.source_revision.get_or_insert(source_revision);
        }
    }
    if include_thick_grounding {
        enrich_drafts_with_archive_evidence(
            &mut parsed.upserts,
            ctx.session_store,
            ctx.memory_store,
            ctx.turn_ledger_store,
            chat_id,
            &recent,
            session_summary.as_deref(),
            now_secs,
        );
    }
    let mut extraction =
        prepare_long_term_memory_extraction(ctx.long_term_memory_store, &parsed, chat_id);
    if let Some(admission) = ctx.draft_admission_policy {
        extraction
            .upserts
            .retain(|draft| admission.accepts_long_term_draft(draft));
    }
    if extraction.upserts.is_empty()
        && extraction.deletes.is_empty()
        && extraction.skill_writes.is_empty()
    {
        return Ok(LongTermMemoryExtractionApplyReport::default());
    }
    plan_long_term_memory_extraction_with_report(
        ctx.long_term_memory_store,
        ctx.skill_storage,
        &extraction,
        now_secs,
    )
}

pub fn persist_long_term_memory_extraction_state(
    store: &dyn LongTermMemoryExtractionStateStore,
    chat_id: &str,
    previous: Option<&LongTermMemoryExtractionState>,
    next: &LongTermMemoryExtractionState,
) {
    if previous == Some(next) {
        return;
    }
    if next == &LongTermMemoryExtractionState::default() {
        if let Err(error) = store.clear(chat_id) {
            log::warn!("[agent_memory] extraction state clear failed: {}", error);
        }
        return;
    }
    if let Err(error) = store.set(chat_id, next) {
        log::warn!("[agent_memory] extraction state persist failed: {}", error);
    }
}

#[cfg(test)]
mod tests;
