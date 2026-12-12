pub(crate) use super::transcript_cursor::{
    decode_cursor, encode_cursor, CatalogSeekKey, TranscriptQueryCursorClaimsV1,
    TranscriptQueryKeyringV1, TranscriptQuerySigningKeyV1, TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
};
use bm_core::memory::{
    transcript_message_is_query_index_eligible, ConversationKey, TranscriptLocator,
    TranscriptTurnRecord,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const TRANSCRIPT_CATALOG_HEAD_NAMESPACE: &str = "conversation_catalog_heads";
pub(crate) const TRANSCRIPT_CATALOG_STATE_NAMESPACE: &str = "conversation_catalog_states";
pub(crate) const TRANSCRIPT_QUERY_KEYRING_NAMESPACE: &str =
    "conversation_transcript_query_keyring_private";

pub(crate) fn transcript_query_namespace_is_derived(namespace: &str) -> bool {
    matches!(
        namespace,
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE
            | TRANSCRIPT_CATALOG_STATE_NAMESPACE
            | crate::store_internal::message_index::NAMESPACE
    )
}

pub(crate) fn digest<T: serde::Serialize>(value: &T) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|error| {
        Error::config("conversation_transcript_query_cursor", error.to_string())
    })?;
    Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
}

fn hash_parts(domain: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in std::iter::once(domain).chain(parts.iter().copied()) {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(crate) fn catalog_head_key(key: &ConversationKey, subject: &str) -> String {
    hash_parts(
        "catalog_head",
        &[
            &key.memory_space_id,
            subject,
            &key.channel_id,
            &key.conversation_id,
        ],
    )
}

pub(crate) fn catalog_state_key(space: &str, subject: &str, channel: Option<&str>) -> String {
    match channel {
        Some(channel) => hash_parts("channel_catalog", &[space, subject, channel]),
        None => hash_parts("subject_catalog", &[space, subject]),
    }
}

#[derive(Clone, Copy)]
pub struct CatalogSelection<'a> {
    pub space: &'a str,
    pub subject: &'a str,
    pub channel: Option<&'a str>,
    pub conversation: Option<&'a str>,
    pub view: bm_core::memory::TranscriptReplayView,
    pub include_archived: bool,
}

impl<'a> CatalogSelection<'a> {
    pub(crate) fn recent(space: &'a str, subject: &'a str, channel: &'a str) -> Self {
        Self {
            space,
            subject,
            channel: Some(channel),
            conversation: None,
            view: bm_core::memory::TranscriptReplayView::ModelContext,
            include_archived: true,
        }
    }

    pub(crate) fn order<'h>(
        &self,
        head: &'h bm_core::memory::ConversationCatalogHead,
    ) -> (u64, &'h str, &'h str) {
        (
            head.catalog_disclosure(self.view)
                .last_observed_at(self.include_archived)
                .unwrap_or(0),
            &head.key.conversation_id,
            &head.key.channel_id,
        )
    }

    pub(crate) fn select(
        &self,
        rows: impl Iterator<Item = Result<(String, bm_core::memory::ConversationCatalogHead)>>,
        after: Option<(u64, &str, &str)>,
        limit: usize,
    ) -> Result<Vec<bm_core::memory::ConversationCatalogHead>> {
        let mut selected = Vec::new();
        for row in rows {
            let (address, head) = row?;
            if head.key.memory_space_id != self.space
                || head.mounted_subject_id != self.subject
                || self
                    .conversation
                    .is_some_and(|id| id != head.key.conversation_id)
                || self
                    .channel
                    .is_some_and(|channel| channel != head.key.channel_id)
            {
                continue;
            }
            head.validate()?;
            if catalog_head_key(&head.key, self.subject) != address {
                return Err(Error::config(
                    "store_catalog_read_session",
                    "catalog head identity differs from its address",
                ));
            }
            let stats = head.catalog_disclosure(self.view);
            if stats.active.turn_count == 0
                && (!self.include_archived || stats.archived.turn_count == 0)
            {
                continue;
            }
            let order = self.order(&head);
            if after.is_some_and(|boundary| order >= boundary) {
                continue;
            }
            let position = selected.partition_point(|other| self.order(other) > order);
            if position < limit {
                selected.insert(position, head);
                selected.truncate(limit);
            }
        }
        Ok(selected)
    }
}

pub(crate) fn term_digest(term: &str) -> String {
    hash_parts("conversation_transcript_search_term_v1", &[term])
}

pub(crate) fn search_message_manifest_key(locator: &TranscriptLocator) -> String {
    hash_parts(
        "conversation_transcript_search_message_manifest_v1",
        &[
            &locator.key.memory_space_id,
            &locator.mounted_subject_id,
            &locator.key.channel_id,
            &locator.key.conversation_id,
            &locator.turn_id,
            locator.message_id.as_deref().unwrap_or(""),
        ],
    )
}

pub(crate) fn keyring_key(memory_space_id: &str) -> String {
    hash_parts(
        "conversation_transcript_query_keyring_v1",
        &[memory_space_id],
    )
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranscriptCatalogState {
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub channel_id: Option<String>,
    pub revision: u64,
    pub entry_count: u64,
    pub disclosed_revision: u64,
    pub owner_active_count: u64,
    pub owner_active_or_archived_count: u64,
    pub active_count: u64,
    pub active_or_archived_count: u64,
}

impl TranscriptCatalogState {
    pub(crate) fn validate(&self, space: &str, subject: &str, channel: Option<&str>) -> Result<()> {
        if self.memory_space_id != space
            || self.mounted_subject_id != subject
            || self.channel_id.as_deref() != channel
            || self.revision == 0
            || self.disclosed_revision > self.revision
            || self.active_count > self.owner_active_count
            || self.active_or_archived_count > self.owner_active_or_archived_count
            || self.owner_active_count > self.owner_active_or_archived_count
            || self.owner_active_or_archived_count > self.entry_count
            || self.active_count > self.active_or_archived_count
            || self.active_or_archived_count > self.entry_count
        {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "invalid catalog scope or counts",
            ));
        }
        Ok(())
    }
}

pub(crate) fn message_locators(
    record: &TranscriptTurnRecord,
) -> Vec<(TranscriptLocator, &str, u64)> {
    record
        .input_messages
        .iter()
        .chain(record.assistant_messages.iter().map(|item| &item.message))
        .filter(|message| transcript_message_is_query_index_eligible(message))
        .map(|message| {
            (
                TranscriptLocator {
                    key: record.key.clone(),
                    mounted_subject_id: record.subject.clone(),
                    turn_id: record.turn_id.clone(),
                    message_id: Some(message.message_id.clone()),
                    turn_sequence: record.sequence,
                    observed_at: message.observed_at,
                },
                message.content.as_str(),
                message.sequence,
            )
        })
        .collect()
}

/// Fold the same metadata for a live append and for an offline rebuild.
#[derive(Default)]
pub(crate) struct CatalogAccumulator {
    source_scope: Option<Box<bm_core::memory::PrivateFactScope>>,
    mixed_owners: bool,
    mixed_relationships: bool,
    turns: u64,
    messages: u64,
    lifecycle: bm_core::memory::TranscriptLifecycleAggregate,
    disclosed: bm_core::memory::TranscriptCatalogDisclosure,
    updated_at: u64,
}

impl CatalogAccumulator {
    pub(crate) fn from_head(head: &bm_core::memory::ConversationCatalogHead) -> Self {
        Self {
            source_scope: head.source_scope.clone(),
            mixed_owners: false,
            mixed_relationships: head.mixed_relationships,
            turns: head.turn_count,
            messages: head.message_count,
            lifecycle: head.lifecycle,
            disclosed: head.disclosed,
            updated_at: head.updated_at,
        }
    }

    pub(crate) fn add(&mut self, record: &TranscriptTurnRecord) -> Result<()> {
        if self.turns.checked_add(1) != Some(record.sequence) {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "nonconsecutive transcript sequence",
            ));
        }
        self.observe(record);
        Ok(())
    }

    /// A bounded snapshot verifies sequence identity at its page boundary;
    /// its physical key order need not match the transcript sequence.
    pub(crate) fn observe(&mut self, record: &TranscriptTurnRecord) {
        use bm_core::memory::{TranscriptLifecycleState::*, TranscriptReplayView};
        if self.turns == 0 {
            self.source_scope = record.source_scope.clone();
        } else if self.source_scope != record.source_scope {
            match (self.source_scope.as_deref(), record.source_scope.as_deref()) {
                (Some(first), Some(current)) if first.same_account(current) => {
                    self.source_scope = Some(Box::new(first.account_partition()));
                    self.mixed_relationships = true;
                }
                _ => self.mixed_owners = true,
            }
        }
        self.turns += 1;
        self.updated_at = self.updated_at.max(record.updated_at);
        let (all, mut shown) = match record.lifecycle_state {
            Active => (&mut self.lifecycle.active, Some(&mut self.disclosed.active)),
            Archived => (
                &mut self.lifecycle.archived,
                Some(&mut self.disclosed.archived),
            ),
            Masked => (&mut self.lifecycle.masked, None),
            RawDeleted => (&mut self.lifecycle.raw_deleted, None),
        };
        all.turn_count += 1;
        let mut visible = false;
        for message in record
            .input_messages
            .iter()
            .chain(record.assistant_messages.iter().map(|m| &m.message))
        {
            self.messages += 1;
            count_message(all, message.observed_at);
            if let Some(stats) = shown.as_deref_mut() {
                if record
                    .visible_message_content(message, TranscriptReplayView::HostUi)
                    .is_some()
                {
                    count_message(stats, message.observed_at);
                    visible = true;
                }
            }
        }
        if let Some(stats) = shown.filter(|_| visible) {
            stats.turn_count += 1;
        }
    }

    pub(crate) fn finish(
        self,
        manifest: &super::recall_index::ConversationRecallManifest,
        generation: u64,
    ) -> Result<bm_core::memory::ConversationCatalogHead> {
        if self.mixed_owners {
            return Err(Error::config_code(
                "conversation_transcript_catalog_index",
                "conversation_owner_mismatch",
            ));
        }
        if self.turns != manifest.turn_count {
            return Err(Error::config(
                "conversation_transcript_catalog_index",
                "turn count differs from authoritative head",
            ));
        }
        let head = bm_core::memory::ConversationCatalogHead {
            source_scope: self.source_scope,
            mixed_relationships: self.mixed_relationships,
            key: ConversationKey::new(
                &manifest.memory_space_id,
                &manifest.channel_id,
                &manifest.conversation_id,
            )?,
            mounted_subject_id: manifest.mounted_subject_id.clone(),
            revision: manifest.revision,
            head_digest: manifest.head_digest.clone(),
            turn_count: self.turns,
            message_count: self.messages,
            lifecycle: self.lifecycle,
            disclosed: self.disclosed,
            disclosed_revision: self.disclosed.active.turn_count
                + self.disclosed.archived.turn_count,
            first_sequence: (self.turns != 0).then_some(1),
            last_sequence: (self.turns != 0).then_some(self.turns),
            content_generation: generation,
            index_generation: generation,
            updated_at: self.updated_at.max(1),
        };
        head.validate()?;
        Ok(head)
    }
}

fn count_message(stats: &mut bm_core::memory::TranscriptLifecycleStats, at: u64) {
    stats.message_count += 1;
    stats.first_observed_at = Some(stats.first_observed_at.map_or(at, |first| first.min(at)));
    stats.last_observed_at = Some(stats.last_observed_at.map_or(at, |last| last.max(at)));
}
