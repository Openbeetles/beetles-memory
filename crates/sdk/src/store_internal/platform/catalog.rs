//! Conversation directory. Each governed commit changes only its conversation rows
//! and the small generation records of the affected subject and channels.
use super::*;
use crate::store_internal::transcript_query::digest;
use crate::store_internal::transcript_query::{CatalogSeekKey, CatalogSelection};

const STAGE: &str = "conversation_transcript_catalog_index";
const STALE: &str = "conversation_transcript_query_cursor_stale";

impl StorePlatform {
    pub(crate) fn require_conversation_owner(
        &self,
        key: &ConversationKey,
        scope: &bm_core::memory::PrivateFactScope,
    ) -> Result<()> {
        let head = self.load_catalog_head_exact(key, &scope.mounted().subject_id)?;
        if !head
            .as_ref()
            .is_some_and(|head| head.exclusively_owned_by(scope))
        {
            return Err(Error::not_found(
                "conversation_transcript",
                "conversation not found",
            ));
        }
        Ok(())
    }

    pub(super) fn load_catalog_head_exact(
        &self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<Option<ConversationCatalogHead>> {
        let head: Option<ConversationCatalogHead> = self.json_get(
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &catalog_head_key(key, subject),
        )?;
        if let Some(head) = &head {
            head.validate()?;
            if &head.key != key || head.mounted_subject_id != subject {
                return Err(Error::config(
                    STAGE,
                    "catalog row identity differs from its address",
                ));
            }
        }
        Ok(head)
    }

    pub(super) fn catalog_state(
        &self,
        space: &str,
        subject: &str,
        channel: Option<&str>,
    ) -> Result<Option<TranscriptCatalogState>> {
        let state: Option<TranscriptCatalogState> = self.json_get(
            TRANSCRIPT_CATALOG_STATE_NAMESPACE,
            &catalog_state_key(space, subject, channel),
        )?;
        if let Some(state) = &state {
            state.validate(space, subject, channel)?;
        }
        Ok(state)
    }

    pub(super) fn plan_catalog_updates(
        &self,
        heads: &[ConversationCatalogHead],
    ) -> Result<Vec<RecallIndexMutationPlan>> {
        let first = heads
            .first()
            .ok_or_else(|| Error::config(STAGE, "empty catalog update"))?;
        let space = first.key.memory_space_id.as_str();
        let subject = first.mounted_subject_id.as_str();
        let mut plans = Vec::new();
        let mut scopes = BTreeMap::<Option<&str>, CatalogChanges>::new();
        let mut keys = BTreeSet::new();
        for head in heads {
            let key = catalog_head_key(&head.key, subject);
            if head.key.memory_space_id != space
                || head.mounted_subject_id != subject
                || !keys.insert(key.clone())
            {
                return Err(Error::config(
                    STAGE,
                    "inconsistent or duplicate catalog owner in one update",
                ));
            }
            let before = self.load_catalog_head_exact(&head.key, subject)?;
            let affected_channel = head.key.channel_id.as_str();
            let mut head = head.clone();
            let prior = before.as_ref().map(|h| h.disclosed).unwrap_or_default();
            head.disclosed_revision = before
                .as_ref()
                .map_or(0, |h| h.disclosed_revision)
                .checked_add(u64::from(prior != head.disclosed))
                .ok_or_else(|| Error::config(STAGE, "disclosed directory revision exhausted"))?;
            for channel in [None, Some(affected_channel)] {
                scopes
                    .entry(channel)
                    .or_default()
                    .record(before.as_ref(), &head);
            }
            plans.push((
                TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
                key,
                encode(&head)?,
                before.as_ref().map(encode).transpose()?,
            ));
        }
        for (channel, changes) in scopes {
            let before = self.catalog_state(space, subject, channel)?;
            if before.is_none() && changes.replaces_existing {
                return Err(Error::config(
                    STAGE,
                    "existing conversation is missing its catalog state",
                ));
            }
            let mut state = before.clone().unwrap_or_else(|| TranscriptCatalogState {
                memory_space_id: space.into(),
                mounted_subject_id: subject.into(),
                channel_id: channel.map(String::from),
                revision: 0,
                entry_count: 0,
                disclosed_revision: 0,
                owner_active_count: 0,
                owner_active_or_archived_count: 0,
                active_count: 0,
                active_or_archived_count: 0,
            });
            let invalid = || Error::config(STAGE, "invalid catalog count delta");
            state.entry_count = state
                .entry_count
                .checked_add(changes.inserted)
                .ok_or_else(invalid)?;
            state.owner_active_count = state
                .owner_active_count
                .checked_add_signed(changes.owner_active)
                .ok_or_else(invalid)?;
            state.owner_active_or_archived_count = state
                .owner_active_or_archived_count
                .checked_add_signed(changes.owner_any)
                .ok_or_else(invalid)?;
            state.disclosed_revision = state
                .disclosed_revision
                .checked_add(u64::from(changes.disclosed_change))
                .ok_or_else(invalid)?;
            state.active_count = state
                .active_count
                .checked_add_signed(changes.active)
                .ok_or_else(invalid)?;
            state.active_or_archived_count = state
                .active_or_archived_count
                .checked_add_signed(changes.active_or_archived)
                .ok_or_else(invalid)?;
            state.revision = state
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::config(STAGE, "catalog revision exhausted"))?;
            state.validate(space, subject, channel)?;
            plans.push((
                TRANSCRIPT_CATALOG_STATE_NAMESPACE,
                catalog_state_key(space, subject, channel),
                encode(&state)?,
                before.as_ref().map(encode).transpose()?,
            ));
        }
        Ok(plans)
    }

    pub(super) fn catalog_page(
        &self,
        subject: &str,
        query: &TranscriptCatalogQuery,
    ) -> Result<ConversationCatalogCandidatePage> {
        query.validate()?;
        let space = &query.memory_space_id;
        let channel = query.channel_id.as_deref();
        let stale = || Error::config(STALE, "catalog cursor is stale or outside scope");
        let owner = query.view == TranscriptReplayView::RawOwnerOnly;
        let archived = query.lifecycle == TranscriptCatalogLifecycle::ActiveAndArchived;
        let selection = CatalogSelection {
            space,
            subject,
            channel,
            conversation: None,
            view: query.view,
            include_archived: archived,
        };
        let Some(state) = self.catalog_state(space, subject, channel)? else {
            if query.cursor.is_some() {
                return Err(stale());
            }
            if !self.engine.catalog_window(&selection, None, 1)?.is_empty() {
                return Err(Error::config(
                    STAGE,
                    "indexed conversation is missing its catalog state",
                ));
            }
            return Ok(ConversationCatalogCandidatePage {
                heads: Vec::new(),
                next_cursor: None,
                has_more: false,
            });
        };
        let keyring = self.ensure_query_keyring(space, subject, channel)?;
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
            .map(|cursor| decode_cursor(&keyring, cursor))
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
        let start = claims.as_ref().map_or(0, |claims| claims.position);
        let after = claims
            .as_ref()
            .and_then(|claims| claims.catalog_after.as_ref())
            .map(|key| {
                (
                    key.updated_at,
                    key.conversation_id.as_str(),
                    key.channel_id.as_str(),
                )
            });
        let mut heads = self
            .engine
            .catalog_window(&selection, after, query.limit + 1)?;
        if self.catalog_state(space, subject, channel)?.map(|s| {
            if owner {
                s.revision
            } else {
                s.disclosed_revision
            }
        }) != Some(revision)
        {
            return Err(stale());
        }
        if heads.len() as u64 != (total - start).min(query.limit as u64 + 1) {
            return Err(Error::config(
                STAGE,
                "catalog count disagrees with the indexed window",
            ));
        }
        let has_more = heads.len() > query.limit;
        heads.truncate(query.limit);
        let next_cursor = if has_more {
            let last = heads.last().expect("validated nonempty catalog limit");
            let now = current_unix_secs();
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
                        updated_at: selection.order(last).0,
                        conversation_id: last.key.conversation_id.clone(),
                        channel_id: last.key.channel_id.clone(),
                    }),
                    incarnation: keyring.incarnation.clone(),
                    issued_at: now,
                    expires_at: (now.saturating_add(604_800)).min(keyring.current.expires_at),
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
    }
}

pub(in crate::store_internal) fn participation(
    head: &ConversationCatalogHead,
    view: TranscriptReplayView,
) -> (bool, bool) {
    let stats = head.catalog_disclosure(view);
    let active = stats.active.turn_count > 0;
    (active, active || stats.archived.turn_count > 0)
}

#[derive(Default)]
struct CatalogChanges {
    inserted: u64,
    replaces_existing: bool,
    disclosed_change: bool,
    active: i64,
    active_or_archived: i64,
    owner_active: i64,
    owner_any: i64,
}

impl CatalogChanges {
    fn record(
        &mut self,
        before: Option<&ConversationCatalogHead>,
        after: &ConversationCatalogHead,
    ) {
        let delta = |view| {
            let prior = before
                .map(|head| participation(head, view))
                .unwrap_or_default();
            let next = participation(after, view);
            (
                i64::from(next.0) - i64::from(prior.0),
                i64::from(next.1) - i64::from(prior.1),
            )
        };
        let (active, any) = delta(TranscriptReplayView::HostUi);
        let (owner_active, owner_any) = delta(TranscriptReplayView::RawOwnerOnly);
        self.active += active;
        self.active_or_archived += any;
        self.owner_active += owner_active;
        self.owner_any += owner_any;
        self.replaces_existing |= before.is_some();
        self.inserted += u64::from(before.is_none());
        self.disclosed_change |= before.map(|head| head.disclosed).unwrap_or_default()
            != after.disclosed
            || before.is_some_and(|head| {
                head.content_generation != after.content_generation
                    && after.disclosed.last_observed_at(true).is_some()
            });
    }
}

fn encode<T: serde::Serialize>(value: &T) -> Result<serde_json::Value> {
    serde_json::to_value(value).map_err(|error| Error::config(STAGE, error.to_string()))
}
