#![allow(unused_imports)]
use super::*;

pub(super) fn collect_runtime_skill_sections(
    content: &str,
) -> std::collections::HashMap<String, String> {
    let mut sections = std::collections::HashMap::new();
    let mut current_key: Option<String> = None;
    let mut buffer = String::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            if let Some(key) = current_key.take() {
                sections.insert(key, buffer.trim().to_string());
                buffer.clear();
            }
            current_key = Some(heading.trim().to_ascii_lowercase());
            continue;
        }
        if !buffer.is_empty() {
            buffer.push('\n');
        }
        buffer.push_str(line);
    }
    if let Some(key) = current_key {
        sections.insert(key, buffer.trim().to_string());
    }
    sections
}

pub(super) fn merge_runtime_skill_record(
    existing: Option<&RuntimeSkillRecord>,
    input: RuntimeSkillUpsertInput,
) -> RuntimeSkillRecord {
    let RuntimeSkillUpsertInput {
        name,
        origin,
        title,
        topic,
        summary,
        procedure,
        citations: input_citations,
        source_chat_id,
        observed_at,
        updated_at,
    } = input;
    let mut citations = existing
        .map(|record| record.citations.clone())
        .unwrap_or_default();
    for citation in input_citations {
        if citations.iter().any(|existing| existing == &citation) {
            continue;
        }
        citations.push(citation);
        if citations.len() >= MAX_RUNTIME_SKILL_CITATIONS {
            break;
        }
    }
    let mut record = RuntimeSkillRecord {
        name,
        origin,
        title,
        topic: topic.clone(),
        summary,
        procedure,
        citations,
        source_chat_id,
        observed_at,
        updated_at,
        last_used_at: existing.and_then(|record| record.last_used_at),
        use_count: existing.map(|record| record.use_count).unwrap_or(0),
        quality_score: 0,
        status: existing
            .map(|record| record.status)
            .filter(|status| *status != RuntimeSkillStatus::Retired)
            .unwrap_or(RuntimeSkillStatus::Active),
        validated_success_count: existing
            .map(|record| record.validated_success_count)
            .unwrap_or(0),
        mismatch_count: existing.map(|record| record.mismatch_count).unwrap_or(0),
        revision_count: existing.map(|record| record.revision_count).unwrap_or(0),
        revision_pending: existing
            .map(|record| record.revision_pending)
            .unwrap_or(false),
        last_outcome_at: existing.and_then(|record| record.last_outcome_at),
        last_outcome_note: existing
            .map(|record| record.last_outcome_note.clone())
            .unwrap_or_default(),
        supersedes: existing
            .map(|record| record.supersedes.clone())
            .unwrap_or_default(),
        component_topics: existing
            .map(|record| record.component_topics.clone())
            .unwrap_or_else(|| vec![topic]),
        genome_lineage: existing
            .map(runtime_skill_effective_lineage)
            .unwrap_or_default(),
        strategy_diffs: existing
            .map(|record| record.strategy_diffs.clone())
            .unwrap_or_default(),
        retired_at: None,
        retirement_reason: String::new(),
    };
    if let Some(existing) = existing {
        if record.summary.is_empty() {
            record.summary = existing.summary.clone();
        }
        if record.source_chat_id.is_none() {
            record.source_chat_id = existing.source_chat_id.clone();
        }
        if record.observed_at == 0 {
            record.observed_at = existing.observed_at;
        }
        record.updated_at = record.updated_at.max(existing.updated_at);
        for topic in &existing.component_topics {
            if !record
                .component_topics
                .iter()
                .any(|candidate| candidate == topic)
            {
                record.component_topics.push(topic.clone());
            }
        }
        if !record
            .component_topics
            .iter()
            .any(|candidate| candidate == &record.topic)
        {
            record.component_topics.push(record.topic.clone());
        }
        if normalized_runtime_skill_identity(existing) == normalized_runtime_skill_identity(&record)
            && normalize_runtime_skill_text(&existing.procedure)
                == normalize_runtime_skill_text(&record.procedure)
        {
            record.summary = if record.summary.is_empty() {
                existing.summary.clone()
            } else {
                record.summary
            };
        }
    }
    if !record
        .component_topics
        .iter()
        .any(|candidate| candidate == &record.topic)
    {
        record.component_topics.push(record.topic.clone());
    }
    record.component_topics.compact_sort();
    record.component_topics.dedup();
    record.supersedes.compact_sort();
    record.supersedes.dedup();
    let next_node = build_runtime_skill_genome_node(
        &record.name,
        &record.summary,
        &record.procedure,
        record.updated_at.max(record.observed_at),
        RuntimeSkillGenomeDisposition::Active,
    );
    if let Some(existing) = existing {
        let existing_lineage = runtime_skill_effective_lineage(existing);
        let previous_node = existing_lineage.last().cloned().unwrap_or_else(|| {
            build_runtime_skill_genome_node(
                &existing.name,
                &existing.summary,
                &existing.procedure,
                existing.updated_at.max(existing.observed_at),
                match existing.status {
                    RuntimeSkillStatus::Retired => RuntimeSkillGenomeDisposition::Retired,
                    _ => RuntimeSkillGenomeDisposition::Active,
                },
            )
        });
        if previous_node.strategy_digest == next_node.strategy_digest {
            if record.genome_lineage.is_empty() {
                record.genome_lineage.push(next_node);
            } else if let Some(last) = record.genome_lineage.last_mut() {
                last.disposition = RuntimeSkillGenomeDisposition::Active;
                last.recorded_at = last
                    .recorded_at
                    .max(record.updated_at.max(record.observed_at));
                last.summary = runtime_skill_summary_excerpt(&record.summary, &record.procedure);
            }
        } else {
            if let Some(last) = record.genome_lineage.last_mut() {
                if last.disposition == RuntimeSkillGenomeDisposition::Active {
                    last.disposition = RuntimeSkillGenomeDisposition::Superseded;
                }
            }
            record.genome_lineage.push(next_node.clone());
            record
                .strategy_diffs
                .push(build_runtime_skill_strategy_diff(
                    existing,
                    &record,
                    &previous_node.node_id,
                    &next_node.node_id,
                    record.updated_at.max(record.observed_at),
                ));
        }
    } else {
        record.genome_lineage.push(next_node);
    }
    if record.genome_lineage.is_empty() {
        record.genome_lineage.push(build_runtime_skill_genome_node(
            &record.name,
            &record.summary,
            &record.procedure,
            record.updated_at.max(record.observed_at),
            RuntimeSkillGenomeDisposition::Active,
        ));
    }
    if record.genome_lineage.len() > MAX_RUNTIME_SKILL_GENOME_NODES {
        let drain = record.genome_lineage.len() - MAX_RUNTIME_SKILL_GENOME_NODES;
        record.genome_lineage.drain(0..drain);
    }
    if record.strategy_diffs.len() > MAX_RUNTIME_SKILL_STRATEGY_DIFFS {
        let drain = record.strategy_diffs.len() - MAX_RUNTIME_SKILL_STRATEGY_DIFFS;
        record.strategy_diffs.drain(0..drain);
    }
    record.quality_score = compute_runtime_skill_quality(&record);
    record
}

pub(super) fn normalized_runtime_skill_identity(record: &RuntimeSkillRecord) -> String {
    normalize_runtime_skill_text(&format!("{} {}", record.topic, record.title))
}

pub(super) fn render_runtime_skill_record(record: &RuntimeSkillRecord) -> String {
    let mut out = String::new();
    out.push_str(RUNTIME_SKILL_MARKER);
    out.push('\n');
    out.push_str("# ");
    out.push_str(record.title.trim());
    out.push_str("\n\n");
    out.push_str("Type: procedural_runtime_skill\n");
    out.push_str("Origin: ");
    out.push_str(record.origin.label());
    out.push('\n');
    out.push_str("Topic: ");
    out.push_str(record.topic.trim());
    out.push('\n');
    if let Some(chat_id) = record.source_chat_id.as_deref() {
        out.push_str("Source chat: ");
        out.push_str(chat_id);
        out.push('\n');
    }
    out.push_str("Status: ");
    out.push_str(record.status.label());
    out.push('\n');
    if record.observed_at > 0 {
        out.push_str("Observed at: ");
        out.push_str(&record.observed_at.to_string());
        out.push('\n');
    }
    if record.updated_at > 0 {
        out.push_str("Updated at: ");
        out.push_str(&record.updated_at.to_string());
        out.push('\n');
    }
    if let Some(last_used_at) = record.last_used_at.filter(|value| *value > 0) {
        out.push_str("Last used at: ");
        out.push_str(&last_used_at.to_string());
        out.push('\n');
    }
    out.push_str("Use count: ");
    out.push_str(&record.use_count.to_string());
    out.push('\n');
    out.push_str("Quality: ");
    out.push_str(&record.quality_score.to_string());
    out.push('\n');
    out.push_str("Validated success count: ");
    out.push_str(&record.validated_success_count.to_string());
    out.push('\n');
    out.push_str("Mismatch count: ");
    out.push_str(&record.mismatch_count.to_string());
    out.push('\n');
    out.push_str("Revision count: ");
    out.push_str(&record.revision_count.to_string());
    out.push('\n');
    out.push_str("Revision pending: ");
    out.push_str(if record.revision_pending {
        "true"
    } else {
        "false"
    });
    out.push('\n');
    if let Some(last_outcome_at) = record.last_outcome_at.filter(|value| *value > 0) {
        out.push_str("Last outcome at: ");
        out.push_str(&last_outcome_at.to_string());
        out.push('\n');
    }
    if !record.last_outcome_note.trim().is_empty() {
        out.push_str("Last outcome note: ");
        out.push_str(record.last_outcome_note.trim());
        out.push('\n');
    }
    if let Some(retired_at) = record.retired_at.filter(|value| *value > 0) {
        out.push_str("Retired at: ");
        out.push_str(&retired_at.to_string());
        out.push('\n');
    }
    if !record.retirement_reason.trim().is_empty() {
        out.push_str("Retirement reason: ");
        out.push_str(record.retirement_reason.trim());
        out.push('\n');
    }
    if !record.supersedes.is_empty() {
        out.push_str("Supersedes: ");
        out.push_str(&record.supersedes.join(", "));
        out.push('\n');
    }
    if !record.component_topics.is_empty() {
        out.push_str("Components: ");
        out.push_str(&record.component_topics.join(", "));
        out.push('\n');
    }
    out.push_str("\n## Summary\n");
    out.push_str(record.summary.trim());
    out.push_str("\n\n## Procedure\n");
    out.push_str(record.procedure.trim());
    if !record.citations.is_empty() {
        out.push_str("\n\n## Provenance\n");
        for citation in &record.citations {
            out.push_str("- ");
            out.push_str(citation.trim());
            out.push('\n');
        }
    }
    if !record.genome_lineage.is_empty() {
        out.push_str("\n\n## Genome lineage\n");
        if let Ok(value) = crate::compact_runtime::json::to_string_pretty(&record.genome_lineage) {
            out.push_str(&value);
        }
    }
    if !record.strategy_diffs.is_empty() {
        out.push_str("\n\n## Strategy diff ledger\n");
        if let Ok(value) = crate::compact_runtime::json::to_string_pretty(&record.strategy_diffs) {
            out.push_str(&value);
        }
    }
    out
}

pub(super) fn compute_runtime_skill_quality(record: &RuntimeSkillRecord) -> u8 {
    let summary_signal = u8::from(!record.summary.trim().is_empty()) * 18;
    let provenance_signal = (record.citations.len().min(4) as u8).saturating_mul(10);
    let reuse_signal = (record.use_count.min(5) as u8).saturating_mul(6);
    let validated_signal = (record.validated_success_count.min(4) as u8).saturating_mul(5);
    let structure_signal = u8::from(record.procedure.lines().count() >= 2) * 14;
    let chat_signal = u8::from(record.source_chat_id.is_some()) * 6;
    let penalty = (record.mismatch_count.min(3) as u8)
        .saturating_mul(4)
        .saturating_add(u8::from(record.revision_pending) * 6);
    20u8.saturating_add(summary_signal)
        .saturating_add(provenance_signal)
        .saturating_add(reuse_signal)
        .saturating_add(validated_signal)
        .saturating_add(structure_signal)
        .saturating_add(chat_signal)
        .saturating_sub(penalty)
        .min(100)
}

pub(super) fn score_runtime_skill_record(
    record: RuntimeSkillRecord,
    normalized_query: &str,
    terms: &[String],
    index_hint: Option<&RuntimeSkillIndexHint>,
    preferred_chat_id: Option<&str>,
    now_secs: u64,
) -> Option<RuntimeSkillHit> {
    let breakdown = score_runtime_skill_record_breakdown(
        &record,
        normalized_query,
        terms,
        index_hint,
        preferred_chat_id,
        now_secs,
    )?;
    Some(RuntimeSkillHit {
        record,
        score: breakdown.total_score,
        reasons: breakdown.reason_fragments.clone(),
        score_breakdown: breakdown,
    })
}

pub(super) fn score_runtime_skill_record_breakdown(
    record: &RuntimeSkillRecord,
    normalized_query: &str,
    terms: &[String],
    index_hint: Option<&RuntimeSkillIndexHint>,
    preferred_chat_id: Option<&str>,
    now_secs: u64,
) -> Option<RuntimeSkillRecallScoreBreakdown> {
    if matches!(
        record.status,
        RuntimeSkillStatus::LowValue | RuntimeSkillStatus::Retired
    ) && runtime_skill_is_stale(record, now_secs)
        && record.use_count == 0
    {
        return None;
    }
    let haystack = normalize_runtime_skill_text(&format!(
        "{} {} {}",
        record.topic, record.summary, record.procedure
    ));
    if haystack.is_empty() {
        return None;
    }
    let normalized_title = normalize_runtime_skill_text(&record.title);
    let normalized_topic = normalize_runtime_skill_text(&record.topic);
    let normalized_summary = normalize_runtime_skill_text(&record.summary);
    let mut lexical_score = 0u32;
    let mut exact_match_score = 0u32;
    let mut reasons = Vec::new();
    if normalized_query == normalized_topic
        || (!normalized_topic.is_empty()
            && (normalized_query.contains(&normalized_topic)
                || normalized_topic.contains(normalized_query)))
    {
        exact_match_score = exact_match_score.saturating_add(14);
        reasons.push("exact topic overlap".to_string());
    }
    if normalized_query == normalized_title {
        exact_match_score = exact_match_score.saturating_add(10);
        reasons.push("exact title overlap".to_string());
    }
    for term in terms {
        if normalized_topic.contains(term) {
            lexical_score = lexical_score.saturating_add(10);
        }
        if normalized_title.contains(term) {
            lexical_score = lexical_score.saturating_add(8);
        }
        if normalized_summary.contains(term) {
            lexical_score = lexical_score.saturating_add(5);
        }
        if haystack.contains(term) {
            lexical_score = lexical_score.saturating_add(3);
        }
    }
    if lexical_score > 0 {
        reasons.push("term overlap".to_string());
    }
    let semantic_score = trigram_overlap_score(normalized_query, &haystack, 18);
    let indexed_semantic_bonus = index_hint.map(|hint| hint.semantic_bonus).unwrap_or(0);
    let semantic_score = semantic_score.saturating_add(indexed_semantic_bonus);
    if semantic_score > 0 {
        reasons.push("semantic overlap".to_string());
    }
    if let Some(hint) = index_hint {
        reasons.extend(hint.reasons.iter().cloned());
    }
    let scope_affinity_score = preferred_chat_id
        .filter(|chat_id| record.source_chat_id.as_deref() == Some(*chat_id))
        .map(|_| 6)
        .unwrap_or(0);
    if scope_affinity_score > 0 {
        reasons.push("same-chat provenance".to_string());
    }
    let recency_score = record
        .last_used_at
        .map(|last_used_at| {
            let age = now_secs.saturating_sub(last_used_at);
            if age <= 7 * 86_400 {
                6
            } else if age <= 30 * 86_400 {
                3
            } else {
                0
            }
        })
        .unwrap_or(0);
    if recency_score > 0 {
        reasons.push("recently reused".to_string());
    }
    if record.validated_success_count > 0 {
        reasons.push("validated reuse evidence".to_string());
    }
    if record.revision_pending {
        reasons.push("revision pending".to_string());
    }
    let confidence_score =
        (record.quality_score / 8) as u32 + runtime_skill_validated_bonus(record);
    let importance_score = record.use_count.min(6).saturating_mul(2);
    let source_score = if record.citations.is_empty() {
        0
    } else {
        record.citations.len().min(3) as u32 * 2
    };
    if source_score > 0 {
        reasons.push(format!("{} provenance refs", record.citations.len()));
    }
    let governance_score = runtime_skill_governance_score(
        record,
        match record.status {
            RuntimeSkillStatus::Active => 6,
            RuntimeSkillStatus::Stale => 1,
            RuntimeSkillStatus::LowValue | RuntimeSkillStatus::Retired => 0,
        },
    );
    if runtime_skill_is_stale(record, now_secs) {
        reasons.push("stale".to_string());
    }
    if matches!(
        record.status,
        RuntimeSkillStatus::LowValue | RuntimeSkillStatus::Retired
    ) {
        reasons.push("low-value".to_string());
    }
    let total_score = lexical_score
        .saturating_add(semantic_score)
        .saturating_add(exact_match_score)
        .saturating_add(recency_score)
        .saturating_add(confidence_score)
        .saturating_add(importance_score)
        .saturating_add(scope_affinity_score)
        .saturating_add(governance_score)
        .saturating_add(source_score);
    (total_score > 0).then_some(RuntimeSkillRecallScoreBreakdown {
        lexical_score,
        semantic_score,
        exact_match_score,
        recency_score,
        confidence_score,
        importance_score,
        scope_affinity_score,
        governance_score,
        source_score,
        total_score,
        reason_fragments: reasons,
    })
}

pub(super) fn runtime_skill_validated_bonus(record: &RuntimeSkillRecord) -> u32 {
    record.validated_success_count.min(3).saturating_mul(4)
}

pub(super) fn runtime_skill_governance_score(record: &RuntimeSkillRecord, base: u32) -> u32 {
    let penalty = u32::from(record.revision_pending).saturating_mul(5)
        + record.mismatch_count.min(2).saturating_mul(2);
    base.saturating_sub(penalty)
}

pub(super) fn runtime_skill_is_stale(record: &RuntimeSkillRecord, now_secs: u64) -> bool {
    let freshness_anchor = record
        .last_used_at
        .unwrap_or(record.updated_at.max(record.observed_at));
    now_secs > 0 && now_secs.saturating_sub(freshness_anchor) > RUNTIME_SKILL_STALE_AFTER_SECS
}

pub(super) fn build_runtime_skill_summary(procedure: &str) -> String {
    procedure
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .unwrap_or_else(|| truncate_content_to_max(procedure.trim(), 96).to_string())
}

pub(super) fn normalize_citations(citations: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for citation in citations {
        let trimmed = citation.trim();
        if trimmed.is_empty() || out.iter().any(|existing| existing == trimmed) {
            continue;
        }
        out.push(trimmed.to_string());
        if out.len() >= MAX_RUNTIME_SKILL_CITATIONS {
            break;
        }
    }
    out
}

pub(super) fn parse_list_field(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn find_canonical_runtime_skill_name(
    records: &[RuntimeSkillRecord],
    input: &RuntimeSkillUpsertInput,
) -> Option<String> {
    let probe = RuntimeSkillRecord {
        name: input.name.clone(),
        origin: input.origin,
        title: input.title.clone(),
        topic: input.topic.clone(),
        summary: input.summary.clone(),
        procedure: input.procedure.clone(),
        citations: input.citations.clone(),
        source_chat_id: input.source_chat_id.clone(),
        observed_at: input.observed_at,
        updated_at: input.updated_at,
        last_used_at: None,
        use_count: 0,
        quality_score: 0,
        status: RuntimeSkillStatus::Active,
        validated_success_count: 0,
        mismatch_count: 0,
        revision_count: 0,
        revision_pending: false,
        last_outcome_at: None,
        last_outcome_note: String::new(),
        supersedes: Vec::new(),
        component_topics: vec![input.topic.clone()],
        genome_lineage: Vec::new(),
        strategy_diffs: Vec::new(),
        retired_at: None,
        retirement_reason: String::new(),
    };
    records
        .iter()
        .filter(|record| {
            runtime_skill_similarity(record, &probe) >= RUNTIME_SKILL_DUPLICATE_SIMILARITY
        })
        .max_by_key(|record| runtime_skill_rank(record))
        .map(|record| record.name.clone())
}

pub(super) fn runtime_skill_similarity(
    left: &RuntimeSkillRecord,
    right: &RuntimeSkillRecord,
) -> u32 {
    let left_id = normalize_runtime_skill_text(&format!("{} {}", left.topic, left.title));
    let right_id = normalize_runtime_skill_text(&format!("{} {}", right.topic, right.title));
    if left_id == right_id {
        return 32;
    }
    trigram_overlap_score(&left_id, &right_id, 24)
        .saturating_add(u32::from(left_id.contains(&right_id) || right_id.contains(&left_id)) * 12)
}

pub(super) fn runtime_skill_rank(record: &RuntimeSkillRecord) -> u32 {
    (record.quality_score as u32)
        .saturating_add(record.use_count.saturating_mul(3))
        .saturating_add(record.citations.len() as u32 * 2)
        .saturating_add(u32::from(record.status == RuntimeSkillStatus::Active) * 6)
        .saturating_add((record.updated_at / 86_400) as u32)
}

pub(super) fn select_canonical_runtime_skill_index(group: &[RuntimeSkillRecord]) -> usize {
    let mut best_idx = 0usize;
    let mut best_rank = 0u32;
    for (idx, record) in group.iter().enumerate() {
        let rank = runtime_skill_rank(record);
        if idx == 0 || rank > best_rank {
            best_idx = idx;
            best_rank = rank;
        }
    }
    best_idx
}

pub(super) fn merge_runtime_skill_group(
    mut group: Vec<RuntimeSkillRecord>,
    canonical_idx: usize,
) -> RuntimeSkillRecord {
    let mut canonical = group.swap_remove(canonical_idx);
    for duplicate in group {
        let duplicate_lineage = runtime_skill_effective_lineage(&duplicate);
        let duplicate_strategy_diffs = duplicate.strategy_diffs.clone();
        let duplicate_source_chat_id = duplicate.source_chat_id.clone();
        if duplicate.name != canonical.name
            && !canonical
                .supersedes
                .iter()
                .any(|existing| existing == &duplicate.name)
        {
            canonical.supersedes.push(duplicate.name.clone());
        }
        for topic in duplicate
            .component_topics
            .iter()
            .chain(std::iter::once(&duplicate.topic))
        {
            if !canonical
                .component_topics
                .iter()
                .any(|existing| existing == topic)
            {
                canonical.component_topics.push(topic.clone());
            }
        }
        for citation in duplicate.citations {
            if !canonical
                .citations
                .iter()
                .any(|existing| existing == &citation)
            {
                canonical.citations.push(citation);
                canonical.citations.truncate(MAX_RUNTIME_SKILL_CITATIONS);
            }
        }
        canonical.use_count = canonical.use_count.saturating_add(duplicate.use_count);
        canonical.last_used_at = canonical.last_used_at.max(duplicate.last_used_at);
        canonical.observed_at = canonical.observed_at.max(duplicate.observed_at);
        canonical.updated_at = canonical.updated_at.max(duplicate.updated_at);
        if duplicate.quality_score > canonical.quality_score
            && duplicate.summary.len() > canonical.summary.len()
        {
            canonical.summary = duplicate.summary;
        }
        if duplicate.procedure.lines().count() > canonical.procedure.lines().count() {
            canonical.procedure = duplicate.procedure;
        }
        for mut node in duplicate_lineage {
            if node.disposition == RuntimeSkillGenomeDisposition::Active {
                node.disposition = RuntimeSkillGenomeDisposition::Superseded;
            }
            if canonical
                .genome_lineage
                .iter()
                .all(|existing| existing.node_id != node.node_id)
            {
                canonical.genome_lineage.push(node);
            }
        }
        for diff in duplicate_strategy_diffs {
            if canonical.strategy_diffs.iter().all(|existing| {
                existing.from_node_id != diff.from_node_id || existing.to_node_id != diff.to_node_id
            }) {
                canonical.strategy_diffs.push(diff);
            }
        }
        if canonical.source_chat_id.is_none() {
            canonical.source_chat_id = duplicate_source_chat_id;
        }
    }
    canonical.component_topics.compact_sort();
    canonical.component_topics.dedup();
    canonical.supersedes.compact_sort();
    canonical.supersedes.dedup();
    canonical.genome_lineage.compact_sort_by(|a, b| {
        a.recorded_at
            .cmp(&b.recorded_at)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    if canonical.genome_lineage.len() > MAX_RUNTIME_SKILL_GENOME_NODES {
        let drain = canonical.genome_lineage.len() - MAX_RUNTIME_SKILL_GENOME_NODES;
        canonical.genome_lineage.drain(0..drain);
    }
    canonical.strategy_diffs.compact_sort_by(|a, b| {
        a.recorded_at
            .cmp(&b.recorded_at)
            .then_with(|| a.to_node_id.cmp(&b.to_node_id))
    });
    if canonical.strategy_diffs.len() > MAX_RUNTIME_SKILL_STRATEGY_DIFFS {
        let drain = canonical.strategy_diffs.len() - MAX_RUNTIME_SKILL_STRATEGY_DIFFS;
        canonical.strategy_diffs.drain(0..drain);
    }
    canonical.quality_score = compute_runtime_skill_quality(&canonical);
    canonical
}

pub(super) fn apply_runtime_skill_status(
    mut record: RuntimeSkillRecord,
    now_secs: u64,
    outcome: &mut RuntimeSkillGovernanceOutcome,
) -> RuntimeSkillRecord {
    let stale = runtime_skill_is_stale(&record, now_secs);
    let has_preservable_lineage = record.validated_success_count > 0
        || record.genome_lineage.len() > 1
        || !record.strategy_diffs.is_empty()
        || !record.supersedes.is_empty();
    let next_status = if stale && has_preservable_lineage && record.use_count == 0 {
        RuntimeSkillStatus::Retired
    } else if stale && record.quality_score < 45 && record.use_count == 0 {
        RuntimeSkillStatus::LowValue
    } else if stale {
        RuntimeSkillStatus::Stale
    } else if record.quality_score < 32 && record.use_count == 0 {
        RuntimeSkillStatus::LowValue
    } else {
        RuntimeSkillStatus::Active
    };
    if next_status != record.status {
        match next_status {
            RuntimeSkillStatus::Stale => {
                outcome.stale_marked = outcome.stale_marked.saturating_add(1)
            }
            RuntimeSkillStatus::LowValue => {
                outcome.low_value_marked = outcome.low_value_marked.saturating_add(1)
            }
            RuntimeSkillStatus::Retired => {
                outcome.retired_marked = outcome.retired_marked.saturating_add(1)
            }
            RuntimeSkillStatus::Active => {}
        }
    }
    record.status = next_status;
    match next_status {
        RuntimeSkillStatus::Retired => {
            record.retired_at = Some(now_secs);
            record.retirement_reason =
                "retired after proven lineage aged out of the active working set".to_string();
            if let Some(last) = record.genome_lineage.last_mut() {
                last.disposition = RuntimeSkillGenomeDisposition::Retired;
                last.recorded_at = now_secs;
            }
        }
        _ => {
            record.retired_at = None;
            record.retirement_reason.clear();
            if let Some(last) = record.genome_lineage.last_mut() {
                if last.disposition == RuntimeSkillGenomeDisposition::Retired {
                    last.disposition = RuntimeSkillGenomeDisposition::Active;
                }
            }
        }
    }
    record
}

pub(super) fn should_prune_runtime_skill(record: &RuntimeSkillRecord, now_secs: u64) -> bool {
    matches!(record.status, RuntimeSkillStatus::LowValue)
        && runtime_skill_is_stale(record, now_secs)
        && record.use_count == 0
        && record.citations.len() <= 1
}

pub(super) fn inspect_runtime_skill_write_shape(
    write: &RuntimeSkillWrite,
    source: RuntimeSkillWriteSource,
) -> std::result::Result<(), RuntimeSkillWriteItemReport> {
    let topic = write.topic.trim().to_string();
    inspect_runtime_skill_procedure_shape(&topic, &write.content, !write.summary.trim().is_empty())
        .map_err(|(reason, detail)| RuntimeSkillWriteItemReport {
            source,
            action: RuntimeSkillWriteAction::Rejected,
            reason,
            topic,
            detail: detail.into(),
        })
}

/// Shared content-only admission for explicitly declared methods. This performs
/// no write and grants no author, execution, promotion or disclosure authority.
/// The first non-empty method line supplies the same summary context used by
/// governed tool promotion; no synthetic RuntimeSkill record is constructed.
pub fn validate_runtime_skill_method_shape(
    topic: &str,
    content: &str,
) -> std::result::Result<(), RuntimeSkillWriteReason> {
    inspect_runtime_skill_procedure_shape(topic, content, !content.trim().is_empty())
        .map_err(|(reason, _)| reason)
}

pub(super) fn inspect_runtime_skill_procedure_shape(
    topic: &str,
    content: &str,
    has_summary: bool,
) -> std::result::Result<(), (RuntimeSkillWriteReason, &'static str)> {
    let content = content.trim();
    if topic.trim().is_empty() || content.is_empty() {
        return Err((
            RuntimeSkillWriteReason::EmptyOrInvalid,
            "runtime skill write requires non-empty topic and procedure content",
        ));
    }
    if looks_like_raw_payload_text(content) {
        return Err((
            RuntimeSkillWriteReason::RawPayloadOrLog,
            "runtime skill write rejected raw payload / log shaped content",
        ));
    }
    let signal = procedural_text_signal_count(content);
    let non_empty_lines = content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    if signal < 2 && !(signal >= 1 && non_empty_lines >= 2 && has_summary) {
        return Err((RuntimeSkillWriteReason::WeakProcedure,
            "runtime skill write requires reusable procedure structure, not a bare factual sentence"));
    }
    Ok(())
}

pub(super) fn build_runtime_skill_composition_line(
    hits: &[RuntimeSkillHit],
    query: &str,
    max_chars: usize,
) -> Option<String> {
    if hits.len() < 2 {
        return None;
    }
    let normalized_query = normalize_runtime_skill_text(query);
    let first = &hits[0];
    let second = hits
        .iter()
        .skip(1)
        .find(|candidate| candidate.record.topic != first.record.topic)?;
    let query_terms = collect_runtime_skill_terms(&normalized_query);
    let first_overlap = query_terms
        .iter()
        .filter(|term| normalize_runtime_skill_text(&first.record.summary).contains(term.as_str()))
        .count();
    let second_overlap = query_terms
        .iter()
        .filter(|term| normalize_runtime_skill_text(&second.record.summary).contains(term.as_str()))
        .count();
    if first_overlap == 0 || second_overlap == 0 {
        return None;
    }
    let line = format!(
        "When both setup and verification are needed, I can combine {} and then {}.",
        first.record.title, second.record.title
    );
    (line.len() <= max_chars / 2).then_some(line)
}

pub(super) fn normalize_runtime_skill_text(input: &str) -> String {
    normalize_retrieval_text(input)
}

pub(super) fn collect_runtime_skill_terms(normalized_query: &str) -> Vec<String> {
    collect_retrieval_terms(normalized_query, 2, 24, &[2, 3])
}

pub(super) fn write_runtime_skill_record(
    storage: &dyn SkillStorage,
    record: &RuntimeSkillRecord,
) -> crate::error::Result<()> {
    write_skill(storage, &record.name, &render_runtime_skill_record(record))
}
