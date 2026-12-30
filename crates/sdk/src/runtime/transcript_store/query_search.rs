//! Indexed search, activity candidates, disclosed replay, and recent slice on `TranscriptStore`.

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use bm_core::memory::{
    ConversationCatalogHead, ConversationKey, PrivateFactScope, RedactedTranscriptSlice,
    TranscriptActivityCandidate, TranscriptActivityCandidateBucket,
    TranscriptActivityCandidateReport, TranscriptActivityQuery, TranscriptQueryCursor,
    TranscriptReplayView, TranscriptSearchCandidate, TranscriptSearchCandidatePage,
    TranscriptSearchLifecycle, TranscriptSearchNormalizerV1, TranscriptSearchQuery,
    TranscriptSearchScope, TranscriptSessionSlice, MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS,
};
use bm_core::{Error, Result};

use crate::storage::transcript_index::MessageIndexWindowQuery;

use super::cursor::{
    decode_cursor, encode_cursor, TranscriptQueryCursorClaimsV1,
    TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
};
use super::keyring_and_pages::{
    conversation_page_for_sequence, load_catalog_head_exact_in_snapshot,
    load_catalog_state_in_snapshot, load_conversation_recall_manifest_in_snapshot,
    load_validated_page_records_in_snapshot, CATALOG_STAGE,
};
use super::keys::{digest, term_digest};
use super::message_index::{recent_session_slice, MESSAGE_INDEX_STAGE};
use super::query_ops::{
    hydrate_blob_text_for_search_in_snapshot, indexed_turn_in_snapshot,
    list_transcript_attrs_in_snapshot, scan_message_rows_in_snapshot, search_position,
    serialized_len, STALE_CURSOR_STAGE,
};
use super::{current_unix_secs, TranscriptStore};

impl TranscriptStore {
    pub(crate) fn indexed_search(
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
        let stale = || {
            Error::config(
                STALE_CURSOR_STAGE,
                "search cursor is stale or outside scope",
            )
        };
        let mut terms: Vec<String> = query.query.terms.iter().map(|t| term_digest(t)).collect();
        terms.sort_unstable();
        terms.dedup();
        let include_archived = query.lifecycle == TranscriptSearchLifecycle::ActiveAndArchived;
        if let Some(empty) = self.storage().with_snapshot(|snap| {
            if load_catalog_state_in_snapshot(snap, space, subject, channel)?.is_none() {
                if query.cursor.is_some() {
                    return Err(stale());
                }
                let probe = MessageIndexWindowQuery {
                    space,
                    subject,
                    channel,
                    conversation,
                    range: query.range,
                    include_archived,
                    terms: &terms,
                    after_observed_at: None,
                    after_key: None,
                    limit: 1,
                };
                if snap.query_message_index_window(&probe)?.is_empty() {
                    return Ok(Some(TranscriptSearchCandidatePage {
                        candidates: Vec::new(),
                        next_cursor: None,
                        has_more: false,
                        budget_applied: false,
                    }));
                }
            }
            Ok(None)
        })? {
            return Ok(empty);
        }
        let keyring = self.ensure_query_keyring(space)?;
        let budget = self.storage().runtime_budget(current_unix_secs());

        self.storage().with_snapshot(|snap| {
            let state = load_catalog_state_in_snapshot(snap, space, subject, channel)?;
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
            let snapshot_digest = digest(&visible_revision)?;
            let claims = query
                .cursor
                .as_ref()
                .map(|c| decode_cursor(&keyring, c))
                .transpose()?;
            if let Some(c) = &claims {
                if c.kind != "search"
                    || c.query_digest != scope_digest
                    || c.head_digest != snapshot_digest
                    || c.search_after.is_none()
                {
                    return Err(stale());
                }
            }
            let filter = MessageIndexWindowQuery {
                space,
                subject,
                channel,
                conversation,
                range: query.range,
                include_archived,
                terms: &terms,
                after_observed_at: None,
                after_key: None,
                limit: 8,
            };
            let mut remaining_hydrations = budget
                .transcript_governance_budget
                .query_budget()
                .candidate_hydration_limit;
            let mut remaining_bytes = budget.store_budget.snapshot_max_bytes;
            let mut candidates = Vec::new();
            let mut last_hit = None;
            let mut boundary = claims.as_ref().and_then(|c| c.search_after.clone());
            let window = query.limit + 1;
            let incomplete = || TranscriptSearchCandidatePage {
                candidates: Vec::new(),
                next_cursor: None,
                has_more: false,
                budget_applied: true,
            };

            let has_more = loop {
                let mut top = BTreeMap::new();
                let mut more_ranks = false;
                scan_message_rows_in_snapshot(snap, &filter, |row| {
                    let rank = search_position(query.sort, &row)?;
                    if boundary.as_ref().is_some_and(|last| &rank >= last) {
                        return Ok(ControlFlow::Continue(()));
                    }
                    if top.len() == window {
                        more_ranks = true;
                        if top.first_key_value().is_some_and(|(low, _)| &rank <= low) {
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
                        return Ok(incomplete());
                    }
                    remaining_hydrations -= 1;
                    boundary = Some(rank.clone());
                    let record = indexed_turn_in_snapshot(snap, &row.locator)?;
                    let message = record
                        .input_messages
                        .iter()
                        .chain(record.assistant_messages.iter().map(|a| &a.message))
                        .find(|m| m.message_id == rank.message_id)
                        .ok_or_else(|| {
                            Error::config(MESSAGE_INDEX_STAGE, "indexed message missing from owner")
                        })?;
                    if message.sequence != row.message_sequence
                        || message.observed_at != row.locator.observed_at
                        || record.lifecycle_state != row.lifecycle
                        || record.redaction_state != row.redaction
                    {
                        return Err(Error::config(
                            MESSAGE_INDEX_STAGE,
                            "indexed message properties differ from owner",
                        ));
                    }
                    let Some(content) = record.visible_message_content(message, query.view) else {
                        continue;
                    };
                    let mut matched = !TranscriptSearchNormalizerV1::excerpt(
                        content,
                        &query.query,
                        MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS,
                    )?
                    .highlights
                    .is_empty();
                    if !matched {
                        if let Some(blob_text) = hydrate_blob_text_for_search_in_snapshot(
                            snap,
                            &record,
                            &message.message_id,
                        )? {
                            matched = !TranscriptSearchNormalizerV1::excerpt(
                                &blob_text,
                                &query.query,
                                MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS,
                            )?
                            .highlights
                            .is_empty();
                        }
                    }
                    if !matched {
                        continue;
                    }
                    if candidates.len() == query.limit {
                        successor = true;
                        break;
                    }
                    let bytes = serialized_len(&record)?;
                    let Some(rem) = remaining_bytes.checked_sub(bytes) else {
                        return Ok(incomplete());
                    };
                    remaining_bytes = rem;
                    let head =
                        load_catalog_head_exact_in_snapshot(snap, &row.locator.key, subject)?
                            .ok_or_else(|| {
                                Error::config(
                                    MESSAGE_INDEX_STAGE,
                                    "message references missing conversation",
                                )
                            })?;
                    let (head_revision, head_digest) =
                        head.presentation_identity(query.view, include_archived)?;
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
                let now = current_unix_secs().max(1);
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
                        head_digest: snapshot_digest,
                        snapshot_upper_bound: 0,
                        content_generation: 0,
                        index_generation: 0,
                        position: 0,
                        item_position: 0,
                        catalog_after: None,
                        search_after: Some(last),
                        incarnation: keyring.incarnation.clone(),
                        issued_at: now,
                        expires_at: now.saturating_add(604_800).min(keyring.current.expires_at),
                    },
                )?)
            } else {
                None
            };
            Ok(TranscriptSearchCandidatePage {
                candidates,
                next_cursor,
                has_more,
                budget_applied: false,
            })
        })
    }

    /// Pure streaming activity visitor over a single `StorageSnapshot`.
    /// Returns `(head, true)` strictly when `visit` returns `ControlFlow::Break(())`.
    pub(crate) fn visit_activity_rows(
        &self,
        query: &TranscriptActivityQuery,
        subject: &str,
        visit: &mut dyn FnMut(usize, TranscriptActivityCandidate) -> Result<ControlFlow<()>>,
    ) -> Result<(ConversationCatalogHead, bool)> {
        query.validate()?;
        self.storage().with_snapshot(|snap| {
            let head = load_catalog_head_exact_in_snapshot(snap, &query.key, subject)?.ok_or_else(
                || {
                    Error::config(
                        "conversation_transcript_activity",
                        "conversation catalog head not found",
                    )
                },
            )?;
            for (index, range) in query.ranges.iter().enumerate() {
                let filter = MessageIndexWindowQuery {
                    space: &query.key.memory_space_id,
                    subject,
                    channel: Some(&query.key.channel_id),
                    conversation: Some(&query.key.conversation_id),
                    range: Some(*range),
                    include_archived: query.lifecycle
                        == TranscriptSearchLifecycle::ActiveAndArchived,
                    terms: &[],
                    after_observed_at: None,
                    after_key: None,
                    limit: 8,
                };
                let mut caller_stopped = false;
                let complete = scan_message_rows_in_snapshot(snap, &filter, |row| {
                    let record = indexed_turn_in_snapshot(snap, &row.locator)?;
                    let cand = TranscriptActivityCandidate {
                        record,
                        message_id: row.locator.message_id.unwrap_or_default(),
                    };
                    if visit(index, cand)?.is_break() {
                        caller_stopped = true;
                        return Ok(ControlFlow::Break(()));
                    }
                    Ok(ControlFlow::Continue(()))
                })?;
                if caller_stopped || !complete {
                    return Ok((head, true));
                }
            }
            Ok((head, false))
        })
    }

    pub(crate) fn activity_candidates(
        &self,
        query: &TranscriptActivityQuery,
        subject: &str,
    ) -> Result<TranscriptActivityCandidateReport> {
        let budget = self.storage().runtime_budget(current_unix_secs());
        let mut remaining = budget.store_budget.snapshot_max_bytes;
        let mut count = budget
            .transcript_governance_budget
            .query_budget()
            .candidate_hydration_limit;
        let mut buckets: Vec<_> = query
            .ranges
            .iter()
            .map(|range| TranscriptActivityCandidateBucket {
                range: *range,
                candidates: Vec::new(),
            })
            .collect();
        let (head, budget_applied) =
            self.visit_activity_rows(query, subject, &mut |index, cand| {
                let bytes = serialized_len(&cand)?;
                if bytes > remaining || count == 0 {
                    return Ok(ControlFlow::Break(()));
                }
                remaining -= bytes;
                count -= 1;
                buckets[index].candidates.push(cand);
                Ok(ControlFlow::Continue(()))
            })?;
        if budget_applied {
            for b in &mut buckets {
                b.candidates.clear();
            }
        }
        for b in &mut buckets {
            b.candidates.sort_by_cached_key(|c| {
                let msg = c
                    .record
                    .input_messages
                    .iter()
                    .chain(c.record.assistant_messages.iter().map(|m| &m.message))
                    .find(|m| m.message_id == c.message_id);
                (
                    msg.map_or(0, |m| m.observed_at),
                    c.record.sequence,
                    msg.map_or(0, |m| m.sequence),
                    c.message_id.clone(),
                )
            });
        }
        Ok(TranscriptActivityCandidateReport {
            head,
            buckets,
            budget_applied,
        })
    }

    pub(crate) fn disclosed_replay_page(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
        cursor: Option<&str>,
        limit: usize,
        view: TranscriptReplayView,
        disclosure: &str,
    ) -> Result<(RedactedTranscriptSlice, Option<String>, bool)> {
        let subject = scope.mounted().subject_id.as_str();
        let stale = || Error::config(STALE_CURSOR_STAGE, "transcript continuation is stale");
        if let Some(empty) = self.storage().with_snapshot(|snap| {
            let (_, manifest, _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, subject)?;
            let Some(manifest) = manifest else {
                if cursor.is_some() {
                    return Err(stale());
                }
                return Ok(Some((
                    RedactedTranscriptSlice::from_records(key.clone(), view, &[]),
                    None,
                    false,
                )));
            };
            let catalog = load_catalog_head_exact_in_snapshot(snap, key, subject)?
                .filter(|h| {
                    h.revision == manifest.revision && h.head_digest == manifest.head_digest
                })
                .ok_or_else(stale)?;
            if !catalog.may_contain(scope) {
                if cursor.is_some() {
                    return Err(stale());
                }
                return Ok(Some((
                    RedactedTranscriptSlice::from_records(key.clone(), view, &[]),
                    None,
                    false,
                )));
            }
            Ok(None)
        })? {
            return Ok(empty);
        }
        let ring = self.ensure_query_keyring(&key.memory_space_id)?;
        let now = current_unix_secs().max(1);
        self.storage().with_snapshot(|snap| {
            let (_, manifest, _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, subject)?;
            let Some(manifest) = manifest else {
                if cursor.is_some() {
                    return Err(stale());
                }
                return Ok((
                    RedactedTranscriptSlice::from_records(key.clone(), view, &[]),
                    None,
                    false,
                ));
            };
            let catalog = load_catalog_head_exact_in_snapshot(snap, key, subject)?
                .filter(|h| {
                    h.revision == manifest.revision && h.head_digest == manifest.head_digest
                })
                .ok_or_else(stale)?;
            if !catalog.may_contain(scope) {
                if cursor.is_some() {
                    return Err(stale());
                }
                return Ok((
                    RedactedTranscriptSlice::from_records(key.clone(), view, &[]),
                    None,
                    false,
                ));
            }
            let query_digest = digest(&(
                "transcript.disclosed_page.v1",
                key,
                scope,
                view,
                disclosure,
                limit,
            ))?;
            let mut claims = match cursor {
                Some(encoded) => {
                    let c =
                        decode_cursor(&ring, &TranscriptQueryCursor::try_from_encoded(encoded)?)?;
                    if c.kind != "disclosed_page"
                        || c.query_digest != query_digest
                        || c.incarnation != ring.incarnation
                        || c.expires_at <= now
                        || c.content_generation != catalog.content_generation
                        || c.head_revision > catalog.revision
                        || (c.head_revision == catalog.revision
                            && c.head_digest != catalog.head_digest)
                        || c.snapshot_upper_bound > manifest.last_sequence
                        || c.position >= c.snapshot_upper_bound
                    {
                        return Err(stale());
                    }
                    c
                }
                None => TranscriptQueryCursorClaimsV1 {
                    schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                    key_id: ring.current.key_id.clone(),
                    kind: "disclosed_page".into(),
                    direction: "forward".into(),
                    query_digest,
                    lifecycle: "active_and_archived".into(),
                    view_context: "disclosed".into(),
                    limit,
                    memory_space_id: key.memory_space_id.clone(),
                    mounted_subject_id: subject.to_owned(),
                    channel_id: key.channel_id.clone(),
                    conversation_id: key.conversation_id.clone(),
                    head_revision: catalog.revision,
                    head_digest: catalog.head_digest.clone(),
                    snapshot_upper_bound: manifest.last_sequence,
                    content_generation: catalog.content_generation,
                    index_generation: catalog.index_generation,
                    position: 0,
                    item_position: 0,
                    catalog_after: None,
                    search_after: None,
                    incarnation: ring.incarnation.clone(),
                    issued_at: now,
                    expires_at: now.saturating_add(604_800).min(ring.current.expires_at),
                },
            };
            let start = claims.position.saturating_add(1);
            let end = claims
                .position
                .saturating_add(limit.max(1) as u64)
                .min(claims.snapshot_upper_bound);
            let mut turns = Vec::new();
            let mut attrs = Vec::new();
            if start <= end {
                let pages =
                    conversation_page_for_sequence(start)?..=conversation_page_for_sequence(end)?;
                for page in pages {
                    for turn in load_validated_page_records_in_snapshot(
                        snap, key, subject, &manifest, page,
                    )? {
                        if (start..=end).contains(&turn.sequence) && scope.permits_turn(&turn) {
                            attrs.extend(list_transcript_attrs_in_snapshot(
                                snap,
                                key,
                                subject,
                                Some(&turn.turn_id),
                            )?);
                            turns.push(turn);
                        }
                    }
                }
            }
            let more = end < claims.snapshot_upper_bound;
            let next = if more {
                claims.position = end;
                claims.key_id.clone_from(&ring.current.key_id);
                Some(encode_cursor(&ring, &claims)?.into_encoded())
            } else {
                None
            };
            Ok((
                RedactedTranscriptSlice::from_records_with_attrs(key.clone(), view, &turns, &attrs),
                next,
                more,
            ))
        })
    }

    pub(crate) fn recent_session_slice(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
        view: TranscriptReplayView,
        limit: usize,
    ) -> Result<TranscriptSessionSlice> {
        let subject = scope.mounted().subject_id.as_str();
        self.storage().with_snapshot(|snap| {
            let (_, Some(head), _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, subject)?
            else {
                return Ok(TranscriptSessionSlice::from_records(key.clone(), view, &[]));
            };
            let catalog =
                load_catalog_head_exact_in_snapshot(snap, key, subject)?.ok_or_else(|| {
                    Error::config(CATALOG_STAGE, "pinned transcript has no catalog head")
                })?;
            if !catalog.may_contain(scope) {
                return Ok(TranscriptSessionSlice::from_records(key.clone(), view, &[]));
            }
            let lim = catalog.recent_visible_message_limit(view, limit);
            recent_session_slice(key, scope, view, lim, head.page_count, |page_id| {
                load_validated_page_records_in_snapshot(snap, key, subject, &head, page_id)
            })
        })
    }
}
