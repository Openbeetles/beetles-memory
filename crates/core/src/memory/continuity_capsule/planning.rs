use crate::compact_runtime::digest::digest_json_parts;
use crate::error::{Error, Result};
use crate::memory::identity::domain_separated_sha256;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::*;

const PLAN_STAGE: &str = "continuity_capsule_plan";

/// 一个记忆空间内挂载主体的连续性记录变更。基线覆盖整个有界集合，包含未被改动的记录。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuityCapsuleChanges {
    pub baseline: [u8; 32],
    pub upserts: Vec<ContinuityCapsule>,
    pub removals: Vec<String>,
}

impl ContinuityCapsule {
    /// 验证逻辑键、正文声明和规范身份一致。物理命名空间由存储端验证。
    pub fn validate_key(&self, key: &str) -> Result<()> {
        if self.scope_id.trim() != self.scope_id
            || self.run_id.trim() != self.run_id
            || !self.is_meaningful()
            || self.capsule_id != key
            || capsule_id(self.scope_kind, &self.scope_id, &self.run_id, &self.topic).as_deref()
                != Some(key)
        {
            return Err(Error::config_code(PLAN_STAGE, "invalid_capsule_owner"));
        }
        Ok(())
    }
}

fn capsule_id(
    scope_kind: ContinuityCapsuleScopeKind,
    scope_id: &str,
    run_id: &str,
    topic: &str,
) -> Option<String> {
    if scope_id.is_empty() {
        return None;
    }
    let normalized_topic;
    let (domain, identity) = if run_id.is_empty() {
        normalized_topic = normalize_match_text(topic);
        if normalized_topic.is_empty() {
            return None;
        }
        ("continuity_capsule_topic_v1", normalized_topic.as_str())
    } else {
        ("continuity_capsule_run_v1", run_id)
    };
    let digest = domain_separated_sha256(domain, &[scope_kind.label(), scope_id, identity]);
    Some(format!("cc-{digest}"))
}

/// 对按逻辑 ID 排序的正文计算集合摘要。不同读出顺序对应同一基线。
pub fn continuity_capsule_set_digest(current: &[ContinuityCapsule]) -> Result<[u8; 32]> {
    if current.len() > MAX_CONTINUITY_CAPSULES {
        return Err(Error::config_code(PLAN_STAGE, "capsule_set_over_capacity"));
    }
    let mut ordered: Vec<_> = current.iter().collect();
    ordered.compact_sort_by(|a, b| a.capsule_id.cmp(&b.capsule_id));
    if ordered
        .windows(2)
        .any(|pair| pair[0].capsule_id == pair[1].capsule_id)
    {
        return Err(Error::config_code(PLAN_STAGE, "duplicate_capsule_owner"));
    }
    digest_json_parts(&[&"continuity_capsule_set_v1", &ordered])
        .map_err(|_| Error::config_code(PLAN_STAGE, "capsule_digest_unavailable"))
}

/// 在完整的当前集合上按提交顺序治理草案，产出可独立提交的差量。
pub fn plan_continuity_capsules(
    current: &[ContinuityCapsule],
    drafts: &[ContinuityCapsuleDraft],
    now_secs: u64,
) -> Result<(ContinuityCapsuleChanges, ContinuityCapsuleWriteOutcome)> {
    let baseline = continuity_capsule_set_digest(current)?;
    let mut previous: BTreeMap<_, _> = current.iter().map(|c| (c.capsule_id.as_str(), c)).collect();
    let mut next = current.to_vec();
    let outcome = apply_continuity_capsule_drafts(&mut next, drafts, now_secs);
    let mut upserts = Vec::new();
    for owner in next {
        if previous.remove(owner.capsule_id.as_str()) != Some(&owner) {
            upserts.push(owner);
        }
    }
    let removals = previous.into_keys().map(str::to_owned).collect();
    Ok((
        ContinuityCapsuleChanges {
            baseline,
            upserts,
            removals,
        },
        outcome,
    ))
}

impl ContinuityCapsuleChanges {
    /// 原子应用已决定的结果。任何并发改写、插入、删除或无效变更都保留传入的集合。
    pub fn apply_to(&self, current: &mut Vec<ContinuityCapsule>) -> Result<()> {
        if continuity_capsule_set_digest(current)? != self.baseline {
            return Err(Error::conflict_code(PLAN_STAGE, "capsule_baseline_changed"));
        }
        if self.upserts.len() > MAX_CONTINUITY_CAPSULES || self.removals.len() > current.len() {
            return Err(Error::config_code(PLAN_STAGE, "invalid_capsule_changes"));
        }
        let mut touched = BTreeSet::new();
        for id in &self.removals {
            if !touched.insert(id.as_str()) || !current.iter().any(|c| c.capsule_id == *id) {
                return Err(Error::config_code(PLAN_STAGE, "invalid_capsule_removal"));
            }
        }
        for capsule in &self.upserts {
            capsule.validate_key(&capsule.capsule_id)?;
            if !touched.insert(&capsule.capsule_id) {
                return Err(Error::config_code(PLAN_STAGE, "duplicate_capsule_change"));
            }
        }
        let keep = |c: &ContinuityCapsule| !touched.contains(c.capsule_id.as_str());
        let mut scopes = HashMap::new();
        for (i, capsule) in current
            .iter()
            .filter(|c| keep(c))
            .chain(&self.upserts)
            .enumerate()
        {
            let count = scopes
                .entry((capsule.scope_kind, capsule.scope_id.as_str()))
                .or_insert(0);
            *count += 1;
            if i >= MAX_CONTINUITY_CAPSULES || *count > MAX_CONTINUITY_CAPSULES_PER_SCOPE {
                return Err(Error::config_code(PLAN_STAGE, "capsule_set_over_capacity"));
            }
        }
        current.retain(keep);
        current.extend_from_slice(&self.upserts);
        sort_continuity_capsules_by_recency(current);
        Ok(())
    }
}

pub(crate) fn apply_continuity_capsule_drafts(
    entries: &mut Vec<ContinuityCapsule>,
    drafts: &[ContinuityCapsuleDraft],
    now_secs: u64,
) -> ContinuityCapsuleWriteOutcome {
    let mut outcome = ContinuityCapsuleWriteOutcome {
        considered: drafts.len(),
        ..Default::default()
    };
    // 取代引用有数量上限。同一批对任意读出顺序都要选择相同的引用。
    sort_continuity_capsules_by_recency(entries);
    for draft in drafts {
        let Some(mut next) = continuity_capsule_from_draft(draft, now_secs) else {
            continue;
        };
        if let Some(i) = entries.iter().position(|c| c.capsule_id == next.capsule_id) {
            let previous = entries.remove(i);
            next.observed_at = next.observed_at.min(previous.observed_at);
            next.updated_at = next.updated_at.max(previous.updated_at);
            next.supersedes = previous.supersedes;
        }
        for existing in entries.iter_mut() {
            if !continuity_capsules_conflict(existing, &next) {
                continue;
            }
            if existing.status != ContinuityCapsuleStatus::Superseded {
                existing.status = ContinuityCapsuleStatus::Superseded;
                existing.updated_at = now_secs.max(existing.updated_at);
                outcome.superseded += 1;
            }
            if next.supersedes.len() < MAX_CONTINUITY_CAPSULE_LIST_ITEMS
                && !next.supersedes.contains(&existing.capsule_id)
            {
                next.supersedes.push(existing.capsule_id.clone());
            }
        }
        entries.push(next);
        govern_continuity_capsules(entries, now_secs);
        outcome.upserted += 1;
    }
    if outcome.upserted == 0 {
        govern_continuity_capsules(entries, now_secs);
    }
    outcome.total = entries.len();
    outcome
}

pub(super) fn continuity_capsule_from_draft(
    draft: &ContinuityCapsuleDraft,
    now_secs: u64,
) -> Option<ContinuityCapsule> {
    let scope_id = draft.scope_id.trim();
    let run_id = draft.run_id.trim();
    let topic = draft.topic.split_whitespace().collect::<Vec<_>>().join(" ");
    let id = capsule_id(draft.scope_kind, scope_id, run_id, &topic)?;
    let observed_at = draft.observed_at.max(1);
    let capsule = ContinuityCapsule {
        capsule_id: id,
        kind: draft.kind,
        scope_kind: draft.scope_kind,
        scope_id: scope_id.to_owned(),
        source_chat_id: draft.source_chat_id.trim().to_owned(),
        source_channel: draft
            .source_channel
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(32)
            .collect(),
        run_id: run_id.to_owned(),
        topic,
        summary: normalize_multiline(&draft.summary, MAX_CONTINUITY_CAPSULE_SUMMARY_CHARS),
        outcome: normalize_multiline(&draft.outcome, MAX_CONTINUITY_CAPSULE_OUTCOME_CHARS),
        next_step: normalize_multiline(&draft.next_step, MAX_CONTINUITY_CAPSULE_NEXT_STEP_CHARS),
        decisions: normalize_list(&draft.decisions, MAX_CONTINUITY_CAPSULE_SUMMARY_CHARS),
        unresolved: normalize_list(&draft.unresolved, MAX_CONTINUITY_CAPSULE_SUMMARY_CHARS),
        artifact_refs: normalize_list(&draft.artifact_refs, MAX_CONTINUITY_CAPSULE_REF_CHARS),
        provenance_refs: normalize_list(&draft.provenance_refs, MAX_CONTINUITY_CAPSULE_REF_CHARS),
        source: draft.source,
        status: draft.status,
        supersedes: Vec::new(),
        observed_at,
        updated_at: now_secs.max(observed_at),
    };
    capsule.is_meaningful().then_some(capsule)
}

fn normalize_multiline(value: &str, max_chars: usize) -> String {
    truncate_content_to_max(value.trim(), max_chars)
        .trim()
        .to_string()
}

fn normalize_list(values: &[String], max_chars: usize) -> Vec<String> {
    values
        .iter()
        .map(|value| normalize_multiline(value, max_chars))
        .filter(|s| !s.is_empty())
        .take(MAX_CONTINUITY_CAPSULE_LIST_ITEMS)
        .collect()
}

fn continuity_capsules_conflict(existing: &ContinuityCapsule, next: &ContinuityCapsule) -> bool {
    existing.scope_kind == next.scope_kind
        && existing.scope_id == next.scope_id
        && (existing.run_id.is_empty() || next.run_id.is_empty())
        && normalize_match_text(&existing.topic) == normalize_match_text(&next.topic)
}

/// 按最近更新优先排序，同一时刻按逻辑 ID 升序排列。
pub fn sort_continuity_capsules_by_recency(entries: &mut [ContinuityCapsule]) {
    entries.compact_sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.capsule_id.cmp(&b.capsule_id))
    });
}

fn govern_continuity_capsules(entries: &mut Vec<ContinuityCapsule>, now_secs: u64) {
    for capsule in entries.iter_mut() {
        if capsule.status == ContinuityCapsuleStatus::Done
            && now_secs.saturating_sub(capsule.updated_at) >= CONTINUITY_CAPSULE_STALE_AFTER_SECS
        {
            capsule.status = ContinuityCapsuleStatus::Stale;
        }
    }
    let rank = |status| match status {
        ContinuityCapsuleStatus::Active => 4,
        ContinuityCapsuleStatus::Done => 3,
        ContinuityCapsuleStatus::Stale => 2,
        ContinuityCapsuleStatus::Superseded => 1,
    };
    entries.compact_sort_by(|a, b| {
        rank(b.status)
            .cmp(&rank(a.status))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.capsule_id.cmp(&b.capsule_id))
    });
    let mut per_scope = HashMap::new();
    entries.retain(|capsule| {
        let count = per_scope
            .entry((capsule.scope_kind, capsule.scope_id.clone()))
            .or_insert(0);
        *count += 1;
        *count <= MAX_CONTINUITY_CAPSULES_PER_SCOPE
    });
    entries.truncate(MAX_CONTINUITY_CAPSULES);
    sort_continuity_capsules_by_recency(entries);
}
