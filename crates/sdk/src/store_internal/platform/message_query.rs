//! Time and keyword reads over a bounded stream of portable message rows.
use super::*;
use crate::store_internal::message_index::{
    MessageIndexCandidate, MessageIndexPosition, MessageIndexRow, MessageSelection, NAMESPACE,
    STAGE,
};
use crate::store_internal::transcript_cursor::TranscriptSearchPosition;
use crate::store_internal::transcript_query::digest;
use bm_core::memory::MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS;
use std::ops::ControlFlow;

impl StorePlatform {
    pub(super) fn plan_message_rows(
        &self,
        before: Option<&TranscriptTurnRecord>,
        after: &TranscriptTurnRecord,
        plans: &mut Vec<RecallIndexMutationPlan>,
    ) -> Result<()> {
        let mut previous = before
            .map(MessageIndexRow::for_turn)
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row.key(), row))
            .collect::<BTreeMap<_, _>>();
        for row in MessageIndexRow::for_turn(after)? {
            let key = row.key();
            let old = previous.remove(&key);
            if before.is_some() && old.is_none() {
                return Err(Error::config(STAGE, "changed transcript message identity"));
            }
            if old.as_ref() == Some(&row) {
                continue;
            }
            plans.push((
                NAMESPACE,
                key,
                serde_json::to_value(row).map_err(serde_error)?,
                old.map(serde_json::to_value)
                    .transpose()
                    .map_err(serde_error)?,
            ));
        }
        if !previous.is_empty() {
            return Err(Error::config(
                STAGE,
                "transcript lost indexed message identity",
            ));
        }
        Ok(())
    }

    pub(super) fn verify_turn_message_rows(&self, record: &TranscriptTurnRecord) -> Result<()> {
        for expected in MessageIndexRow::for_turn(record)? {
            let actual: Option<MessageIndexRow> = self.json_get(NAMESPACE, &expected.key())?;
            if actual.as_ref() != Some(&expected) {
                return Err(Error::config(
                    STAGE,
                    "indexed message differs from transcript",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn scan_message_rows(
        &self,
        selection: &MessageSelection<'_>,
        mut visit: impl FnMut(MessageIndexCandidate) -> Result<ControlFlow<()>>,
    ) -> Result<bool> {
        let mut after = None;
        // Batches carry only fixed metadata and bounded identifiers.
        const BATCH: usize = 8;
        loop {
            let rows = self
                .engine
                .message_index_window(selection, after.as_ref(), BATCH)?;
            let done = rows.len() < BATCH;
            for (key, row) in rows {
                after = Some(MessageIndexPosition {
                    key,
                    observed_at: row.locator.observed_at,
                });
                if visit(row)?.is_break() {
                    return Ok(false);
                }
            }
            if done {
                return Ok(true);
            }
        }
    }

    fn indexed_turn(&self, locator: &TranscriptLocator) -> Result<TranscriptTurnRecord> {
        let turn = self
            .get_turn(&locator.key, &locator.mounted_subject_id, &locator.turn_id)?
            .ok_or_else(|| Error::config(STAGE, "indexed message references missing turn"))?;
        if turn.sequence != locator.turn_sequence {
            return Err(Error::config(
                STAGE,
                "indexed turn sequence differs from owner",
            ));
        }
        Ok(turn)
    }

    pub(super) fn first_visible_sequence_in_range(
        &self,
        key: &ConversationKey,
        subject: &str,
        range: &TranscriptUtcRange,
        view: TranscriptReplayView,
    ) -> Result<Option<u64>> {
        let filter = MessageSelection {
            space: &key.memory_space_id,
            subject,
            channel: Some(&key.channel_id),
            conversation: Some(&key.conversation_id),
            range: Some(*range),
            include_archived: true,
            terms: &[],
        };
        let mut first = None;
        self.scan_message_rows(&filter, |row| {
            let time = row.locator.observed_at;
            if first.is_some_and(|(best_time, _)| time > best_time) {
                return Ok(ControlFlow::Break(()));
            }
            let turn = self.indexed_turn(&row.locator)?;
            if turn.visible_session_messages(view).any(|message| {
                Some(&message.message_id) == row.locator.message_id.as_ref()
                    && message.observed_at == time
            }) {
                first =
                    Some(first.map_or((time, turn.sequence), |pos| pos.min((time, turn.sequence))));
            }
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(first.map(|(_, seq)| seq))
    }

    pub(super) fn activity_candidates(
        &self,
        query: &TranscriptActivityQuery,
        subject: &str,
    ) -> Result<TranscriptActivityCandidateReport> {
        let mut buckets: Vec<_> = query
            .ranges
            .iter()
            .map(|range| TranscriptActivityCandidateBucket {
                range: *range,
                candidates: Vec::new(),
            })
            .collect();
        let budget = self
            .runtime_budget_authority
            .current_report_shared(current_unix_secs());
        let mut remaining = budget.store_budget.snapshot_max_bytes;
        let mut count = budget
            .transcript_governance_budget
            .query_budget()
            .candidate_hydration_limit;
        let (head, budget_applied) =
            self.visit_activity_rows(query, subject, &mut |index, candidate| {
                let bytes = crate::store_internal::transaction::serialized_len(&candidate)?;
                if bytes > remaining || count == 0 {
                    return Ok(ControlFlow::Break(()));
                }
                remaining -= bytes;
                count -= 1;
                buckets[index].candidates.push(candidate);
                Ok(ControlFlow::Continue(()))
            })?;
        if budget_applied {
            for bucket in &mut buckets {
                bucket.candidates.clear();
            }
        }
        for bucket in &mut buckets {
            bucket.candidates.sort_by_cached_key(|candidate| {
                let msg = candidate
                    .record
                    .input_messages
                    .iter()
                    .chain(
                        candidate
                            .record
                            .assistant_messages
                            .iter()
                            .map(|m| &m.message),
                    )
                    .find(|m| m.message_id == candidate.message_id);
                (
                    msg.map_or(0, |m| m.observed_at),
                    candidate.record.sequence,
                    msg.map_or(0, |m| m.sequence),
                    candidate.message_id.clone(),
                )
            });
        }
        Ok(TranscriptActivityCandidateReport {
            head,
            buckets,
            budget_applied,
        })
    }

    pub(super) fn visit_activity_rows(
        &self,
        query: &TranscriptActivityQuery,
        subject: &str,
        visit: &mut dyn FnMut(usize, TranscriptActivityCandidate) -> Result<ControlFlow<()>>,
    ) -> Result<(ConversationCatalogHead, bool)> {
        query.validate()?;
        let head = self
            .load_catalog_head_exact(&query.key, subject)?
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_activity",
                    "conversation catalog head not found",
                )
            })?;
        for (index, range) in query.ranges.iter().enumerate() {
            let filter = MessageSelection {
                space: &query.key.memory_space_id,
                subject,
                channel: Some(&query.key.channel_id),
                conversation: Some(&query.key.conversation_id),
                range: Some(*range),
                include_archived: query.lifecycle == TranscriptSearchLifecycle::ActiveAndArchived,
                terms: &[],
            };
            let complete = self.scan_message_rows(&filter, |row| {
                let record = self.indexed_turn(&row.locator)?;
                visit(
                    index,
                    TranscriptActivityCandidate {
                        record,
                        message_id: row.locator.message_id.unwrap_or_default(),
                    },
                )
            })?;
            if !complete {
                return Ok((head, true));
            }
        }
        if self.load_catalog_head_exact(&query.key, subject)?.as_ref() != Some(&head) {
            return Err(Error::conflict(
                "conversation_transcript_activity",
                "conversation changed during query",
            ));
        }
        Ok((head, false))
    }

    pub(super) fn indexed_search(
        &self,
        subject: &str,
        query: &TranscriptSearchQuery,
    ) -> Result<TranscriptSearchCandidatePage> {
        query.validate()?;
        let (space, channel, conversation) = match &query.scope {
            TranscriptSearchScope::ExactConversation { key } => (
                key.memory_space_id.as_str(),
                Some(key.channel_id.as_str()),
                Some(key.conversation_id.as_str()),
            ),
            TranscriptSearchScope::MountedSubject {
                memory_space_id,
                channel_id,
            } => (memory_space_id.as_str(), channel_id.as_deref(), None),
        };
        let keyring = self.ensure_query_keyring(space, subject, channel)?;
        let state = self.catalog_state(space, subject, channel)?;
        let scope_digest = digest(&(
            &query.scope,
            subject,
            &query.query,
            query.lifecycle,
            query.sort,
            query.view,
            query.range,
            query.limit,
            &query.governance_context_digest,
        ))?;
        let visible_revision = state.as_ref().map_or(0, |s| s.disclosed_revision);
        let snapshot = digest(&visible_revision)?;
        let stale = || {
            Error::config(
                "conversation_transcript_query_cursor_stale",
                "search cursor is stale or outside scope",
            )
        };
        let claims = query
            .cursor
            .as_ref()
            .map(|c| decode_cursor(&keyring, c))
            .transpose()?;
        if let Some(claims) = &claims {
            if claims.kind != "search"
                || claims.query_digest != scope_digest
                || claims.head_digest != snapshot
                || claims.search_after.is_none()
            {
                return Err(stale());
            }
        }
        let after = claims.as_ref().and_then(|c| c.search_after.as_ref());
        let mut terms = query
            .query
            .terms
            .iter()
            .map(|t| term_digest(t))
            .collect::<Vec<_>>();
        terms.sort_unstable();
        terms.dedup();
        let filter = MessageSelection {
            space,
            subject,
            channel,
            conversation,
            range: query.range,
            include_archived: query.lifecycle == TranscriptSearchLifecycle::ActiveAndArchived,
            terms: &terms,
        };
        let budget = self
            .runtime_budget_authority
            .current_report_shared(current_unix_secs());
        let mut remaining_hydrations = budget
            .transcript_governance_budget
            .query_budget()
            .candidate_hydration_limit;
        let mut remaining_bytes = budget.store_budget.snapshot_max_bytes;
        let mut candidates = Vec::new();
        let mut last_hit = None;
        let mut boundary = after.cloned();
        // Rank only compact index rows. Hydrating provisional winners as the
        // postings arrive spends the body budget on rows that never reach the page.
        let window = query.limit + 1;
        let has_more = loop {
            let mut top = BTreeMap::new();
            let mut more_ranks = false;
            self.scan_message_rows(&filter, |row| {
                let rank = search_position(query.sort, &row)?;
                if boundary.as_ref().is_some_and(|last| &rank >= last) {
                    return Ok(ControlFlow::Continue(()));
                }
                if top.len() == window {
                    more_ranks = true;
                    if top
                        .first_key_value()
                        .is_some_and(|(lowest, _)| &rank <= lowest)
                    {
                        return Ok(ControlFlow::Continue(()));
                    }
                    top.pop_first();
                }
                top.insert(rank, row);
                Ok(ControlFlow::Continue(()))
            })?;
            let mut successor = false;
            for (rank, row) in top.into_iter().rev() {
                if remaining_hydrations == 0 {
                    return Ok(incomplete_search());
                }
                remaining_hydrations -= 1;
                boundary = Some(rank.clone());
                let record = self.indexed_turn(&row.locator)?;
                let message = record
                    .input_messages
                    .iter()
                    .chain(record.assistant_messages.iter().map(|a| &a.message))
                    .find(|message| message.message_id == rank.message_id)
                    .ok_or_else(|| Error::config(STAGE, "indexed message missing from owner"))?;
                if message.sequence != row.message_sequence
                    || message.observed_at != row.locator.observed_at
                    || record.lifecycle_state != row.lifecycle
                    || record.redaction_state != row.redaction
                {
                    return Err(Error::config(
                        STAGE,
                        "indexed message properties differ from owner",
                    ));
                }
                let Some(content) = record.visible_message_content(message, query.view) else {
                    continue;
                };
                if TranscriptSearchNormalizerV1::excerpt(
                    content,
                    &query.query,
                    MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS,
                )?
                .highlights
                .is_empty()
                {
                    continue;
                }
                if candidates.len() == query.limit {
                    successor = true;
                    break;
                }
                let bytes = crate::store_internal::transaction::serialized_len(&record)?;
                let Some(remaining) = remaining_bytes.checked_sub(bytes) else {
                    return Ok(incomplete_search());
                };
                remaining_bytes = remaining;
                let head = self
                    .load_catalog_head_exact(&row.locator.key, subject)?
                    .ok_or_else(|| {
                        Error::config(STAGE, "message references missing conversation")
                    })?;
                let (head_revision, head_digest) =
                    head.presentation_identity(query.view, filter.include_archived)?;
                candidates.push(TranscriptSearchCandidate {
                    record,
                    message_id: rank.message_id.clone(),
                    score: row.score,
                    head_revision,
                    head_digest,
                });
                last_hit = Some(rank);
            }
            if successor || !more_ranks {
                break successor;
            }
        };
        let next_cursor = if has_more {
            let last = last_hit.ok_or_else(stale)?;
            let now = current_unix_secs();
            Some(encode_cursor(
                &keyring,
                &TranscriptQueryCursorClaimsV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    key_id: keyring.current.key_id.clone(),
                    kind: "search".into(),
                    direction: "forward".into(),
                    query_digest: scope_digest,
                    lifecycle: format!("{:?}", query.lifecycle),
                    view_context: format!("{:?}", query.view),
                    limit: query.limit,
                    memory_space_id: space.into(),
                    mounted_subject_id: subject.into(),
                    channel_id: channel.unwrap_or("*").into(),
                    conversation_id: conversation.unwrap_or("*").into(),
                    head_revision: 0,
                    head_digest: snapshot,
                    snapshot_upper_bound: 0,
                    content_generation: 0,
                    index_generation: 0,
                    position: 0,
                    catalog_after: None,
                    search_after: Some(last),
                    incarnation: keyring.incarnation.clone(),
                    issued_at: now,
                    expires_at: now.saturating_add(604800).min(keyring.current.expires_at),
                },
            )?)
        } else {
            None
        };
        if self
            .catalog_state(space, subject, channel)?
            .map_or(0, |s| s.disclosed_revision)
            != visible_revision
        {
            return Err(stale());
        }
        Ok(TranscriptSearchCandidatePage {
            candidates,
            next_cursor,
            has_more,
            budget_applied: false,
        })
    }
}

fn search_position(
    sort: TranscriptSearchSort,
    row: &MessageIndexCandidate,
) -> Result<TranscriptSearchPosition> {
    let locator = &row.locator;
    Ok(TranscriptSearchPosition {
        score: if sort == TranscriptSearchSort::RelevanceThenObservedAt {
            row.score
        } else {
            0
        },
        observed_at: locator.observed_at,
        turn_sequence: locator.turn_sequence,
        message_sequence: row.message_sequence,
        message_id: locator
            .message_id
            .clone()
            .ok_or_else(|| Error::config(STAGE, "missing indexed message ID"))?,
        channel: locator.key.channel_id.clone(),
        conversation: locator.key.conversation_id.clone(),
        turn_id: locator.turn_id.clone(),
    })
}

fn incomplete_search() -> TranscriptSearchCandidatePage {
    TranscriptSearchCandidatePage {
        candidates: Vec::new(),
        next_cursor: None,
        has_more: false,
        budget_applied: true,
    }
}

fn serde_error(e: serde_json::Error) -> Error {
    Error::config(STAGE, e.to_string())
}
