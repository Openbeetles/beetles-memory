//! 结构化长期记忆抽象与轻量召回辅助。
//! Structured long-term memory abstractions and lightweight recall helpers.

use super::identity::domain_separated_sha256;
#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::error::{Error, Result};
use crate::util::{
    collect_retrieval_terms, is_cjk, normalize_retrieval_text, trigram_overlap_score,
};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use super::recall_anchor::{
    canonical_recall_evidence_group, recall_source_authority_score,
    CanonicalRecallEvidenceFamilyGroup,
};
use super::{
    memory_policy, shared_long_term_governance_policy, GovernedMemoryOwnerPlane,
    GovernedOwnerRevisionRef, LongTermRecallPolicy, MemoryEvidenceAuthority, MemoryPrivacyClass,
    MemoryProfile, SessionMessage, SubjectId,
};

/// 结构化长期记忆存储路径（相对状态根）。
pub const REL_PATH_LONG_TERM_MEMORIES: &str = "memory/long_term_memories.json";
/// 长期记忆条目上限；两端平台先共用同一预算，后续可按实现单独扩展。
pub const MAX_LONG_TERM_MEMORY_ITEMS: usize = 96;
/// 单条记忆内容字节上限。
pub const MAX_LONG_TERM_MEMORY_CONTENT_LEN: usize = 240;
/// 单条记忆关键词个数上限。
pub const MAX_LONG_TERM_MEMORY_KEYWORDS: usize = 8;
/// 单个关键词字节上限。
pub const MAX_LONG_TERM_MEMORY_KEYWORD_LEN: usize = 24;
/// 单个主题槽位字节上限。
pub const MAX_LONG_TERM_MEMORY_TOPIC_LEN: usize = 40;
/// 单条记忆保留的支持性引用上限。
pub const MAX_LONG_TERM_MEMORY_SUPPORTING_CITATIONS: usize = 6;
/// 单条长期记忆绑定的受治理证据文档引用上限。
pub const MAX_LONG_TERM_GOVERNED_EVIDENCE_REFS: usize = 16;

/// Physical owner key for the MemorySpace-owned shared factual plane.
pub fn scoped_long_term_memory_storage_key(
    memory_space_id: &str,
    logical_owner_id: &str,
) -> Result<String> {
    let memory_space_id = memory_space_id.trim();
    let logical_owner_id = logical_owner_id.trim();
    if memory_space_id.is_empty() || logical_owner_id.is_empty() {
        return Err(Error::config(
            "long_term_storage_scope",
            "memory_space_id and logical_owner_id must not be empty",
        ));
    }
    let scope = long_term_memory_space_storage_digest(memory_space_id)?;
    let owner = domain_separated_sha256("long_term_logical_owner_v1", &[logical_owner_id]);
    Ok(format!("scope:{scope}:owner:{owner}"))
}

pub fn scoped_long_term_memory_storage_prefix(memory_space_id: &str) -> Result<String> {
    Ok(format!(
        "scope:{}:owner:",
        long_term_memory_space_storage_digest(memory_space_id)?
    ))
}

pub fn scoped_long_term_control_storage_key(
    memory_space_id: &str,
    namespace: &str,
    logical_key: &str,
) -> Result<String> {
    let namespace = namespace.trim();
    let logical_key = logical_key.trim();
    if namespace.is_empty() || logical_key.is_empty() {
        return Err(Error::config(
            "long_term_control_storage_scope",
            "namespace and logical_key must not be empty",
        ));
    }
    let prefix = scoped_long_term_control_storage_prefix(memory_space_id, namespace)?;
    let document = domain_separated_sha256("long_term_control_document_v1", &[logical_key]);
    Ok(format!("{prefix}{document}"))
}

pub fn scoped_long_term_control_storage_prefix(
    memory_space_id: &str,
    namespace: &str,
) -> Result<String> {
    let namespace = namespace.trim();
    if namespace.is_empty() {
        return Err(Error::config(
            "long_term_control_storage_scope",
            "namespace must not be empty",
        ));
    }
    let scope = long_term_memory_space_storage_digest(memory_space_id)?;
    let namespace = domain_separated_sha256("long_term_control_namespace_v1", &[namespace]);
    Ok(format!("scope:{scope}:control:{namespace}:doc:"))
}

fn long_term_memory_space_storage_digest(memory_space_id: &str) -> Result<String> {
    let memory_space_id = memory_space_id.trim();
    if memory_space_id.is_empty() {
        return Err(Error::config(
            "long_term_storage_scope",
            "memory_space_id must not be empty",
        ));
    }
    Ok(domain_separated_sha256(
        "long_term_memory_space_scope_v1",
        &[memory_space_id],
    ))
}

/// 单条支持性引用字节上限。
pub const MAX_LONG_TERM_MEMORY_CITATION_LEN: usize = 2048;
/// 注入 prompt 的长期记忆块上限。
pub const MAX_LONG_TERM_MEMORY_BLOCK_LEN: usize = 1024;
/// 长期记忆治理：任务超时后视为陈旧。
const LONG_TERM_MEMORY_TASK_TTL_SECS: u64 = 45 * 86_400;
/// 长期记忆治理：项目超时后视为陈旧。
const LONG_TERM_MEMORY_PROJECT_TTL_SECS: u64 = 180 * 86_400;

/// accepted long-term owner 对挂载主体的持久可见性策略。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MemorySubjectVisibilityPolicy {
    #[default]
    AllSubjects,
    OnlySubjects(Vec<SubjectId>),
    HiddenFromSubjects(Vec<SubjectId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySubjectVisibilityDecision {
    Allowed,
    Denied,
}

impl MemorySubjectVisibilityPolicy {
    pub fn validate_canonical(&self) -> Result<()> {
        let subject_ids = match self {
            Self::AllSubjects => return Ok(()),
            Self::OnlySubjects(subject_ids) | Self::HiddenFromSubjects(subject_ids) => subject_ids,
        };
        if subject_ids.is_empty()
            || subject_ids
                .iter()
                .any(|subject_id| subject_id.trim().is_empty() || subject_id != subject_id.trim())
            || subject_ids.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(Error::config(
                "long_term_subject_visibility",
                "subject visibility sets must be non-empty, trimmed, unique, and strictly sorted",
            ));
        }
        Ok(())
    }

    pub fn decision_for_subject(
        &self,
        mounted_subject_id: &str,
    ) -> Result<MemorySubjectVisibilityDecision> {
        self.validate_canonical()?;
        if mounted_subject_id.trim().is_empty() || mounted_subject_id != mounted_subject_id.trim() {
            return Err(Error::config(
                "long_term_subject_visibility",
                "mounted subject id must be non-empty and canonical",
            ));
        }
        Ok(match self {
            Self::AllSubjects => MemorySubjectVisibilityDecision::Allowed,
            Self::OnlySubjects(subject_ids) => {
                if subject_ids
                    .binary_search_by(|subject_id| subject_id.as_str().cmp(mounted_subject_id))
                    .is_ok()
                {
                    MemorySubjectVisibilityDecision::Allowed
                } else {
                    MemorySubjectVisibilityDecision::Denied
                }
            }
            Self::HiddenFromSubjects(subject_ids) => {
                if subject_ids
                    .binary_search_by(|subject_id| subject_id.as_str().cmp(mounted_subject_id))
                    .is_ok()
                {
                    MemorySubjectVisibilityDecision::Denied
                } else {
                    MemorySubjectVisibilityDecision::Allowed
                }
            }
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalEntityKind {
    Person,
    Agent,
    Organization,
    Project,
    Product,
    Place,
    Service,
    System,
    Repository,
    Document,
    Event,
    Concept,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct CanonicalEntityKey {
    pub kind: CanonicalEntityKind,
    pub canonical_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct CanonicalEvidenceRef {
    pub source_ref: String,
    pub canonical_evidence_group: String,
    pub evidence_family_group: Option<String>,
    pub source_kind: String,
    pub source_authority_score: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct CanonicalEntityRef {
    pub key: CanonicalEntityKey,
    pub display_label: Option<String>,
    pub aliases: Vec<String>,
    pub evidence_refs: Vec<CanonicalEvidenceRef>,
}

pub fn canonical_evidence_ref_from_source(raw: &str) -> Option<CanonicalEvidenceRef> {
    let source_ref = raw.trim();
    if source_ref.is_empty() {
        return None;
    }
    let canonical_evidence_group = canonical_recall_evidence_group(source_ref);
    if canonical_evidence_group.is_empty() {
        return None;
    }
    Some(CanonicalEvidenceRef {
        source_ref: source_ref.to_string(),
        canonical_evidence_group,
        evidence_family_group: None,
        source_kind: source_ref
            .split([':', '#', '/', '|'])
            .next()
            .unwrap_or("unstructured")
            .trim()
            .to_ascii_lowercase(),
        source_authority_score: recall_source_authority_score(source_ref),
    })
}

impl LongTermRecallPolicy {
    fn recall_block_max_len(self, system_max_len: usize) -> usize {
        let mut block_max_len = (system_max_len / 4).min(self.block_max_len_cap);
        if block_max_len < self.block_min_len {
            block_max_len = system_max_len.min(self.block_max_len_cap);
        }
        block_max_len
    }

    fn desired_entry_count(self, block_max_len: usize) -> usize {
        match block_max_len {
            0..=255 => 2,
            256..=511 => 3,
            512..=767 => 4,
            _ => 5,
        }
    }

    fn direct_recall_limit(self, desired: usize) -> usize {
        desired.saturating_mul(self.direct_recall_multiplier)
    }

    fn fallback_list_limit(self, desired: usize) -> usize {
        desired.saturating_mul(self.fallback_list_multiplier)
    }

    fn build_recall_query(
        self,
        user_query: &str,
        summary_text: Option<&str>,
        recent_messages: &[SessionMessage],
    ) -> String {
        let trimmed = user_query.trim();
        let summary = summary_text
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| truncate_utf8_bytes(value, self.summary_grounding_max_len));
        let recent_grounding = build_recent_recall_grounding(
            recent_messages,
            self.recent_grounding_message_count,
            self.recent_grounding_max_len,
        );
        if !self.is_weak_query(trimmed) {
            return trimmed.to_string();
        }
        let mut parts = Vec::with_capacity(3);
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
        if !recent_grounding.is_empty() {
            parts.push(recent_grounding);
        }
        if let Some(summary) = summary {
            parts.push(summary);
        }
        parts.join("\n\n")
    }

    fn is_weak_query(self, query: &str) -> bool {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return true;
        }
        let chars = trimmed.chars().count();
        if chars <= self.weak_query_short_chars {
            return true;
        }
        chars <= self.weak_query_max_chars
            && trimmed.split_whitespace().count() <= self.weak_query_max_words
    }

    fn compare_fallback_entries(
        self,
        chat_id: &str,
        a: &LongTermMemoryEntry,
        b: &LongTermMemoryEntry,
    ) -> Ordering {
        self.fallback_entry_priority(chat_id, b)
            .cmp(&self.fallback_entry_priority(chat_id, a))
            .then_with(|| entry_observed_at(b).cmp(&entry_observed_at(a)))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| b.created_at.cmp(&a.created_at))
    }

    fn fallback_entry_priority(self, chat_id: &str, entry: &LongTermMemoryEntry) -> (u8, u8) {
        let same_chat = u8::from(entry.source_chat_id.as_deref() == Some(chat_id));
        let kind_priority = match entry.kind {
            LongTermMemoryKind::Task => 6,
            LongTermMemoryKind::Project => 5,
            LongTermMemoryKind::Constraint => 4,
            LongTermMemoryKind::Preference => 3,
            LongTermMemoryKind::Profile => 2,
            LongTermMemoryKind::Relationship => 1,
            LongTermMemoryKind::Fact => 0,
        };
        (same_chat, kind_priority)
    }

    fn select_entries(
        self,
        candidates: Vec<LongTermMemoryEntry>,
        desired: usize,
    ) -> Vec<LongTermMemoryEntry> {
        let mut selected = Vec::with_capacity(candidates.len().min(desired));
        let mut seen_ids = HashSet::with_capacity(candidates.len());
        let mut seen_topics = HashSet::with_capacity(candidates.len());
        let mut seen_kinds = HashSet::with_capacity(candidates.len());

        for pass in 0..3 {
            for entry in &candidates {
                if selected.len() >= desired || !seen_ids.insert(entry.id.clone()) {
                    continue;
                }
                let topic_key = format!("{}:{}", entry.kind.label(), entry.topic);
                let kind_key = entry.kind.label();
                let allow = match pass {
                    0 => !seen_topics.contains(&topic_key) && !seen_kinds.contains(kind_key),
                    1 => !seen_topics.contains(&topic_key),
                    _ => true,
                };
                if !allow {
                    seen_ids.remove(&entry.id);
                    continue;
                }
                seen_topics.insert(topic_key);
                seen_kinds.insert(kind_key.to_string());
                selected.push(entry.clone());
                if selected.len() >= desired {
                    break;
                }
            }
        }
        selected
    }

    fn kind_budget(self, kind: &LongTermMemoryKind) -> usize {
        match kind {
            LongTermMemoryKind::Preference => 18,
            LongTermMemoryKind::Profile => 12,
            LongTermMemoryKind::Relationship => 8,
            LongTermMemoryKind::Project => 16,
            LongTermMemoryKind::Task => 12,
            LongTermMemoryKind::Constraint => 12,
            LongTermMemoryKind::Fact => 18,
        }
    }

    fn is_stale(self, entry: &LongTermMemoryEntry, now_secs: u64) -> bool {
        let observed_at = entry_observed_at(entry);
        if now_secs == 0 || observed_at == 0 || observed_at > now_secs {
            return false;
        }
        let age_secs = now_secs - observed_at;
        (match entry.kind {
            LongTermMemoryKind::Task => age_secs > LONG_TERM_MEMORY_TASK_TTL_SECS,
            LongTermMemoryKind::Project => age_secs > LONG_TERM_MEMORY_PROJECT_TTL_SECS,
            LongTermMemoryKind::Preference
            | LongTermMemoryKind::Profile
            | LongTermMemoryKind::Relationship
            | LongTermMemoryKind::Constraint
            | LongTermMemoryKind::Fact => false,
        }) || matches!(entry.freshness, LongTermMemoryFreshness::Volatile)
            && age_secs > LONG_TERM_MEMORY_PROJECT_TTL_SECS
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LongTermRecallSelection {
    pub recall_query: String,
    pub candidates: Vec<LongTermMemoryEntry>,
    pub selected: Vec<LongTermMemoryEntry>,
    pub desired: usize,
    pub used_fallback: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LongTermRecallScoreBreakdown {
    pub lexical_score: u32,
    pub semantic_score: u32,
    pub exact_match_score: u32,
    pub keyword_score: u32,
    pub entity_anchor_score: u32,
    pub temporal_anchor_score: u32,
    pub evidence_quality_score: u32,
    pub source_authority_score: u32,
    pub recency_score: u32,
    pub last_used_score: u32,
    pub confidence_score: u32,
    pub scope_affinity_score: u32,
    pub governance_score: u32,
    pub stale_penalty: u32,
    pub total_score: u32,
    pub reason_fragments: Vec<String>,
}

/// 长期记忆类别。只保留当前 beetle 真实会用到的 durable 类型。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemoryKind {
    Preference,
    Profile,
    Relationship,
    Project,
    Task,
    Constraint,
    Fact,
}

impl LongTermMemoryKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Preference => "preference",
            Self::Profile => "profile",
            Self::Relationship => "relationship",
            Self::Project => "project",
            Self::Task => "task",
            Self::Constraint => "constraint",
            Self::Fact => "fact",
        }
    }
}

/// 当前记忆内容的置信度。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemoryConfidence {
    Low,
    #[default]
    Medium,
    High,
}

impl LongTermMemoryConfidence {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "confidence=low",
            Self::Medium => "confidence=medium",
            Self::High => "confidence=high",
        }
    }

    fn recall_bonus(self) -> u32 {
        match self {
            Self::Low => 0,
            Self::Medium => 2,
            Self::High => 4,
        }
    }
}

/// 记忆来源类型：当前内容最近一次由什么来源形成。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemorySourceType {
    #[default]
    Conversation,
    ManualTool,
    SystemRuntime,
    ExternalObservation,
}

impl LongTermMemorySourceType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Conversation => "conversation",
            Self::ManualTool => "manual tool",
            Self::SystemRuntime => "system runtime",
            Self::ExternalObservation => "external observation",
        }
    }
}

/// 记忆适用范围：这条记录更应该被视为当前 chat、跨 chat 用户画像，还是外部世界事实。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemorySourceScope {
    Chat,
    #[default]
    User,
    World,
}

impl LongTermMemorySourceScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Chat => "scope=chat",
            Self::User => "scope=user",
            Self::World => "scope=world",
        }
    }
}

/// 记忆的新鲜度类别：决定召回时是否更应提示复核。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemoryFreshness {
    #[default]
    Stable,
    Dynamic,
    Volatile,
}

impl LongTermMemoryFreshness {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Dynamic => "dynamic",
            Self::Volatile => "volatile",
        }
    }

    fn aging_after_secs(self) -> u64 {
        match self {
            Self::Stable => 90 * 86_400,
            Self::Dynamic => 14 * 86_400,
            Self::Volatile => 3 * 86_400,
        }
    }

    fn stale_after_secs(self) -> u64 {
        match self {
            Self::Stable => 365 * 86_400,
            Self::Dynamic => 90 * 86_400,
            Self::Volatile => 21 * 86_400,
        }
    }
}

/// 召回侧对模型的 stale 提示倾向。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemoryStaleHint {
    #[default]
    None,
    ReviewBeforeUse,
    VerifyAgainstCurrentState,
}

impl LongTermMemoryStaleHint {
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::ReviewBeforeUse => Some("review"),
            Self::VerifyAgainstCurrentState => Some("verify current"),
        }
    }
}

/// 召回给主模型的主证据态标签。
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LongTermMemoryEvidenceState {
    StableFact,
    RecentState,
    PossiblyStale,
    NeedsReview,
}

impl LongTermMemoryEvidenceState {
    pub fn label(self) -> &'static str {
        match self {
            Self::StableFact => "stable fact",
            Self::RecentState => "recent state",
            Self::PossiblyStale => "possibly stale",
            Self::NeedsReview => "needs review",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySemanticJudgmentSource {
    LlmGovernance,
    RuntimeGate,
}

/// 当前 long-term owner revision 的来源分类。精确证据仍由 transcript/evidence owner 持有。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LongTermMemoryProvenance {
    pub source_authority: MemoryEvidenceAuthority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_judgment_source: Option<MemorySemanticJudgmentSource>,
}

impl LongTermMemoryProvenance {
    pub const fn new(source_authority: MemoryEvidenceAuthority) -> Self {
        Self {
            source_authority,
            semantic_judgment_source: None,
        }
    }
}

impl Default for LongTermMemoryProvenance {
    fn default() -> Self {
        Self::new(MemoryEvidenceAuthority::ModelInferred)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LongTermMemoryEvidenceSummary {
    pub state: LongTermMemoryEvidenceState,
    pub confidence: LongTermMemoryConfidence,
    pub freshness: LongTermMemoryFreshness,
    pub stale_hint: LongTermMemoryStaleHint,
    pub source_type: LongTermMemorySourceType,
    pub source_scope: LongTermMemorySourceScope,
    pub evidence_count: u32,
    pub supporting_citations: Vec<String>,
    pub last_confirmed_at: Option<u64>,
    pub last_used_at: u64,
    pub age_summary: Option<String>,
    pub summary: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LongTermMemoryAgeState {
    Current,
    Aging,
    Stale,
}

/// 持久化后的长期记忆条目。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LongTermMemoryEntry {
    /// Exact canonical sources, resolved by the SDK and retained as provenance after withdrawal.
    pub transcript_sources: Vec<super::TranscriptEvidenceRef>,
    /// Perception episodes that influenced this entire owner revision, including its text and facets.
    pub perception_sources: Vec<super::PerceptionEpisodeSourceRef>,
    /// Space-wide factual revision at the last explicit content control transition.
    pub control_barrier_scope_revision: Option<u64>,
    pub id: String,
    pub kind: LongTermMemoryKind,
    #[serde(default)]
    pub topic: String,
    pub content: String,
    pub keywords: Vec<String>,
    pub privacy: MemoryPrivacyClass,
    pub source_chat_id: Option<String>,
    #[serde(default)]
    pub source_type: LongTermMemorySourceType,
    #[serde(default)]
    pub source_scope: LongTermMemorySourceScope,
    pub subject_visibility: MemorySubjectVisibilityPolicy,
    pub provenance: LongTermMemoryProvenance,
    #[serde(default)]
    pub confidence: LongTermMemoryConfidence,
    #[serde(default)]
    pub freshness: LongTermMemoryFreshness,
    #[serde(default)]
    pub stale_hint: LongTermMemoryStaleHint,
    #[serde(default)]
    pub supporting_citations: Vec<String>,
    pub canonical_entities: Vec<CanonicalEntityRef>,
    #[serde(default)]
    pub evidence_count: u32,
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub observed_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_at: Option<u64>,
    pub source_revision: Option<u64>,
    pub owner_revision: u64,
    #[serde(default)]
    pub last_used_at: u64,
}

/// 待写入的长期记忆草稿。
impl LongTermMemoryEntry {
    /// A withheld perception source invalidates the whole derived revision.
    pub fn redact_perception_derived(mut self) -> Self {
        if !self.perception_sources.is_empty() {
            self.content.clear();
            self.topic.clear();
            self.keywords.clear();
            self.canonical_entities.clear();
            self.supporting_citations.clear();
            self.evidence_count = 0;
        }
        self
    }

    /// A read-only evidence projection. Accepted content and immutable provenance stay owned by the material.
    pub fn project_transcript_evidence(
        &self,
        available: impl Fn(&super::TranscriptEvidenceRef) -> bool,
    ) -> Self {
        let allowed = self
            .transcript_sources
            .iter()
            .filter(|source| available(source))
            .map(super::TranscriptEvidenceRef::display_citation)
            .collect_btree_set();
        let permits =
            |citation: &str| !citation.starts_with("transcript:") || allowed.contains(citation);
        let mut projected = self.clone();
        projected
            .supporting_citations
            .retain(|citation| permits(citation));
        for entity in &mut projected.canonical_entities {
            entity
                .evidence_refs
                .retain(|evidence| permits(&evidence.source_ref));
        }
        projected
            .canonical_entities
            .retain(|entity| !entity.evidence_refs.is_empty());
        projected
            .transcript_sources
            .retain(|source| allowed.contains(&source.display_citation()));
        projected.evidence_count =
            u32::try_from(projected.supporting_citations.len()).unwrap_or(u32::MAX);
        // A visual-derived owner is indivisible. Removing its last admissible
        // transcript source also removes every readable fact and facet value.
        if !projected.perception_sources.is_empty()
            && !self.transcript_sources.is_empty()
            && projected.transcript_sources.len() != self.transcript_sources.len()
        {
            projected = projected.redact_perception_derived();
        }
        projected
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LongTermMemoryDraft {
    pub kind: LongTermMemoryKind,
    pub topic: String,
    pub content: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub privacy: MemoryPrivacyClass,
    #[serde(default)]
    pub source_chat_id: Option<String>,
    #[serde(default)]
    pub source_type: Option<LongTermMemorySourceType>,
    #[serde(default)]
    pub source_scope: Option<LongTermMemorySourceScope>,
    pub subject_visibility: MemorySubjectVisibilityPolicy,
    pub provenance: LongTermMemoryProvenance,
    #[serde(default)]
    pub confidence: Option<LongTermMemoryConfidence>,
    #[serde(default)]
    pub freshness: Option<LongTermMemoryFreshness>,
    #[serde(default)]
    pub stale_hint: Option<LongTermMemoryStaleHint>,
    #[serde(default)]
    pub supporting_citations: Vec<String>,
    pub canonical_entities: Vec<CanonicalEntityRef>,
    #[serde(default)]
    pub evidence_count: Option<u32>,
    #[serde(default)]
    pub observed_at: Option<u64>,
    #[serde(default)]
    pub source_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub governed_evidence_refs: Vec<GovernedOwnerRevisionRef>,
}

/// 长期记忆槽位键，用于更新/删除同一条结构化记忆。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LongTermMemorySlot {
    pub kind: LongTermMemoryKind,
    pub topic: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LongTermMemoryQuery {
    #[serde(default)]
    pub kind: Option<LongTermMemoryKind>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub source_scope: Option<LongTermMemorySourceScope>,
    #[serde(default)]
    pub source_chat_id: Option<String>,
    #[serde(default)]
    pub freshness: Option<LongTermMemoryFreshness>,
    #[serde(default)]
    pub include_stale: bool,
    #[serde(default)]
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LongTermMemorySlotLookup {
    pub slot: LongTermMemorySlot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<LongTermMemoryEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nearby_candidates: Vec<LongTermMemoryEntry>,
}

impl LongTermMemoryDraft {
    /// 规范化草稿：裁剪长度、去重关键词、忽略空内容。
    pub fn normalized(&self) -> Option<Self> {
        self.normalized_with_rejection().ok()
    }

    fn normalized_with_rejection(&self) -> std::result::Result<Self, LongTermMemoryEntryRejection> {
        let topic = normalize_topic(self.topic.trim());
        if topic.is_empty() {
            return Err(LongTermMemoryEntryRejection::InvalidDraft);
        }
        let content = truncate_utf8_bytes(self.content.trim(), MAX_LONG_TERM_MEMORY_CONTENT_LEN);
        if content.is_empty() {
            return Err(LongTermMemoryEntryRejection::InvalidDraft);
        }
        let mut keywords =
            Vec::with_capacity(self.keywords.len().min(MAX_LONG_TERM_MEMORY_KEYWORDS));
        for raw in &self.keywords {
            let normalized = truncate_utf8_bytes(
                raw.trim().to_lowercase().as_str(),
                MAX_LONG_TERM_MEMORY_KEYWORD_LEN,
            );
            if normalized.len() < 2 || keywords.iter().any(|item| item == &normalized) {
                continue;
            }
            keywords.push(normalized);
            if keywords.len() >= MAX_LONG_TERM_MEMORY_KEYWORDS {
                break;
            }
        }
        if self
            .supporting_citations
            .iter()
            .any(|citation| citation.trim().len() > MAX_LONG_TERM_MEMORY_CITATION_LEN)
        {
            return Err(LongTermMemoryEntryRejection::InvalidDraft);
        }
        let supporting_citations = normalize_supporting_citations(&self.supporting_citations);
        let canonical_entities =
            normalize_canonical_entities(&self.canonical_entities, &supporting_citations)?;
        if self.subject_visibility.validate_canonical().is_err() {
            return Err(LongTermMemoryEntryRejection::InvalidDraft);
        }
        if self.governed_evidence_refs.len() > MAX_LONG_TERM_GOVERNED_EVIDENCE_REFS
            || self.governed_evidence_refs.iter().any(|evidence| {
                !evidence.is_valid()
                    || evidence.owner_ref.owner_plane != GovernedMemoryOwnerPlane::EvidenceDocument
            })
        {
            return Err(LongTermMemoryEntryRejection::InvalidDraft);
        }
        let mut governed_evidence_refs = self.governed_evidence_refs.clone();
        governed_evidence_refs.compact_sort();
        governed_evidence_refs.dedup();
        Ok(Self {
            kind: self.kind.clone(),
            topic,
            content,
            keywords,
            privacy: self.privacy,
            source_chat_id: self
                .source_chat_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            source_type: self.source_type,
            source_scope: self.source_scope,
            subject_visibility: self.subject_visibility.clone(),
            provenance: self.provenance,
            confidence: self.confidence,
            freshness: self.freshness,
            stale_hint: self.stale_hint,
            supporting_citations,
            canonical_entities,
            evidence_count: self.evidence_count.filter(|value| *value > 0),
            observed_at: self.observed_at.filter(|value| *value > 0),
            source_revision: self.source_revision.filter(|value| *value > 0),
            governed_evidence_refs,
        })
    }

    pub fn stable_id(&self) -> Option<String> {
        let normalized = self.normalized()?;
        stable_id_for_kind_topic(&normalized.kind, &normalized.topic)
    }
}

impl LongTermMemorySlot {
    pub fn normalized(&self) -> Option<Self> {
        let topic = normalize_topic(self.topic.trim());
        if topic.is_empty() {
            return None;
        }
        Some(Self {
            kind: self.kind.clone(),
            topic,
        })
    }

    pub fn stable_id(&self) -> Option<String> {
        let normalized = self.normalized()?;
        stable_id_for_kind_topic(&normalized.kind, &normalized.topic)
    }
}

impl LongTermMemoryQuery {
    pub fn normalized(&self) -> Self {
        Self {
            kind: self.kind.clone(),
            topic: self
                .topic
                .as_deref()
                .map(normalize_topic)
                .filter(|value| !value.is_empty()),
            source_scope: self.source_scope,
            source_chat_id: self
                .source_chat_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            freshness: self.freshness,
            include_stale: self.include_stale,
            limit: self.limit.clamp(1, MAX_LONG_TERM_MEMORY_ITEMS),
        }
    }

    pub fn filter_sort_entries(
        &self,
        entries: Vec<LongTermMemoryEntry>,
        now_secs: u64,
    ) -> Vec<LongTermMemoryEntry> {
        let mut entries = self.filter_sort_all_entries(entries, now_secs);
        entries.truncate(self.normalized().limit);
        entries
    }

    /// The control catalog owns pagination; query.limit is a recall budget, not a catalog cap.
    pub fn filter_sort_all_entries(
        &self,
        mut entries: Vec<LongTermMemoryEntry>,
        now_secs: u64,
    ) -> Vec<LongTermMemoryEntry> {
        let normalized = self.normalized();
        entries.retain(|entry| !entry.content.is_empty());
        entries.retain(|entry| long_term_memory_matches_query(entry, &normalized, now_secs));
        entries.compact_sort_by(|left, right| {
            compare_long_term_memory_query_results(left, right, &normalized)
        });
        entries
    }
}

fn stable_id_for_kind_topic(kind: &LongTermMemoryKind, topic: &str) -> Option<String> {
    if topic.is_empty() {
        return None;
    }
    let mut hasher = DefaultHasher::new();
    kind.hash(&mut hasher);
    0x517c_c1b7_u32.hash(&mut hasher);
    topic.hash(&mut hasher);
    let mut id = String::with_capacity(20);
    id.push_str("ltm-");
    id.push_str(&format!("{:016x}", hasher.finish()));
    Some(id)
}

fn normalize_supporting_citations(values: &[String]) -> Vec<String> {
    let mut citations =
        Vec::with_capacity(values.len().min(MAX_LONG_TERM_MEMORY_SUPPORTING_CITATIONS));
    for raw in values {
        let normalized = raw.trim().to_string();
        if normalized.is_empty() || citations.iter().any(|item| item == &normalized) {
            continue;
        }
        citations.push(normalized);
        if citations.len() >= MAX_LONG_TERM_MEMORY_SUPPORTING_CITATIONS {
            break;
        }
    }
    citations
}

fn normalize_entity_display(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_entity_id(value: &str) -> String {
    normalize_entity_display(value).to_lowercase()
}

fn normalize_canonical_entities(
    values: &[CanonicalEntityRef],
    supporting_citations: &[String],
) -> std::result::Result<Vec<CanonicalEntityRef>, LongTermMemoryEntryRejection> {
    let citation_groups = supporting_citations
        .iter()
        .filter_map(|citation| canonical_evidence_ref_from_source(citation))
        .map(|evidence| evidence.canonical_evidence_group)
        .collect::<HashSet<_>>();
    let mut entities: Vec<CanonicalEntityRef> = Vec::new();
    for raw in values {
        let canonical_id = normalize_entity_id(&raw.key.canonical_id);
        let display_label = raw
            .display_label
            .as_deref()
            .map(normalize_entity_display)
            .filter(|label| !label.is_empty());
        if canonical_id.is_empty() {
            return Err(LongTermMemoryEntryRejection::InvalidCanonicalEntity);
        }
        let mut aliases = Vec::new();
        let display_key = display_label.as_deref().map(str::to_lowercase);
        for alias in &raw.aliases {
            let alias = normalize_entity_display(alias);
            let alias_key = alias.to_lowercase();
            if alias.is_empty()
                || display_key.as_deref() == Some(alias_key.as_str())
                || alias_key == canonical_id
                || aliases
                    .iter()
                    .any(|existing: &String| existing.to_lowercase() == alias_key)
            {
                continue;
            }
            aliases.push(alias);
        }
        let mut evidence_refs = Vec::new();
        for supplied in &raw.evidence_refs {
            let Some(recomputed) = canonical_evidence_ref_from_source(&supplied.source_ref) else {
                return Err(LongTermMemoryEntryRejection::InvalidCanonicalEntity);
            };
            if supplied.source_ref != recomputed.source_ref
                || supplied.canonical_evidence_group != recomputed.canonical_evidence_group
                || supplied.source_kind != recomputed.source_kind
                || supplied.source_authority_score != recomputed.source_authority_score
                || !citation_groups.contains(&recomputed.canonical_evidence_group)
            {
                return Err(LongTermMemoryEntryRejection::InvalidCanonicalEntity);
            }
            if supplied
                .evidence_family_group
                .as_ref()
                .is_some_and(|family| {
                    CanonicalRecallEvidenceFamilyGroup::from_canonical(family.clone()).is_none()
                })
            {
                return Err(LongTermMemoryEntryRejection::InvalidCanonicalEntity);
            }
            let normalized = CanonicalEvidenceRef {
                evidence_family_group: supplied.evidence_family_group.clone(),
                ..recomputed
            };
            if !evidence_refs
                .iter()
                .any(|existing: &CanonicalEvidenceRef| existing == &normalized)
            {
                evidence_refs.push(normalized);
            }
        }
        if evidence_refs.is_empty() {
            return Err(LongTermMemoryEntryRejection::InvalidCanonicalEntity);
        }
        let key = CanonicalEntityKey {
            kind: raw.key.kind,
            canonical_id,
        };
        if let Some(existing) = entities.iter_mut().find(|entity| entity.key == key) {
            match (&existing.display_label, &display_label) {
                (Some(current), Some(incoming)) if !current.eq_ignore_ascii_case(incoming) => {
                    return Err(LongTermMemoryEntryRejection::EntityLabelConflict)
                }
                (None, Some(_)) => existing.display_label = display_label,
                _ => {}
            }
            merge_entity_aliases_and_evidence(existing, &aliases, &evidence_refs);
            continue;
        }
        entities.push(CanonicalEntityRef {
            key,
            display_label,
            aliases,
            evidence_refs,
        });
    }
    entities.compact_sort_by(|left, right| left.key.cmp(&right.key));
    Ok(entities)
}

fn merge_entity_aliases_and_evidence(
    existing: &mut CanonicalEntityRef,
    aliases: &[String],
    evidence_refs: &[CanonicalEvidenceRef],
) {
    for alias in aliases {
        if !existing
            .aliases
            .iter()
            .any(|value| value.eq_ignore_ascii_case(alias))
        {
            existing.aliases.push(alias.clone());
        }
    }
    for evidence in evidence_refs {
        if !existing.evidence_refs.iter().any(|value| value == evidence) {
            existing.evidence_refs.push(evidence.clone());
        }
    }
}

fn effective_evidence_count(citation_count: usize, evidence_count: u32) -> u32 {
    evidence_count.max(citation_count as u32)
}

fn stale_hint_rank(hint: LongTermMemoryStaleHint) -> u8 {
    match hint {
        LongTermMemoryStaleHint::None => 0,
        LongTermMemoryStaleHint::ReviewBeforeUse => 1,
        LongTermMemoryStaleHint::VerifyAgainstCurrentState => 2,
    }
}

fn strictest_stale_hint(
    left: LongTermMemoryStaleHint,
    right: LongTermMemoryStaleHint,
) -> LongTermMemoryStaleHint {
    if stale_hint_rank(left) >= stale_hint_rank(right) {
        left
    } else {
        right
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LongTermMemoryResolvedMeta {
    source_type: LongTermMemorySourceType,
    source_scope: LongTermMemorySourceScope,
    confidence: LongTermMemoryConfidence,
    freshness: LongTermMemoryFreshness,
    stale_hint: LongTermMemoryStaleHint,
}

fn infer_long_term_memory_source_scope(
    kind: &LongTermMemoryKind,
    source_chat_id: Option<&str>,
    requested: Option<LongTermMemorySourceScope>,
) -> LongTermMemorySourceScope {
    match requested {
        Some(LongTermMemorySourceScope::Chat) if source_chat_id.is_some() => {
            LongTermMemorySourceScope::Chat
        }
        Some(LongTermMemorySourceScope::Chat) => match kind {
            LongTermMemoryKind::Project | LongTermMemoryKind::Task => {
                LongTermMemorySourceScope::User
            }
            LongTermMemoryKind::Fact => LongTermMemorySourceScope::World,
            LongTermMemoryKind::Preference
            | LongTermMemoryKind::Profile
            | LongTermMemoryKind::Relationship
            | LongTermMemoryKind::Constraint => LongTermMemorySourceScope::User,
        },
        Some(scope) => scope,
        None => match kind {
            LongTermMemoryKind::Project | LongTermMemoryKind::Task if source_chat_id.is_some() => {
                LongTermMemorySourceScope::Chat
            }
            LongTermMemoryKind::Fact => LongTermMemorySourceScope::World,
            LongTermMemoryKind::Preference
            | LongTermMemoryKind::Profile
            | LongTermMemoryKind::Relationship
            | LongTermMemoryKind::Constraint
            | LongTermMemoryKind::Project
            | LongTermMemoryKind::Task => LongTermMemorySourceScope::User,
        },
    }
}

fn infer_long_term_memory_confidence(
    kind: &LongTermMemoryKind,
    source_type: LongTermMemorySourceType,
    requested: Option<LongTermMemoryConfidence>,
) -> LongTermMemoryConfidence {
    requested.unwrap_or(match source_type {
        LongTermMemorySourceType::ManualTool => LongTermMemoryConfidence::High,
        LongTermMemorySourceType::ExternalObservation => LongTermMemoryConfidence::Medium,
        LongTermMemorySourceType::SystemRuntime => LongTermMemoryConfidence::Medium,
        LongTermMemorySourceType::Conversation => match kind {
            LongTermMemoryKind::Preference
            | LongTermMemoryKind::Profile
            | LongTermMemoryKind::Constraint => LongTermMemoryConfidence::High,
            LongTermMemoryKind::Relationship
            | LongTermMemoryKind::Project
            | LongTermMemoryKind::Task
            | LongTermMemoryKind::Fact => LongTermMemoryConfidence::Medium,
        },
    })
}

fn infer_long_term_memory_freshness(
    kind: &LongTermMemoryKind,
    requested: Option<LongTermMemoryFreshness>,
) -> LongTermMemoryFreshness {
    requested.unwrap_or(match kind {
        LongTermMemoryKind::Task => LongTermMemoryFreshness::Volatile,
        LongTermMemoryKind::Project
        | LongTermMemoryKind::Relationship
        | LongTermMemoryKind::Fact => LongTermMemoryFreshness::Dynamic,
        LongTermMemoryKind::Preference
        | LongTermMemoryKind::Profile
        | LongTermMemoryKind::Constraint => LongTermMemoryFreshness::Stable,
    })
}

fn infer_long_term_memory_stale_hint(
    freshness: LongTermMemoryFreshness,
    requested: Option<LongTermMemoryStaleHint>,
) -> LongTermMemoryStaleHint {
    requested.unwrap_or(match freshness {
        LongTermMemoryFreshness::Stable => LongTermMemoryStaleHint::None,
        LongTermMemoryFreshness::Dynamic => LongTermMemoryStaleHint::ReviewBeforeUse,
        LongTermMemoryFreshness::Volatile => LongTermMemoryStaleHint::VerifyAgainstCurrentState,
    })
}

fn resolve_long_term_memory_meta(draft: &LongTermMemoryDraft) -> LongTermMemoryResolvedMeta {
    let source_type = draft
        .source_type
        .unwrap_or(LongTermMemorySourceType::Conversation);
    let source_scope = infer_long_term_memory_source_scope(
        &draft.kind,
        draft.source_chat_id.as_deref(),
        draft.source_scope,
    );
    let freshness = infer_long_term_memory_freshness(&draft.kind, draft.freshness);
    let confidence = infer_long_term_memory_confidence(&draft.kind, source_type, draft.confidence);
    let stale_hint = infer_long_term_memory_stale_hint(freshness, draft.stale_hint);
    LongTermMemoryResolvedMeta {
        source_type,
        source_scope,
        confidence,
        freshness,
        stale_hint,
    }
}

fn resolve_long_term_memory_meta_for_existing(
    draft: &LongTermMemoryDraft,
    existing: &LongTermMemoryEntry,
) -> LongTermMemoryResolvedMeta {
    let source_type = draft.source_type.unwrap_or(existing.source_type);
    let source_scope = draft.source_scope.unwrap_or(existing.source_scope);
    let freshness = infer_long_term_memory_freshness(&draft.kind, draft.freshness);
    LongTermMemoryResolvedMeta {
        source_type,
        source_scope,
        confidence: infer_long_term_memory_confidence(&draft.kind, source_type, draft.confidence),
        freshness,
        stale_hint: infer_long_term_memory_stale_hint(freshness, draft.stale_hint),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongTermMemoryEntryRejection {
    InvalidDraft,
    InvalidCanonicalEntity,
    EntityLabelConflict,
    SlotMismatch,
    PrivacyTransitionRequiresControl,
    SubjectVisibilityTransitionRequiresControl,
    SourcePredatesExplicitControl,
    FactualSourceAuthorityRequired,
    OlderSourceRevision,
    SourceRevisionConflict,
    OlderObservation,
    LowerConfidenceContent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LongTermMemoryEntryPlan {
    Created(LongTermMemoryEntry),
    Updated(LongTermMemoryEntry),
    Noop,
    Rejected(LongTermMemoryEntryRejection),
}

impl LongTermMemoryEntryPlan {
    pub fn changed_entry(&self) -> Option<&LongTermMemoryEntry> {
        match self {
            Self::Created(entry) | Self::Updated(entry) => Some(entry),
            Self::Noop | Self::Rejected(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LongTermMemoryOwnerMutation {
    Correct(Box<LongTermMemoryDraft>),
    MarkStale(LongTermMemoryStaleHint),
    ChangeScope {
        source_scope: LongTermMemorySourceScope,
        subject_visibility: MemorySubjectVisibilityPolicy,
    },
    ChangePrivacy(MemoryPrivacyClass),
    CompactEvidenceMetadata {
        supporting_citations: Vec<String>,
        evidence_count: u32,
    },
}

fn long_term_memory_entry_from_normalized_draft(
    normalized: LongTermMemoryDraft,
    id: String,
    now_secs: u64,
) -> LongTermMemoryEntry {
    let meta = resolve_long_term_memory_meta(&normalized);
    let observed_at = normalized.observed_at.unwrap_or(now_secs);
    let supporting_citations = normalized.supporting_citations;
    let evidence_count = effective_evidence_count(
        supporting_citations.len(),
        normalized.evidence_count.unwrap_or(0),
    );
    LongTermMemoryEntry {
        transcript_sources: Vec::new(),
        perception_sources: Vec::new(),
        control_barrier_scope_revision: None,

        id,
        kind: normalized.kind,
        topic: normalized.topic,
        content: normalized.content,
        keywords: normalized.keywords,
        privacy: normalized.privacy,
        source_chat_id: normalized.source_chat_id,
        source_type: meta.source_type,
        source_scope: meta.source_scope,
        subject_visibility: normalized.subject_visibility,
        provenance: normalized.provenance,
        confidence: meta.confidence,
        freshness: meta.freshness,
        stale_hint: meta.stale_hint,
        supporting_citations,
        canonical_entities: normalized.canonical_entities,
        evidence_count,
        created_at: now_secs,
        updated_at: now_secs,
        observed_at,
        last_confirmed_at: None,
        source_revision: normalized.source_revision,
        owner_revision: 1,
        last_used_at: 0,
    }
}

fn source_lineage_matches(
    existing: &LongTermMemoryEntry,
    effective_source_chat_id: &Option<String>,
    meta: LongTermMemoryResolvedMeta,
) -> bool {
    existing.source_chat_id == *effective_source_chat_id
        && existing.source_type == meta.source_type
        && existing.source_scope == meta.source_scope
}

fn source_payload_matches(
    existing: &LongTermMemoryEntry,
    normalized: &LongTermMemoryDraft,
    effective_source_chat_id: &Option<String>,
    meta: LongTermMemoryResolvedMeta,
    now_secs: u64,
) -> bool {
    let observed_at = normalized.observed_at.unwrap_or(now_secs);
    let evidence_count = effective_evidence_count(
        normalized.supporting_citations.len(),
        normalized.evidence_count.unwrap_or(0),
    );
    existing.kind == normalized.kind
        && existing.topic == normalized.topic
        && existing.content == normalized.content
        && existing.keywords == normalized.keywords
        && existing.privacy == normalized.privacy
        && existing.source_chat_id == *effective_source_chat_id
        && existing.source_type == meta.source_type
        && existing.source_scope == meta.source_scope
        && existing.subject_visibility == normalized.subject_visibility
        && existing.provenance == normalized.provenance
        && existing.confidence == meta.confidence
        && existing.freshness == meta.freshness
        && existing.stale_hint == meta.stale_hint
        && existing.supporting_citations == normalized.supporting_citations
        && existing.canonical_entities == normalized.canonical_entities
        && existing.evidence_count == evidence_count
        && existing.observed_at == observed_at
        && existing.source_revision == normalized.source_revision
}

fn merge_same_content_entities(
    existing: &mut Vec<CanonicalEntityRef>,
    incoming: &[CanonicalEntityRef],
) -> std::result::Result<(), LongTermMemoryEntryRejection> {
    for entity in incoming {
        if let Some(current) = existing.iter_mut().find(|value| value.key == entity.key) {
            match (&current.display_label, &entity.display_label) {
                (Some(current), Some(incoming)) if !current.eq_ignore_ascii_case(incoming) => {
                    return Err(LongTermMemoryEntryRejection::EntityLabelConflict)
                }
                (None, Some(_)) => current.display_label = entity.display_label.clone(),
                _ => {}
            }
            merge_entity_aliases_and_evidence(current, &entity.aliases, &entity.evidence_refs);
        } else {
            existing.push(entity.clone());
        }
    }
    existing.compact_sort_by(|left, right| left.key.cmp(&right.key));
    Ok(())
}

pub fn validate_long_term_factual_admission(
    barrier: Option<u64>,
    admission: Option<u64>,
) -> std::result::Result<(), LongTermMemoryEntryRejection> {
    match (barrier, admission) {
        (Some(barrier), Some(admission)) if admission < barrier => {
            Err(LongTermMemoryEntryRejection::SourcePredatesExplicitControl)
        }
        (Some(_), None) => Err(LongTermMemoryEntryRejection::FactualSourceAuthorityRequired),
        _ => Ok(()),
    }
}

pub fn plan_long_term_memory_upsert(
    existing: Option<&LongTermMemoryEntry>,
    draft: &LongTermMemoryDraft,
    now_secs: u64,
    factual_admission_revision: Option<u64>,
) -> LongTermMemoryEntryPlan {
    let normalized = match draft.normalized_with_rejection() {
        Ok(normalized) => normalized,
        Err(reason) => return LongTermMemoryEntryPlan::Rejected(reason),
    };
    let Some(id) = normalized.stable_id() else {
        return LongTermMemoryEntryPlan::Rejected(LongTermMemoryEntryRejection::InvalidDraft);
    };
    let Some(existing) = existing else {
        return LongTermMemoryEntryPlan::Created(long_term_memory_entry_from_normalized_draft(
            normalized, id, now_secs,
        ));
    };
    if let Err(reason) = validate_long_term_factual_admission(
        existing.control_barrier_scope_revision,
        factual_admission_revision,
    ) {
        return LongTermMemoryEntryPlan::Rejected(reason);
    }
    if existing.kind != normalized.kind || existing.topic != normalized.topic {
        return LongTermMemoryEntryPlan::Rejected(LongTermMemoryEntryRejection::SlotMismatch);
    }
    if existing.privacy != normalized.privacy {
        return LongTermMemoryEntryPlan::Rejected(
            LongTermMemoryEntryRejection::PrivacyTransitionRequiresControl,
        );
    }
    if existing.subject_visibility != normalized.subject_visibility {
        return LongTermMemoryEntryPlan::Rejected(
            LongTermMemoryEntryRejection::SubjectVisibilityTransitionRequiresControl,
        );
    }
    let meta = resolve_long_term_memory_meta_for_existing(&normalized, existing);
    let effective_source_chat_id = normalized
        .source_chat_id
        .clone()
        .or_else(|| existing.source_chat_id.clone());
    let same_lineage = source_lineage_matches(existing, &effective_source_chat_id, meta);
    if same_lineage {
        if let (Some(current), Some(incoming)) =
            (existing.source_revision, normalized.source_revision)
        {
            if incoming < current {
                return LongTermMemoryEntryPlan::Rejected(
                    LongTermMemoryEntryRejection::OlderSourceRevision,
                );
            }
            if incoming == current {
                return if source_payload_matches(
                    existing,
                    &normalized,
                    &effective_source_chat_id,
                    meta,
                    now_secs,
                ) {
                    LongTermMemoryEntryPlan::Noop
                } else {
                    LongTermMemoryEntryPlan::Rejected(
                        LongTermMemoryEntryRejection::SourceRevisionConflict,
                    )
                };
            }
        }
    }

    let incoming_observed_at = normalized.observed_at.unwrap_or(now_secs);
    let incoming_is_older = same_lineage
        && normalized.source_revision.is_none()
        && incoming_observed_at > 0
        && existing.observed_at > incoming_observed_at;
    let content_changed = existing.content != normalized.content;
    if content_changed && incoming_is_older {
        return LongTermMemoryEntryPlan::Rejected(LongTermMemoryEntryRejection::OlderObservation);
    }
    if content_changed && confidence_rank(meta.confidence) < confidence_rank(existing.confidence) {
        return LongTermMemoryEntryPlan::Rejected(
            LongTermMemoryEntryRejection::LowerConfidenceContent,
        );
    }

    let incoming_evidence_count = effective_evidence_count(
        normalized.supporting_citations.len(),
        normalized.evidence_count.unwrap_or(0),
    );
    let mut next = existing.clone();
    if content_changed {
        next.content = normalized.content.clone();
        next.keywords = normalized.keywords.clone();
        next.supporting_citations = normalized.supporting_citations.clone();
        next.canonical_entities = normalized.canonical_entities.clone();
        next.evidence_count = incoming_evidence_count;
        next.last_confirmed_at = None;
        next.provenance = normalized.provenance;
    } else {
        for keyword in &normalized.keywords {
            if !next.keywords.iter().any(|value| value == keyword) {
                next.keywords.push(keyword.clone());
            }
        }
        next.keywords.truncate(MAX_LONG_TERM_MEMORY_KEYWORDS);
        let previous_citation_count = next.supporting_citations.len();
        for citation in &normalized.supporting_citations {
            if !next
                .supporting_citations
                .iter()
                .any(|value| value == citation)
            {
                next.supporting_citations.push(citation.clone());
            }
        }
        next.supporting_citations
            .truncate(MAX_LONG_TERM_MEMORY_SUPPORTING_CITATIONS);
        let added_citations = next
            .supporting_citations
            .len()
            .saturating_sub(previous_citation_count) as u32;
        next.evidence_count = next
            .evidence_count
            .saturating_add(added_citations)
            .max(incoming_evidence_count);
        if incoming_is_older {
            next.provenance = existing.provenance;
            next.last_confirmed_at = existing.last_confirmed_at;
        } else {
            next.provenance = normalized.provenance;
            next.last_confirmed_at = if normalized.provenance == existing.provenance {
                existing.last_confirmed_at
            } else {
                None
            };
        }
        if let Err(reason) = merge_same_content_entities(
            &mut next.canonical_entities,
            &normalized.canonical_entities,
        ) {
            return LongTermMemoryEntryPlan::Rejected(reason);
        }
    }
    if !incoming_is_older {
        next.source_chat_id = effective_source_chat_id;
        next.source_type = meta.source_type;
        next.source_scope = meta.source_scope;
        next.confidence = meta.confidence;
        next.freshness = meta.freshness;
        next.stale_hint = meta.stale_hint;
        next.observed_at = incoming_observed_at;
    }
    next.source_revision = if same_lineage && normalized.source_revision.is_none() {
        existing.source_revision
    } else {
        normalized.source_revision
    };
    if next == *existing {
        return LongTermMemoryEntryPlan::Noop;
    }
    next.updated_at = now_secs;
    next.owner_revision = existing.owner_revision.saturating_add(1).max(1);
    LongTermMemoryEntryPlan::Updated(next)
}

pub fn plan_long_term_memory_owner_mutation(
    existing: &LongTermMemoryEntry,
    mutation: &LongTermMemoryOwnerMutation,
    now_secs: u64,
) -> LongTermMemoryEntryPlan {
    let force_revision = matches!(mutation, LongTermMemoryOwnerMutation::Correct(_));
    let mut next = existing.clone();
    match mutation {
        LongTermMemoryOwnerMutation::Correct(replacement) => {
            let normalized = match replacement.normalized_with_rejection() {
                Ok(normalized) => normalized,
                Err(reason) => return LongTermMemoryEntryPlan::Rejected(reason),
            };
            if normalized.stable_id().as_deref() != Some(existing.id.as_str()) {
                return LongTermMemoryEntryPlan::Rejected(
                    LongTermMemoryEntryRejection::SlotMismatch,
                );
            }
            if normalized.privacy != existing.privacy {
                return LongTermMemoryEntryPlan::Rejected(
                    LongTermMemoryEntryRejection::PrivacyTransitionRequiresControl,
                );
            }
            if normalized.subject_visibility != existing.subject_visibility {
                return LongTermMemoryEntryPlan::Rejected(
                    LongTermMemoryEntryRejection::SubjectVisibilityTransitionRequiresControl,
                );
            }
            let meta = resolve_long_term_memory_meta_for_existing(&normalized, existing);
            let content_changed = next.content != normalized.content;
            next.content = normalized.content;
            next.keywords = normalized.keywords;
            next.confidence = meta.confidence;
            next.freshness = meta.freshness;
            next.stale_hint = meta.stale_hint;
            next.observed_at = normalized.observed_at.unwrap_or(next.observed_at);
            next.provenance = normalized.provenance;
            next.last_confirmed_at = None;
            if content_changed {
                next.supporting_citations = normalized.supporting_citations;
                next.canonical_entities = normalized.canonical_entities;
                next.evidence_count = effective_evidence_count(
                    next.supporting_citations.len(),
                    normalized.evidence_count.unwrap_or(0),
                );
            } else {
                for citation in normalized.supporting_citations {
                    if !next
                        .supporting_citations
                        .iter()
                        .any(|value| value == &citation)
                    {
                        next.supporting_citations.push(citation);
                    }
                }
                next.supporting_citations
                    .truncate(MAX_LONG_TERM_MEMORY_SUPPORTING_CITATIONS);
                if let Err(reason) = merge_same_content_entities(
                    &mut next.canonical_entities,
                    &normalized.canonical_entities,
                ) {
                    return LongTermMemoryEntryPlan::Rejected(reason);
                }
                next.evidence_count = effective_evidence_count(
                    next.supporting_citations.len(),
                    next.evidence_count
                        .max(normalized.evidence_count.unwrap_or(0)),
                );
            }
        }
        LongTermMemoryOwnerMutation::MarkStale(stale_hint) => next.stale_hint = *stale_hint,
        LongTermMemoryOwnerMutation::ChangeScope {
            source_scope,
            subject_visibility,
        } => {
            if subject_visibility.validate_canonical().is_err() {
                return LongTermMemoryEntryPlan::Rejected(
                    LongTermMemoryEntryRejection::InvalidDraft,
                );
            }
            next.source_scope = *source_scope;
            next.subject_visibility = subject_visibility.clone();
        }
        LongTermMemoryOwnerMutation::ChangePrivacy(privacy) => next.privacy = *privacy,
        LongTermMemoryOwnerMutation::CompactEvidenceMetadata {
            supporting_citations,
            evidence_count,
        } => {
            next.supporting_citations = normalize_supporting_citations(supporting_citations);
            next.evidence_count =
                effective_evidence_count(next.supporting_citations.len(), *evidence_count);
        }
    }
    next.source_revision = existing.source_revision;
    if next == *existing && !force_revision {
        return LongTermMemoryEntryPlan::Noop;
    }
    next.updated_at = now_secs;
    next.owner_revision = existing.owner_revision.saturating_add(1).max(1);
    LongTermMemoryEntryPlan::Updated(next)
}

pub(crate) fn long_term_memory_entry_from_draft(
    draft: &LongTermMemoryDraft,
    id: String,
    now_secs: u64,
) -> Option<LongTermMemoryEntry> {
    let normalized = draft.normalized_with_rejection().ok()?;
    Some(long_term_memory_entry_from_normalized_draft(
        normalized, id, now_secs,
    ))
}

/// 结构化长期记忆存储接口。实现负责持久化、去重与轻量召回。
pub trait LongTermMemoryStore: Send + Sync {
    fn factual_admission_revision(&self, _draft: &LongTermMemoryDraft) -> Result<Option<u64>> {
        Ok(None)
    }
    fn factual_deletion_admission_revision(
        &self,
        _entry: &LongTermMemoryEntry,
    ) -> Result<Option<u64>> {
        Ok(None)
    }

    fn upsert_many(&self, drafts: &[LongTermMemoryDraft], now_secs: u64) -> Result<usize>;
    fn create_exact_owner(&self, _entry: &LongTermMemoryEntry) -> Result<()> {
        Err(Error::config(
            "long_term_exact_owner_create_unsupported",
            "long-term store does not support exact governed owner creation",
        ))
    }
    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>>;
    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>>;
    fn mutate_owner(
        &self,
        _id: &str,
        _mutation: &LongTermMemoryOwnerMutation,
        _now_secs: u64,
    ) -> Result<LongTermMemoryEntryPlan> {
        Err(Error::config(
            "long_term_owner_mutation_unsupported",
            "long-term store does not support owner mutation",
        ))
    }
    fn get_slot(&self, slot: &LongTermMemorySlot) -> Result<Option<LongTermMemoryEntry>> {
        let Some(id) = slot.stable_id() else {
            return Ok(None);
        };
        self.get(&id)
    }
    fn query(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(query.filter_sort_entries(self.list(usize::MAX)?, crate::util::current_unix_secs()))
    }
    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>>;
    fn delete(&self, id: &str) -> Result<bool>;
    fn delete_slot(&self, slot: &LongTermMemorySlot) -> Result<bool>;
    fn count(&self) -> Result<usize>;
}

/// Production-facing long-term owner access. This capability cannot mutate owner state.
pub trait LongTermMemoryReadStore: Send + Sync {
    fn factual_admission_revision(&self, _draft: &LongTermMemoryDraft) -> Result<Option<u64>> {
        Ok(None)
    }
    fn factual_deletion_admission_revision(
        &self,
        _entry: &LongTermMemoryEntry,
    ) -> Result<Option<u64>> {
        Ok(None)
    }

    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>>;
    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>>;
    fn get_slot(&self, slot: &LongTermMemorySlot) -> Result<Option<LongTermMemoryEntry>> {
        let Some(id) = slot.stable_id() else {
            return Ok(None);
        };
        self.get(&id)
    }
    fn query(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(query.filter_sort_entries(self.list(usize::MAX)?, crate::util::current_unix_secs()))
    }
    fn query_all(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        Ok(query.filter_sort_all_entries(self.list(usize::MAX)?, crate::util::current_unix_secs()))
    }
    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>>;
    fn count(&self) -> Result<usize>;
}

impl<T> LongTermMemoryReadStore for T
where
    T: LongTermMemoryStore + ?Sized,
{
    fn factual_admission_revision(&self, draft: &LongTermMemoryDraft) -> Result<Option<u64>> {
        LongTermMemoryStore::factual_admission_revision(self, draft)
    }
    fn factual_deletion_admission_revision(
        &self,
        entry: &LongTermMemoryEntry,
    ) -> Result<Option<u64>> {
        LongTermMemoryStore::factual_deletion_admission_revision(self, entry)
    }

    fn recall(
        &self,
        query: &str,
        source_chat_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<LongTermMemoryEntry>> {
        LongTermMemoryStore::recall(self, query, source_chat_id, limit)
    }

    fn get(&self, id: &str) -> Result<Option<LongTermMemoryEntry>> {
        LongTermMemoryStore::get(self, id)
    }

    fn get_slot(&self, slot: &LongTermMemorySlot) -> Result<Option<LongTermMemoryEntry>> {
        LongTermMemoryStore::get_slot(self, slot)
    }

    fn query(&self, query: &LongTermMemoryQuery) -> Result<Vec<LongTermMemoryEntry>> {
        LongTermMemoryStore::query(self, query)
    }

    fn list(&self, limit: usize) -> Result<Vec<LongTermMemoryEntry>> {
        LongTermMemoryStore::list(self, limit)
    }

    fn count(&self) -> Result<usize> {
        LongTermMemoryStore::count(self)
    }
}

pub fn canonicalize_long_term_memory_entry(
    mut entry: LongTermMemoryEntry,
) -> Option<LongTermMemoryEntry> {
    let topic = normalize_topic(&entry.topic);
    if topic.is_empty() {
        return None;
    }
    entry.topic = topic;
    entry.content = truncate_utf8_bytes(entry.content.trim(), MAX_LONG_TERM_MEMORY_CONTENT_LEN);
    if entry.content.is_empty() {
        return None;
    }
    let mut keywords = Vec::with_capacity(entry.keywords.len().min(MAX_LONG_TERM_MEMORY_KEYWORDS));
    for keyword in entry.keywords {
        let normalized = truncate_utf8_bytes(
            keyword.trim().to_lowercase().as_str(),
            MAX_LONG_TERM_MEMORY_KEYWORD_LEN,
        );
        if normalized.len() < 2 || keywords.iter().any(|item| item == &normalized) {
            continue;
        }
        keywords.push(normalized);
        if keywords.len() >= MAX_LONG_TERM_MEMORY_KEYWORDS {
            break;
        }
    }
    entry.keywords = keywords;
    if entry
        .supporting_citations
        .iter()
        .any(|citation| citation.trim().len() > MAX_LONG_TERM_MEMORY_CITATION_LEN)
    {
        return None;
    }
    entry.supporting_citations = normalize_supporting_citations(&entry.supporting_citations);
    entry.canonical_entities =
        normalize_canonical_entities(&entry.canonical_entities, &entry.supporting_citations)
            .ok()?;
    entry.last_confirmed_at = entry.last_confirmed_at.filter(|value| *value > 0);
    if entry.owner_revision == 0 || entry.source_revision == Some(0) {
        return None;
    }
    entry.evidence_count =
        effective_evidence_count(entry.supporting_citations.len(), entry.evidence_count);
    if entry.updated_at == 0 {
        entry.updated_at = entry.created_at;
    }
    if entry.observed_at == 0 {
        entry.observed_at = entry.updated_at.max(entry.created_at);
    }
    let source_scope = infer_long_term_memory_source_scope(
        &entry.kind,
        entry.source_chat_id.as_deref(),
        Some(entry.source_scope),
    );
    let freshness = infer_long_term_memory_freshness(&entry.kind, Some(entry.freshness));
    let source_type = entry.source_type;
    let confidence =
        infer_long_term_memory_confidence(&entry.kind, source_type, Some(entry.confidence));
    entry.source_type = source_type;
    entry.source_scope = source_scope;
    entry.confidence = confidence;
    entry.freshness = freshness;
    entry.stale_hint = infer_long_term_memory_stale_hint(freshness, Some(entry.stale_hint));
    Some(entry)
}

#[cfg(test)]
mod tests;

mod recall_rendering;
#[allow(unused_imports)]
use self::recall_rendering::age_state_for_entry;
#[allow(unused_imports)]
use self::recall_rendering::build_recent_recall_grounding;
#[allow(unused_imports)]
use self::recall_rendering::collect_match_terms;
#[allow(unused_imports)]
use self::recall_rendering::collect_temporal_anchor_terms;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::compare_long_term_memory_query_results;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::confidence_rank;
#[allow(unused_imports)]
use self::recall_rendering::effective_stale_hint;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::entry_observed_at;
#[allow(unused_imports)]
use self::recall_rendering::evidence_state_for_entry;
#[allow(unused_imports)]
pub use self::recall_rendering::filter_and_rank_long_term_entries;
#[allow(unused_imports)]
use self::recall_rendering::find_nearby_long_term_memory_slot_candidates;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::govern_long_term_memory_entries;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::inspect_long_term_memory_merge_guard;
#[allow(unused_imports)]
use self::recall_rendering::long_term_anchor_is_noise;
#[allow(unused_imports)]
use self::recall_rendering::long_term_anchor_is_temporal;
#[allow(unused_imports)]
use self::recall_rendering::long_term_citation_authority_score;
#[allow(unused_imports)]
use self::recall_rendering::long_term_entity_anchor_score;
#[allow(unused_imports)]
use self::recall_rendering::long_term_entry_retrieval_text;
#[allow(unused_imports)]
use self::recall_rendering::long_term_evidence_quality_score;
#[allow(unused_imports)]
use self::recall_rendering::long_term_governance_recall_score;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::long_term_memory_effective_stale_hint;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::long_term_memory_evidence_state;
#[allow(unused_imports)]
pub use self::recall_rendering::long_term_memory_evidence_summary;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::long_term_memory_matches_query;
#[allow(unused_imports)]
use self::recall_rendering::long_term_source_authority_score;
#[allow(unused_imports)]
use self::recall_rendering::long_term_stale_recall_penalty;
#[allow(unused_imports)]
use self::recall_rendering::long_term_temporal_anchor_score;
#[allow(unused_imports)]
pub use self::recall_rendering::lookup_long_term_memory_slot;
#[allow(unused_imports)]
pub use self::recall_rendering::merge_long_term_memory_entry;
#[allow(unused_imports)]
use self::recall_rendering::nearby_slot_candidate_score;
#[allow(unused_imports)]
use self::recall_rendering::normalize_for_match;
#[allow(unused_imports)]
use self::recall_rendering::normalize_topic;
#[allow(unused_imports)]
pub use self::recall_rendering::parse_explicit_long_term_slot_query;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::query_exactness_priority;
#[allow(unused_imports)]
use self::recall_rendering::recall_chat_affinity_bonus;
#[allow(unused_imports)]
use self::recall_rendering::recall_last_used_bonus;
#[allow(unused_imports)]
pub use self::recall_rendering::recall_long_term_memory_block;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::recall_long_term_memory_block_with_lineage;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::recall_long_term_memory_entries;
#[allow(unused_imports)]
use self::recall_rendering::recall_recency_bonus;
#[allow(unused_imports)]
use self::recall_rendering::recall_scope_priority;
#[allow(unused_imports)]
use self::recall_rendering::render_age_hint;
#[allow(unused_imports)]
pub use self::recall_rendering::render_exact_long_term_memory_block;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::render_exact_long_term_memory_block_with_lineage;
#[allow(unused_imports)]
use self::recall_rendering::render_exact_long_term_memory_block_with_now;
#[allow(unused_imports)]
pub use self::recall_rendering::render_long_term_memory_block;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::render_long_term_memory_block_with_lineage;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::render_long_term_memory_block_with_now;
#[allow(unused_imports)]
use self::recall_rendering::render_long_term_memory_line;
#[allow(unused_imports)]
use self::recall_rendering::reorder_recall_candidates_for_query;
#[allow(unused_imports)]
pub use self::recall_rendering::score_long_term_memory_query_match;
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::score_long_term_memory_recall;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::score_long_term_memory_recall_breakdown;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::select_long_term_recall_entries;
#[allow(unused_imports)]
use self::recall_rendering::truncate_utf8_bytes;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::LongTermMemoryMergeGuardDecision;
#[allow(unused_imports)]
pub(crate) use self::recall_rendering::LongTermRenderedBlock;
#[allow(unused_imports)]
pub use self::recall_rendering::LongTermVisualReplayLineage;
