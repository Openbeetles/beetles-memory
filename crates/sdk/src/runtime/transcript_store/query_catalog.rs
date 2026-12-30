//! Conversation catalog and timeline cursor-paged queries on `TranscriptStore`.

use bm_core::memory::{
    ConversationCatalogCandidatePage, ConversationCatalogHead, ConversationKey, PrivateFactScope,
    TranscriptCatalogLifecycle, TranscriptCatalogQuery, TranscriptQueryCursor,
    TranscriptReplayView, TranscriptTimelineAnchor, TranscriptTimelineCandidatePage,
    TranscriptTimelineQuery, TranscriptTurnRecord,
};
use bm_core::{Error, Result};

use crate::storage::transcript_index::CatalogWindowQuery;

use super::cursor::{
    decode_cursor, encode_cursor, CatalogSeekKey, TranscriptQueryCursorClaimsV1,
    TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
};
use super::keyring_and_pages::{
    load_catalog_head_exact_in_snapshot, load_catalog_state_in_snapshot,
    load_conversation_recall_manifest_in_snapshot, CATALOG_STAGE,
};
use super::keys::digest;
use super::query_ops::{
    first_visible_sequence_in_range_in_snapshot, load_visible_timeline_backward_in_snapshot,
    load_visible_timeline_forward_in_snapshot, STALE_CURSOR_STAGE,
};
use super::{current_unix_secs, TranscriptStore};

impl TranscriptStore {
    pub(crate) fn catalog_page(
        &self,
        subject: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage> {
        query.validate()?;
        let space = &query.memory_space_id;
        let channel = query.channel_id.as_deref();
        let owner = query.view == TranscriptReplayView::RawOwnerOnly;
        let archived = query.lifecycle == TranscriptCatalogLifecycle::ActiveAndArchived;
        let stale = || {
            Error::config(
                STALE_CURSOR_STAGE,
                "catalog cursor is stale or outside scope",
            )
        };
        if let Some(empty) = self.storage().with_snapshot(|snap| {
            if load_catalog_state_in_snapshot(snap, space, subject, channel)?.is_none() {
                if query.cursor.is_some() {
                    return Err(stale());
                }
                let probe = CatalogWindowQuery {
                    space,
                    subject,
                    channel,
                    conversation: None,
                    view: query.view,
                    include_archived: archived,
                    after: None,
                    limit: 1,
                };
                if !snap.query_catalog_window(&probe)?.is_empty() {
                    return Err(Error::config(
                        CATALOG_STAGE,
                        "indexed conversation is missing its catalog state",
                    ));
                }
                return Ok(Some(ConversationCatalogCandidatePage {
                    heads: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                }));
            }
            Ok(None)
        })? {
            return Ok(empty);
        }
        let keyring = self.ensure_query_keyring(space)?;

        self.storage().with_snapshot(|snap| {
            let Some(state) = load_catalog_state_in_snapshot(snap, space, subject, channel)? else {
                if query.cursor.is_some() {
                    return Err(stale());
                }
                let probe = CatalogWindowQuery {
                    space,
                    subject,
                    channel,
                    conversation: None,
                    view: query.view,
                    include_archived: archived,
                    after: None,
                    limit: 1,
                };
                if !snap.query_catalog_window(&probe)?.is_empty() {
                    return Err(Error::config(
                        CATALOG_STAGE,
                        "indexed conversation is missing its catalog state",
                    ));
                }
                return Ok(ConversationCatalogCandidatePage {
                    heads: Vec::new(),
                    next_cursor: None,
                    has_more: false,
                });
            };
            let (revision, total) = if owner {
                (
                    state.revision,
                    if archived {
                        state.owner_active_or_archived_count
                    } else {
                        state.owner_active_count
                    },
                )
            } else {
                (
                    state.disclosed_revision,
                    if archived {
                        state.active_or_archived_count
                    } else {
                        state.active_count
                    },
                )
            };
            let scope_digest = digest(&(
                space,
                subject,
                channel,
                query.lifecycle,
                query.view,
                query.limit,
                &query.governance_context_digest,
            ))?;
            let state_digest = digest(&(revision, total))?;
            let claims = query
                .cursor
                .as_ref()
                .map(|c| decode_cursor(&keyring, c))
                .transpose()?;
            if let Some(claims) = &claims {
                if claims.kind != "catalog"
                    || claims.query_digest != scope_digest
                    || claims.head_digest != state_digest
                    || claims.head_revision != revision
                    || claims.catalog_after.is_none()
                    || claims.position >= total
                {
                    return Err(stale());
                }
            }
            let start = claims.as_ref().map_or(0, |c| c.position);
            let after = claims
                .as_ref()
                .and_then(|c| c.catalog_after.as_ref())
                .map(|k| {
                    (
                        k.updated_at,
                        k.conversation_id.as_str(),
                        k.channel_id.as_str(),
                    )
                });
            let window_q = CatalogWindowQuery {
                space,
                subject,
                channel,
                conversation: None,
                view: query.view,
                include_archived: archived,
                after,
                limit: query.limit + 1,
            };
            let mut heads: Vec<ConversationCatalogHead> = snap
                .query_catalog_window(&window_q)?
                .into_iter()
                .map(|(_, h)| h)
                .collect();
            if heads.len() as u64 != (total - start).min(query.limit as u64 + 1) {
                return Err(Error::config(
                    CATALOG_STAGE,
                    "catalog count disagrees with the indexed window",
                ));
            }
            let has_more = heads.len() > query.limit;
            heads.truncate(query.limit);
            let next_cursor = if has_more {
                let last = heads.last().expect("validated nonempty catalog limit");
                let now = current_unix_secs().max(1);
                let last_obs = last
                    .catalog_disclosure(query.view)
                    .last_observed_at(archived)
                    .unwrap_or(0);
                Some(encode_cursor(
                    &keyring,
                    &TranscriptQueryCursorClaimsV1 {
                        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                        key_id: keyring.current.key_id.clone(),
                        kind: "catalog".into(),
                        direction: "forward".into(),
                        query_digest: scope_digest,
                        lifecycle: format!("{:?}", query.lifecycle),
                        view_context: "candidate".into(),
                        limit: query.limit,
                        memory_space_id: space.clone(),
                        mounted_subject_id: subject.into(),
                        channel_id: channel.unwrap_or("*").into(),
                        conversation_id: "*".into(),
                        head_revision: revision,
                        head_digest: state_digest,
                        snapshot_upper_bound: total,
                        content_generation: revision,
                        index_generation: revision,
                        position: start + heads.len() as u64,
                        item_position: 0,
                        search_after: None,
                        catalog_after: Some(CatalogSeekKey {
                            updated_at: last_obs,
                            conversation_id: last.key.conversation_id.clone(),
                            channel_id: last.key.channel_id.clone(),
                        }),
                        incarnation: keyring.incarnation.clone(),
                        issued_at: now,
                        expires_at: now.saturating_add(604_800).min(keyring.current.expires_at),
                    },
                )?)
            } else {
                None
            };
            Ok(ConversationCatalogCandidatePage {
                heads,
                next_cursor,
                has_more,
            })
        })
    }

    pub(crate) fn conversation_keys_by_id(
        &self,
        scope: &PrivateFactScope,
        conversation_id: &str,
    ) -> Result<Vec<ConversationKey>> {
        let q = CatalogWindowQuery {
            space: &scope.mounted().space_id,
            subject: &scope.mounted().subject_id,
            channel: None,
            conversation: Some(conversation_id),
            view: TranscriptReplayView::RawOwnerOnly,
            include_archived: true,
            after: None,
            limit: 2,
        };
        self.storage().with_snapshot(|snap| {
            Ok(snap
                .query_catalog_window(&q)?
                .into_iter()
                .map(|(_, h)| h)
                .filter(|h| h.exclusively_owned_by(scope))
                .map(|h| h.key)
                .collect())
        })
    }

    pub(crate) fn timeline_page(
        &self,
        mounted_subject_id: &str,
        query: &TranscriptTimelineQuery,
    ) -> Result<TranscriptTimelineCandidatePage> {
        query.validate()?;
        self.storage().with_snapshot(|snap| {
            let (_, manifest, _) = load_conversation_recall_manifest_in_snapshot(
                snap,
                &query.key,
                mounted_subject_id,
            )?;
            let manifest = manifest.ok_or_else(|| {
                Error::not_found("conversation_transcript_timeline", "conversation not found")
            })?;
            let head = load_catalog_head_exact_in_snapshot(snap, &query.key, mounted_subject_id)?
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
            Ok(())
        })?;
        let keyring = self.ensure_query_keyring(&query.key.memory_space_id)?;
        let now = current_unix_secs().max(1);
        self.storage().with_snapshot(|snap| {
            let (_, manifest, _) = load_conversation_recall_manifest_in_snapshot(
                snap,
                &query.key,
                mounted_subject_id,
            )?;
            let manifest = manifest.ok_or_else(|| {
                Error::not_found("conversation_transcript_timeline", "conversation not found")
            })?;
            let head = load_catalog_head_exact_in_snapshot(snap, &query.key, mounted_subject_id)?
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
            let query_digest = digest(&(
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
                .map(|c| decode_cursor(&keyring, c))
                .transpose()?;
            if let Some(claims) = cursor_claims.as_ref() {
                let valid_dir = matches!(
                    (claims.kind.as_str(), claims.direction.as_str()),
                    ("timeline_older", "backward") | ("timeline_newer", "forward")
                );
                if !valid_dir
                    || claims.memory_space_id != query.key.memory_space_id
                    || claims.mounted_subject_id != mounted_subject_id
                    || claims.channel_id != query.key.channel_id
                    || claims.conversation_id != query.key.conversation_id
                    || claims.incarnation != keyring.incarnation
                    || claims.expires_at < now
                    || claims.head_revision > head.revision
                    || (claims.head_revision == head.revision
                        && claims.head_digest != head.head_digest)
                    || claims.query_digest != query_digest
                    || claims.limit != query.limit
                    || claims.lifecycle != "active_and_archived"
                    || claims.view_context != "candidate"
                    || claims.snapshot_upper_bound > manifest.last_sequence
                    || claims.content_generation != head.content_generation
                    || claims.index_generation != head.index_generation
                {
                    return Err(Error::config(
                        STALE_CURSOR_STAGE,
                        "cursor scope, snapshot, incarnation, or expiry is stale",
                    ));
                }
            }
            let upper = cursor_claims
                .as_ref()
                .map_or(manifest.last_sequence, |c| c.snapshot_upper_bound);
            let before = |end, lim| {
                load_visible_timeline_backward_in_snapshot(
                    snap,
                    &query.key,
                    mounted_subject_id,
                    &manifest,
                    query.view,
                    end,
                    lim,
                )
            };
            let after = |start, lim| {
                load_visible_timeline_forward_in_snapshot(
                    snap,
                    &query.key,
                    mounted_subject_id,
                    &manifest,
                    query.view,
                    start,
                    upper,
                    lim,
                )
            };
            let around = |center: u64| -> Result<Vec<TranscriptTurnRecord>> {
                let mut turns = before(center, query.limit / 2 + 1)?;
                let next = turns
                    .last()
                    .map_or(center, |t| t.sequence.saturating_add(1));
                let rem = query.limit.saturating_sub(turns.len());
                turns.extend(after(next, rem)?);
                Ok(turns)
            };
            let turns = match cursor_claims.as_ref() {
                Some(c) if c.kind == "timeline_newer" => {
                    after(c.position.saturating_add(1), query.limit)?
                }
                Some(c) => before(c.position.saturating_sub(1), query.limit)?,
                None => match &query.anchor {
                    TranscriptTimelineAnchor::Latest => before(upper, query.limit)?,
                    TranscriptTimelineAnchor::Before(a) => {
                        before(a.locator.turn_sequence.saturating_sub(1), query.limit)?
                    }
                    TranscriptTimelineAnchor::After(a) => {
                        after(a.locator.turn_sequence.saturating_add(1), query.limit)?
                    }
                    TranscriptTimelineAnchor::Around(a) => around(a.locator.turn_sequence)?,
                    TranscriptTimelineAnchor::AroundSequence(s) => around(*s)?,
                    TranscriptTimelineAnchor::FirstVisibleInRange(range) => {
                        match first_visible_sequence_in_range_in_snapshot(
                            snap,
                            &query.key,
                            mounted_subject_id,
                            range,
                            query.view,
                        )? {
                            Some(seq) => after(seq, query.limit)?,
                            None => Vec::new(),
                        }
                    }
                },
            };
            let has_older = match turns.first() {
                Some(first) if first.sequence > 1 => !before(first.sequence - 1, 1)?.is_empty(),
                _ => false,
            };
            let has_newer = match turns.last() {
                Some(last) => !after(last.sequence.saturating_add(1), 1)?.is_empty(),
                None => false,
            };
            let encode_tl = |kind: &str, dir: &str, pos: u64| -> Result<TranscriptQueryCursor> {
                encode_cursor(
                    &keyring,
                    &TranscriptQueryCursorClaimsV1 {
                        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                        key_id: keyring.current.key_id.clone(),
                        kind: kind.to_string(),
                        direction: dir.to_string(),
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
                            .map_or(head.revision, |c| c.head_revision),
                        head_digest: cursor_claims
                            .as_ref()
                            .map_or_else(|| head.head_digest.clone(), |c| c.head_digest.clone()),
                        snapshot_upper_bound: upper,
                        content_generation: cursor_claims
                            .as_ref()
                            .map_or(head.content_generation, |c| c.content_generation),
                        index_generation: cursor_claims
                            .as_ref()
                            .map_or(head.index_generation, |c| c.index_generation),
                        position: pos,
                        item_position: 0,
                        catalog_after: None,
                        search_after: None,
                        incarnation: keyring.incarnation.clone(),
                        issued_at: now,
                        expires_at: now.saturating_add(604_800).min(keyring.current.expires_at),
                    },
                )
            };
            let older_cursor = if has_older {
                turns
                    .first()
                    .map(|t| encode_tl("timeline_older", "backward", t.sequence))
                    .transpose()?
            } else {
                None
            };
            let newer_cursor = if has_newer {
                turns
                    .last()
                    .map(|t| encode_tl("timeline_newer", "forward", t.sequence))
                    .transpose()?
            } else {
                None
            };
            Ok(TranscriptTimelineCandidatePage {
                head,
                turns,
                older_cursor,
                newer_cursor,
                has_older,
                has_newer,
            })
        })
    }
}
