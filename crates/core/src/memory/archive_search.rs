//! Governed archive search over retained transcripts, daily notes, and turn logs.

#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use crate::error::Result;
use crate::util::{
    collect_retrieval_terms, normalize_retrieval_text, trigram_overlap_score,
    truncate_content_to_max,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use super::{
    render_turn_observation_ledger_block, render_turn_persona_ledger_block, MemoryStore,
    SessionStore, TranscriptEvidenceRef, TurnLedger, TurnLedgerStore,
};

mod live_sources;
use live_sources::collect_live_archive_candidates;
pub use live_sources::get_archive_record;

pub const MAX_ARCHIVE_SEARCH_LIMIT: usize = 8;
pub const MAX_ARCHIVE_GET_CONTENT_LEN: usize = 4 * 1024;

const DEFAULT_ARCHIVE_GET_CONTENT_LEN: usize = 1800;
const ARCHIVE_SEARCH_EXCERPT_LEN: usize = 220;
const ARCHIVE_TRACE_MAX_MATCHED_TERMS: usize = 4;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveSearchBackendKind {
    #[default]
    Lexical,
    IndexedHybrid,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveSearchScoreBreakdown {
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub lexical_score: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub fts_score: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub hybrid_score: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub same_chat_bonus: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_bonus: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub recency_bonus: u32,
    pub total_score: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveRetrievalTrace {
    #[serde(default)]
    pub backend: ArchiveSearchBackendKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranking_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recency_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector_reason: Option<String>,
    #[serde(default)]
    pub score: ArchiveSearchScoreBreakdown,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveRecordSource {
    Transcript,
    DailyNote,
    TurnLog,
}

impl ArchiveRecordSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Transcript => "transcript",
            Self::DailyNote => "daily_note",
            Self::TurnLog => "turn_log",
        }
    }
}

impl std::str::FromStr for ArchiveRecordSource {
    type Err = ();

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "transcript" => Ok(Self::Transcript),
            "daily_note" | "daily-note" | "daily note" => Ok(Self::DailyNote),
            "turn_log" | "turn-log" | "turn log" => Ok(Self::TurnLog),
            _ => Err(()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveRecordLocator {
    pub source: ArchiveRecordSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub req_id: Option<String>,
}

impl ArchiveRecordLocator {
    pub fn record_id(&self) -> String {
        match self.source {
            ArchiveRecordSource::Transcript => {
                if let (
                    Some(memory_space_id),
                    Some(channel_id),
                    Some(conversation_id),
                    Some(turn_id),
                ) = (
                    self.memory_space_id.as_deref(),
                    self.channel_id.as_deref(),
                    self.conversation_id.as_deref(),
                    self.turn_id.as_deref(),
                ) {
                    if let Some(message_id) = self.message_id.as_deref() {
                        return format!(
                            "transcript|{}|{}|{}|turn|{}|msg|{}",
                            memory_space_id, channel_id, conversation_id, turn_id, message_id
                        );
                    }
                    return format!(
                        "transcript|{}|{}|{}|turn|{}",
                        memory_space_id, channel_id, conversation_id, turn_id
                    );
                }
                if let Some(message_id) = self.message_id.as_deref() {
                    format!(
                        "transcript|{}|msg|{}",
                        self.chat_id.as_deref().unwrap_or_default(),
                        message_id
                    )
                } else {
                    format!(
                        "transcript|{}|{}",
                        self.chat_id.as_deref().unwrap_or_default(),
                        self.message_index.unwrap_or_default()
                    )
                }
            }
            ArchiveRecordSource::DailyNote => {
                format!(
                    "daily_note|{}",
                    self.note_name.as_deref().unwrap_or_default()
                )
            }
            ArchiveRecordSource::TurnLog => format!(
                "turn_log|{}|{}",
                self.chat_id.as_deref().unwrap_or_default(),
                self.req_id.as_deref().unwrap_or("latest")
            ),
        }
    }

    pub fn citation(&self) -> String {
        match self.source {
            ArchiveRecordSource::Transcript => {
                if let (
                    Some(memory_space_id),
                    Some(channel_id),
                    Some(conversation_id),
                    Some(turn_id),
                ) = (
                    self.memory_space_id.as_deref(),
                    self.channel_id.as_deref(),
                    self.conversation_id.as_deref(),
                    self.turn_id.as_deref(),
                ) {
                    return TranscriptEvidenceRef {
                        canonical_turn_digest: None,
                        memory_space_id: memory_space_id.to_string(),
                        channel_id: channel_id.to_string(),
                        conversation_id: conversation_id.to_string(),
                        turn_id: turn_id.to_string(),
                        message_id: self.message_id.clone(),
                        subject_id: None,
                        authority: None,
                    }
                    .display_citation();
                }
                if let Some(message_id) = self.message_id.as_deref() {
                    format!(
                        "transcript:{}#message_id={}",
                        self.chat_id.as_deref().unwrap_or("unknown"),
                        message_id
                    )
                } else {
                    format!(
                        "transcript:{}#message={}",
                        self.chat_id.as_deref().unwrap_or("unknown"),
                        self.message_index.unwrap_or_default()
                    )
                }
            }
            ArchiveRecordSource::DailyNote => format!(
                "daily_note:{}",
                self.note_name.as_deref().unwrap_or("unknown")
            ),
            ArchiveRecordSource::TurnLog => format!(
                "turn_log:{}#req={}",
                self.chat_id.as_deref().unwrap_or("unknown"),
                self.req_id.as_deref().unwrap_or("latest")
            ),
        }
    }

    pub fn parse_record_id(value: &str) -> Option<Self> {
        let mut parts = value.split('|');
        let head = parts.next()?;
        match head {
            "transcript" => {
                let rest = parts.map(str::trim).collect::<Vec<_>>();
                if rest.len() >= 5 && rest[3] == "turn" {
                    let message_id = if rest.get(5) == Some(&"msg") {
                        rest.get(6).map(|value| (*value).to_string())
                    } else {
                        None
                    };
                    return Some(Self {
                        source: ArchiveRecordSource::Transcript,
                        memory_space_id: Some(rest[0].to_string()),
                        channel_id: Some(rest[1].to_string()),
                        conversation_id: Some(rest[2].to_string()),
                        turn_id: Some(rest[4].to_string()),
                        chat_id: None,
                        message_id,
                        message_index: None,
                        note_name: None,
                        req_id: None,
                    });
                }
                let chat_id = rest.first()?.trim();
                let identity = rest.get(1)?.trim();
                let (message_id, message_index) = if identity == "msg" {
                    let message_id = rest.get(2)?.trim();
                    (Some(message_id.to_string()), None)
                } else {
                    (None, identity.parse::<usize>().ok())
                };
                Some(Self {
                    source: ArchiveRecordSource::Transcript,
                    memory_space_id: None,
                    channel_id: None,
                    conversation_id: None,
                    turn_id: None,
                    chat_id: Some(chat_id.to_string()),
                    message_id,
                    message_index,
                    note_name: None,
                    req_id: None,
                })
            }
            "daily_note" => {
                let note_name = parts.next()?.trim();
                Some(Self {
                    source: ArchiveRecordSource::DailyNote,
                    memory_space_id: None,
                    channel_id: None,
                    conversation_id: None,
                    turn_id: None,
                    chat_id: None,
                    message_id: None,
                    message_index: None,
                    note_name: Some(note_name.to_string()),
                    req_id: None,
                })
            }
            "turn_log" => {
                let chat_id = parts.next()?.trim();
                let req_id = parts.next()?.trim();
                Some(Self {
                    source: ArchiveRecordSource::TurnLog,
                    memory_space_id: None,
                    channel_id: None,
                    conversation_id: None,
                    turn_id: None,
                    chat_id: Some(chat_id.to_string()),
                    message_id: None,
                    message_index: None,
                    note_name: None,
                    req_id: Some(req_id.to_string()),
                })
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveSearchHit {
    pub record_id: String,
    pub citation: String,
    pub locator: ArchiveRecordLocator,
    pub source: ArchiveRecordSource,
    pub title: String,
    pub excerpt: String,
    pub score: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieval_trace: Option<ArchiveRetrievalTrace>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveSearchSourceStats {
    pub source: ArchiveRecordSource,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub candidate_count: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub hit_count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveSearchQueryReport {
    pub query: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub normalized_terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id_filter: Option<String>,
    /// Profile directory window in unfiltered recall, in addition to the preferred chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_chat_limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requested_sources: Vec<ArchiveRecordSource>,
    pub limit: usize,
    #[serde(default)]
    pub weak_query: bool,
    #[serde(default)]
    pub backend: ArchiveSearchBackendKind,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub candidate_count: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub returned_hit_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_citations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_match_terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_stats: Vec<ArchiveSearchSourceStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub miss_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveSearchResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hits: Vec<ArchiveSearchHit>,
    pub report: ArchiveSearchQueryReport,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveRecord {
    pub record_id: String,
    pub citation: String,
    pub locator: ArchiveRecordLocator,
    pub source: ArchiveRecordSource,
    pub title: String,
    pub excerpt: String,
    pub content: String,
    pub content_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieval_trace: Option<ArchiveRetrievalTrace>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArchiveSearchQuery<'a> {
    pub query: &'a str,
    pub preferred_chat_id: Option<&'a str>,
    pub chat_id_filter: Option<&'a str>,
    pub sources: &'a [ArchiveRecordSource],
    pub limit: usize,
}

#[derive(Clone)]
struct ArchiveSearchCandidate {
    locator: ArchiveRecordLocator,
    source: ArchiveRecordSource,
    title: String,
    content: String,
    cues: Vec<String>,
    observed_at: Option<u64>,
    current_chat_match: bool,
    normalized_title: String,
    normalized_content: String,
    normalized_document: String,
    estimated_doc_len: usize,
    backend_fts_score: u32,
}

#[derive(Default)]
struct ArchiveCorpusStats {
    document_count: usize,
    avg_doc_len: f32,
    document_frequency: HashMap<String, usize>,
}

#[derive(Clone, Copy)]
struct PreparedArchiveSearchQuery<'a> {
    raw: ArchiveSearchQuery<'a>,
    limit: usize,
    weak_query: bool,
}

fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

impl<'a> PreparedArchiveSearchQuery<'a> {
    fn new(raw: ArchiveSearchQuery<'a>, terms: &'a [String]) -> Self {
        Self {
            raw,
            limit: raw.limit.clamp(1, MAX_ARCHIVE_SEARCH_LIMIT),
            weak_query: raw.query.trim().is_empty() || terms.is_empty(),
        }
    }
}

pub fn search_archive_records_detailed(
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    query: ArchiveSearchQuery<'_>,
) -> Result<ArchiveSearchResult> {
    let terms = collect_archive_match_terms(query.query);
    let prepared = PreparedArchiveSearchQuery::new(query, &terms);
    let candidates =
        collect_live_archive_candidates(session_store, memory_store, turn_ledger_store, query)?;
    let candidate_sources = candidates
        .iter()
        .map(|candidate| candidate.source)
        .collect::<Vec<_>>();
    let stats = build_archive_corpus_stats(&candidates, &terms);
    let newest_observed_at = candidates
        .iter()
        .filter_map(|candidate| candidate.observed_at)
        .max()
        .unwrap_or(0);
    let mut hits = score_archive_candidates(
        candidates,
        prepared,
        &terms,
        &stats,
        newest_observed_at,
        archive_search_backend_kind_fallback(),
    );
    hits.compact_sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.observed_at.cmp(&a.observed_at))
            .then_with(|| a.citation.cmp(&b.citation))
    });
    hits.truncate(prepared.limit);
    let mut report = build_archive_search_query_report(
        prepared,
        &terms,
        archive_search_backend_kind_fallback(),
        &candidate_sources,
        &hits,
    );
    if query.chat_id_filter.is_none() {
        report.candidate_chat_limit = session_store.archive_candidate_chat_limit();
    }
    Ok(ArchiveSearchResult { report, hits })
}

pub fn search_archive_records(
    session_store: &dyn SessionStore,
    memory_store: &dyn MemoryStore,
    turn_ledger_store: &dyn TurnLedgerStore,
    query: ArchiveSearchQuery<'_>,
) -> Result<Vec<ArchiveSearchHit>> {
    Ok(
        search_archive_records_detailed(session_store, memory_store, turn_ledger_store, query)?
            .hits,
    )
}

fn score_archive_candidates(
    candidates: Vec<ArchiveSearchCandidate>,
    query: PreparedArchiveSearchQuery<'_>,
    terms: &[String],
    stats: &ArchiveCorpusStats,
    newest_observed_at: u64,
    backend: ArchiveSearchBackendKind,
) -> Vec<ArchiveSearchHit> {
    candidates
        .into_iter()
        .filter_map(|candidate| {
            let (score, trace, matched_terms) = score_archive_candidate(
                &candidate,
                query,
                terms,
                stats,
                newest_observed_at,
                backend,
            );
            let substantive = trace.score.lexical_score > 0
                || trace.score.fts_score > 0
                || trace.score.hybrid_score >= 4;
            if !query.weak_query && !substantive {
                return None;
            }
            Some(ArchiveSearchHit {
                record_id: candidate.locator.record_id(),
                citation: candidate.locator.citation(),
                excerpt: pick_archive_excerpt(
                    &candidate.content,
                    if matched_terms.is_empty() {
                        terms
                    } else {
                        matched_terms.as_slice()
                    },
                    ARCHIVE_SEARCH_EXCERPT_LEN,
                ),
                locator: candidate.locator,
                source: candidate.source,
                title: candidate.title,
                score,
                cues: build_archive_hit_cues(&candidate.cues, &trace),
                observed_at: candidate.observed_at,
                retrieval_trace: Some(trace),
            })
        })
        .collect()
}

fn score_archive_candidate(
    candidate: &ArchiveSearchCandidate,
    query: PreparedArchiveSearchQuery<'_>,
    terms: &[String],
    stats: &ArchiveCorpusStats,
    newest_observed_at: u64,
    backend: ArchiveSearchBackendKind,
) -> (u32, ArchiveRetrievalTrace, Vec<String>) {
    let matched_terms = matched_archive_terms(
        &candidate.normalized_title,
        &candidate.normalized_content,
        terms,
    );
    let lexical_score = lexical_archive_score(
        &candidate.normalized_title,
        &candidate.normalized_content,
        &matched_terms,
    );
    let fts_score = archive_fts_score(candidate, terms, stats);
    let hybrid_score = archive_hybrid_score(candidate, query.raw.query);
    let same_chat_bonus = if candidate.current_chat_match { 10 } else { 0 };
    let (source_bonus, source_reason) =
        archive_source_preference_bonus(candidate, query.raw.sources, same_chat_bonus > 0);
    let (recency_bonus, recency_reason) =
        archive_recency_bonus(candidate.observed_at, newest_observed_at);
    let total_score = lexical_score
        .saturating_add(fts_score)
        .saturating_add(hybrid_score)
        .saturating_add(same_chat_bonus)
        .saturating_add(source_bonus)
        .saturating_add(recency_bonus);
    let trace = ArchiveRetrievalTrace {
        backend,
        matched_terms: matched_terms
            .iter()
            .take(ARCHIVE_TRACE_MAX_MATCHED_TERMS)
            .cloned()
            .collect(),
        ranking_reason: Some(build_archive_ranking_reason(
            candidate,
            lexical_score,
            fts_score,
            hybrid_score,
            same_chat_bonus,
        )),
        source_reason,
        recency_reason,
        selector_reason: Some(build_archive_selector_reason(
            candidate,
            &matched_terms,
            query.raw.preferred_chat_id,
        )),
        score: ArchiveSearchScoreBreakdown {
            lexical_score,
            fts_score,
            hybrid_score,
            same_chat_bonus,
            source_bonus,
            recency_bonus,
            total_score,
        },
    };
    (total_score, trace, matched_terms)
}

fn build_archive_corpus_stats(
    candidates: &[ArchiveSearchCandidate],
    terms: &[String],
) -> ArchiveCorpusStats {
    if candidates.is_empty() {
        return ArchiveCorpusStats::default();
    }
    let mut total_len = 0usize;
    let mut document_frequency = HashMap::new();
    for candidate in candidates {
        total_len = total_len.saturating_add(candidate.estimated_doc_len);
        let mut seen = HashSet::new();
        for term in terms {
            if candidate.normalized_document.contains(term) && seen.insert(term.clone()) {
                *document_frequency.entry(term.clone()).or_insert(0) += 1;
            }
        }
    }
    ArchiveCorpusStats {
        document_count: candidates.len(),
        avg_doc_len: total_len as f32 / candidates.len() as f32,
        document_frequency,
    }
}

fn matched_archive_terms(
    normalized_title: &str,
    normalized_content: &str,
    terms: &[String],
) -> Vec<String> {
    let mut matched = Vec::new();
    for term in terms {
        if normalized_title.contains(term) || normalized_content.contains(term) {
            matched.push(term.clone());
        }
    }
    matched
}

fn lexical_archive_score(
    normalized_title: &str,
    normalized_content: &str,
    terms: &[String],
) -> u32 {
    if terms.is_empty() {
        return 1;
    }
    let mut score = 0u32;
    for term in terms {
        if normalized_title.contains(term) {
            score = score.saturating_add(6);
        }
        if normalized_content.contains(term) {
            score = score.saturating_add(4);
        }
    }
    score
}

fn archive_fts_score(
    candidate: &ArchiveSearchCandidate,
    terms: &[String],
    stats: &ArchiveCorpusStats,
) -> u32 {
    if candidate.backend_fts_score > 0 {
        return candidate.backend_fts_score;
    }
    if terms.is_empty() || stats.avg_doc_len <= 0.0 {
        return 0;
    }
    let doc_len = candidate.estimated_doc_len as f32;
    let avg_doc_len = stats.avg_doc_len.max(1.0);
    let mut score = 0.0f32;
    for term in terms {
        let tf_title = archive_term_frequency(&candidate.normalized_title, term) as f32;
        let tf_body = archive_term_frequency(&candidate.normalized_content, term) as f32;
        let tf = tf_title.mul_add(1.5, tf_body);
        if tf <= 0.0 {
            continue;
        }
        let df = stats.document_frequency.get(term).copied().unwrap_or(0) as f32;
        let idf = (((stats.document_count.max(1) as f32) + 1.0) / (df + 1.0)).ln_1p() + 1.0;
        let k1 = 1.2f32;
        let b = 0.75f32;
        let norm = tf * (k1 + 1.0) / (tf + k1 * (1.0 - b + b * (doc_len / avg_doc_len)));
        score += idf * norm;
    }
    (score * 6.0).round().max(0.0) as u32
}

fn archive_hybrid_score(candidate: &ArchiveSearchCandidate, query_text: &str) -> u32 {
    let query = normalize_archive_match_text(query_text);
    if query.is_empty() {
        return 0;
    }
    trigram_overlap_score(&query, &candidate.normalized_document, 24)
}

struct ArchiveSearchCandidateInput {
    locator: ArchiveRecordLocator,
    source: ArchiveRecordSource,
    title: String,
    content: String,
    cues: Vec<String>,
    observed_at: Option<u64>,
    current_chat_match: bool,
    backend_fts_score: u32,
}

fn build_archive_search_candidate(input: ArchiveSearchCandidateInput) -> ArchiveSearchCandidate {
    let normalized_title = normalize_archive_match_text(&input.title);
    let normalized_content = normalize_archive_match_text(&input.content);
    let normalized_document =
        combine_normalized_archive_parts(&normalized_title, &normalized_content);
    let estimated_doc_len = archive_document_len(&normalized_document);
    ArchiveSearchCandidate {
        locator: input.locator,
        source: input.source,
        title: input.title,
        content: input.content,
        cues: input.cues,
        observed_at: input.observed_at,
        current_chat_match: input.current_chat_match,
        normalized_title,
        normalized_content,
        normalized_document,
        estimated_doc_len,
        backend_fts_score: input.backend_fts_score,
    }
}

fn combine_normalized_archive_parts(title: &str, content: &str) -> String {
    match (title.is_empty(), content.is_empty()) {
        (true, true) => String::new(),
        (false, true) => title.to_string(),
        (true, false) => content.to_string(),
        (false, false) => {
            let mut combined = String::with_capacity(title.len() + content.len() + 1);
            combined.push_str(title);
            combined.push(' ');
            combined.push_str(content);
            combined
        }
    }
}

fn archive_document_len(normalized_document: &str) -> usize {
    normalized_document
        .split_whitespace()
        .count()
        .max(normalized_document.chars().count() / 4)
}

fn archive_source_preference_bonus(
    candidate: &ArchiveSearchCandidate,
    source_preferences: &[ArchiveRecordSource],
    current_chat_match: bool,
) -> (u32, Option<String>) {
    if let Some(index) = source_preferences
        .iter()
        .position(|source| *source == candidate.source)
    {
        let bonus = ((source_preferences.len().saturating_sub(index)) as u32).saturating_mul(2);
        return (
            bonus,
            Some(format!(
                "requested source preference favored {}",
                candidate.source.label()
            )),
        );
    }
    let (bonus, label) = match candidate.source {
        ArchiveRecordSource::Transcript if current_chat_match => (4, "current transcript evidence"),
        ArchiveRecordSource::Transcript => (3, "transcript evidence"),
        ArchiveRecordSource::DailyNote => (2, "durable daily-note evidence"),
        ArchiveRecordSource::TurnLog => (1, "execution-log evidence"),
    };
    (bonus, Some(label.to_string()))
}

fn archive_recency_bonus(
    observed_at: Option<u64>,
    newest_observed_at: u64,
) -> (u32, Option<String>) {
    let Some(observed_at) = observed_at else {
        return (0, None);
    };
    if newest_observed_at == 0 || observed_at > newest_observed_at {
        return (0, None);
    }
    let age = newest_observed_at.saturating_sub(observed_at);
    let (bonus, label) = if age <= 86_400 {
        (6, "same-day evidence")
    } else if age <= 7 * 86_400 {
        (4, "recent-week evidence")
    } else if age <= 30 * 86_400 {
        (2, "recent-month evidence")
    } else {
        (0, "older evidence")
    };
    (bonus, (bonus > 0).then_some(label.to_string()))
}

fn build_archive_ranking_reason(
    candidate: &ArchiveSearchCandidate,
    lexical_score: u32,
    fts_score: u32,
    hybrid_score: u32,
    same_chat_bonus: u32,
) -> String {
    let mut parts = Vec::with_capacity(4);
    if lexical_score > 0 {
        parts.push("exact term overlap".to_string());
    }
    if fts_score > 0 {
        parts.push("fts-style term weighting".to_string());
    }
    if hybrid_score > 0 {
        parts.push("hybrid fuzzy match".to_string());
    }
    if same_chat_bonus > 0 && candidate.current_chat_match {
        parts.push("same chat boost".to_string());
    }
    if parts.is_empty() {
        format!("{} evidence remained eligible", candidate.source.label())
    } else {
        parts.join(", ")
    }
}

fn build_archive_hit_cues(base_cues: &[String], trace: &ArchiveRetrievalTrace) -> Vec<String> {
    let mut cues = base_cues.to_vec();
    for term in trace
        .matched_terms
        .iter()
        .take(ARCHIVE_TRACE_MAX_MATCHED_TERMS)
    {
        cues.push(format!("match:{term}"));
    }
    if trace.score.recency_bonus > 0 {
        cues.push(format!("recent+{}", trace.score.recency_bonus));
    }
    cues
}

fn build_archive_search_query_report(
    query: PreparedArchiveSearchQuery<'_>,
    terms: &[String],
    backend: ArchiveSearchBackendKind,
    candidate_sources: &[ArchiveRecordSource],
    hits: &[ArchiveSearchHit],
) -> ArchiveSearchQueryReport {
    let candidate_count = candidate_sources.len();
    ArchiveSearchQueryReport {
        query: query.raw.query.trim().to_string(),
        normalized_terms: terms.to_vec(),
        preferred_chat_id: query.raw.preferred_chat_id.map(str::to_string),
        chat_id_filter: query.raw.chat_id_filter.map(str::to_string),
        candidate_chat_limit: None,
        requested_sources: query.raw.sources.to_vec(),
        limit: query.limit,
        weak_query: query.weak_query,
        backend,
        candidate_count,
        returned_hit_count: hits.len(),
        top_citations: collect_archive_top_citations(hits, 3),
        top_match_terms: collect_archive_top_match_terms(hits, 4),
        source_stats: build_archive_source_stats(candidate_sources, hits, query.raw.sources),
        miss_reason: build_archive_search_miss_reason(query, terms, candidate_count, hits),
    }
}

fn collect_archive_top_citations(hits: &[ArchiveSearchHit], max_items: usize) -> Vec<String> {
    let mut citations = Vec::with_capacity(hits.len().min(max_items));
    for hit in hits {
        if citations.iter().any(|existing| existing == &hit.citation) {
            continue;
        }
        citations.push(hit.citation.clone());
        if citations.len() >= max_items {
            break;
        }
    }
    citations
}

fn collect_archive_top_match_terms(hits: &[ArchiveSearchHit], max_items: usize) -> Vec<String> {
    let mut terms = Vec::with_capacity(max_items);
    for hit in hits {
        let Some(trace) = hit.retrieval_trace.as_ref() else {
            continue;
        };
        for term in &trace.matched_terms {
            if terms.iter().any(|existing| existing == term) {
                continue;
            }
            terms.push(term.clone());
            if terms.len() >= max_items {
                return terms;
            }
        }
    }
    terms
}

fn build_archive_source_stats(
    candidate_sources: &[ArchiveRecordSource],
    hits: &[ArchiveSearchHit],
    requested_sources: &[ArchiveRecordSource],
) -> Vec<ArchiveSearchSourceStats> {
    let mut candidate_by_source = HashMap::<ArchiveRecordSource, usize>::new();
    let mut hit_by_source = HashMap::<ArchiveRecordSource, usize>::new();
    for source in candidate_sources {
        *candidate_by_source.entry(*source).or_insert(0) += 1;
    }
    for hit in hits {
        *hit_by_source.entry(hit.source).or_insert(0) += 1;
    }
    let mut sources = if requested_sources.is_empty() {
        vec![
            ArchiveRecordSource::Transcript,
            ArchiveRecordSource::DailyNote,
            ArchiveRecordSource::TurnLog,
        ]
    } else {
        requested_sources.to_vec()
    };
    sources.retain(|source| {
        *candidate_by_source.get(source).unwrap_or(&0) > 0
            || *hit_by_source.get(source).unwrap_or(&0) > 0
    });
    if sources.is_empty() && !candidate_sources.is_empty() {
        sources = candidate_by_source.keys().copied().collect();
        sources.compact_sort_by_key(|source| source.label());
    }
    sources
        .into_iter()
        .map(|source| ArchiveSearchSourceStats {
            source,
            candidate_count: *candidate_by_source.get(&source).unwrap_or(&0),
            hit_count: *hit_by_source.get(&source).unwrap_or(&0),
        })
        .collect()
}

fn build_archive_search_miss_reason(
    query: PreparedArchiveSearchQuery<'_>,
    terms: &[String],
    candidate_count: usize,
    hits: &[ArchiveSearchHit],
) -> Option<String> {
    if !hits.is_empty() {
        return None;
    }
    if query.raw.query.trim().is_empty() {
        return Some("empty_query".to_string());
    }
    if terms.is_empty() || query.weak_query {
        return Some("query_terms_insufficient".to_string());
    }
    if candidate_count == 0 {
        if query.raw.chat_id_filter.is_some() {
            Some("no_archive_candidates_after_chat_filter".to_string())
        } else if !query.raw.sources.is_empty() {
            Some("no_archive_candidates_for_requested_sources".to_string())
        } else {
            Some("archive_corpus_empty".to_string())
        }
    } else {
        Some("no_substantive_archive_match".to_string())
    }
}

fn build_archive_selector_reason(
    candidate: &ArchiveSearchCandidate,
    matched_terms: &[String],
    preferred_chat_id: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    parts.push(format!("source={}", candidate.source.label()));
    if let Some(chat_id) = candidate.locator.chat_id.as_deref() {
        if Some(chat_id) == preferred_chat_id {
            parts.push("current-chat preferred".to_string());
        } else {
            parts.push(format!("chat={chat_id}"));
        }
    }
    if let Some(observed_at) = candidate.observed_at {
        parts.push(format!("observed_at={observed_at}"));
    }
    if !matched_terms.is_empty() {
        parts.push(format!(
            "matched={}",
            matched_terms
                .iter()
                .take(ARCHIVE_TRACE_MAX_MATCHED_TERMS)
                .cloned()
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    parts.join("; ")
}

fn archive_term_frequency(text: &str, term: &str) -> usize {
    if text.is_empty() || term.is_empty() {
        return 0;
    }
    text.match_indices(term).count()
}

fn archive_search_backend_kind_fallback() -> ArchiveSearchBackendKind {
    ArchiveSearchBackendKind::IndexedHybrid
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

pub(crate) fn collect_archive_match_terms(query: &str) -> Vec<String> {
    let normalized = normalize_archive_match_text(query);
    if normalized.is_empty() {
        return Vec::new();
    }
    let mut terms = collect_retrieval_terms(&normalized, 2, 24, &[2, 3]);
    if normalized.split_whitespace().count() > 1 {
        push_archive_term(&mut terms, &normalized);
    }
    terms
}

fn push_archive_term(terms: &mut Vec<String>, term: &str) {
    let trimmed = term.trim();
    if trimmed.chars().count() < 2 || terms.iter().any(|item| item == trimmed) {
        return;
    }
    terms.push(trimmed.to_string());
}

pub(crate) fn normalize_archive_match_text(input: &str) -> String {
    normalize_retrieval_text(input)
}

pub(crate) fn pick_archive_excerpt(content: &str, terms: &[String], max_chars: usize) -> String {
    if content.trim().is_empty() {
        return String::new();
    }
    if !terms.is_empty() {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = normalize_archive_match_text(trimmed);
            if terms.iter().any(|term| normalized.contains(term)) {
                return truncate_content_to_max(trimmed, max_chars).to_string();
            }
        }
    }
    truncate_content_to_max(content.trim(), max_chars).to_string()
}

fn render_turn_log_content(ledger: &TurnLedger) -> String {
    let mut parts = [
        (!ledger.reason.trim().is_empty()).then(|| format!("reason={}", ledger.reason.trim())),
        (!ledger.user_preview.trim().is_empty())
            .then(|| format!("user={}", ledger.user_preview.trim())),
        (!ledger.reply_preview.trim().is_empty())
            .then(|| format!("reply={}", ledger.reply_preview.trim())),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if let Some(persona_summary) = (ledger.ingress == crate::bus::IngressKind::User)
        .then_some(ledger.persona.as_ref())
        .flatten()
        .and_then(|persona| {
            render_turn_persona_ledger_block(persona, 320)
                .map(|block| block.lines().skip(1).collect::<Vec<_>>().join(" | "))
        })
    {
        parts.push(format!("persona={}", persona_summary));
    }
    if let Some(observation_summary) = ledger.observation.as_ref().and_then(|observation| {
        render_turn_observation_ledger_block(observation, 420)
            .map(|block| block.lines().skip(1).collect::<Vec<_>>().join(" | "))
    }) {
        parts.push(format!("observation={}", observation_summary));
    }
    parts.join("; ")
}

fn turn_log_observed_at(ledger: &TurnLedger) -> Option<u64> {
    let millis = if ledger.finished_at_ms > 0 {
        ledger.finished_at_ms
    } else if ledger.updated_at_ms > 0 {
        ledger.updated_at_ms
    } else {
        ledger.started_at_ms
    };
    (millis > 0).then_some(millis / 1000)
}

pub(crate) fn parse_daily_note_observed_at(name: &str) -> Option<u64> {
    let stem = name.strip_suffix(".md").unwrap_or(name);
    let mut parts = stem.split('-');
    let year = parts.next()?.parse::<i32>().ok()?;
    let month = parts.next()?.parse::<u32>().ok()?;
    let day = parts.next()?.parse::<u32>().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    ymd_to_unix_secs(year, month, day)
}

fn ymd_to_unix_secs(year: i32, month: u32, day: u32) -> Option<u64> {
    if year < 1970 {
        return None;
    }
    let mut days = 0i64;
    for y in 1970..year {
        days += if is_leap_year(y) { 366 } else { 365 };
    }
    let month_lengths = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for len in month_lengths.iter().take(month.saturating_sub(1) as usize) {
        days += i64::from(*len);
    }
    days += i64::from(day.saturating_sub(1));
    (days >= 0).then_some((days as u64).saturating_mul(86_400))
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn archive_get_default_content_len() -> usize {
    DEFAULT_ARCHIVE_GET_CONTENT_LEN
}

#[cfg(test)]
mod tests;
