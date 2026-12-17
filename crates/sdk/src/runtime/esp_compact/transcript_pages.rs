//! Bounded, subject-scoped catalog and transcript reads. Continuations bind
//! the signed snapshot limit and the disclosure generation of the same head.
use super::compact_turn_items::NS_TX_META;
use super::soul_ops::bare_hex_sha256;
use super::store::CompactEspStore;
use super::store::CompactMutation;
use super::transcript_head::{Head, NS_ORDER, NS_SCOPE};
use super::turn_transcript_ops::{NS_TX_ATTR, NS_TX_CONV};
use super::MemoryRuntime;
use crate::store_internal::transcript_cursor::*;
use crate::{MemoryConversationListRequest, MemoryOperationVisibility};
use bm_core::memory::{
    ConversationCatalogEntry, ConversationCatalogPage, ConversationKey, ConversationMeta,
    RedactedTranscriptSlice, TranscriptAnchor, TranscriptAttrEnvelope, TranscriptCatalogLifecycle,
    TranscriptQueryCursor, TranscriptReplayView,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

const KEY_NS: &str = "tx_cursor";
fn stale() -> Error {
    Error::config_code(
        "conversation_transcript_query_cursor_stale",
        "scope_policy_generation_or_snapshot_changed",
    )
}

fn catalog_heap(entry: &ConversationCatalogEntry) -> usize {
    fn key_heap(key: &ConversationKey) -> usize {
        key.memory_space_id.capacity() + key.channel_id.capacity() + key.conversation_id.capacity()
    }
    let mut bytes = key_heap(&entry.key)
        + entry.head_digest.capacity()
        + entry.title.as_ref().map_or(0, String::capacity)
        + entry.active_turn_id.as_ref().map_or(0, String::capacity);
    if let Some(p) = entry.preview.as_deref() {
        let loc = &p.anchor.locator;
        bytes += std::mem::size_of_val(p)
            + p.text.capacity()
            + p.anchor.head_digest.capacity()
            + key_heap(&loc.key)
            + loc.mounted_subject_id.capacity()
            + loc.turn_id.capacity()
            + loc.message_id.as_ref().map_or(0, String::capacity);
    }
    bytes
}

impl MemoryRuntime {
    #[inline(never)]
    fn catalog_preview(
        &self,
        head: &Head,
        slot: usize,
        view: TranscriptReplayView,
        entry: &mut ConversationCatalogEntry,
    ) -> Result<()> {
        if let Some((sequence, observed)) = head.preview_origin(slot) {
            let turn = self.read_sequence(head, sequence)?;
            entry.preview = entry
                .preview_from_turn(&turn, view, false, None)
                .filter(|p| p.anchor.locator.observed_at == observed);
        }
        Ok(())
    }

    #[inline(never)]
    fn valid_timeline_anchor(
        &self,
        head: &Head,
        view: TranscriptReplayView,
        a: &TranscriptAnchor,
    ) -> Result<bool> {
        a.locator.validate()?;
        let loc = &a.locator;
        if loc.key != head.key || loc.mounted_subject_id != self.config.subject_id {
            return Ok(false);
        }
        if a.head_revision == head.revision && a.head_digest == head.digest {
            return Ok(self
                .receipt(&head.key, &loc.turn_id)?
                .is_some_and(|r| r.sequence == loc.turn_sequence));
        }
        for lifecycle in [
            TranscriptCatalogLifecycle::ActiveOnly,
            TranscriptCatalogLifecycle::ActiveAndArchived,
        ] {
            let slot = super::transcript_head::catalog_slot(view, lifecycle);
            if head.preview_origin(slot) != Some((loc.turn_sequence, loc.observed_at)) {
                continue;
            }
            let mut entry = head.visible_catalog(slot);
            if entry.head_revision == a.head_revision && entry.head_digest == a.head_digest {
                self.catalog_preview(head, slot, view, &mut entry)?;
                return Ok(entry.preview.is_some_and(|p| p.anchor == *a));
            }
        }
        Ok(false)
    }

    fn stored_ring(&self) -> Result<Option<Box<TranscriptQueryKeyringV1>>> {
        let space = &self.config.memory_space_id;
        let key = bare_hex_sha256("esp_transcript_keyring", &[space.as_bytes()]);
        let result = self
            .config
            .store
            .get_json_boxed::<TranscriptQueryKeyringV1>(KEY_NS, &key)?;
        if let Some(r) = &result {
            r.validate_for_memory_space(space)?;
        }
        Ok(result)
    }
    pub(super) fn stage_cursor_key(&self, records: &mut Vec<CompactMutation>) -> Result<()> {
        let now = self.config.clock.now_secs().max(1);
        if self
            .stored_ring()?
            .is_some_and(|r| r.current.expires_at > now)
        {
            return Ok(());
        }
        let space = &self.config.memory_space_id;
        let ring = fresh_keyring(space, now)?;
        let key = bare_hex_sha256("esp_transcript_keyring", &[space.as_bytes()]);
        records.push(CompactEspStore::put_json_serialized(KEY_NS, &key, &ring)?);
        Ok(())
    }
    fn read_ring(&self, now: u64) -> Result<Box<TranscriptQueryKeyringV1>> {
        if let Some(r) = self.stored_ring()?.filter(|r| r.current.expires_at > now) {
            return Ok(r);
        }
        self.config
            .store
            .mount_keyring(&self.config.memory_space_id, now)
            .map(Box::new)
    }
    fn view_visibility(&self, view: TranscriptReplayView) -> MemoryOperationVisibility {
        match view {
            TranscriptReplayView::HostUi => self.capabilities.transcript_replay,
            TranscriptReplayView::ModelContext => self.capabilities.projection,
            TranscriptReplayView::OperatorAudit => self.capabilities.inspection,
            TranscriptReplayView::Export => self.capabilities.transcript_export,
            TranscriptReplayView::RawOwnerOnly => self.capabilities.export,
        }
    }
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn claims(
        &self,
        kind: &'static str,
        key: &ConversationKey,
        view: TranscriptReplayView,
        filter: &str,
        limit: usize,
        upper: u64,
        generation: u64,
        cursor: Option<&TranscriptQueryCursor>,
    ) -> Result<(
        Box<TranscriptQueryCursorClaimsV1>,
        Box<TranscriptQueryKeyringV1>,
    )> {
        self.ensure_visible(kind, self.view_visibility(view))?;
        let now = self.config.clock.now_secs().max(1);
        let ring = self.read_ring(now)?;
        let flags = self.config.privacy_policy.disclosure_flags();
        let scope = self.scoped_runtime();
        let mode = bm_core::compact_runtime::json::to_vec(&view).map_err(|_| stale())?;
        let policy = bare_hex_sha256(
            "esp_transcript_cursor_v1",
            &[
                kind.as_bytes(),
                key.memory_space_id.as_bytes(),
                self.config.subject_id.as_bytes(),
                key.channel_id.as_bytes(),
                key.conversation_id.as_bytes(),
                &mode,
                filter.as_bytes(),
                &flags,
                self.config.fact_partition.digest().as_bytes(),
                scope
                    .relationship_scope
                    .as_ref()
                    .map_or("", |r| r.relationship_id.as_str())
                    .as_bytes(),
                scope.projection_policy.as_bytes(),
                self.config.profile.as_str().as_bytes(),
            ],
        );
        if let Some(cursor) = cursor {
            let claims = decode_cursor_at(&ring, cursor, now)?;
            if claims.kind != kind
                || claims.query_digest != policy
                || claims.limit != limit
                || claims.content_generation != generation
                || claims.snapshot_upper_bound > upper
                || claims.memory_space_id != key.memory_space_id
                || claims.mounted_subject_id != self.config.subject_id
                || claims.channel_id != key.channel_id
                || claims.conversation_id != key.conversation_id
                || claims.position > claims.snapshot_upper_bound
            {
                return Err(stale());
            }
            return Ok((claims, ring));
        }
        Ok((
            Box::new(TranscriptQueryCursorClaimsV1 {
                schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
                key_id: ring.current.key_id.clone(),
                kind: kind.into(),
                direction: "ascending".into(),
                query_digest: policy,
                lifecycle: filter.into(),
                view_context: String::from_utf8(mode).map_err(|_| stale())?,
                limit,
                memory_space_id: key.memory_space_id.clone(),
                mounted_subject_id: self.config.subject_id.clone(),
                channel_id: key.channel_id.clone(),
                conversation_id: key.conversation_id.clone(),
                head_revision: generation,
                head_digest: format!("sha256:{:x}", Sha256::digest(generation.to_be_bytes())),
                snapshot_upper_bound: upper,
                content_generation: generation,
                index_generation: 0,
                position: 0,
                item_position: 0,
                catalog_after: None,
                search_after: None,
                incarnation: ring.incarnation.clone(),
                issued_at: now,
                expires_at: now.saturating_add(86_400).min(ring.current.expires_at),
            }),
            ring,
        ))
    }
    pub(super) fn catalog_page(
        &self,
        req: &MemoryConversationListRequest,
    ) -> Result<ConversationCatalogPage> {
        let _guard = self.config.store.transcript_guard()?;
        let limit = req.limit.clamp(1, 64);
        let owner = self.owner_key();
        let slot = super::transcript_head::catalog_slot(req.view, req.lifecycle);
        let scope = self.catalog_scope(req.channel_id.as_deref());
        let generation = self
            .config
            .store
            .get_json::<[u64; 4]>(NS_SCOPE, &scope)?
            .unwrap_or_default()[slot];
        let filter = match req.lifecycle {
            TranscriptCatalogLifecycle::ActiveOnly => "active",
            TranscriptCatalogLifecycle::ActiveAndArchived => "active_archived",
        };
        let key = ConversationKey {
            memory_space_id: self.config.memory_space_id.clone(),
            channel_id: req.channel_id.clone().unwrap_or_default(),
            conversation_id: String::new(),
        };
        if req.channel_id.as_ref().is_some_and(|c| c.is_empty()) {
            return Err(stale());
        }
        let (mut claims, ring) = self.claims(
            "list_conversations",
            &key,
            req.view,
            filter,
            limit,
            generation,
            generation,
            req.cursor.as_ref(),
        )?;
        let mut after = claims.catalog_after.as_ref().map(|edge| {
            self.order_key(
                slot,
                edge.updated_at,
                &ConversationKey {
                    memory_space_id: key.memory_space_id.clone(),
                    channel_id: edge.channel_id.clone(),
                    conversation_id: edge.conversation_id.clone(),
                },
            )
        });
        let budget = self.config.store.read_output_budget()?;
        let entry_bytes = std::mem::size_of::<ConversationCatalogEntry>();
        let max_entries = limit.min((budget / (2 * entry_bytes)).max(1));
        let mut conversations = Vec::with_capacity(max_entries);
        let mut remaining = budget.saturating_sub(conversations.capacity() * entry_bytes);
        let mut more = false;
        let prefix = format!("{owner}:{slot}:");
        loop {
            let rows = self
                .config
                .store
                .list_after(NS_ORDER, &prefix, after.as_deref(), 8)?;
            if rows.is_empty() {
                break;
            }
            for (order, raw) in rows {
                after = Some(order);
                let id: String =
                    bm_core::compact_runtime::json::from_slice(&raw).map_err(|_| stale())?;
                let h = self
                    .config
                    .store
                    .get_json_boxed::<Head>(NS_TX_CONV, &id)?
                    .ok_or_else(stale)?;
                self.authorize_transcript_head(&h)?;
                let mut cat = h.visible_catalog(slot);
                if cat.key.memory_space_id != self.config.memory_space_id
                    || self.head_key(&cat.key) != id
                {
                    return Err(stale());
                }
                if req
                    .channel_id
                    .as_ref()
                    .is_some_and(|c| *c != cat.key.channel_id)
                    || cat.visible_turn_count == 0
                    || (req.lifecycle == TranscriptCatalogLifecycle::ActiveOnly && cat.archived)
                {
                    continue;
                }
                if conversations.len() == max_entries {
                    more = true;
                    break;
                }
                self.catalog_preview(&h, slot, req.view, &mut cat)?;
                self.hydrate_catalog_meta_fields(&id, &h, req.view, &mut cat)?;
                let Some(left) = remaining.checked_sub(catalog_heap(&cat)) else {
                    if conversations.is_empty() {
                        return Err(Error::config_code(
                            "store_medium_capacity",
                            "catalog_entry_exceeds_working_set",
                        ));
                    }
                    more = true;
                    break;
                };
                remaining = left;
                claims.catalog_after = Some(CatalogSeekKey {
                    updated_at: cat.last_visible_observed_at.ok_or_else(stale)?,
                    conversation_id: cat.key.conversation_id.clone(),
                    channel_id: cat.key.channel_id.clone(),
                });
                conversations.push(cat);
            }
            if more {
                break;
            }
        }
        Ok(ConversationCatalogPage {
            conversations,
            next_cursor: more.then(|| encode_cursor(&ring, &claims)).transpose()?,
            has_more: more,
        })
    }

    #[inline(never)]
    fn hydrate_catalog_meta_fields(
        &self,
        id: &str,
        head: &Head,
        view: TranscriptReplayView,
        cat: &mut ConversationCatalogEntry,
    ) -> Result<()> {
        if !matches!(
            view,
            TranscriptReplayView::HostUi | TranscriptReplayView::RawOwnerOnly
        ) {
            return Ok(());
        }
        cat.active_turn_id = head.active_turn_id.clone();
        if let Some(meta) = self
            .config
            .store
            .get_json_boxed::<ConversationMeta>(NS_TX_META, id)?
        {
            if meta.key != cat.key || meta.mounted_subject_id != self.config.subject_id {
                return Err(Error::config_code(
                    "query.transcript.catalog",
                    "directory_meta_owner_mismatch",
                ));
            }
            cat.title = meta.title.clone();
            if cat.active_turn_id.is_none() {
                cat.active_turn_id = meta.active_turn_id.clone();
            }
        }
        Ok(())
    }
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn stream_chunked_turn_page(
        &self,
        head: &Head,
        seq: u64,
        view: TranscriptReplayView,
        item_offset: u32,
        remaining: usize,
        allow_error_if_empty: bool,
    ) -> Result<Option<(RedactedTranscriptSlice, usize, Option<u32>)>> {
        let skey = self.seq_key(&head.key, seq);
        let hkey = self.head_key(&head.key);
        let Some(stored) = self.load_stored_turn_raw_boxed(&skey, usize::MAX)? else {
            return Ok(None);
        };
        if stored.head.item_chunk_count == 0 {
            return Ok(None);
        }
        let chunk_count = stored.head.item_chunk_count;
        let mut base = super::compact_turn_doc::into_turn_record_boxed(*stored);
        if head.generation != 0 {
            let applied = self
                .config
                .store
                .get_json(super::transcript_head::NS_APPLIED, &skey)?;
            base = head.verified_sequence_boxed(seq, base, applied)?;
        }
        if !base.is_searchable_for_presentation() {
            return Ok(Some((
                RedactedTranscriptSlice::from_records(head.key.clone(), view, &[]),
                0,
                None,
            )));
        }
        let attrs: Vec<TranscriptAttrEnvelope> = self
            .config
            .store
            .get_json(NS_TX_ATTR, &skey)?
            .unwrap_or_default();
        let mut seen_items = 0u32;
        let mut emitted_until = item_offset;
        let mut has_more_in_turn = false;
        let mut best_part: Option<(RedactedTranscriptSlice, usize)> = None;
        'chunks: for idx in 0..chunk_count {
            let Some(chunk) = self.load_turn_chunk_boxed(&hkey, seq, idx, usize::MAX)? else {
                continue;
            };
            for item in &chunk.items {
                let current_idx = seen_items;
                seen_items = seen_items.saturating_add(1);
                if current_idx < item_offset {
                    continue;
                }
                let prev_inputs = base.input_messages.len();
                let prev_asst = base.assistant_messages.len();
                super::compact_turn_items::append_compact_item_to_session_parts(
                    item,
                    &base.turn_id,
                    &base.actor,
                    &mut base.input_messages,
                    &mut base.assistant_messages,
                );
                if base.input_messages.len() == prev_inputs
                    && base.assistant_messages.len() == prev_asst
                {
                    emitted_until = seen_items;
                    continue;
                }
                let part = RedactedTranscriptSlice::from_records_with_attrs(
                    head.key.clone(),
                    view,
                    std::slice::from_ref(&base),
                    &attrs,
                );
                let bytes = bm_core::compact_runtime::json::to_vec(&part)
                    .map_err(|_| stale())?
                    .len();
                if bytes > remaining {
                    base.input_messages.truncate(prev_inputs);
                    base.assistant_messages.truncate(prev_asst);
                    if best_part.is_none() && allow_error_if_empty {
                        return Err(Error::config_code(
                            "store_medium_capacity",
                            "one_export_turn_exceeds_working_set",
                        ));
                    }
                    has_more_in_turn = true;
                    break 'chunks;
                }
                emitted_until = seen_items;
                best_part = Some((part, bytes));
            }
        }
        let next_offset = has_more_in_turn.then_some(emitted_until);
        match best_part {
            Some((part, bytes)) => Ok(Some((part, bytes, next_offset))),
            None => Ok(Some((
                RedactedTranscriptSlice::from_records(head.key.clone(), view, &[]),
                0,
                next_offset,
            ))),
        }
    }

    pub(super) fn turn_page(
        &self,
        kind: &'static str,
        key: &ConversationKey,
        view: TranscriptReplayView,
        limit: usize,
        cursor: Option<String>,
    ) -> Result<(RedactedTranscriptSlice, Option<String>)> {
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(key)?;
        let cursor = cursor
            .map(TranscriptQueryCursor::try_from_encoded)
            .transpose()?;
        let limit = limit.clamp(1, 64);
        let settled_upper = head.effective_settled_last();
        let (mut claims, ring) = self.claims(
            kind,
            key,
            view,
            "",
            limit,
            settled_upper,
            head.generation,
            cursor.as_ref(),
        )?;
        let mut slice = RedactedTranscriptSlice::from_records(key.clone(), view, &[]);
        let max = self
            .config
            .store
            .read_output_budget()?
            .min(self.config.store.capacity().export_max_bytes);
        let mut remaining = max;
        let mut more = false;
        claims.position = claims.position.max(head.visible_start().saturating_sub(1));
        while claims.position < claims.snapshot_upper_bound {
            let seq = claims.position + 1;
            if let Some((mut part, bytes, next_item_offset)) = self.stream_chunked_turn_page(
                &head,
                seq,
                view,
                claims.item_position,
                remaining,
                slice.turns.is_empty(),
            )? {
                if bytes == 0 && next_item_offset.is_none() {
                    claims.position = seq;
                    claims.item_position = 0;
                    continue;
                }
                if slice.turns.len() >= limit {
                    more = true;
                    break;
                }
                if bytes > 0 {
                    remaining = remaining.saturating_sub(bytes);
                    slice.turns.append(&mut part.turns);
                    slice.redactions.append(&mut part.redactions);
                    slice.audit.source_turns += part.audit.source_turns;
                    slice.audit.returned_turns += part.audit.returned_turns;
                    slice.audit.redacted_messages += part.audit.redacted_messages;
                    slice.audit.redacted_host_refs += part.audit.redacted_host_refs;
                    for reason in part.audit.redaction_reasons {
                        if !slice.audit.redaction_reasons.contains(&reason) {
                            slice.audit.redaction_reasons.push(reason);
                        }
                    }
                }
                if let Some(next_off) = next_item_offset {
                    claims.item_position = next_off;
                    more = true;
                    break;
                }
                claims.position = seq;
                claims.item_position = 0;
                continue;
            }
            let turn = self.read_sequence(&head, seq)?;
            if !turn.is_searchable_for_presentation()
                || turn.visible_session_message_count(view) == 0
            {
                claims.position = seq;
                claims.item_position = 0;
                continue;
            }
            if slice.turns.len() >= limit {
                more = true;
                break;
            }
            let attrs: Vec<TranscriptAttrEnvelope> = self
                .config
                .store
                .get_json(NS_TX_ATTR, &self.seq_key(key, seq))?
                .unwrap_or_default();
            let mut part = RedactedTranscriptSlice::from_records_with_attrs(
                key.clone(),
                view,
                std::slice::from_ref(&turn),
                &attrs,
            );
            let bytes = bm_core::compact_runtime::json::to_vec(&part)
                .map_err(|_| stale())?
                .len();
            let Some(left) = remaining.checked_sub(bytes) else {
                if slice.turns.is_empty() {
                    return Err(Error::config_code(
                        "store_medium_capacity",
                        "one_export_turn_exceeds_working_set",
                    ));
                }
                more = true;
                break;
            };
            remaining = left;
            slice.turns.append(&mut part.turns);
            slice.redactions.append(&mut part.redactions);
            slice.audit.source_turns += part.audit.source_turns;
            slice.audit.returned_turns += part.audit.returned_turns;
            slice.audit.redacted_messages += part.audit.redacted_messages;
            slice.audit.redacted_host_refs += part.audit.redacted_host_refs;
            for reason in part.audit.redaction_reasons {
                if !slice.audit.redaction_reasons.contains(&reason) {
                    slice.audit.redaction_reasons.push(reason);
                }
            }
            claims.position = seq;
            claims.item_position = 0;
        }
        let next = more
            .then(|| encode_cursor(&ring, &claims).map(TranscriptQueryCursor::into_encoded))
            .transpose()?;
        Ok((slice, next))
    }
    #[inline(never)]
    fn first_visible_time_sequence(
        &self,
        head: &Head,
        view: TranscriptReplayView,
        range: bm_core::memory::TranscriptUtcRange,
        upper: u64,
    ) -> Result<Option<u64>> {
        range.validate()?;
        let mut first = None;
        for seq in head.visible_start()..=upper {
            let turn = self.read_sequence(head, seq)?;
            if !turn.is_searchable_for_presentation() {
                continue;
            }
            let time = turn
                .visible_session_messages(view)
                .filter(|m| {
                    bm_core::memory::transcript_message_is_query_index_eligible(m)
                        && range.contains(m.observed_at)
                })
                .map(|m| m.observed_at)
                .min();
            if let Some(time) = time {
                if time == range.start_inclusive {
                    return Ok(Some(seq));
                }
                if first.is_none_or(|(best, _)| time < best) {
                    first = Some((time, seq));
                }
            }
        }
        Ok(first.map(|(_, seq)| seq))
    }

    pub(super) fn timeline_page(
        &self,
        key: &ConversationKey,
        view: TranscriptReplayView,
        anchor: bm_core::memory::TranscriptTimelineAnchor,
        limit: usize,
        cursor: Option<TranscriptQueryCursor>,
    ) -> Result<bm_core::memory::TranscriptTimelinePage> {
        use bm_core::memory::{TranscriptTimelineAnchor as A, TranscriptTimelinePage};
        let _guard = self.config.store.transcript_guard()?;
        let head = self.read_head(key)?;
        let limit = limit.clamp(1, 64);
        let filter = bm_core::compact_runtime::json::to_vec(&anchor).map_err(|_| stale())?;
        let filter = bare_hex_sha256("esp_timeline_anchor", &[&filter]);
        let timeline_upper = if view == TranscriptReplayView::HostUi {
            head.last
        } else {
            head.effective_settled_last()
        };
        let (mut claims, ring) = self.claims(
            "query_transcript_timeline",
            key,
            view,
            &filter,
            limit,
            timeline_upper,
            head.generation,
            cursor.as_ref(),
        )?;
        let upper = claims.snapshot_upper_bound;
        let floor = head.visible_start();
        let (mut pos, descending) = if cursor.is_some() {
            match claims.direction.as_str() {
                "older" => (claims.position.saturating_sub(1), true),
                "newer" => (claims.position.saturating_add(1), false),
                _ => return Err(stale()),
            }
        } else {
            match anchor {
                A::Latest => (upper, true),
                A::AroundSequence(n) if n > 0 => {
                    (n.saturating_sub((limit / 2) as u64).max(floor), false)
                }
                A::AroundSequence(_) => return Err(stale()),
                A::FirstVisibleInRange(range) => (
                    self.first_visible_time_sequence(&head, view, range, upper)?
                        .unwrap_or(upper.saturating_add(1)),
                    false,
                ),
                A::Before(ref a) | A::After(ref a) | A::Around(ref a) => {
                    if !self.valid_timeline_anchor(&head, view, a)? {
                        return Err(stale());
                    }
                    match anchor {
                        A::Before(_) => (a.locator.turn_sequence.saturating_sub(1), true),
                        A::After(_) => (a.locator.turn_sequence.saturating_add(1), false),
                        _ => (
                            a.locator
                                .turn_sequence
                                .saturating_sub((limit / 2) as u64)
                                .max(floor),
                            false,
                        ),
                    }
                }
            }
        };
        let mut turns = Vec::new();
        let mut remaining = self.config.store.read_output_budget()?;
        while pos >= floor && pos <= upper && turns.len() < limit {
            let raw = self.read_sequence(&head, pos)?;
            if raw.visible_session_message_count(view) > 0 && raw.is_searchable_for_presentation() {
                let attrs: Vec<TranscriptAttrEnvelope> = self
                    .config
                    .store
                    .get_json(NS_TX_ATTR, &self.seq_key(key, pos))?
                    .unwrap_or_default();
                let part = RedactedTranscriptSlice::from_records_with_attrs(
                    key.clone(),
                    view,
                    std::slice::from_ref(&raw),
                    &attrs,
                );
                let bytes = bm_core::compact_runtime::json::to_vec(&part)
                    .map_err(|_| stale())?
                    .len();
                let Some(left) = remaining.checked_sub(bytes) else {
                    if turns.is_empty() {
                        return Err(Error::config_code(
                            "store_medium_capacity",
                            "one_timeline_turn_exceeds_working_set",
                        ));
                    }
                    break;
                };
                remaining = left;
                turns.extend(part.turns);
            }
            if descending {
                pos -= 1
            } else {
                let Some(next) = pos.checked_add(1) else {
                    break;
                };
                pos = next
            }
        }
        if descending {
            turns.reverse();
        }
        let older = turns.first().map(|t| t.sequence);
        let newer = turns.last().map(|t| t.sequence);
        let mut edge = |position: u64, ascending: bool| -> Result<Option<TranscriptQueryCursor>> {
            let mut pos = position;
            loop {
                if ascending {
                    if pos >= upper {
                        return Ok(None);
                    }
                    pos += 1;
                } else {
                    if pos <= floor {
                        return Ok(None);
                    }
                    pos -= 1;
                }
                let t = self.read_sequence(&head, pos)?;
                if t.is_searchable_for_presentation() && t.visible_session_message_count(view) > 0 {
                    claims.direction = if ascending { "newer" } else { "older" }.into();
                    claims.position = position;
                    return Ok(Some(encode_cursor(&ring, &claims)?));
                }
            }
        };
        let older_cursor = older.map(|v| edge(v, false)).transpose()?.flatten();
        let newer_cursor = newer.map(|v| edge(v, true)).transpose()?.flatten();
        Ok(TranscriptTimelinePage {
            key: key.clone(),
            head_revision: head.revision,
            head_digest: head.digest,
            turns,
            has_older: older_cursor.is_some(),
            has_newer: newer_cursor.is_some(),
            older_cursor,
            newer_cursor,
        })
    }
}
