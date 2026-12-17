use super::*;
use bm_core::memory::{RedactedTranscriptSlice, TranscriptReplayView};

fn stale_page() -> Error {
    Error::config(
        "conversation_transcript_query_cursor_stale",
        "transcript continuation is stale",
    )
}

impl StorePlatform {
    pub(super) fn disclosed_replay_page(
        &self,
        key: &ConversationKey,
        scope: &bm_core::memory::PrivateFactScope,
        cursor: Option<&str>,
        limit: usize,
        view: TranscriptReplayView,
        disclosure: &str,
    ) -> Result<(RedactedTranscriptSlice, Option<String>, bool)> {
        let subject = scope.mounted().subject_id.as_str();
        let (_, manifest, _) = self.load_conversation_recall_manifest(key, subject)?;
        let Some(manifest) = manifest else {
            if cursor.is_some() {
                return Err(stale_page());
            }
            return Ok((
                RedactedTranscriptSlice::from_records(key.clone(), view, &[]),
                None,
                false,
            ));
        };
        let catalog = self
            .load_catalog_head_exact(key, subject)?
            .filter(|h| h.revision == manifest.revision && h.head_digest == manifest.head_digest)
            .ok_or_else(stale_page)?;
        if !catalog.may_contain(scope) {
            if cursor.is_some() {
                return Err(stale_page());
            }
            return Ok((
                RedactedTranscriptSlice::from_records(key.clone(), view, &[]),
                None,
                false,
            ));
        }
        let ring =
            self.ensure_query_keyring(&key.memory_space_id, subject, Some(&key.channel_id))?;
        let now = current_unix_secs();
        let query_digest = crate::store_internal::transcript_query::digest(&(
            "transcript.disclosed_page.v1",
            key,
            scope,
            view,
            disclosure,
            limit,
        ))?;
        let mut claims = match cursor {
            Some(encoded) => {
                let claims =
                    decode_cursor(&ring, &TranscriptQueryCursor::try_from_encoded(encoded)?)?;
                if claims.kind != "disclosed_page"
                    || claims.query_digest != query_digest
                    || claims.incarnation != ring.incarnation
                    || claims.expires_at <= now
                    || claims.content_generation != catalog.content_generation
                    || claims.head_revision > catalog.revision
                    || (claims.head_revision == catalog.revision
                        && claims.head_digest != catalog.head_digest)
                    || claims.snapshot_upper_bound > manifest.last_sequence
                    || claims.position >= claims.snapshot_upper_bound
                {
                    return Err(stale_page());
                }
                claims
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
            let pages = Self::conversation_page_for_sequence(start)?
                ..=Self::conversation_page_for_sequence(end)?;
            for page in pages {
                for turn in
                    self.load_validated_conversation_page_records(key, subject, &manifest, page)?
                {
                    if (start..=end).contains(&turn.sequence) && scope.permits_turn(&turn) {
                        attrs.extend(self.list_transcript_attrs(
                            key,
                            subject,
                            Some(&turn.turn_id),
                        )?);
                        turns.push(turn);
                    }
                }
            }
        }
        if self.load_catalog_head_exact(key, subject)?.as_ref() != Some(&catalog) {
            return Err(stale_page());
        }
        let more = end < claims.snapshot_upper_bound;
        let next = if more {
            claims.position = end;
            // A rotation can leave an otherwise fresh continuation signed by the previous key.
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
    }
}
