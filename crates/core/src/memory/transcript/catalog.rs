use super::*;

impl TranscriptTurnRecord {
    pub fn catalog_preview_message(
        &self,
        view: TranscriptReplayView,
        accepts_visual: bool,
        range: Option<TranscriptUtcRange>,
    ) -> Option<&TranscriptMessageRecord> {
        if !self.is_searchable_for_presentation()
            || !compaction::ConversationCompactionFold::permits_persistent_dialogue(
                self,
                accepts_visual,
            )
        {
            return None;
        }
        self.visible_session_messages(view)
            .filter(|message| {
                transcript_message_is_query_index_eligible(message)
                    && !message.content.trim().is_empty()
                    && range.is_none_or(|r| r.contains(message.observed_at))
            })
            .min_by_key(|m| (m.observed_at, m.sequence))
    }
}

impl ConversationCatalogEntry {
    pub fn preview_from_turn(
        &self,
        turn: &TranscriptTurnRecord,
        view: TranscriptReplayView,
        accepts_visual: bool,
        range: Option<TranscriptUtcRange>,
    ) -> Option<Box<ConversationCatalogPreview>> {
        if self.key != turn.key {
            return None;
        }
        let message = turn.catalog_preview_message(view, accepts_visual, range)?;
        let body = message.content.trim();
        let end = body
            .char_indices()
            .take(120)
            .find_map(|(i, ch)| {
                matches!(ch, '\n' | '.' | '?' | '!' | '。' | '？' | '！')
                    .then_some(i + ch.len_utf8())
            })
            .unwrap_or_else(|| body.char_indices().nth(120).map_or(body.len(), |(i, _)| i));
        let text = crate::util::scrub_credentials(body[..end].trim_end());
        Some(Box::new(ConversationCatalogPreview {
            anchor: TranscriptAnchor {
                locator: TranscriptLocator {
                    key: self.key.clone(),
                    mounted_subject_id: turn.subject.clone(),
                    turn_id: turn.turn_id.clone(),
                    message_id: Some(message.message_id.clone()),
                    turn_sequence: turn.sequence,
                    observed_at: message.observed_at,
                },
                head_revision: self.head_revision,
                head_digest: self.head_digest.clone(),
            },
            text,
        }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationCatalogHead {
    pub mixed_relationships: bool,
    pub source_scope: Option<Box<crate::memory::PrivateFactScope>>,
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    pub revision: u64,
    pub head_digest: String,
    pub turn_count: u64,
    pub message_count: u64,
    pub lifecycle: TranscriptLifecycleAggregate,
    pub disclosed: TranscriptCatalogDisclosure,
    pub disclosed_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sequence: Option<u64>,
    pub content_generation: u64,
    pub index_generation: u64,
    pub updated_at: u64,
}

impl ConversationCatalogHead {
    /// Apply this check only to locate candidates. Each turn must then pass permits_turn.
    pub fn may_contain(&self, scope: &crate::memory::PrivateFactScope) -> bool {
        self.source_scope.as_deref().is_some_and(|owner| {
            owner == scope || (self.mixed_relationships && owner.same_account(scope))
        })
    }

    pub fn exclusively_owned_by(&self, scope: &crate::memory::PrivateFactScope) -> bool {
        !self.mixed_relationships && self.source_scope.as_deref() == Some(scope)
    }

    /// Maximum number of recent messages the mounted view can obtain from this head.
    pub fn recent_visible_message_limit(
        &self,
        view: TranscriptReplayView,
        requested: usize,
    ) -> usize {
        let shown = self.catalog_disclosure(view);
        let count = shown
            .active
            .message_count
            .saturating_add(shown.archived.message_count);
        requested.min(usize::try_from(count).unwrap_or(usize::MAX))
    }
}

/// Only turns with at least one disclosable message contribute to this directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptCatalogDisclosure {
    pub active: TranscriptLifecycleStats,
    pub archived: TranscriptLifecycleStats,
}

impl TranscriptCatalogDisclosure {
    pub fn last_observed_at(&self, include_archived: bool) -> Option<u64> {
        if include_archived {
            self.active
                .last_observed_at
                .max(self.archived.last_observed_at)
        } else {
            self.active.last_observed_at
        }
    }

    fn validate(&self, all: &TranscriptLifecycleAggregate) -> Result<()> {
        for (shown, source) in [(self.active, all.active), (self.archived, all.archived)] {
            shown.validate()?;
            if shown.turn_count > source.turn_count
                || shown.message_count > source.message_count
                || shown.turn_count > shown.message_count
                || shown
                    .first_observed_at
                    .zip(source.first_observed_at)
                    .is_some_and(|(a, b)| a < b)
                || shown
                    .last_observed_at
                    .zip(source.last_observed_at)
                    .is_some_and(|(a, b)| a > b)
            {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "catalog_disclosure_outside_source",
                ));
            }
        }
        Ok(())
    }
}

impl ConversationCatalogHead {
    pub fn catalog_disclosure(&self, view: TranscriptReplayView) -> TranscriptCatalogDisclosure {
        if view == TranscriptReplayView::RawOwnerOnly {
            TranscriptCatalogDisclosure {
                active: self.lifecycle.active,
                archived: self.lifecycle.archived,
            }
        } else {
            self.disclosed
        }
    }

    /// The public directory token describes only metadata this view can read.
    pub fn catalog_entry(
        self,
        view: TranscriptReplayView,
        include_archived: bool,
    ) -> Result<Option<ConversationCatalogEntry>> {
        let data = self.catalog_disclosure(view);
        let active = data.active;
        let archived = if include_archived {
            data.archived
        } else {
            TranscriptLifecycleStats::default()
        };
        let visible_turn_count = active.turn_count + archived.turn_count;
        if visible_turn_count == 0 {
            return Ok(None);
        }
        let first = active
            .first_observed_at
            .into_iter()
            .chain(archived.first_observed_at)
            .min();
        let last = data.last_observed_at(include_archived);
        let (head_revision, head_digest) = self.presentation_identity(view, include_archived)?;
        Ok(Some(ConversationCatalogEntry {
            key: self.key,
            title: None,
            active_turn_id: None,
            preview: None,
            visible_turn_count,
            visible_message_count: active.message_count + archived.message_count,
            first_visible_observed_at: first,
            last_visible_observed_at: last,
            archived: active.turn_count == 0,
            head_revision,
            head_digest,
        }))
    }

    /// Identity of the directory and anchors disclosed to this particular view.
    pub fn presentation_identity(
        &self,
        view: TranscriptReplayView,
        include_archived: bool,
    ) -> Result<(u64, String)> {
        if view == TranscriptReplayView::RawOwnerOnly {
            return Ok((self.revision, self.head_digest.clone()));
        }
        let active = self.disclosed.active;
        let archived = if include_archived {
            self.disclosed.archived
        } else {
            TranscriptLifecycleStats::default()
        };
        let bytes = serde_json::to_vec(&(
            "transcript.disclosed_catalog.v1",
            &self.key,
            &self.mounted_subject_id,
            include_archived,
            self.disclosed_revision,
            active,
            archived,
        ))
        .map_err(|e| Error::config(TRANSCRIPT_QUERY_STAGE, e.to_string()))?;
        Ok((
            self.disclosed_revision,
            format!("sha256:{:x}", Sha256::digest(bytes)),
        ))
    }

    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_transcript_query_component(
            &self.mounted_subject_id,
            "mounted_subject_id",
        )?;
        if self.mixed_relationships
            && self
                .source_scope
                .as_ref()
                .is_none_or(|scope| scope.relationship().is_some())
        {
            return Err(Error::config_code(
                TRANSCRIPT_QUERY_STAGE,
                "mixed_catalog_without_account",
            ));
        }
        if let Some(scope) = &self.source_scope {
            scope.validate()?;
            if scope.mounted().subject_id != self.mounted_subject_id
                || scope.mounted().space_id != self.key.memory_space_id
            {
                return Err(Error::config_code(
                    TRANSCRIPT_QUERY_STAGE,
                    "catalog_source_mismatch",
                ));
            }
        }
        if self.revision == 0
            || !canonical_digest(&self.head_digest)
            || self.updated_at == 0
            || self.content_generation == 0
            || self.content_generation != self.index_generation
            || self.content_generation > self.revision
            || self.disclosed_revision > self.revision
            || (self.disclosed_revision == 0 && self.disclosed.last_observed_at(true).is_some())
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "catalog_head_identity_invalid",
            ));
        }
        self.disclosed.validate(&self.lifecycle)?;
        let positions = [self.first_sequence, self.last_sequence];
        self.lifecycle
            .validate(self.turn_count, self.message_count)?;
        if self.turn_count == 0 {
            if self.message_count != 0 {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "empty_catalog_head_must_not_claim_messages",
                ));
            }
            if positions.into_iter().flatten().next().is_some() {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "empty_catalog_head_must_not_claim_sequence_bounds",
                ));
            }
        } else {
            let (Some(first_sequence), Some(last_sequence)) =
                (self.first_sequence, self.last_sequence)
            else {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "nonempty_catalog_head_requires_sequence_bounds",
                ));
            };
            if first_sequence == 0 || first_sequence > last_sequence {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "catalog_head_bounds_invalid",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptLifecycleStats {
    pub turn_count: u64,
    pub message_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_observed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at: Option<u64>,
}

impl TranscriptLifecycleStats {
    pub fn validate(&self) -> Result<()> {
        if self.turn_count == 0 && self.message_count != 0 {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "empty_lifecycle_stats_must_not_claim_messages",
            ));
        }
        if self.message_count == 0 {
            if self.first_observed_at.is_some() || self.last_observed_at.is_some() {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "message_empty_lifecycle_stats_must_not_claim_time_bounds",
                ));
            }
            return Ok(());
        }
        let (Some(first), Some(last)) = (self.first_observed_at, self.last_observed_at) else {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "nonempty_lifecycle_stats_require_time_bounds",
            ));
        };
        if first == 0 || first > last {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "lifecycle_stats_time_bounds_invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptLifecycleAggregate {
    pub active: TranscriptLifecycleStats,
    pub archived: TranscriptLifecycleStats,
    #[serde(default)]
    pub superseded: TranscriptLifecycleStats,
    pub masked: TranscriptLifecycleStats,
    pub raw_deleted: TranscriptLifecycleStats,
}

impl TranscriptLifecycleAggregate {
    pub fn validate(&self, turn_count: u64, message_count: u64) -> Result<()> {
        let stats = [
            self.active,
            self.archived,
            self.superseded,
            self.masked,
            self.raw_deleted,
        ];
        for item in stats {
            item.validate()?;
        }
        let aggregate_turn_count = stats.iter().try_fold(0_u64, |total, item| {
            total
                .checked_add(item.turn_count)
                .ok_or_else(|| Error::config(TRANSCRIPT_QUERY_STAGE, "catalog_turn_count_overflow"))
        })?;
        let aggregate_message_count = stats.iter().try_fold(0_u64, |total, item| {
            total.checked_add(item.message_count).ok_or_else(|| {
                Error::config(TRANSCRIPT_QUERY_STAGE, "catalog_message_count_overflow")
            })
        })?;
        if aggregate_turn_count != turn_count || aggregate_message_count != message_count {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "catalog_lifecycle_aggregate_mismatch",
            ));
        }
        Ok(())
    }
}
