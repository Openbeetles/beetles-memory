#![allow(unused_imports)]
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptCatalogLifecycle {
    ActiveOnly,
    ActiveAndArchived,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptCatalogQuery {
    pub view: TranscriptReplayView,
    pub memory_space_id: String,
    pub governance_context_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    pub lifecycle: TranscriptCatalogLifecycle,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<TranscriptQueryCursor>,
}

impl TranscriptCatalogQuery {
    pub fn validate(&self) -> Result<()> {
        require_canonical_transcript_query_component(&self.memory_space_id, "memory_space_id")?;
        require_canonical_governance_context_digest(&self.governance_context_digest)?;
        if let Some(channel_id) = self.channel_id.as_deref() {
            require_canonical_transcript_query_component(channel_id, "channel_id")?;
        }
        validate_transcript_query_limit(self.limit)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationCatalogPage {
    pub conversations: Vec<ConversationCatalogEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<TranscriptQueryCursor>,
    pub has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationCatalogEntry {
    pub key: ConversationKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Box<ConversationCatalogPreview>>,
    pub visible_turn_count: u64,
    pub visible_message_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_visible_observed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_visible_observed_at: Option<u64>,
    pub archived: bool,
    pub head_revision: u64,
    pub head_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationCatalogPreview {
    pub anchor: TranscriptAnchor,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationCatalogCandidatePage {
    pub heads: Vec<ConversationCatalogHead>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<TranscriptQueryCursor>,
    pub has_more: bool,
}

impl ConversationCatalogCandidatePage {
    pub fn validate_for_query(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<()> {
        query.validate()?;
        require_canonical_transcript_query_component(mounted_subject_id, "mounted_subject_id")?;
        for head in &self.heads {
            head.validate()?;
            if head.mounted_subject_id != mounted_subject_id
                || head.key.memory_space_id != query.memory_space_id
                || query
                    .channel_id
                    .as_ref()
                    .is_some_and(|channel| head.key.channel_id != *channel)
            {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "catalog_candidate_outside_query_scope",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptTimelineAnchor {
    Latest,
    Before(TranscriptAnchor),
    After(TranscriptAnchor),
    Around(TranscriptAnchor),
    AroundSequence(u64),
    FirstVisibleInRange(TranscriptUtcRange),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTimelineQuery {
    pub view: TranscriptReplayView,
    pub key: ConversationKey,
    pub governance_context_digest: String,
    pub anchor: TranscriptTimelineAnchor,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<TranscriptQueryCursor>,
}

impl TranscriptTimelineQuery {
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_governance_context_digest(&self.governance_context_digest)?;
        validate_transcript_query_limit(self.limit)?;
        match &self.anchor {
            TranscriptTimelineAnchor::Latest => Ok(()),
            TranscriptTimelineAnchor::Before(anchor)
            | TranscriptTimelineAnchor::After(anchor)
            | TranscriptTimelineAnchor::Around(anchor) => {
                anchor.validate()?;
                if anchor.locator.key != self.key {
                    return Err(Error::config(
                        TRANSCRIPT_QUERY_STAGE,
                        "timeline_anchor_conversation_mismatch",
                    ));
                }
                Ok(())
            }
            TranscriptTimelineAnchor::AroundSequence(sequence) => {
                if *sequence == 0 {
                    return Err(Error::config(
                        TRANSCRIPT_QUERY_STAGE,
                        "timeline_sequence_must_be_positive",
                    ));
                }
                Ok(())
            }
            TranscriptTimelineAnchor::FirstVisibleInRange(range) => range.validate(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTimelineCandidatePage {
    pub head: ConversationCatalogHead,
    pub turns: Vec<TranscriptTurnRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_cursor: Option<TranscriptQueryCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_cursor: Option<TranscriptQueryCursor>,
    pub has_older: bool,
    pub has_newer: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTimelinePage {
    pub key: ConversationKey,
    pub head_revision: u64,
    pub head_digest: String,
    pub turns: Vec<RedactedTranscriptTurn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_cursor: Option<TranscriptQueryCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_cursor: Option<TranscriptQueryCursor>,
    pub has_older: bool,
    pub has_newer: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedTranscriptSearchQueryV1 {
    pub schema_version: u32,
    pub normalized: String,
    pub terms: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSearchSort {
    RelevanceThenObservedAt,
    ObservedAtDescending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSearchLifecycle {
    ActiveOnly,
    ActiveAndArchived,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSearchScope {
    MountedSubject {
        memory_space_id: String,
        channel_id: Option<String>,
    },
    ExactConversation {
        key: ConversationKey,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchQuery {
    pub scope: TranscriptSearchScope,
    pub governance_context_digest: String,
    pub query: NormalizedTranscriptSearchQueryV1,
    pub view: TranscriptReplayView,
    pub range: Option<TranscriptUtcRange>,
    pub sort: TranscriptSearchSort,
    pub lifecycle: TranscriptSearchLifecycle,
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<TranscriptQueryCursor>,
}

impl TranscriptSearchQuery {
    pub fn validate(&self) -> Result<()> {
        if let Some(range) = self.range {
            range.validate()?;
        }
        validate_transcript_query_limit(self.limit)?;
        require_canonical_governance_context_digest(&self.governance_context_digest)?;
        if self.query.schema_version != 1
            || self.query.normalized.is_empty()
            || self.query.terms.is_empty()
            || self.query.normalized.len() > MAX_TRANSCRIPT_SEARCH_QUERY_BYTES
            || self.query.normalized.chars().count() > MAX_TRANSCRIPT_SEARCH_QUERY_CHARS
            || self.query.terms.len() > MAX_TRANSCRIPT_SEARCH_TERMS
            || self
                .query
                .terms
                .iter()
                .any(|term| term.is_empty() || normalize_retrieval_text(term) != *term)
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "normalized_search_query_invalid",
            ));
        }
        match &self.scope {
            TranscriptSearchScope::MountedSubject {
                memory_space_id,
                channel_id,
            } => {
                require_canonical_transcript_query_component(memory_space_id, "memory_space_id")?;
                if let Some(channel_id) = channel_id.as_deref() {
                    require_canonical_transcript_query_component(channel_id, "channel_id")?;
                }
            }
            TranscriptSearchScope::ExactConversation { key } => key.validate()?,
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTextHighlight {
    pub start_char: usize,
    pub end_char: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchExcerpt {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlights: Vec<TranscriptTextHighlight>,
    pub truncated_before: bool,
    pub truncated_after: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchHit {
    pub locator: TranscriptLocator,
    pub role: String,
    pub actor: ActorAttribution,
    pub excerpt: TranscriptSearchExcerpt,
    pub score: u32,
    pub anchor: TranscriptAnchor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchCandidate {
    pub record: TranscriptTurnRecord,
    pub message_id: String,
    pub score: u32,
    pub head_revision: u64,
    pub head_digest: String,
}

impl TranscriptSearchCandidate {
    pub fn validate(&self) -> Result<()> {
        self.record.key.validate()?;
        require_canonical_transcript_query_component(&self.message_id, "message_id")?;
        if self.record.sequence == 0
            || self.head_revision == 0
            || !canonical_digest(&self.head_digest)
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "search_candidate_head_identity_invalid",
            ));
        }
        let matches = self
            .record
            .input_messages
            .iter()
            .chain(
                self.record
                    .assistant_messages
                    .iter()
                    .map(|item| &item.message),
            )
            .any(|message| message.message_id == self.message_id);
        if !matches {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "search_candidate_message_not_in_turn",
            ));
        }
        Ok(())
    }

    pub fn validate_for_scope(
        &self,
        mounted_subject_id: &str,
        scope: &TranscriptSearchScope,
    ) -> Result<()> {
        self.validate()?;
        require_canonical_transcript_query_component(mounted_subject_id, "mounted_subject_id")?;
        if self.record.subject != mounted_subject_id {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "search_candidate_subject_mismatch",
            ));
        }
        let in_scope = match scope {
            TranscriptSearchScope::MountedSubject {
                memory_space_id,
                channel_id,
            } => {
                self.record.key.memory_space_id == *memory_space_id
                    && channel_id
                        .as_ref()
                        .is_none_or(|channel| self.record.key.channel_id == *channel)
            }
            TranscriptSearchScope::ExactConversation { key } => self.record.key == *key,
        };
        if !in_scope {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "search_candidate_outside_query_scope",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchCandidatePage {
    pub candidates: Vec<TranscriptSearchCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<TranscriptQueryCursor>,
    pub has_more: bool,
    pub budget_applied: bool,
}

impl TranscriptSearchCandidatePage {
    pub fn validate_for_query(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptSearchQuery,
    ) -> Result<()> {
        query.validate()?;
        for candidate in &self.candidates {
            candidate.validate_for_scope(mounted_subject_id, &query.scope)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptSearchPage {
    pub hits: Vec<TranscriptSearchHit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<TranscriptQueryCursor>,
    pub has_more: bool,
    pub budget_applied: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptActivityQuery {
    pub key: ConversationKey,
    pub ranges: Vec<TranscriptUtcRange>,
    pub lifecycle: TranscriptSearchLifecycle,
}

impl TranscriptActivityQuery {
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        if self.ranges.is_empty() {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "activity_ranges_must_not_be_empty",
            ));
        }
        TranscriptUtcRange::validate_sorted_non_overlapping(&self.ranges)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptActivityBucket {
    pub range: TranscriptUtcRange,
    pub visible_message_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_visible_anchor: Option<TranscriptAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_visible_anchor: Option<TranscriptAnchor>,
}

impl TranscriptActivityBucket {
    pub fn validate(&self) -> Result<()> {
        self.range.validate()?;
        if self.visible_message_count == 0 {
            if self.first_visible_anchor.is_some() || self.last_visible_anchor.is_some() {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "empty_activity_bucket_must_not_claim_anchors",
                ));
            }
            return Ok(());
        }
        let (Some(first), Some(last)) = (
            self.first_visible_anchor.as_ref(),
            self.last_visible_anchor.as_ref(),
        ) else {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "nonempty_activity_bucket_requires_anchors",
            ));
        };
        first.validate()?;
        last.validate()?;
        if first.locator.key != last.locator.key
            || first.locator.mounted_subject_id != last.locator.mounted_subject_id
            || !self.range.contains(first.locator.observed_at)
            || !self.range.contains(last.locator.observed_at)
            || (first.locator.observed_at, first.locator.turn_sequence)
                > (last.locator.observed_at, last.locator.turn_sequence)
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "activity_bucket_anchor_mismatch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptActivityReport {
    pub key: ConversationKey,
    pub head_revision: u64,
    pub head_digest: String,
    pub buckets: Vec<TranscriptActivityBucket>,
    pub budget_applied: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptActivityCandidate {
    pub record: TranscriptTurnRecord,
    pub message_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptActivityCandidateBucket {
    pub range: TranscriptUtcRange,
    pub candidates: Vec<TranscriptActivityCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptActivityCandidateReport {
    pub head: ConversationCatalogHead,
    pub buckets: Vec<TranscriptActivityCandidateBucket>,
    pub budget_applied: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptAppendIntent {
    pub record: TranscriptTurnRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_alias: Option<TranscriptConversationAlias>,
}

/// Canonical intake is bound to the exact conversation used to plan the receipt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalTurnAppendIntent {
    pub observed_turn_count: usize,
    pub transcript: TranscriptAppendIntent,
}

impl CanonicalTurnAppendIntent {
    pub fn validate(&self) -> Result<()> {
        self.transcript.validate()?;
        if self
            .transcript
            .conversation_alias
            .as_ref()
            .is_some_and(|alias| alias.chat_id != self.transcript.record.session_chat_id)
        {
            return Err(Error::config(
                "canonical_turn_append",
                "session_alias_owner_mismatch",
            ));
        }
        Ok(())
    }
}

impl TranscriptAppendIntent {
    pub fn validate(&self) -> Result<()> {
        self.record.validate_canonical_intake()?;
        self.record.key.validate()?;
        require_canonical_transcript_query_component(&self.record.subject, "record.subject")?;
        if self
            .record
            .input_messages
            .iter()
            .chain(
                self.record
                    .assistant_messages
                    .iter()
                    .map(|item| &item.message),
            )
            .any(|message| message.content.len() > MAX_TRANSCRIPT_PROTOCOL_BODY_BYTES)
        {
            return Err(Error::config(
                "conversation_transcript_append",
                "transcript_message_content_budget_exceeded",
            ));
        }
        if let Some(alias) = self.conversation_alias.as_ref() {
            alias.validate_for_transcript_owner(&self.record.key, &self.record.subject)?;
        }
        if let Some(evidence) = self.record.learning_evidence.as_ref() {
            if !evidence.validate_contract()
                || evidence.memory_space_id != self.record.key.memory_space_id
                || evidence.mounted_subject_id != self.record.subject
                || evidence.conversation_id != self.record.key.conversation_id
                || evidence.turn_id != self.record.turn_id
            {
                return Err(Error::config(
                    "conversation_transcript_append",
                    "learning evidence must bind the exact transcript owner",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TranscriptSearchNormalizerV1;

impl TranscriptSearchNormalizerV1 {
    pub fn normalize(query: &str) -> Result<NormalizedTranscriptSearchQueryV1> {
        if query.len() > MAX_TRANSCRIPT_SEARCH_QUERY_BYTES
            || query.chars().count() > MAX_TRANSCRIPT_SEARCH_QUERY_CHARS
            || query.chars().any(char::is_control)
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "search_query_limit_or_control_character_invalid",
            ));
        }
        let normalized = normalize_retrieval_text(query);
        let terms = collect_retrieval_terms(query, 2, MAX_TRANSCRIPT_SEARCH_TERMS, &[2, 3]);
        if normalized.is_empty() || terms.is_empty() {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "search_query_has_no_canonical_terms",
            ));
        }
        Ok(NormalizedTranscriptSearchQueryV1 {
            schema_version: 1,
            normalized,
            terms,
        })
    }

    pub fn index_terms(content: &str, max_terms: usize) -> Result<Vec<String>> {
        if max_terms == 0 || max_terms > MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "transcript_document_index_term_budget_invalid",
            ));
        }
        let detection_limit = max_terms.checked_add(1).ok_or_else(|| {
            Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "transcript_document_index_term_budget_overflow",
            )
        })?;
        let terms = collect_retrieval_terms(content, 2, detection_limit, &[2, 3]);
        if terms.len() > max_terms {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "transcript_document_index_term_limit_exceeded",
            ));
        }
        // A valid transcript message need not contain searchable lexical terms
        // (for example a single CJK character, emoji, or punctuation). Index
        // eligibility must not become transcript admission authority.
        Ok(terms)
    }

    /// Profile-bounded indexing that never rejects long messages: keeps at most `max_terms`
    /// unique normalized terms and returns `(terms, truncated)`.
    pub fn index_terms_bounded(content: &str, max_terms: usize) -> Result<(Vec<String>, bool)> {
        if max_terms == 0 || max_terms > MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "transcript_document_index_term_budget_invalid",
            ));
        }
        let detection_limit = max_terms.checked_add(1).ok_or_else(|| {
            Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "transcript_document_index_term_budget_overflow",
            )
        })?;
        let mut terms = collect_retrieval_terms(content, 2, detection_limit, &[2, 3]);
        let truncated = terms.len() > max_terms;
        if truncated {
            terms.truncate(max_terms);
        }
        Ok((terms, truncated))
    }

    pub fn excerpt(
        content: &str,
        query: &NormalizedTranscriptSearchQueryV1,
        max_chars: usize,
    ) -> Result<TranscriptSearchExcerpt> {
        if query.schema_version != 1
            || query.normalized.is_empty()
            || query.terms.is_empty()
            || max_chars == 0
            || max_chars > MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "search_excerpt_input_invalid",
            ));
        }
        let content_chars = content.chars().collect::<Vec<_>>();
        let (normalized_chars, normalized_to_original) =
            normalize_transcript_text_with_char_map(content);
        let mut needles = Vec::with_capacity(query.terms.len().saturating_add(1));
        needles.push(query.normalized.chars().collect::<Vec<_>>());
        for term in &query.terms {
            let chars = term.chars().collect::<Vec<_>>();
            if !chars.is_empty() && !needles.iter().any(|existing| existing == &chars) {
                needles.push(chars);
            }
        }
        needles.compact_sort_by_key(|needle| std::cmp::Reverse(needle.len()));
        let mut raw_ranges = Vec::<(usize, usize)>::new();
        for needle in needles {
            if needle.is_empty() || normalized_chars.len() < needle.len() {
                continue;
            }
            for start in 0..=normalized_chars.len().saturating_sub(needle.len()) {
                if normalized_chars[start..start + needle.len()] == needle[..] {
                    let original_start = normalized_to_original[start];
                    let original_end = normalized_to_original[start + needle.len() - 1] + 1;
                    raw_ranges.push((original_start, original_end));
                }
            }
        }
        raw_ranges.compact_sort();
        raw_ranges.dedup();
        let focus = raw_ranges.first().copied().unwrap_or((0, 0));
        let start = if content_chars.len() <= max_chars {
            0
        } else {
            focus
                .0
                .saturating_sub(max_chars.saturating_sub(focus.1.saturating_sub(focus.0)) / 2)
                .min(content_chars.len().saturating_sub(max_chars))
        };
        let end = start.saturating_add(max_chars).min(content_chars.len());
        let text = content_chars[start..end].iter().collect::<String>();
        let mut highlights = raw_ranges
            .into_iter()
            .filter_map(|(range_start, range_end)| {
                let clipped_start = range_start.max(start);
                let clipped_end = range_end.min(end);
                (clipped_start < clipped_end).then_some(TranscriptTextHighlight {
                    start_char: clipped_start - start,
                    end_char: clipped_end - start,
                })
            })
            .collect::<Vec<_>>();
        highlights.compact_sort_by_key(|range| (range.start_char, range.end_char));
        highlights.dedup();
        Ok(TranscriptSearchExcerpt {
            text,
            highlights,
            truncated_before: start > 0,
            truncated_after: end < content_chars.len(),
        })
    }
}

pub(super) fn normalize_transcript_text_with_char_map(input: &str) -> (Vec<char>, Vec<usize>) {
    let mut normalized = Vec::with_capacity(input.chars().count());
    let mut mapping = Vec::with_capacity(input.chars().count());
    let mut pending_space_at = None;
    for (original_index, ch) in input.chars().enumerate() {
        if ch.is_alphanumeric() || is_cjk(ch) {
            if !normalized.is_empty() {
                if let Some(space_at) = pending_space_at.take() {
                    normalized.push(' ');
                    mapping.push(space_at);
                }
            } else {
                pending_space_at = None;
            }
            for lower in ch.to_lowercase() {
                normalized.push(lower);
                mapping.push(original_index);
            }
        } else if pending_space_at.is_none() {
            pending_space_at = Some(original_index);
        }
    }
    (normalized, mapping)
}

pub(super) fn require_canonical_transcript_query_component(value: &str, field: &str) -> Result<()> {
    if value.is_empty()
        || value.trim() != value
        || value.chars().any(char::is_control)
        || value.len() > 512
    {
        return Err(Error::config(
            TRANSCRIPT_QUERY_STAGE,
            format!("{field}_must_be_canonical"),
        ));
    }
    Ok(())
}

pub(super) fn canonical_digest(value: &str) -> bool {
    value.trim() == value && value.starts_with("sha256:") && value.len() > "sha256:".len()
}

pub(super) fn canonical_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    })
}

pub(super) fn require_canonical_governance_context_digest(value: &str) -> Result<()> {
    if !canonical_sha256_digest(value) {
        return Err(Error::config(
            TRANSCRIPT_QUERY_STAGE,
            "governance_context_digest_must_be_canonical_sha256",
        ));
    }
    Ok(())
}

pub(super) fn validate_transcript_query_limit(limit: usize) -> Result<()> {
    if limit == 0 {
        return Err(Error::config(
            TRANSCRIPT_QUERY_STAGE,
            "query_limit_must_be_positive",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTurnCursor {
    pub schema_version: u32,
    pub scope_digest: String,
    pub sequence: u64,
    pub turn_id: String,
}

impl TranscriptTurnCursor {
    pub(super) const SCHEMA_VERSION: u32 = 1;

    pub fn for_record(record: &TranscriptTurnRecord) -> Self {
        Self {
            schema_version: Self::SCHEMA_VERSION,
            scope_digest: transcript_cursor_scope_digest(&record.key, &record.subject),
            sequence: record.sequence,
            turn_id: record.turn_id.clone(),
        }
    }

    pub fn encode(&self) -> Result<String> {
        self.validate_shape()?;
        let bytes = crate::compact_runtime::json::to_vec(self)
            .map_err(|error| Error::config("conversation_transcript_page", error.to_string()))?;
        Ok(format!("btc1:{}", encode_hex(&bytes)))
    }

    pub fn decode_for_scope(
        encoded: &str,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<Self> {
        let payload = encoded.trim().strip_prefix("btc1:").ok_or_else(|| {
            Error::config("conversation_transcript_page", "cursor_schema_invalid")
        })?;
        let bytes = decode_hex(payload)?;
        let cursor = crate::compact_runtime::json::from_slice::<Self>(&bytes)
            .map_err(|_| Error::config("conversation_transcript_page", "cursor_payload_invalid"))?;
        cursor.validate_shape()?;
        if cursor.scope_digest != transcript_cursor_scope_digest(key, mounted_subject_id) {
            return Err(Error::config(
                "conversation_transcript_page",
                "cursor_scope_mismatch",
            ));
        }
        Ok(cursor)
    }

    pub(super) fn validate_shape(&self) -> Result<()> {
        if self.schema_version != Self::SCHEMA_VERSION
            || self.sequence == 0
            || self.turn_id.trim().is_empty()
            || !self.scope_digest.starts_with("sha256:")
            || self.scope_digest.len() != 71
        {
            return Err(Error::config(
                "conversation_transcript_page",
                "cursor_shape_invalid",
            ));
        }
        Ok(())
    }
}

impl TranscriptTurnPage {
    pub fn from_records(
        key: ConversationKey,
        records: &[TranscriptTurnRecord],
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<Self> {
        let start = match cursor.map(str::trim).filter(|value| !value.is_empty()) {
            Some(cursor) => records
                .iter()
                .position(|record| {
                    transcript_turn_cursor(record).is_ok_and(|candidate| candidate == cursor)
                })
                .map(|index| index.saturating_add(1))
                .ok_or_else(|| Error::config("conversation_transcript_page", "cursor_not_found"))?,
            None => 0,
        };
        let limit = limit.max(1);
        let end = start.saturating_add(limit).min(records.len());
        let turns = records[start..end].to_vec();
        let has_more = end < records.len();
        let next_cursor = if has_more {
            turns.last().map(transcript_turn_cursor).transpose()?
        } else {
            None
        };
        Ok(Self {
            key,
            turns,
            next_cursor,
            has_more,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptRepairIssueKind {
    MissingSourceTurn,
    MissingSourceMessage,
    MissingAttrTargetTurn,
    MissingAttrTargetMessage,
    OrphanDerivedRef,
    MismatchedSourceKey,
    MismatchedAttrSourceKey,
    OversizedAttrValue,
    InvalidAttrKey,
    InvalidAttrVisibility,
    CorruptTranscriptAttrRecord,
    DuplicateTurnCursor,
    CorruptRecord,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptRepairIssue {
    pub kind: TranscriptRepairIssueKind,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_ref: Option<DerivedMemoryRef>,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptRepairInspection {
    pub turns: Vec<TranscriptTurnRecord>,
    pub derived_refs: Vec<DerivedMemoryRef>,
    pub attrs: Vec<TranscriptAttrEnvelope>,
    pub issues: Vec<TranscriptRepairIssue>,
    pub checked_turns: usize,
    pub checked_derived_refs: usize,
    pub checked_attrs: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptRepairReport {
    pub key: ConversationKey,
    pub checked_turns: usize,
    pub checked_derived_refs: usize,
    pub checked_attrs: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<TranscriptRepairIssue>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub profile_budget_applied: bool,
    pub fail_closed: bool,
}

impl RedactedTranscriptSlice {
    pub fn from_records(
        key: ConversationKey,
        view: TranscriptReplayView,
        records: &[TranscriptTurnRecord],
    ) -> Self {
        Self::from_records_with_attrs(key, view, records, &[])
    }

    pub fn from_records_with_attrs(
        key: ConversationKey,
        view: TranscriptReplayView,
        records: &[TranscriptTurnRecord],
        attrs: &[TranscriptAttrEnvelope],
    ) -> Self {
        let mut redacted_messages = 0usize;
        let mut redacted_host_refs = 0usize;
        let mut redactions = Vec::new();
        let turns = records
            .iter()
            .map(|record| {
                let attrs_for_turn =
                    filter_attrs_for_target(record, None, attrs, view, &mut redactions);
                let input_messages = record
                    .input_messages
                    .iter()
                    .map(|message| {
                        let attrs_for_message = filter_attrs_for_target(
                            record,
                            Some(&message.message_id),
                            attrs,
                            view,
                            &mut redactions,
                        );
                        redact_message_for_view(
                            record,
                            message,
                            view,
                            attrs_for_message,
                            &mut redacted_messages,
                            &mut redactions,
                        )
                    })
                    .collect();
                let assistant_messages = record
                    .assistant_messages
                    .iter()
                    .map(|item| {
                        let message = &item.message;
                        let attrs_for_message = filter_attrs_for_target(
                            record,
                            Some(&message.message_id),
                            attrs,
                            view,
                            &mut redactions,
                        );
                        let mut visible = redact_message_for_view(
                            record,
                            message,
                            view,
                            attrs_for_message,
                            &mut redacted_messages,
                            &mut redactions,
                        );
                        if visible.content.is_some()
                            && record.redaction_state == TranscriptRedactionState::RawAvailable
                        {
                            visible.perception_sources = perception_sources_for_assistant_sequence(
                                &record.perception_source_uses,
                                message.sequence,
                            );
                        }
                        RedactedTranscriptAssistantMessage {
                            message: visible,
                            settlement: item.settlement,
                        }
                    })
                    .collect();
                let host_refs = filter_host_refs_for_view(
                    record,
                    view,
                    &mut redacted_host_refs,
                    &mut redactions,
                );
                RedactedTranscriptTurn {
                    turn_id: record.turn_id.clone(),
                    sequence: record.sequence,
                    subject: record.subject.clone(),
                    actor: record.actor.clone(),
                    delivery_status: record.delivery_status,
                    attrs: attrs_for_turn,
                    input_messages,
                    assistant_messages,
                    host_refs,
                    lifecycle_state: record.lifecycle_state,
                    redaction_state: record.redaction_state,
                }
            })
            .collect::<Vec<_>>();
        let redaction_reasons = collect_redaction_reasons(&redactions);
        Self {
            key,
            view,
            audit: TranscriptReplayAudit {
                view,
                source_turns: records.len(),
                returned_turns: turns.len(),
                redacted_messages,
                redacted_host_refs,
                redaction_reasons,
            },
            turns,
            redactions,
        }
    }
}

pub(super) fn perception_sources_for_assistant_sequence(
    uses: &[TranscriptPerceptionSourceUseV1],
    sequence: u64,
) -> Vec<super::super::PerceptionEpisodeSourceRef> {
    let mut sources = uses
        .iter()
        .filter(|usage| sequence >= usage.first_affected_assistant_sequence)
        .map(|usage| usage.source.clone())
        .collect::<Vec<_>>();
    sources.compact_sort();
    sources.dedup();
    sources
}

pub trait ConversationTranscriptStore: Send + Sync {
    /// Turn count and raw message count from the same exact conversation head.
    fn canonical_conversation_counts(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<(usize, usize)>;

    fn append_canonical_turn_intent(
        &self,
        intent: &CanonicalTurnAppendIntent,
    ) -> Result<TranscriptCommitReport>;
    fn append_turn_intent(&self, intent: &TranscriptAppendIntent)
        -> Result<TranscriptCommitReport>;
    fn append_turn(&self, record: &TranscriptTurnRecord) -> Result<TranscriptCommitReport> {
        self.append_turn_intent(&TranscriptAppendIntent {
            record: record.clone(),
            conversation_alias: None,
        })
    }
    fn remember_conversation_alias(&self, alias: &TranscriptConversationAlias) -> Result<()>;
    fn resolve_conversation_alias(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> Result<Option<String>>;
    fn get_turn(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> Result<Option<TranscriptTurnRecord>>;
    fn list_turns(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>>;
    /// Bounded recent messages from the exact conversation under the supplied disclosure view.
    fn recent_session_slice(
        &self,
        key: &ConversationKey,
        scope: &crate::memory::PrivateFactScope,
        view: TranscriptReplayView,
        message_limit: usize,
    ) -> Result<TranscriptSessionSlice>;

    fn list_conversation_catalog(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage>;
    /// Inspect at most two visible matches to distinguish a unique ID from ambiguous channels.
    fn conversation_keys_by_id(
        &self,
        scope: &crate::memory::PrivateFactScope,
        query: &TranscriptCatalogQuery,
        id: &str,
    ) -> Result<Vec<ConversationKey>> {
        let subject = scope.mounted().subject_id.as_str();
        let mut page_query = query.clone();
        let mut keys = Vec::new();
        loop {
            let page = self.list_conversation_catalog(subject, &page_query)?;
            page.validate_for_query(subject, &page_query)?;
            for head in page.heads {
                if head.exclusively_owned_by(scope)
                    && head.key.conversation_id == id
                    && head
                        .catalog_disclosure(query.view)
                        .last_observed_at(true)
                        .is_some()
                {
                    keys.push(head.key);
                    if keys.len() == 2 {
                        return Ok(keys);
                    }
                }
            }
            let Some(cursor) = page.next_cursor else {
                return Ok(keys);
            };
            page_query.cursor = Some(cursor);
        }
    }

    fn archive_candidate_heads(
        &self,
        subject: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<Vec<ConversationCatalogHead>> {
        let page = self.list_conversation_catalog(subject, query)?;
        page.validate_for_query(subject, query)?;
        Ok(page.heads)
    }
    fn query_transcript_timeline(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage>;
    fn search_transcript(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage>;
    fn query_transcript_activity(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptActivityQuery,
    ) -> Result<TranscriptActivityCandidateReport>;
    /// Read one currently disclosable source for a directory entry. Stores with
    /// an ordered message index can stop as soon as the first source is found.
    fn first_catalog_source(
        &self,
        scope: &crate::memory::PrivateFactScope,
        query: &TranscriptActivityQuery,
        view: TranscriptReplayView,
    ) -> Result<(ConversationCatalogHead, bool, Option<TranscriptTurnRecord>)> {
        let subject = scope.mounted().subject_id.as_str();
        let mut matched = false;
        let mut first = None;
        let mut position = None;
        let (head, limited) =
            self.visit_transcript_activity(subject, query, &mut |index, candidate| {
                let turn = candidate.record;
                if !scope.permits_turn(&turn) {
                    return Ok(());
                }
                let Some(message) = turn
                    .visible_session_messages(view)
                    .find(|m| m.message_id == candidate.message_id)
                else {
                    return Ok(());
                };
                if turn.key == query.key
                    && turn.subject == subject
                    && query
                        .ranges
                        .get(index)
                        .is_some_and(|range| range.contains(message.observed_at))
                    && transcript_message_is_query_index_eligible(message)
                {
                    matched = true;
                    let Some(preview) =
                        turn.catalog_preview_message(view, false, query.ranges.get(index).copied())
                    else {
                        return Ok(());
                    };
                    let key = (preview.observed_at, turn.sequence, preview.sequence);
                    if position.is_none_or(|current| key < current) {
                        position = Some(key);
                        first = Some(turn);
                    }
                }
                Ok(())
            })?;
        if limited {
            return Err(Error::config_code(
                TRANSCRIPT_QUERY_STAGE,
                "catalog_source_budget_exhausted",
            ));
        }
        Ok((head, matched, first))
    }
    /// Stream activity so a caller can reduce large UTC buckets without retaining turn bodies.
    fn visit_transcript_activity(
        &self,
        subject: &str,
        query: &TranscriptActivityQuery,
        visit: &mut dyn FnMut(usize, TranscriptActivityCandidate) -> Result<()>,
    ) -> Result<(ConversationCatalogHead, bool)> {
        let report = self.query_transcript_activity(subject, query)?;
        if report.buckets.len() != query.ranges.len() {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "activity bucket count mismatch",
            ));
        }
        for (index, bucket) in report.buckets.into_iter().enumerate() {
            if bucket.range != query.ranges[index] {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "activity bucket range mismatch",
                ));
            }
            for candidate in bucket.candidates {
                visit(index, candidate)?;
            }
        }
        Ok((report.head, report.budget_applied))
    }
    fn turn_count(&self, key: &ConversationKey, mounted_subject_id: &str) -> Result<usize>;
    fn list_turns_page(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<TranscriptTurnPage>;
    fn upsert_transcript_attrs(
        &self,
        _key: &ConversationKey,
        _mounted_subject_id: &str,
        _attrs: &[TranscriptAttrEnvelope],
    ) -> Result<TranscriptAttrWriteReport> {
        Err(Error::config(
            "conversation_transcript_attr",
            "transcript attr persistence is not implemented for this store",
        ))
    }
    fn list_transcript_attrs(
        &self,
        _key: &ConversationKey,
        _mounted_subject_id: &str,
        _turn_id: Option<&str>,
    ) -> Result<Vec<TranscriptAttrEnvelope>> {
        Ok(Vec::new())
    }
    fn append_derived_memory_ref(
        &self,
        key: &ConversationKey,
        derived: &DerivedMemoryRef,
    ) -> Result<()>;
    fn list_derived_memory_refs(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: Option<&str>,
    ) -> Result<Vec<DerivedMemoryRef>>;
    fn apply_lifecycle_request(
        &self,
        mounted_subject_id: &str,
        request: &TranscriptLifecycleRequest,
    ) -> Result<TranscriptLifecycleReport>;

    fn inspect_repair_records(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<TranscriptRepairInspection> {
        let turns = self.list_turns(key, mounted_subject_id, usize::MAX)?;
        let attrs = self.list_transcript_attrs(key, mounted_subject_id, None)?;
        let derived_refs = self.list_derived_memory_refs(key, mounted_subject_id, None)?;
        Ok(TranscriptRepairInspection {
            checked_turns: turns.len(),
            checked_derived_refs: derived_refs.len(),
            checked_attrs: attrs.len(),
            turns,
            derived_refs,
            attrs,
            issues: Vec::new(),
        })
    }

    fn redacted_replay(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        limit: usize,
        view: TranscriptReplayView,
    ) -> Result<RedactedTranscriptSlice> {
        let records = self.list_turns(key, mounted_subject_id, limit)?;
        let mut attrs = Vec::new();
        for record in &records {
            attrs.extend(self.list_transcript_attrs(
                key,
                mounted_subject_id,
                Some(&record.turn_id),
            )?);
        }
        Ok(RedactedTranscriptSlice::from_records_with_attrs(
            key.clone(),
            view,
            &records,
            &attrs,
        ))
    }

    /// Public replay and export require a continuation bound to current disclosure authority.
    fn redacted_replay_page(
        &self,
        _key: &ConversationKey,
        _scope: &crate::memory::PrivateFactScope,
        _cursor: Option<&str>,
        _limit: usize,
        _view: TranscriptReplayView,
        _governance_context_digest: &str,
    ) -> Result<(RedactedTranscriptSlice, Option<String>, bool)> {
        Err(Error::config(
            TRANSCRIPT_QUERY_STAGE,
            "signed transcript pages unavailable",
        ))
    }

    fn repair_report(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<TranscriptRepairReport> {
        let inspection = self.inspect_repair_records(key, mounted_subject_id)?;
        let turns = inspection.turns;
        let attrs = inspection.attrs;
        let derived_refs = inspection.derived_refs;
        let mut turn_message_ids = HashMap::<String, HashSet<String>>::new();
        let mut turn_ids = HashSet::<String>::new();
        let mut turn_sequences = HashMap::<u64, String>::new();
        let mut issues = inspection.issues;
        for turn in &turns {
            if turn.turn_id.trim().is_empty() {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::CorruptRecord,
                    turn_id: turn.turn_id.clone(),
                    message_id: None,
                    derived_ref: None,
                    reason: "transcript_turn_id_empty".to_string(),
                });
            }
            if turn.key != *key {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::CorruptRecord,
                    turn_id: turn.turn_id.clone(),
                    message_id: None,
                    derived_ref: None,
                    reason: "transcript_turn_key_mismatch".to_string(),
                });
            }
            if !turn_ids.insert(turn.turn_id.clone()) {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::DuplicateTurnCursor,
                    turn_id: turn.turn_id.clone(),
                    message_id: None,
                    derived_ref: None,
                    reason: "transcript_turn_id_duplicate".to_string(),
                });
            }
            if turn.sequence > 0 {
                if let Some(previous_turn_id) =
                    turn_sequences.insert(turn.sequence, turn.turn_id.clone())
                {
                    if previous_turn_id != turn.turn_id {
                        issues.push(TranscriptRepairIssue {
                            kind: TranscriptRepairIssueKind::DuplicateTurnCursor,
                            turn_id: turn.turn_id.clone(),
                            message_id: None,
                            derived_ref: None,
                            reason: format!(
                                "transcript_turn_sequence_duplicate:{previous_turn_id}"
                            ),
                        });
                    }
                }
            }
            let mut message_ids = turn
                .input_messages
                .iter()
                .map(|message| message.message_id.clone())
                .collect::<HashSet<_>>();
            for assistant in &turn.assistant_messages {
                message_ids.insert(assistant.message.message_id.clone());
            }
            turn_message_ids.insert(turn.turn_id.clone(), message_ids);
        }
        for attr in &attrs {
            if attr.target.key != *key {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::MismatchedAttrSourceKey,
                    turn_id: attr.target.turn_id.clone(),
                    message_id: attr.target.message_id.clone(),
                    derived_ref: None,
                    reason: "transcript_attr_target_key_mismatch".to_string(),
                });
                continue;
            }
            if let Err(error) = attr.validate() {
                issues.push(TranscriptRepairIssue {
                    kind: transcript_attr_validation_issue_kind(error.to_string().as_str()),
                    turn_id: attr.target.turn_id.clone(),
                    message_id: attr.target.message_id.clone(),
                    derived_ref: None,
                    reason: error.to_string(),
                });
                continue;
            }
            let Some(message_ids) = turn_message_ids.get(&attr.target.turn_id) else {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::MissingAttrTargetTurn,
                    turn_id: attr.target.turn_id.clone(),
                    message_id: attr.target.message_id.clone(),
                    derived_ref: None,
                    reason: "transcript_attr_target_turn_missing".to_string(),
                });
                continue;
            };
            if let Some(message_id) = attr.target.message_id.as_deref() {
                if !message_ids.contains(message_id) {
                    issues.push(TranscriptRepairIssue {
                        kind: TranscriptRepairIssueKind::MissingAttrTargetMessage,
                        turn_id: attr.target.turn_id.clone(),
                        message_id: Some(message_id.to_string()),
                        derived_ref: None,
                        reason: "transcript_attr_target_message_missing".to_string(),
                    });
                }
            }
        }
        for derived in &derived_refs {
            if derived.store_key.trim().is_empty() {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::OrphanDerivedRef,
                    turn_id: derived.source.turn_id.clone(),
                    message_id: derived.source.message_id.clone(),
                    derived_ref: Some(derived.clone()),
                    reason: "derived_memory_ref_store_key_empty".to_string(),
                });
            }
            if derived.source.memory_space_id != key.memory_space_id
                || derived.source.channel_id != key.channel_id
                || derived.source.conversation_id != key.conversation_id
            {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::MismatchedSourceKey,
                    turn_id: derived.source.turn_id.clone(),
                    message_id: derived.source.message_id.clone(),
                    derived_ref: Some(derived.clone()),
                    reason: "derived_memory_ref_source_key_mismatch".to_string(),
                });
                continue;
            }
            let Some(message_ids) = turn_message_ids.get(&derived.source.turn_id) else {
                issues.push(TranscriptRepairIssue {
                    kind: TranscriptRepairIssueKind::MissingSourceTurn,
                    turn_id: derived.source.turn_id.clone(),
                    message_id: derived.source.message_id.clone(),
                    derived_ref: Some(derived.clone()),
                    reason: "derived_memory_ref_source_turn_missing".to_string(),
                });
                continue;
            };
            if let Some(message_id) = derived.source.message_id.as_deref() {
                if !message_ids.contains(message_id) {
                    issues.push(TranscriptRepairIssue {
                        kind: TranscriptRepairIssueKind::MissingSourceMessage,
                        turn_id: derived.source.turn_id.clone(),
                        message_id: Some(message_id.to_string()),
                        derived_ref: Some(derived.clone()),
                        reason: "derived_memory_ref_source_message_missing".to_string(),
                    });
                }
            }
        }
        Ok(TranscriptRepairReport {
            key: key.clone(),
            checked_turns: inspection.checked_turns,
            checked_derived_refs: inspection.checked_derived_refs,
            checked_attrs: inspection.checked_attrs,
            profile_budget_applied: false,
            fail_closed: !issues.is_empty(),
            issues,
        })
    }
}

pub(super) fn is_false(value: &bool) -> bool {
    !*value
}

pub(super) fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

pub(super) fn validate_transcript_attr_key(key: &str) -> Result<()> {
    let trimmed = key.trim();
    if trimmed != key || trimmed.is_empty() {
        return Err(Error::config(
            "transcript_attr",
            "attr key must not be empty or padded",
        ));
    }
    let mut parts = trimmed.split('.');
    let Some(owner) = parts.next() else {
        return Err(Error::config(
            "transcript_attr",
            "attr key must be namespaced",
        ));
    };
    if owner != "host" && owner != "memory" {
        return Err(Error::config(
            "transcript_attr",
            "attr key must start with host. or memory.",
        ));
    }
    let remaining = parts.collect::<Vec<_>>();
    if remaining.len() < 2 || remaining.iter().any(|part| part.is_empty()) {
        return Err(Error::config(
            "transcript_attr",
            "attr key must include namespace and name",
        ));
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(Error::config(
            "transcript_attr",
            "attr key contains unsupported characters",
        ));
    }
    Ok(())
}

pub(super) fn validate_transcript_attr_value_kind(
    kind: TranscriptAttrValueKind,
    value: &Value,
) -> Result<()> {
    let matches_kind = matches!(
        (kind, value),
        (TranscriptAttrValueKind::JsonObject, Value::Object(_))
            | (TranscriptAttrValueKind::JsonArray, Value::Array(_))
            | (TranscriptAttrValueKind::String, Value::String(_))
            | (TranscriptAttrValueKind::Number, Value::Number(_))
            | (TranscriptAttrValueKind::Boolean, Value::Bool(_))
    );
    if matches_kind {
        Ok(())
    } else {
        Err(Error::config(
            "transcript_attr",
            "attr value_kind does not match value",
        ))
    }
}

pub(super) fn record_has_message(record: &TranscriptTurnRecord, message_id: &str) -> bool {
    record
        .input_messages
        .iter()
        .any(|message| message.message_id == message_id)
        || record
            .assistant_messages
            .iter()
            .any(|item| item.message.message_id == message_id)
}

pub(super) fn transcript_attr_validation_issue_kind(reason: &str) -> TranscriptRepairIssueKind {
    if reason.contains("max_value_bytes") || reason.contains("value exceeds") {
        TranscriptRepairIssueKind::OversizedAttrValue
    } else if reason.contains("attr key") {
        TranscriptRepairIssueKind::InvalidAttrKey
    } else if reason.contains("visibility") {
        TranscriptRepairIssueKind::InvalidAttrVisibility
    } else {
        TranscriptRepairIssueKind::CorruptTranscriptAttrRecord
    }
}

pub(super) fn transcript_turn_cursor(record: &TranscriptTurnRecord) -> Result<String> {
    TranscriptTurnCursor::for_record(record).encode()
}

pub(super) fn transcript_cursor_scope_digest(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    let mut hasher = Sha256::new();
    for field in [
        "beetle_conversation_transcript_cursor_scope_v1",
        key.memory_space_id.as_str(),
        mounted_subject_id,
        key.channel_id.as_str(),
        key.conversation_id.as_str(),
    ] {
        hasher.update(field.len().to_be_bytes());
        hasher.update(field.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(super) fn encode_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut encoded = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        let _ = write!(&mut encoded, "{byte:02x}");
    }
    encoded
}

pub(super) fn decode_hex(encoded: &str) -> Result<Vec<u8>> {
    if encoded.is_empty() || !encoded.len().is_multiple_of(2) {
        return Err(Error::config(
            "conversation_transcript_page",
            "cursor_encoding_invalid",
        ));
    }
    let mut bytes = Vec::with_capacity(encoded.len() / 2);
    for pair in encoded.as_bytes().chunks_exact(2) {
        let pair = std::str::from_utf8(pair).map_err(|_| {
            Error::config("conversation_transcript_page", "cursor_encoding_invalid")
        })?;
        bytes.push(u8::from_str_radix(pair, 16).map_err(|_| {
            Error::config("conversation_transcript_page", "cursor_encoding_invalid")
        })?);
    }
    Ok(bytes)
}

pub(super) fn redact_message_for_view(
    record: &TranscriptTurnRecord,
    message: &TranscriptMessageRecord,
    view: TranscriptReplayView,
    attrs: Vec<TranscriptAttrEnvelope>,
    redacted_messages: &mut usize,
    redactions: &mut Vec<TranscriptRedactionReportItem>,
) -> RedactedTranscriptMessage {
    let redaction_reason = message_redaction_reason(record, message, view);
    if let Some(reason) = redaction_reason {
        *redacted_messages = redacted_messages.saturating_add(1);
        redactions.push(TranscriptRedactionReportItem {
            turn_id: record.turn_id.clone(),
            message_id: Some(message.message_id.clone()),
            host_ref_index: None,
            attr_id: None,
            attr_key: None,
            reason,
            source_authority: Some(message.authority),
            view,
        });
    }
    RedactedTranscriptMessage {
        message_id: message.message_id.clone(),
        role: message.role.clone(),
        content: if redaction_reason.is_some() {
            None
        } else {
            Some(message.content.clone())
        },
        attrs,
        authority: message.authority,
        actor: message.actor.clone(),
        observed_at: message.observed_at,
        redacted: redaction_reason.is_some(),
        perception_sources: Vec::new(),
    }
}

pub(super) fn filter_attrs_for_target(
    record: &TranscriptTurnRecord,
    message_id: Option<&str>,
    attrs: &[TranscriptAttrEnvelope],
    view: TranscriptReplayView,
    redactions: &mut Vec<TranscriptRedactionReportItem>,
) -> Vec<TranscriptAttrEnvelope> {
    let mut visible = Vec::new();
    for attr in attrs {
        if attr.target.key != record.key || attr.target.turn_id != record.turn_id {
            continue;
        }
        let target_matches = match (attr.target.scope, message_id) {
            (TranscriptAttrScope::Turn, None) => attr.target.message_id.is_none(),
            (TranscriptAttrScope::Message, Some(message_id)) => {
                attr.target.message_id.as_deref() == Some(message_id)
            }
            _ => false,
        };
        if !target_matches {
            continue;
        }
        if record.lifecycle_state == TranscriptLifecycleState::RawDeleted {
            redactions.push(TranscriptRedactionReportItem {
                turn_id: record.turn_id.clone(),
                message_id: message_id.map(str::to_string),
                host_ref_index: None,
                attr_id: Some(attr.attr_id.clone()),
                attr_key: Some(attr.key.clone()),
                reason: TranscriptRedactionReason::AttrLifecyclePolicy,
                source_authority: None,
                view,
            });
            continue;
        }
        if attr.validate_for_record(record).is_err() {
            redactions.push(TranscriptRedactionReportItem {
                turn_id: record.turn_id.clone(),
                message_id: message_id.map(str::to_string),
                host_ref_index: None,
                attr_id: Some(attr.attr_id.clone()),
                attr_key: Some(attr.key.clone()),
                reason: TranscriptRedactionReason::AttrVisibility,
                source_authority: None,
                view,
            });
            continue;
        }
        if let Some(reason) = transcript_attr_redaction_reason(record, attr, view) {
            redactions.push(TranscriptRedactionReportItem {
                turn_id: record.turn_id.clone(),
                message_id: message_id.map(str::to_string),
                host_ref_index: None,
                attr_id: Some(attr.attr_id.clone()),
                attr_key: Some(attr.key.clone()),
                reason,
                source_authority: None,
                view,
            });
            continue;
        }
        visible.push(transcript_attr_for_lifecycle(record, attr, view));
    }
    visible
}

pub(super) fn transcript_attr_for_lifecycle(
    record: &TranscriptTurnRecord,
    attr: &TranscriptAttrEnvelope,
    view: TranscriptReplayView,
) -> TranscriptAttrEnvelope {
    let lifecycle_redacted = matches!(
        record.redaction_state,
        TranscriptRedactionState::RawDeleted | TranscriptRedactionState::Masked
    ) || matches!(
        record.lifecycle_state,
        TranscriptLifecycleState::RawDeleted | TranscriptLifecycleState::Masked
    );
    if !lifecycle_redacted
        || attr.governance.redaction_policy
            != TranscriptAttrRedactionPolicy::OperatorAuditOnlyAfterMask
        || (view != TranscriptReplayView::OperatorAudit
            && view != TranscriptReplayView::RawOwnerOnly)
    {
        return attr.clone();
    }

    let mut redacted = attr.clone();
    redacted.value_kind = TranscriptAttrValueKind::JsonObject;
    redacted.schema_ref = Some("memory.transcript.attr.redacted.v1".to_string());
    redacted.value = serde_json::json!({
        "redacted": true,
        "reason": "transcript_lifecycle"
    });
    let value_bytes = crate::compact_runtime::json::to_vec(&redacted.value)
        .map(|bytes| bytes.len())
        .unwrap_or(0);
    redacted.governance.max_value_bytes = redacted
        .governance
        .max_value_bytes
        .max(u32::try_from(value_bytes).unwrap_or(u32::MAX));
    redacted
}

pub(super) fn transcript_attr_redaction_reason(
    record: &TranscriptTurnRecord,
    attr: &TranscriptAttrEnvelope,
    view: TranscriptReplayView,
) -> Option<TranscriptRedactionReason> {
    if !transcript_attr_visible_in_view(attr, view) {
        return Some(TranscriptRedactionReason::AttrVisibility);
    }
    let raw_deleted = matches!(record.redaction_state, TranscriptRedactionState::RawDeleted)
        || matches!(record.lifecycle_state, TranscriptLifecycleState::RawDeleted);
    if raw_deleted {
        match attr.governance.redaction_policy {
            TranscriptAttrRedactionPolicy::FollowTranscript
            | TranscriptAttrRedactionPolicy::MetadataSurvivesMask => {
                return Some(TranscriptRedactionReason::AttrLifecyclePolicy);
            }
            TranscriptAttrRedactionPolicy::OperatorAuditOnlyAfterMask => {
                if view != TranscriptReplayView::OperatorAudit
                    && view != TranscriptReplayView::RawOwnerOnly
                {
                    return Some(TranscriptRedactionReason::AttrLifecyclePolicy);
                }
            }
        }
    }
    if matches!(record.redaction_state, TranscriptRedactionState::Masked)
        || matches!(record.lifecycle_state, TranscriptLifecycleState::Masked)
    {
        match attr.governance.redaction_policy {
            TranscriptAttrRedactionPolicy::FollowTranscript => {
                return Some(TranscriptRedactionReason::AttrLifecyclePolicy);
            }
            TranscriptAttrRedactionPolicy::MetadataSurvivesMask => {}
            TranscriptAttrRedactionPolicy::OperatorAuditOnlyAfterMask => {
                if view != TranscriptReplayView::OperatorAudit
                    && view != TranscriptReplayView::RawOwnerOnly
                {
                    return Some(TranscriptRedactionReason::AttrLifecyclePolicy);
                }
            }
        }
    }
    None
}

pub(super) fn transcript_attr_visible_in_view(
    attr: &TranscriptAttrEnvelope,
    view: TranscriptReplayView,
) -> bool {
    match view {
        TranscriptReplayView::RawOwnerOnly => true,
        TranscriptReplayView::ModelContext => attr.visibility == HostRefVisibility::ModelContext,
        TranscriptReplayView::HostUi => attr.visibility == HostRefVisibility::HostUi,
        TranscriptReplayView::OperatorAudit => matches!(
            attr.visibility,
            HostRefVisibility::HostUi
                | HostRefVisibility::OperatorAudit
                | HostRefVisibility::Export
        ),
        TranscriptReplayView::Export => {
            attr.visibility == HostRefVisibility::Export && attr.governance.export_allowed
        }
    }
}

impl TranscriptTurnRecord {
    /// Iterate the messages disclosed by this view in stable transcript order.
    pub fn visible_session_messages(
        &self,
        view: TranscriptReplayView,
    ) -> impl DoubleEndedIterator<Item = &TranscriptMessageRecord> {
        self.input_messages
            .iter()
            .chain(self.assistant_messages.iter().map(|m| &m.message))
            .filter(move |message| message_redaction_reason(self, message, view).is_none())
    }

    pub fn visible_session_message_count(&self, view: TranscriptReplayView) -> usize {
        self.visible_session_messages(view).count()
    }
}

pub(super) fn message_redaction_reason(
    record: &TranscriptTurnRecord,
    message: &TranscriptMessageRecord,
    view: TranscriptReplayView,
) -> Option<TranscriptRedactionReason> {
    if matches!(record.redaction_state, TranscriptRedactionState::RawDeleted)
        || matches!(record.lifecycle_state, TranscriptLifecycleState::RawDeleted)
    {
        return Some(TranscriptRedactionReason::RawDeleted);
    }
    if matches!(record.redaction_state, TranscriptRedactionState::Masked)
        || matches!(record.lifecycle_state, TranscriptLifecycleState::Masked)
    {
        return Some(TranscriptRedactionReason::LifecycleMasked);
    }
    if matches!(record.lifecycle_state, TranscriptLifecycleState::Superseded)
        && !matches!(
            view,
            TranscriptReplayView::RawOwnerOnly | TranscriptReplayView::OperatorAudit
        )
    {
        return Some(TranscriptRedactionReason::ModelContextPolicy);
    }
    if view == TranscriptReplayView::RawOwnerOnly {
        return None;
    }
    match message.authority {
        MemoryEvidenceAuthority::PrivateGardenInternal
        | MemoryEvidenceAuthority::SoulGovernance => {
            Some(TranscriptRedactionReason::PrivateAuthority)
        }
        MemoryEvidenceAuthority::OperatorDiagnostic => {
            Some(TranscriptRedactionReason::OperatorOnly)
        }
        _ => None,
    }
}

pub(super) fn filter_host_refs_for_view(
    record: &TranscriptTurnRecord,
    view: TranscriptReplayView,
    redacted_host_refs: &mut usize,
    redactions: &mut Vec<TranscriptRedactionReportItem>,
) -> Vec<HostOpaqueRef> {
    let mut visible = Vec::with_capacity(record.host_refs.len());
    for (index, host_ref) in record.host_refs.iter().enumerate() {
        if host_ref_visible_in_view(host_ref.visibility, view) {
            let sanitized = sanitize_host_ref_for_view(host_ref, view);
            if host_ref.label.is_some() && sanitized.label.is_none() {
                redactions.push(TranscriptRedactionReportItem {
                    turn_id: record.turn_id.clone(),
                    message_id: None,
                    host_ref_index: Some(index),
                    attr_id: None,
                    attr_key: None,
                    reason: TranscriptRedactionReason::HostRefLabel,
                    source_authority: None,
                    view,
                });
            }
            visible.push(sanitized);
            continue;
        }
        *redacted_host_refs = redacted_host_refs.saturating_add(1);
        redactions.push(TranscriptRedactionReportItem {
            turn_id: record.turn_id.clone(),
            message_id: None,
            host_ref_index: Some(index),
            attr_id: None,
            attr_key: None,
            reason: TranscriptRedactionReason::HostRefVisibility,
            source_authority: None,
            view,
        });
    }
    visible
}

pub fn filter_host_refs_for_transcript_view(
    turn_id: &str,
    host_refs: &[HostOpaqueRef],
    view: TranscriptReplayView,
) -> (
    Vec<HostOpaqueRef>,
    Vec<TranscriptRedactionReportItem>,
    usize,
) {
    let mut redacted_host_refs = 0usize;
    let mut redactions = Vec::new();
    let mut visible = Vec::with_capacity(host_refs.len());
    for (index, host_ref) in host_refs.iter().enumerate() {
        if host_ref_visible_in_view(host_ref.visibility, view) {
            let sanitized = sanitize_host_ref_for_view(host_ref, view);
            if host_ref.label.is_some() && sanitized.label.is_none() {
                redactions.push(TranscriptRedactionReportItem {
                    turn_id: turn_id.to_string(),
                    message_id: None,
                    host_ref_index: Some(index),
                    attr_id: None,
                    attr_key: None,
                    reason: TranscriptRedactionReason::HostRefLabel,
                    source_authority: None,
                    view,
                });
            }
            visible.push(sanitized);
            continue;
        }
        redacted_host_refs = redacted_host_refs.saturating_add(1);
        redactions.push(TranscriptRedactionReportItem {
            turn_id: turn_id.to_string(),
            message_id: None,
            host_ref_index: Some(index),
            attr_id: None,
            attr_key: None,
            reason: TranscriptRedactionReason::HostRefVisibility,
            source_authority: None,
            view,
        });
    }
    (visible, redactions, redacted_host_refs)
}

pub(super) fn sanitize_host_ref_for_view(
    host_ref: &HostOpaqueRef,
    view: TranscriptReplayView,
) -> HostOpaqueRef {
    let mut host_ref = host_ref.clone();
    if !host_ref_label_visible_in_view(host_ref.visibility, view) {
        host_ref.label = None;
    }
    host_ref
}

pub(super) fn host_ref_label_visible_in_view(
    visibility: HostRefVisibility,
    view: TranscriptReplayView,
) -> bool {
    matches!(view, TranscriptReplayView::RawOwnerOnly)
        || matches!(
            (visibility, view),
            (HostRefVisibility::HostUi, TranscriptReplayView::HostUi)
        )
}

pub(super) fn host_ref_visible_in_view(
    visibility: HostRefVisibility,
    view: TranscriptReplayView,
) -> bool {
    match view {
        TranscriptReplayView::RawOwnerOnly => true,
        TranscriptReplayView::ModelContext => matches!(visibility, HostRefVisibility::ModelContext),
        TranscriptReplayView::HostUi => {
            matches!(
                visibility,
                HostRefVisibility::HostUi | HostRefVisibility::Export
            )
        }
        TranscriptReplayView::OperatorAudit => matches!(
            visibility,
            HostRefVisibility::HostUi
                | HostRefVisibility::OperatorAudit
                | HostRefVisibility::Export
        ),
        TranscriptReplayView::Export => matches!(visibility, HostRefVisibility::Export),
    }
}

pub(super) fn collect_redaction_reasons(
    redactions: &[TranscriptRedactionReportItem],
) -> Vec<TranscriptRedactionReason> {
    let mut reasons = Vec::new();
    for redaction in redactions {
        if !reasons.contains(&redaction.reason) {
            reasons.push(redaction.reason);
        }
    }
    reasons
}

pub(super) fn validate_key_matches_delta(
    key: &ConversationKey,
    delta: &CanonicalTurnDelta,
) -> Result<()> {
    super::super::validate_tool_observation_identities(&delta.tool_observations)?;
    if key.channel_id != delta.conversation.channel.trim() {
        return Err(Error::config(
            "transcript_turn_record",
            "conversation key channel does not match delta",
        ));
    }
    let delta_conversation = delta
        .conversation
        .conversation_id
        .as_deref()
        .unwrap_or(delta.conversation.chat_id.as_str())
        .trim();
    if key.conversation_id != delta_conversation {
        return Err(Error::config(
            "transcript_turn_record",
            "conversation key conversation_id does not match delta",
        ));
    }
    Ok(())
}

pub(super) fn encode_key_component(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "_".to_string();
    }
    let mut out = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            out.push(ch);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

pub(super) fn encode_labeled_key_component(label: &str, raw: &str) -> String {
    let encoded = encode_key_component(raw);
    format!("{label}{}:{encoded}", encoded.len())
}
