//! Disclosed timeline pages and continuations pinned to the original upper sequence.
use super::*;

impl StorePlatform {
    pub(super) fn timeline_page(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage> {
        query.validate()?;
        let (_, manifest, _) =
            self.load_conversation_recall_manifest(&query.key, mounted_subject_id)?;
        let manifest = manifest.ok_or_else(|| {
            Error::not_found("conversation_transcript_timeline", "conversation not found")
        })?;
        let head = self
            .load_catalog_head_exact(&query.key, mounted_subject_id)?
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_timeline",
                    "conversation catalog head not found",
                )
            })?;
        if head.revision != manifest.revision || head.head_digest != manifest.head_digest {
            return Err(Error::config(
                "conversation_transcript_timeline",
                "catalog and transcript head identity differ",
            ));
        }
        let keyring = self.ensure_query_keyring(
            &query.key.memory_space_id,
            mounted_subject_id,
            Some(&query.key.channel_id),
        )?;
        let query_digest = crate::store_internal::transcript_query::digest(&(
            "transcript.timeline.v1",
            &query.key,
            mounted_subject_id,
            query.view,
            &query.governance_context_digest,
            &query.anchor,
            query.limit,
        ))?;
        let cursor_claims = query
            .cursor
            .as_ref()
            .map(|cursor| decode_cursor(&keyring, cursor))
            .transpose()?;
        if let Some(claims) = cursor_claims.as_ref() {
            let direction_is_valid = matches!(
                (claims.kind.as_str(), claims.direction.as_str()),
                ("timeline_older", "backward") | ("timeline_newer", "forward")
            );
            if !direction_is_valid
                || claims.memory_space_id != query.key.memory_space_id
                || claims.mounted_subject_id != mounted_subject_id
                || claims.channel_id != query.key.channel_id
                || claims.conversation_id != query.key.conversation_id
                || claims.incarnation != keyring.incarnation
                || claims.expires_at < current_unix_secs()
                || claims.head_revision > head.revision
                || (claims.head_revision == head.revision && claims.head_digest != head.head_digest)
                || claims.query_digest != query_digest
                || claims.limit != query.limit
                || claims.lifecycle != "active_and_archived"
                || claims.view_context != "candidate"
                || claims.snapshot_upper_bound > manifest.last_sequence
                || claims.content_generation != head.content_generation
                || claims.index_generation != head.index_generation
            {
                return Err(Error::config(
                    "conversation_transcript_query_cursor_stale",
                    "cursor scope, snapshot, incarnation, or expiry is stale",
                ));
            }
        }
        let snapshot_upper_bound = cursor_claims
            .as_ref()
            .map(|claims| claims.snapshot_upper_bound)
            .unwrap_or(manifest.last_sequence);
        let before = |end, limit| {
            self.load_visible_timeline_backward(
                &query.key,
                mounted_subject_id,
                &manifest,
                query.view,
                end,
                limit,
            )
        };
        let after = |start, limit| {
            self.load_visible_timeline_forward(
                &query.key,
                mounted_subject_id,
                &manifest,
                query.view,
                start,
                snapshot_upper_bound,
                limit,
            )
        };
        let around = |center: u64| -> Result<Vec<TranscriptTurnRecord>> {
            let mut turns = before(center, query.limit / 2 + 1)?;
            let next = turns
                .last()
                .map_or(center, |turn| turn.sequence.saturating_add(1));
            let remaining = query.limit.saturating_sub(turns.len());
            turns.extend(after(next, remaining)?);
            Ok(turns)
        };
        let turns = match cursor_claims.as_ref() {
            Some(claims) if claims.kind == "timeline_newer" => {
                after(claims.position.saturating_add(1), query.limit)?
            }
            Some(claims) => before(claims.position.saturating_sub(1), query.limit)?,
            None => match &query.anchor {
                TranscriptTimelineAnchor::Latest => before(snapshot_upper_bound, query.limit)?,
                TranscriptTimelineAnchor::Before(anchor) => {
                    before(anchor.locator.turn_sequence.saturating_sub(1), query.limit)?
                }
                TranscriptTimelineAnchor::After(anchor) => {
                    after(anchor.locator.turn_sequence.saturating_add(1), query.limit)?
                }
                TranscriptTimelineAnchor::Around(anchor) => around(anchor.locator.turn_sequence)?,
                TranscriptTimelineAnchor::AroundSequence(sequence) => around(*sequence)?,
                TranscriptTimelineAnchor::FirstVisibleInRange(range) => match self
                    .first_visible_sequence_in_range(
                        &query.key,
                        mounted_subject_id,
                        range,
                        query.view,
                    )? {
                    Some(sequence) => after(sequence, query.limit)?,
                    None => Vec::new(),
                },
            },
        };
        let has_older = match turns.first() {
            Some(first) => self.has_visible_timeline_before(
                &query.key,
                mounted_subject_id,
                &manifest,
                query.view,
                first.sequence,
            )?,
            None => false,
        };
        let has_newer = match turns.last() {
            Some(last) => self.has_visible_timeline_after_until(
                &query.key,
                mounted_subject_id,
                &manifest,
                query.view,
                last.sequence,
                snapshot_upper_bound,
            )?,
            None => false,
        };
        let now = current_unix_secs();
        let encode_timeline_cursor =
            |kind: &str, direction: &str, position: u64| -> Result<TranscriptQueryCursor> {
                encode_cursor(
                    &keyring,
                    &TranscriptQueryCursorClaimsV1 {
                        search_after: None,
                        catalog_after: None,
                        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                        key_id: keyring.current.key_id.clone(),
                        kind: kind.to_string(),
                        direction: direction.to_string(),
                        query_digest: query_digest.clone(),
                        lifecycle: "active_and_archived".to_string(),
                        view_context: "candidate".to_string(),
                        limit: query.limit,
                        memory_space_id: query.key.memory_space_id.clone(),
                        mounted_subject_id: mounted_subject_id.to_string(),
                        channel_id: query.key.channel_id.clone(),
                        conversation_id: query.key.conversation_id.clone(),
                        head_revision: cursor_claims
                            .as_ref()
                            .map(|claims| claims.head_revision)
                            .unwrap_or(head.revision),
                        head_digest: cursor_claims
                            .as_ref()
                            .map(|claims| claims.head_digest.clone())
                            .unwrap_or_else(|| head.head_digest.clone()),
                        snapshot_upper_bound,
                        content_generation: cursor_claims
                            .as_ref()
                            .map(|claims| claims.content_generation)
                            .unwrap_or(head.content_generation),
                        index_generation: cursor_claims
                            .as_ref()
                            .map(|claims| claims.index_generation)
                            .unwrap_or(head.index_generation),
                        position,
                        item_position: 0,
                        incarnation: keyring.incarnation.clone(),
                        issued_at: now,
                        expires_at: now.saturating_add(604_800).min(keyring.current.expires_at),
                    },
                )
            };
        let older_cursor = if has_older {
            turns
                .first()
                .map(|turn| encode_timeline_cursor("timeline_older", "backward", turn.sequence))
                .transpose()?
        } else {
            None
        };
        let newer_cursor = if has_newer {
            turns
                .last()
                .map(|turn| encode_timeline_cursor("timeline_newer", "forward", turn.sequence))
                .transpose()?
        } else {
            None
        };
        if self
            .load_catalog_head_exact(&query.key, mounted_subject_id)?
            .as_ref()
            != Some(&head)
        {
            return Err(Error::conflict(
                "conversation_transcript_timeline",
                "conversation changed during query",
            ));
        }
        Ok(TranscriptTimelineCandidatePage {
            head,
            turns,
            older_cursor,
            newer_cursor,
            has_older,
            has_newer,
        })
    }

    pub(super) fn load_visible_timeline_backward(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        view: TranscriptReplayView,
        end_sequence: u64,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        if end_sequence == 0 || limit == 0 {
            return Ok(Vec::new());
        }
        let mut page_id =
            Self::conversation_page_for_sequence(end_sequence.min(manifest.last_sequence))?;
        let mut output = Vec::new();
        loop {
            let mut page = self.load_validated_conversation_page_records(
                key,
                mounted_subject_id,
                manifest,
                page_id,
            )?;
            page.reverse();
            for record in page {
                if record.sequence <= end_sequence
                    && record.is_searchable_for_presentation()
                    && record.visible_session_messages(view).next().is_some()
                {
                    output.push(record);
                    if output.len() == limit {
                        output.reverse();
                        return Ok(output);
                    }
                }
            }
            if page_id == 0 {
                break;
            }
            page_id -= 1;
        }
        output.reverse();
        Ok(output)
    }

    pub(super) fn load_visible_timeline_forward(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        view: TranscriptReplayView,
        start_sequence: u64,
        upper_bound: u64,
        limit: usize,
    ) -> Result<Vec<TranscriptTurnRecord>> {
        if start_sequence == 0 || start_sequence > upper_bound || limit == 0 {
            return Ok(Vec::new());
        }
        let first_page = Self::conversation_page_for_sequence(start_sequence)?;
        let mut output = Vec::new();
        let last_page = Self::conversation_page_for_sequence(upper_bound)?;
        for page_id in first_page..=last_page {
            for record in self.load_validated_conversation_page_records(
                key,
                mounted_subject_id,
                manifest,
                page_id,
            )? {
                if (start_sequence..=upper_bound).contains(&record.sequence)
                    && record.is_searchable_for_presentation()
                    && record.visible_session_messages(view).next().is_some()
                {
                    output.push(record);
                    if output.len() == limit {
                        return Ok(output);
                    }
                }
            }
        }
        Ok(output)
    }

    pub(super) fn has_visible_timeline_before(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        view: TranscriptReplayView,
        sequence: u64,
    ) -> Result<bool> {
        if sequence <= 1 {
            return Ok(false);
        }
        self.load_visible_timeline_backward(
            key,
            mounted_subject_id,
            manifest,
            view,
            sequence.saturating_sub(1),
            1,
        )
        .map(|turns| !turns.is_empty())
    }

    pub(super) fn has_visible_timeline_after_until(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        manifest: &ConversationRecallManifest,
        view: TranscriptReplayView,
        sequence: u64,
        snapshot_upper_bound: u64,
    ) -> Result<bool> {
        Ok(!self
            .load_visible_timeline_forward(
                key,
                mounted_subject_id,
                manifest,
                view,
                sequence.saturating_add(1),
                snapshot_upper_bound,
                1,
            )?
            .is_empty())
    }
}
