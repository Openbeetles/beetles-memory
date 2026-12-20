#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

pub(super) fn age_state_for_entry(
    entry: &LongTermMemoryEntry,
    now_secs: u64,
) -> LongTermMemoryAgeState {
    let observed_at = entry_observed_at(entry);
    if now_secs == 0 || observed_at == 0 || observed_at > now_secs {
        return LongTermMemoryAgeState::Current;
    }
    let age_secs = now_secs - observed_at;
    if age_secs >= entry.freshness.stale_after_secs() {
        LongTermMemoryAgeState::Stale
    } else if age_secs >= entry.freshness.aging_after_secs() {
        LongTermMemoryAgeState::Aging
    } else {
        LongTermMemoryAgeState::Current
    }
}

pub(super) fn effective_stale_hint(
    entry: &LongTermMemoryEntry,
    now_secs: u64,
) -> LongTermMemoryStaleHint {
    match age_state_for_entry(entry, now_secs) {
        LongTermMemoryAgeState::Current => entry.stale_hint,
        LongTermMemoryAgeState::Aging => match entry.stale_hint {
            LongTermMemoryStaleHint::None => LongTermMemoryStaleHint::ReviewBeforeUse,
            hint => hint,
        },
        LongTermMemoryAgeState::Stale => LongTermMemoryStaleHint::VerifyAgainstCurrentState,
    }
}

pub(super) fn render_age_hint(entry: &LongTermMemoryEntry, now_secs: u64) -> Option<String> {
    let observed_at = entry_observed_at(entry);
    if now_secs == 0 || observed_at == 0 || observed_at > now_secs {
        return None;
    }
    let age_secs = now_secs - observed_at;
    let prefix = if entry.evidence_count > 0 || !entry.supporting_citations.is_empty() {
        "confirmed"
    } else {
        "updated"
    };
    let value = match age_secs {
        0..=86_400 => format!("{prefix} today"),
        86_401..=604_800 => format!("{prefix} {}d ago", age_secs / 86_400),
        604_801..=5_184_000 => format!("{prefix} {}w ago", age_secs / 604_800),
        _ => format!("{prefix} {}mo ago", age_secs / 2_592_000),
    };
    Some(value)
}

pub(crate) fn entry_observed_at(entry: &LongTermMemoryEntry) -> u64 {
    entry
        .last_confirmed_at
        .unwrap_or(0)
        .max(entry.observed_at)
        .max(entry.updated_at)
        .max(entry.created_at)
}

pub(super) fn evidence_state_for_entry(
    entry: &LongTermMemoryEntry,
    now_secs: u64,
) -> LongTermMemoryEvidenceState {
    let age_state = age_state_for_entry(entry, now_secs);
    let effective_hint = effective_stale_hint(entry, now_secs);
    if matches!(
        effective_hint,
        LongTermMemoryStaleHint::VerifyAgainstCurrentState
    ) || matches!(age_state, LongTermMemoryAgeState::Stale)
    {
        return LongTermMemoryEvidenceState::NeedsReview;
    }
    if matches!(age_state, LongTermMemoryAgeState::Aging) {
        return LongTermMemoryEvidenceState::PossiblyStale;
    }
    if matches!(entry.freshness, LongTermMemoryFreshness::Stable)
        && matches!(
            entry.kind,
            LongTermMemoryKind::Preference
                | LongTermMemoryKind::Profile
                | LongTermMemoryKind::Relationship
                | LongTermMemoryKind::Constraint
                | LongTermMemoryKind::Fact
        )
    {
        return LongTermMemoryEvidenceState::StableFact;
    }
    LongTermMemoryEvidenceState::RecentState
}

pub(crate) fn long_term_memory_evidence_state(
    entry: &LongTermMemoryEntry,
    now_secs: u64,
) -> LongTermMemoryEvidenceState {
    evidence_state_for_entry(entry, now_secs)
}

pub(crate) fn long_term_memory_effective_stale_hint(
    entry: &LongTermMemoryEntry,
    now_secs: u64,
) -> LongTermMemoryStaleHint {
    effective_stale_hint(entry, now_secs)
}

pub fn long_term_memory_evidence_summary(
    entry: &LongTermMemoryEntry,
    now_secs: u64,
) -> LongTermMemoryEvidenceSummary {
    let state = evidence_state_for_entry(entry, now_secs);
    let stale_hint = effective_stale_hint(entry, now_secs);
    let evidence_count =
        effective_evidence_count(entry.supporting_citations.len(), entry.evidence_count);
    let age_summary = render_age_hint(entry, now_secs);
    let mut summary = String::from(state.label());
    summary.push_str("; ");
    summary.push_str(entry.confidence.label());
    summary.push_str("; ");
    summary.push_str(entry.source_scope.label());
    if !matches!(entry.freshness, LongTermMemoryFreshness::Stable) {
        summary.push_str("; ");
        summary.push_str(entry.freshness.label());
    }
    if let Some(label) = stale_hint.label() {
        summary.push_str("; stale_hint=");
        summary.push_str(label);
    }
    if let Some(age_summary) = age_summary.as_deref() {
        summary.push_str("; ");
        summary.push_str(age_summary);
    }
    if evidence_count > 0 {
        summary.push_str("; evidence=");
        summary.push_str(&evidence_count.to_string());
    }
    LongTermMemoryEvidenceSummary {
        state,
        confidence: entry.confidence,
        freshness: entry.freshness,
        stale_hint,
        source_type: entry.source_type,
        source_scope: entry.source_scope,
        evidence_count,
        supporting_citations: entry.supporting_citations.clone(),
        last_confirmed_at: entry.last_confirmed_at,
        last_used_at: entry.last_used_at,
        age_summary,
        summary,
    }
}

pub(crate) fn confidence_rank(confidence: LongTermMemoryConfidence) -> u8 {
    match confidence {
        LongTermMemoryConfidence::Low => 0,
        LongTermMemoryConfidence::Medium => 1,
        LongTermMemoryConfidence::High => 2,
    }
}

pub(crate) fn long_term_memory_matches_query(
    entry: &LongTermMemoryEntry,
    query: &LongTermMemoryQuery,
    now_secs: u64,
) -> bool {
    if let Some(kind) = query.kind.as_ref() {
        if &entry.kind != kind {
            return false;
        }
    }
    if let Some(topic) = query.topic.as_deref() {
        if entry.topic != topic {
            return false;
        }
    }
    if let Some(source_scope) = query.source_scope {
        if entry.source_scope != source_scope {
            return false;
        }
    }
    if let Some(source_chat_id) = query.source_chat_id.as_deref() {
        if entry.source_chat_id.as_deref() != Some(source_chat_id) {
            return false;
        }
    }
    if let Some(freshness) = query.freshness {
        if entry.freshness != freshness {
            return false;
        }
    }
    if !query.include_stale
        && matches!(
            age_state_for_entry(entry, now_secs),
            LongTermMemoryAgeState::Stale
        )
    {
        return false;
    }
    true
}

pub(crate) fn compare_long_term_memory_query_results(
    left: &LongTermMemoryEntry,
    right: &LongTermMemoryEntry,
    query: &LongTermMemoryQuery,
) -> Ordering {
    query_exactness_priority(right, query)
        .cmp(&query_exactness_priority(left, query))
        .then_with(|| confidence_rank(right.confidence).cmp(&confidence_rank(left.confidence)))
        .then_with(|| entry_observed_at(right).cmp(&entry_observed_at(left)))
        .then_with(|| right.updated_at.cmp(&left.updated_at))
        .then_with(|| right.created_at.cmp(&left.created_at))
        .then_with(|| left.id.cmp(&right.id))
}

pub(crate) fn query_exactness_priority(
    entry: &LongTermMemoryEntry,
    query: &LongTermMemoryQuery,
) -> u8 {
    let mut score = 0u8;
    if query
        .topic
        .as_deref()
        .is_some_and(|topic| entry.topic == topic)
    {
        score = score.saturating_add(4);
    }
    if query.kind.as_ref().is_some_and(|kind| &entry.kind == kind) {
        score = score.saturating_add(3);
    }
    if query
        .source_chat_id
        .as_deref()
        .is_some_and(|chat_id| entry.source_chat_id.as_deref() == Some(chat_id))
    {
        score = score.saturating_add(2);
    }
    if query
        .source_scope
        .is_some_and(|source_scope| entry.source_scope == source_scope)
    {
        score = score.saturating_add(1);
    }
    score
}

pub fn merge_long_term_memory_entry(
    existing: &mut LongTermMemoryEntry,
    draft: &LongTermMemoryDraft,
    now_secs: u64,
) -> bool {
    match plan_long_term_memory_upsert(Some(existing), draft, now_secs, None) {
        LongTermMemoryEntryPlan::Updated(entry) => {
            *existing = entry;
            true
        }
        LongTermMemoryEntryPlan::Created(_)
        | LongTermMemoryEntryPlan::Noop
        | LongTermMemoryEntryPlan::Rejected(_) => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LongTermMemoryMergeGuardDecision {
    Allow,
    RejectPrivacyClassTransition,
    RejectOlderObservation,
    RejectLowerConfidenceContent,
}

pub(crate) fn inspect_long_term_memory_merge_guard(
    existing: &LongTermMemoryEntry,
    draft: &LongTermMemoryDraft,
    now_secs: u64,
) -> LongTermMemoryMergeGuardDecision {
    match plan_long_term_memory_upsert(Some(existing), draft, now_secs, None) {
        LongTermMemoryEntryPlan::Rejected(
            LongTermMemoryEntryRejection::PrivacyTransitionRequiresControl,
        ) => LongTermMemoryMergeGuardDecision::RejectPrivacyClassTransition,
        LongTermMemoryEntryPlan::Rejected(LongTermMemoryEntryRejection::LowerConfidenceContent) => {
            LongTermMemoryMergeGuardDecision::RejectLowerConfidenceContent
        }
        LongTermMemoryEntryPlan::Rejected(_) => {
            LongTermMemoryMergeGuardDecision::RejectOlderObservation
        }
        LongTermMemoryEntryPlan::Created(_)
        | LongTermMemoryEntryPlan::Updated(_)
        | LongTermMemoryEntryPlan::Noop => LongTermMemoryMergeGuardDecision::Allow,
    }
}

pub(crate) fn govern_long_term_memory_entries(
    entries: &mut Vec<LongTermMemoryEntry>,
    now_secs: u64,
) -> bool {
    let policy = shared_long_term_governance_policy();
    let original_len = entries.len();
    entries.retain(|entry| !policy.is_stale(entry, now_secs));

    entries.compact_sort_by(|a, b| {
        entry_observed_at(b)
            .cmp(&entry_observed_at(a))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| b.created_at.cmp(&a.created_at))
    });

    let mut preference = 0usize;
    let mut profile = 0usize;
    let mut relationship = 0usize;
    let mut project = 0usize;
    let mut task = 0usize;
    let mut constraint = 0usize;
    let mut fact = 0usize;
    let mut kept = Vec::with_capacity(entries.len().min(MAX_LONG_TERM_MEMORY_ITEMS));
    for entry in entries.drain(..) {
        let used = match entry.kind {
            LongTermMemoryKind::Preference => &mut preference,
            LongTermMemoryKind::Profile => &mut profile,
            LongTermMemoryKind::Relationship => &mut relationship,
            LongTermMemoryKind::Project => &mut project,
            LongTermMemoryKind::Task => &mut task,
            LongTermMemoryKind::Constraint => &mut constraint,
            LongTermMemoryKind::Fact => &mut fact,
        };
        if *used >= policy.kind_budget(&entry.kind) {
            continue;
        }
        *used += 1;
        kept.push(entry);
    }

    if kept.len() > MAX_LONG_TERM_MEMORY_ITEMS {
        kept.truncate(MAX_LONG_TERM_MEMORY_ITEMS);
    }
    let changed = kept.len() != original_len;
    *entries = kept;
    changed
}

pub(crate) fn select_long_term_recall_entries<S>(
    store: &S,
    chat_id: &str,
    user_query: &str,
    summary_text: Option<&str>,
    recent_messages: &[SessionMessage],
    profile: MemoryProfile,
) -> LongTermRecallSelection
where
    S: LongTermMemoryReadStore + ?Sized,
{
    let policy = memory_policy(profile).long_term_recall;
    let desired = policy.desired_entry_count(policy.block_max_len_cap);
    let recall_query = policy.build_recall_query(user_query, summary_text, recent_messages);
    let mut candidates = store
        .recall(
            &recall_query,
            Some(chat_id),
            policy.direct_recall_limit(desired),
        )
        .unwrap_or_default();
    let direct_count = candidates.len();
    let mut used_fallback = false;
    if candidates.len() < desired {
        let mut fallback = store
            .list(policy.fallback_list_limit(desired))
            .unwrap_or_default();
        fallback.compact_sort_by(|a, b| policy.compare_fallback_entries(chat_id, a, b));
        for entry in fallback {
            if candidates.iter().any(|existing| existing.id == entry.id) {
                continue;
            }
            candidates.push(entry);
            used_fallback = true;
        }
    }
    reorder_recall_candidates_for_query(
        chat_id,
        &recall_query,
        crate::util::current_unix_secs(),
        &mut candidates,
    );
    let selected = policy.select_entries(candidates.clone(), desired);
    LongTermRecallSelection {
        recall_query,
        candidates,
        selected,
        desired,
        used_fallback: used_fallback || direct_count < desired,
    }
}

pub(crate) fn recall_long_term_memory_entries<S>(
    store: &S,
    chat_id: &str,
    user_query: &str,
    summary_text: Option<&str>,
    recent_messages: &[SessionMessage],
    profile: MemoryProfile,
) -> Vec<LongTermMemoryEntry>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    select_long_term_recall_entries(
        store,
        chat_id,
        user_query,
        summary_text,
        recent_messages,
        profile,
    )
    .selected
}

pub fn recall_long_term_memory_block<S>(
    store: &S,
    chat_id: &str,
    user_query: &str,
    summary_text: Option<&str>,
    recent_messages: &[SessionMessage],
    system_max_len: usize,
    profile: MemoryProfile,
) -> Option<String>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    let now_secs = crate::util::current_unix_secs();
    let policy = memory_policy(profile).long_term_recall;
    let block_max_len = policy.recall_block_max_len(system_max_len);
    let selected = recall_long_term_memory_entries(
        store,
        chat_id,
        user_query,
        summary_text,
        recent_messages,
        profile,
    );
    render_long_term_memory_block_with_now(&selected, block_max_len, now_secs)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongTermVisualReplayLineage {
    pub owner_id: String,
    pub owner_revision: u64,
    pub perception_sources: Vec<super::super::PerceptionEpisodeSourceRef>,
}

pub(crate) struct LongTermRenderedBlock {
    pub text: String,
    pub visual_lineage: Vec<LongTermVisualReplayLineage>,
}

pub(crate) fn recall_long_term_memory_block_with_lineage<S>(
    store: &S,
    chat_id: &str,
    user_query: &str,
    summary_text: Option<&str>,
    recent_messages: &[SessionMessage],
    system_max_len: usize,
    profile: MemoryProfile,
) -> Option<LongTermRenderedBlock>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    let now_secs = crate::util::current_unix_secs();
    let policy = memory_policy(profile).long_term_recall;
    let block_max_len = policy.recall_block_max_len(system_max_len);
    let selected = recall_long_term_memory_entries(
        store,
        chat_id,
        user_query,
        summary_text,
        recent_messages,
        profile,
    );
    render_long_term_memory_block_with_lineage(&selected, block_max_len, now_secs)
}

pub fn render_exact_long_term_memory_block<S>(
    store: &S,
    slot: &LongTermMemorySlot,
    max_len: usize,
) -> Option<String>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    render_exact_long_term_memory_block_with_now(
        store,
        slot,
        max_len,
        crate::util::current_unix_secs(),
    )
}

pub(crate) fn render_exact_long_term_memory_block_with_lineage<S>(
    store: &S,
    slot: &LongTermMemorySlot,
    max_len: usize,
) -> Option<LongTermRenderedBlock>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    if max_len < 32 {
        return None;
    }
    let lookup = lookup_long_term_memory_slot(store, slot, 0).ok()?;
    let entry = lookup.entry?;
    render_long_term_memory_block_with_lineage(&[entry], max_len, crate::util::current_unix_secs())
}

pub(super) fn render_exact_long_term_memory_block_with_now<S>(
    store: &S,
    slot: &LongTermMemorySlot,
    max_len: usize,
    now_secs: u64,
) -> Option<String>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    if max_len < 32 {
        return None;
    }
    let lookup = lookup_long_term_memory_slot(store, slot, 0).ok()?;
    let entry = lookup.entry?;
    render_long_term_memory_block_with_now(&[entry], max_len, now_secs)
}

pub(super) fn reorder_recall_candidates_for_query(
    chat_id: &str,
    query: &str,
    now_secs: u64,
    candidates: &mut [LongTermMemoryEntry],
) {
    candidates.compact_sort_by(|left, right| {
        let left_score =
            score_long_term_memory_recall_breakdown(query, Some(chat_id), now_secs, left);
        let right_score =
            score_long_term_memory_recall_breakdown(query, Some(chat_id), now_secs, right);
        right_score
            .total_score
            .cmp(&left_score.total_score)
            .then_with(|| {
                recall_scope_priority(chat_id, left).cmp(&recall_scope_priority(chat_id, right))
            })
            .then_with(|| entry_observed_at(right).cmp(&entry_observed_at(left)))
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| right.created_at.cmp(&left.created_at))
    });
}

pub(super) fn recall_scope_priority(chat_id: &str, entry: &LongTermMemoryEntry) -> u8 {
    let same_chat = entry.source_chat_id.as_deref() == Some(chat_id);
    if matches!(entry.source_scope, LongTermMemorySourceScope::Chat) && !same_chat {
        return 6;
    }
    match (same_chat, &entry.kind) {
        (true, LongTermMemoryKind::Project)
        | (true, LongTermMemoryKind::Task)
        | (true, LongTermMemoryKind::Constraint) => 0,
        (true, LongTermMemoryKind::Preference)
        | (true, LongTermMemoryKind::Profile)
        | (true, LongTermMemoryKind::Relationship) => 1,
        (false, LongTermMemoryKind::Preference)
        | (false, LongTermMemoryKind::Profile)
        | (false, LongTermMemoryKind::Relationship) => 2,
        (true, LongTermMemoryKind::Fact) => 3,
        (false, LongTermMemoryKind::Fact) => 4,
        (false, LongTermMemoryKind::Project)
        | (false, LongTermMemoryKind::Task)
        | (false, LongTermMemoryKind::Constraint) => 5,
    }
}

/// 渲染注入 prompt 的长期记忆块。
pub fn render_long_term_memory_block(
    entries: &[LongTermMemoryEntry],
    max_len: usize,
) -> Option<String> {
    render_long_term_memory_block_with_now(entries, max_len, crate::util::current_unix_secs())
}

pub(crate) fn render_long_term_memory_block_with_now(
    entries: &[LongTermMemoryEntry],
    max_len: usize,
    now_secs: u64,
) -> Option<String> {
    render_long_term_memory_block_with_lineage(entries, max_len, now_secs).map(|block| block.text)
}

pub(crate) fn render_long_term_memory_block_with_lineage(
    entries: &[LongTermMemoryEntry],
    max_len: usize,
    now_secs: u64,
) -> Option<LongTermRenderedBlock> {
    if entries.is_empty() || max_len < 32 {
        return None;
    }
    let mut out = String::with_capacity(max_len.min(MAX_LONG_TERM_MEMORY_BLOCK_LEN));
    let mut visual_lineage = Vec::new();
    for entry in entries {
        let line = render_long_term_memory_line(entry, now_secs);
        let separator = usize::from(!out.is_empty());
        if out
            .len()
            .saturating_add(separator)
            .saturating_add(line.len())
            > max_len
        {
            break;
        }
        if separator != 0 {
            out.push('\n');
        }
        out.push_str(&line);
        if !entry.perception_sources.is_empty() {
            visual_lineage.push(LongTermVisualReplayLineage {
                owner_id: entry.id.clone(),
                owner_revision: entry.owner_revision,
                perception_sources: entry.perception_sources.clone(),
            });
        }
    }
    (!out.is_empty()).then_some(LongTermRenderedBlock {
        text: out,
        visual_lineage,
    })
}

pub(super) fn render_long_term_memory_line(entry: &LongTermMemoryEntry, now_secs: u64) -> String {
    let mut line = format!("I remember: {}", entry.content.trim());
    match evidence_state_for_entry(entry, now_secs) {
        LongTermMemoryEvidenceState::NeedsReview => {
            line.push_str(" This may have changed; I should verify it before relying on it.");
        }
        LongTermMemoryEvidenceState::PossiblyStale => {
            line.push_str(" This may be out of date.");
        }
        LongTermMemoryEvidenceState::StableFact | LongTermMemoryEvidenceState::RecentState => {}
    }
    line
}

pub(super) fn build_recent_recall_grounding(
    recent_messages: &[SessionMessage],
    max_messages: usize,
    max_chars: usize,
) -> String {
    if recent_messages.is_empty() || max_messages == 0 || max_chars == 0 {
        return String::new();
    }
    let start = recent_messages.len().saturating_sub(max_messages);
    let mut out = String::new();
    for message in &recent_messages[start..] {
        let role = message.role.trim();
        let content = message.content.trim();
        if role.is_empty() || content.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&role.to_uppercase());
        out.push_str(": ");
        out.push_str(content);
    }
    truncate_utf8_bytes(out.trim(), max_chars)
}

#[cfg(test)]
pub(crate) fn score_long_term_memory_recall(
    query: &str,
    source_chat_id: Option<&str>,
    now_secs: u64,
    entry: &LongTermMemoryEntry,
) -> u32 {
    score_long_term_memory_recall_breakdown(query, source_chat_id, now_secs, entry).total_score
}

/// Scores direct query relevance `(query_relevance, total_score)` for source-level recall.
/// Note: callers are responsible for pre-filtering privacy, subject visibility, and lifecycle.
pub fn score_long_term_memory_query_match(
    query: &str,
    source_chat_id: Option<&str>,
    now_secs: u64,
    entry: &LongTermMemoryEntry,
) -> (u32, u32) {
    let breakdown = score_long_term_memory_recall_breakdown(query, source_chat_id, now_secs, entry);
    let query_relevance = breakdown
        .exact_match_score
        .saturating_add(breakdown.lexical_score)
        .saturating_add(breakdown.keyword_score)
        .saturating_add(breakdown.entity_anchor_score)
        .saturating_add(breakdown.temporal_anchor_score);
    (query_relevance, breakdown.total_score)
}

/// Filters and ranks long-term memory entries by tokenized query relevance, falling back to
/// same-chat affinity and recency when `query` is empty.
/// Callers must pre-filter entries for privacy and subject visibility before calling.
pub fn filter_and_rank_long_term_entries(
    mut entries: Vec<LongTermMemoryEntry>,
    query: &str,
    source_chat_id: Option<&str>,
    now_secs: u64,
    limit: Option<usize>,
) -> Vec<LongTermMemoryEntry> {
    if entries.is_empty() || limit == Some(0) {
        return Vec::new();
    }
    let same_chat = |entry: &LongTermMemoryEntry| {
        source_chat_id.is_some_and(|chat_id| entry.source_chat_id.as_deref() == Some(chat_id))
    };
    let trimmed = query.trim();
    if trimmed.is_empty() {
        entries.compact_sort_by(|left, right| {
            let left_scope = usize::from(same_chat(left));
            let right_scope = usize::from(same_chat(right));
            right_scope
                .cmp(&left_scope)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
                .then_with(|| left.id.cmp(&right.id))
        });
    } else {
        let mut scored = entries
            .into_iter()
            .filter_map(|entry| {
                let (query_relevance, total_score) =
                    score_long_term_memory_query_match(trimmed, source_chat_id, now_secs, &entry);
                (query_relevance > 0).then_some((entry, query_relevance, total_score))
            })
            .collect::<Vec<_>>();
        scored.compact_sort_by(|left, right| {
            let left_scope = usize::from(same_chat(&left.0));
            let right_scope = usize::from(same_chat(&right.0));
            right
                .2
                .cmp(&left.2)
                .then_with(|| right.1.cmp(&left.1))
                .then_with(|| right_scope.cmp(&left_scope))
                .then_with(|| right.0.updated_at.cmp(&left.0.updated_at))
                .then_with(|| left.0.id.cmp(&right.0.id))
        });
        entries = scored.into_iter().map(|(entry, _, _)| entry).collect();
    }
    if let Some(limit) = limit {
        entries.truncate(limit);
    }
    entries
}

pub(crate) fn score_long_term_memory_recall_breakdown(
    query: &str,
    source_chat_id: Option<&str>,
    now_secs: u64,
    entry: &LongTermMemoryEntry,
) -> LongTermRecallScoreBreakdown {
    let normalized_query = normalize_for_match(query);
    let query_chars = normalized_query.chars().count();
    if query_chars == 0 {
        return LongTermRecallScoreBreakdown::default();
    }
    if query_chars == 1 {
        if !normalized_query
            .chars()
            .next()
            .is_some_and(crate::util::is_cjk)
        {
            return LongTermRecallScoreBreakdown::default();
        }
        let normalized_topic = normalize_for_match(&entry.topic);
        let normalized_content = normalize_for_match(&entry.content);
        let mut exact_match_score = 0u32;
        let mut lexical_score = 0u32;
        let mut keyword_score = 0u32;
        let mut reasons = Vec::new();
        if normalized_topic == normalized_query {
            exact_match_score = exact_match_score.saturating_add(14);
            reasons.push("exact topic match".to_string());
        } else if normalized_topic.contains(&normalized_query) {
            lexical_score = lexical_score.saturating_add(6);
        }
        if normalized_content.contains(&normalized_query) {
            lexical_score = lexical_score.saturating_add(4);
        }
        if entry.keywords.iter().any(|keyword| {
            let nk = normalize_for_match(keyword);
            !nk.is_empty() && (nk == normalized_query || nk.contains(&normalized_query))
        }) {
            keyword_score = keyword_score.saturating_add(3);
        }
        if exact_match_score == 0 && lexical_score == 0 && keyword_score == 0 {
            return LongTermRecallScoreBreakdown::default();
        }
        if lexical_score > 0 {
            reasons.push("term overlap".to_string());
        }
        if keyword_score > 0 {
            reasons.push("keyword overlap".to_string());
        }
        let scope_affinity_score = source_chat_id
            .filter(|chat_id| entry.source_chat_id.as_deref() == Some(*chat_id))
            .map(|_| recall_chat_affinity_bonus(&entry.kind))
            .unwrap_or(0);
        if scope_affinity_score > 0 {
            reasons.push("same-chat affinity".to_string());
        }
        let confidence_score = entry.confidence.recall_bonus();
        let recency_score = recall_recency_bonus(now_secs, entry_observed_at(entry));
        let last_used_score = recall_last_used_bonus(now_secs, entry.last_used_at);
        let governance_score = long_term_governance_recall_score(entry, now_secs);
        let stale_penalty = long_term_stale_recall_penalty(entry, now_secs);
        if stale_penalty > 0 {
            reasons.push("stale penalty".to_string());
        }
        let total_score = exact_match_score
            .saturating_add(lexical_score)
            .saturating_add(keyword_score)
            .saturating_add(recency_score)
            .saturating_add(last_used_score)
            .saturating_add(confidence_score)
            .saturating_add(scope_affinity_score)
            .saturating_add(governance_score)
            .saturating_sub(stale_penalty);
        return LongTermRecallScoreBreakdown {
            lexical_score,
            semantic_score: 0,
            exact_match_score,
            keyword_score,
            entity_anchor_score: 0,
            temporal_anchor_score: 0,
            evidence_quality_score: 0,
            source_authority_score: 0,
            recency_score,
            last_used_score,
            confidence_score,
            scope_affinity_score,
            governance_score,
            stale_penalty,
            total_score,
            reason_fragments: reasons,
        };
    }

    let normalized_content = normalize_for_match(&entry.content);
    let normalized_topic = normalize_for_match(&entry.topic);
    let normalized_document = match (normalized_topic.is_empty(), normalized_content.is_empty()) {
        (true, true) => String::new(),
        (false, true) => normalized_topic.clone(),
        (true, false) => normalized_content.clone(),
        (false, false) => format!("{} {}", normalized_topic, normalized_content),
    };
    let terms = collect_match_terms(query);
    let mut exact_match_score = 0u32;
    let mut lexical_score = 0u32;
    let mut keyword_score = 0u32;
    let mut reasons = Vec::new();

    if normalized_topic == normalized_query {
        exact_match_score = exact_match_score.saturating_add(14);
        reasons.push("exact topic match".to_string());
    }
    if normalized_content.contains(&normalized_query) {
        exact_match_score = exact_match_score.saturating_add(8);
    }
    if normalized_topic.contains(&normalized_query) {
        lexical_score = lexical_score.saturating_add(10);
    }
    for term in &terms {
        if normalized_topic.contains(term.as_str()) {
            lexical_score = lexical_score.saturating_add(4);
        }
        if normalized_content.contains(term.as_str()) {
            lexical_score = lexical_score.saturating_add(2);
        }
        for keyword in &entry.keywords {
            let normalized_keyword = normalize_for_match(keyword);
            if !normalized_keyword.is_empty()
                && (normalized_keyword.contains(term.as_str())
                    || (normalized_keyword.chars().count() >= 2
                        && term.contains(&normalized_keyword)))
            {
                keyword_score = keyword_score.saturating_add(3);
            }
        }
    }
    if lexical_score > 0 && !reasons.iter().any(|reason| reason == "term overlap") {
        reasons.push("term overlap".to_string());
    }
    if keyword_score > 0 {
        reasons.push("keyword overlap".to_string());
    }
    let semantic_score = trigram_overlap_score(&normalized_query, &normalized_document, 18);
    if semantic_score > 0 {
        reasons.push("semantic overlap".to_string());
    }
    let entity_anchor_score = long_term_entity_anchor_score(query, entry);
    if entity_anchor_score > 0 {
        reasons.push("entity anchor".to_string());
    }
    let temporal_anchor_score = long_term_temporal_anchor_score(query, entry);
    if temporal_anchor_score > 0 {
        reasons.push("temporal anchor".to_string());
    }
    let evidence_quality_score = long_term_evidence_quality_score(entry);
    if evidence_quality_score > 0 {
        reasons.push("evidence quality".to_string());
    }
    let source_authority_score = long_term_source_authority_score(entry);
    if source_authority_score > 0 {
        reasons.push("source authority".to_string());
    }

    let scope_affinity_score = source_chat_id
        .filter(|chat_id| entry.source_chat_id.as_deref() == Some(*chat_id))
        .map(|_| recall_chat_affinity_bonus(&entry.kind))
        .unwrap_or(0);
    if scope_affinity_score > 0 {
        reasons.push("same-chat affinity".to_string());
    }
    let confidence_score = entry.confidence.recall_bonus();
    let recency_score = recall_recency_bonus(now_secs, entry_observed_at(entry));
    let last_used_score = recall_last_used_bonus(now_secs, entry.last_used_at);
    let governance_score = long_term_governance_recall_score(entry, now_secs);
    let stale_penalty = long_term_stale_recall_penalty(entry, now_secs);
    if stale_penalty > 0 {
        reasons.push("stale penalty".to_string());
    }
    if lexical_score == 0
        && exact_match_score == 0
        && keyword_score == 0
        && semantic_score == 0
        && entity_anchor_score == 0
        && temporal_anchor_score == 0
        && evidence_quality_score == 0
        && source_authority_score == 0
    {
        return LongTermRecallScoreBreakdown::default();
    }
    let total_score = lexical_score
        .saturating_add(semantic_score)
        .saturating_add(exact_match_score)
        .saturating_add(keyword_score)
        .saturating_add(entity_anchor_score)
        .saturating_add(temporal_anchor_score)
        .saturating_add(evidence_quality_score)
        .saturating_add(source_authority_score)
        .saturating_add(recency_score)
        .saturating_add(last_used_score)
        .saturating_add(confidence_score)
        .saturating_add(scope_affinity_score)
        .saturating_add(governance_score)
        .saturating_sub(stale_penalty);
    LongTermRecallScoreBreakdown {
        lexical_score,
        semantic_score,
        exact_match_score,
        keyword_score,
        entity_anchor_score,
        temporal_anchor_score,
        evidence_quality_score,
        source_authority_score,
        recency_score,
        last_used_score,
        confidence_score,
        scope_affinity_score,
        governance_score,
        stale_penalty,
        total_score,
        reason_fragments: reasons,
    }
}

pub(super) fn long_term_entry_retrieval_text(entry: &LongTermMemoryEntry) -> String {
    let mut parts = vec![entry.topic.as_str(), entry.content.as_str()];
    parts.extend(entry.keywords.iter().map(String::as_str));
    parts.extend(entry.supporting_citations.iter().map(String::as_str));
    normalize_for_match(&parts.join(" "))
}

pub(super) fn long_term_entity_anchor_score(query: &str, entry: &LongTermMemoryEntry) -> u32 {
    let entry_text = long_term_entry_retrieval_text(entry);
    collect_retrieval_terms(query, 2, 32, &[2, 3])
        .into_iter()
        .filter(|term| !long_term_anchor_is_noise(term))
        .filter(|term| !long_term_anchor_is_temporal(term))
        .fold(0u32, |score, term| {
            let in_topic = normalize_for_match(&entry.topic).contains(&term);
            let in_keyword = entry
                .keywords
                .iter()
                .any(|keyword| normalize_for_match(keyword).contains(&term));
            let in_citation = entry
                .supporting_citations
                .iter()
                .any(|citation| normalize_for_match(citation).contains(&term));
            let in_entry = entry_text.contains(&term);
            score
                .saturating_add(u32::from(in_topic) * 10)
                .saturating_add(u32::from(in_keyword) * 8)
                .saturating_add(u32::from(in_citation) * 6)
                .saturating_add(u32::from(in_entry) * 3)
        })
        .min(96)
}

pub(super) fn long_term_temporal_anchor_score(query: &str, entry: &LongTermMemoryEntry) -> u32 {
    let anchors = collect_temporal_anchor_terms(query);
    if anchors.is_empty() {
        return 0;
    }
    let entry_text = long_term_entry_retrieval_text(entry);
    anchors
        .into_iter()
        .fold(0u32, |score, anchor| {
            score.saturating_add(if entry_text.contains(&anchor) {
                if anchor.len() >= 4 {
                    12
                } else {
                    4
                }
            } else {
                0
            })
        })
        .min(64)
}

pub(super) fn long_term_evidence_quality_score(entry: &LongTermMemoryEntry) -> u32 {
    let evidence_count =
        effective_evidence_count(entry.supporting_citations.len(), entry.evidence_count);
    evidence_count
        .saturating_mul(6)
        .saturating_add((entry.supporting_citations.len() as u32).saturating_mul(2))
        .min(64)
}

pub(super) fn long_term_source_authority_score(entry: &LongTermMemoryEntry) -> u32 {
    entry
        .supporting_citations
        .iter()
        .map(|citation| long_term_citation_authority_score(citation))
        .max()
        .unwrap_or(0)
        .saturating_add(u32::from(!entry.source_chat_id.as_deref().unwrap_or("").is_empty()) * 2)
        .min(64)
}

pub(super) fn long_term_citation_authority_score(citation: &str) -> u32 {
    recall_source_authority_score(citation)
}

pub(super) fn long_term_stale_recall_penalty(entry: &LongTermMemoryEntry, now_secs: u64) -> u32 {
    if memory_policy(MemoryProfile::Standard)
        .long_term_recall
        .is_stale(entry, now_secs)
    {
        24
    } else if matches!(
        age_state_for_entry(entry, now_secs),
        LongTermMemoryAgeState::Stale
    ) {
        8
    } else {
        0
    }
}

pub(super) fn collect_temporal_anchor_terms(input: &str) -> Vec<String> {
    collect_retrieval_terms(input, 2, 24, &[2, 3])
        .into_iter()
        .filter(|term| long_term_anchor_is_temporal(term))
        .collect()
}

pub(super) fn long_term_anchor_is_temporal(term: &str) -> bool {
    let digits = term.chars().filter(|ch| ch.is_ascii_digit()).count();
    (term.len() == 4 && digits == 4 && ("1900"..="2100").contains(&term))
        || (term.len() == 2
            && digits == 2
            && term
                .parse::<u8>()
                .is_ok_and(|value| (1..=31).contains(&value)))
}

pub(super) fn long_term_anchor_is_noise(term: &str) -> bool {
    matches!(
        term,
        "what"
            | "when"
            | "where"
            | "which"
            | "that"
            | "this"
            | "with"
            | "from"
            | "into"
            | "was"
            | "were"
            | "the"
            | "and"
            | "for"
            | "release"
            | "target"
            | "session"
    )
}

pub(super) fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].trim().to_string()
}

pub(super) fn normalize_topic(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(MAX_LONG_TERM_MEMORY_TOPIC_LEN));
    let mut prev_sep = false;
    for ch in input.chars() {
        if ch.is_alphanumeric() || is_cjk(ch) {
            for lower in ch.to_lowercase() {
                if out.len().saturating_add(lower.len_utf8()) > MAX_LONG_TERM_MEMORY_TOPIC_LEN {
                    break;
                }
                out.push(lower);
            }
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
        if out.len() >= MAX_LONG_TERM_MEMORY_TOPIC_LEN {
            break;
        }
    }
    out.trim_matches('_').to_string()
}

pub(super) fn normalize_for_match(input: &str) -> String {
    normalize_retrieval_text(input)
}

pub fn parse_explicit_long_term_slot_query(query: &str) -> Option<LongTermMemorySlot> {
    let trimmed = query
        .trim()
        .trim_matches(|ch| matches!(ch, '[' | ']' | '(' | ')'));
    if trimmed.is_empty() {
        return None;
    }
    let candidate = trimmed
        .strip_prefix("slot ")
        .or_else(|| trimmed.strip_prefix("slot="))
        .or_else(|| trimmed.strip_prefix("slot:"))
        .unwrap_or(trimmed)
        .trim();
    let separators = [":", "/", "."];
    for separator in separators {
        let mut parts = candidate.splitn(2, separator);
        let Some(kind) = parts.next() else {
            continue;
        };
        let Some(topic) = parts.next() else {
            continue;
        };
        let kind = match kind.trim().to_ascii_lowercase().as_str() {
            "preference" => LongTermMemoryKind::Preference,
            "profile" => LongTermMemoryKind::Profile,
            "relationship" => LongTermMemoryKind::Relationship,
            "project" => LongTermMemoryKind::Project,
            "task" => LongTermMemoryKind::Task,
            "constraint" => LongTermMemoryKind::Constraint,
            "fact" => LongTermMemoryKind::Fact,
            _ => continue,
        };
        let slot = LongTermMemorySlot {
            scope: None,
            kind,
            topic: topic.to_string(),
        };
        if let Some(normalized) = slot.normalized() {
            return Some(normalized);
        }
    }
    None
}

pub fn lookup_long_term_memory_slot<S>(
    store: &S,
    slot: &LongTermMemorySlot,
    nearby_limit: usize,
) -> Result<LongTermMemorySlotLookup>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    let Some(normalized_slot) = slot.normalized() else {
        return Ok(LongTermMemorySlotLookup {
            slot: slot.clone(),
            entry: None,
            nearby_candidates: Vec::new(),
        });
    };
    let entry = store.get_slot(&normalized_slot)?;
    let nearby_candidates = if entry.is_none() && nearby_limit > 0 {
        find_nearby_long_term_memory_slot_candidates(store, &normalized_slot, nearby_limit)?
    } else {
        Vec::new()
    };
    Ok(LongTermMemorySlotLookup {
        slot: normalized_slot,
        entry,
        nearby_candidates,
    })
}

pub(super) fn find_nearby_long_term_memory_slot_candidates<S>(
    store: &S,
    slot: &LongTermMemorySlot,
    limit: usize,
) -> Result<Vec<LongTermMemoryEntry>>
where
    S: LongTermMemoryReadStore + ?Sized,
{
    let now_secs = crate::util::current_unix_secs();
    let normalized_topic = normalize_for_match(&slot.topic);
    let query_terms = collect_match_terms(&slot.topic);
    let mut scored = store
        .list(MAX_LONG_TERM_MEMORY_ITEMS)?
        .into_iter()
        .filter_map(|entry| {
            let score = nearby_slot_candidate_score(&entry, slot, &normalized_topic, &query_terms);
            (score > 0).then_some((score, entry))
        })
        .collect::<Vec<_>>();
    scored.compact_sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| {
                u8::from(right.1.kind == slot.kind).cmp(&u8::from(left.1.kind == slot.kind))
            })
            .then_with(|| {
                confidence_rank(right.1.confidence).cmp(&confidence_rank(left.1.confidence))
            })
            .then_with(|| entry_observed_at(&right.1).cmp(&entry_observed_at(&left.1)))
            .then_with(|| {
                long_term_memory_evidence_state(&right.1, now_secs)
                    .label()
                    .cmp(long_term_memory_evidence_state(&left.1, now_secs).label())
            })
    });
    Ok(scored
        .into_iter()
        .take(limit.clamp(1, 8))
        .map(|(_, entry)| entry)
        .collect())
}

pub(super) fn nearby_slot_candidate_score(
    entry: &LongTermMemoryEntry,
    slot: &LongTermMemorySlot,
    normalized_topic: &str,
    query_terms: &[String],
) -> u32 {
    let entry_topic = normalize_for_match(&entry.topic);
    let mut score = 0u32;
    if entry.kind == slot.kind {
        score = score.saturating_add(8);
    }
    if entry.topic == slot.topic {
        score = score.saturating_add(16);
    } else if entry_topic == normalized_topic {
        score = score.saturating_add(12);
    } else if entry_topic.starts_with(normalized_topic)
        || normalized_topic.starts_with(&entry_topic)
    {
        score = score.saturating_add(8);
    } else if entry_topic.contains(normalized_topic) || normalized_topic.contains(&entry_topic) {
        score = score.saturating_add(6);
    }
    for term in query_terms {
        if entry_topic.contains(term) {
            score = score.saturating_add(3);
        } else if normalize_for_match(&entry.content).contains(term) {
            score = score.saturating_add(1);
        }
    }
    score
}

pub(super) fn collect_match_terms(query: &str) -> Vec<String> {
    collect_retrieval_terms(query, 2, 24, &[2, 3])
}

pub(super) fn recall_chat_affinity_bonus(kind: &LongTermMemoryKind) -> u32 {
    match kind {
        LongTermMemoryKind::Task | LongTermMemoryKind::Project => 4,
        LongTermMemoryKind::Constraint | LongTermMemoryKind::Preference => 3,
        LongTermMemoryKind::Profile | LongTermMemoryKind::Relationship => 2,
        LongTermMemoryKind::Fact => 1,
    }
}

pub(super) fn recall_recency_bonus(now_secs: u64, updated_at: u64) -> u32 {
    if now_secs == 0 || updated_at == 0 || updated_at > now_secs {
        return 0;
    }
    match now_secs - updated_at {
        0..=86_400 => 4,
        86_401..=604_800 => 3,
        604_801..=2_592_000 => 2,
        2_592_001..=7_776_000 => 1,
        _ => 0,
    }
}

pub(super) fn recall_last_used_bonus(now_secs: u64, last_used_at: u64) -> u32 {
    if now_secs == 0 || last_used_at == 0 || last_used_at > now_secs {
        return 0;
    }
    match now_secs - last_used_at {
        0..=604_800 => 2,
        604_801..=5_184_000 => 1,
        _ => 0,
    }
}

pub(super) fn long_term_governance_recall_score(entry: &LongTermMemoryEntry, now_secs: u64) -> u32 {
    let scope_bonus: u32 = if matches!(entry.source_scope, LongTermMemorySourceScope::User)
        && matches!(
            entry.kind,
            LongTermMemoryKind::Preference
                | LongTermMemoryKind::Profile
                | LongTermMemoryKind::Relationship
                | LongTermMemoryKind::Constraint
        ) {
        2
    } else {
        0
    };
    let freshness_bonus = match age_state_for_entry(entry, now_secs) {
        LongTermMemoryAgeState::Current => 4u32,
        LongTermMemoryAgeState::Aging => 2u32,
        LongTermMemoryAgeState::Stale => 0u32,
    };
    scope_bonus
        .saturating_add(freshness_bonus)
        .saturating_add(entry.evidence_count.min(4))
}
