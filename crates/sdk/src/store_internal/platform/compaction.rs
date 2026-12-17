//! A checkpoint lives with its conversation. Its text is never portable authority.
use super::*;
use bm_core::memory::{
    MemoryConversationCompactionRequest, PerceptionEpisodeSourceRef, TranscriptCompactionCheckpoint,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy)]
pub(crate) enum SessionWindow {
    Projection { through: u64, as_of: Option<u64> },
    Maintenance,
}

pub(crate) const CHECKPOINT: &str = "conversation_compaction_checkpoint";
pub(crate) const GOVERNANCE: &str = "conversation_compaction_governance_source";
pub(crate) const STAGE: &str = "conversation_compaction";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredCheckpoint {
    pub(crate) checkpoint: TranscriptCompactionCheckpoint,
    pub(crate) incarnation: String,
    pub(crate) privacy_digest: String,
    pub(crate) soul_id: Option<String>,
    pub(crate) subject_generation: u64,
    pub(crate) chat_id: String,
    pub(crate) latest_source_at: u64,
    pub(crate) visual_sources: Vec<CompactionVisualSource>,
}

/// Exact delivered assistant message which linked this retained visual episode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompactionVisualSource {
    pub(crate) source: PerceptionEpisodeSourceRef,
    pub(crate) message: TranscriptEvidenceRef,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompactionGovernanceSource {
    pub(crate) operation: MemoryMutationOperationIdentity,
    pub(crate) key: ConversationKey,
    pub(crate) sequence: u64,
}

pub(crate) fn validate_document(
    namespace: &str,
    key: &str,
    value: &serde_json::Value,
) -> Result<()> {
    match namespace {
        CHECKPOINT => {
            let stored: StoredCheckpoint = decode(value.clone())?;
            stored.checkpoint.validate()?;
            let cp = &stored.checkpoint;
            if catalog_head_key(&cp.key, &cp.mounted_subject_id) != key
                || stored.incarnation.is_empty()
                || stored.privacy_digest.is_empty()
                || stored.chat_id.trim().is_empty()
                || stored
                    .soul_id
                    .as_deref()
                    .is_some_and(|id| id.trim().is_empty())
                || stored.soul_id.is_some() != (stored.subject_generation > 0)
                || stored
                    .visual_sources
                    .windows(2)
                    .any(|pair| pair[0].source >= pair[1].source)
                || stored.visual_sources.iter().any(|link| {
                    let source = &link.source;
                    link.message.memory_space_id != cp.key.memory_space_id
                        || link.message.channel_id != cp.key.channel_id
                        || link.message.conversation_id != cp.key.conversation_id
                        || link.message.subject_id.as_deref()
                            != Some(cp.mounted_subject_id.as_str())
                        || link.message.message_id.as_deref().is_none_or(str::is_empty)
                        || link.message.turn_id.is_empty()
                        || source.validate_contract().is_err()
                        || source.memory_space_id != cp.key.memory_space_id
                        || source.subject_id != cp.mounted_subject_id
                        || source.relationship_id != cp.relationship_id
                })
            {
                return Err(Error::config_code(
                    STAGE,
                    "checkpoint_owner_address_mismatch",
                ));
            }
        }
        GOVERNANCE => {
            let row: CompactionGovernanceSource = decode(value.clone())?;
            row.operation.validate_contract()?;
            ConversationKey::new(
                &row.key.memory_space_id,
                &row.key.channel_id,
                &row.key.conversation_id,
            )?;
            if row.operation.storage_key() != key
                || row.sequence == 0
                || row.key.memory_space_id != row.operation.memory_space_id()
                || row.operation.operation_kind()
                    != bm_core::memory::MemoryMutationOperationKind::ConversationCompaction
            {
                return Err(Error::config_code(
                    STAGE,
                    "invalid_governance_source_address",
                ));
            }
        }
        _ => return Err(Error::config_code(STAGE, "unexpected_checkpoint_namespace")),
    }
    Ok(())
}

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T> {
    serde_json::from_value(value).map_err(|error| Error::config(STAGE, error.to_string()))
}

pub(crate) fn conflict() -> Error {
    Error::conflict(STAGE, "compaction_source_or_checkpoint_changed")
}

pub(crate) struct CompactionSource {
    pub(crate) head: ConversationRecallManifest,
    pub(crate) catalog: ConversationCatalogHead,
    pub(crate) incarnation: String,
    pub(crate) previous: Option<StoredCheckpoint>,
}

impl StorePlatform {
    pub(crate) fn stored_compaction(
        &self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<Option<StoredCheckpoint>> {
        stored_compaction_with_reader(key, subject, &mut |ns, addr| {
            self.engine.get_json_value(ns, addr)
        })
    }

    pub(crate) fn compaction_source(
        &self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<CompactionSource> {
        let (_, head, _) = self.load_conversation_recall_manifest(key, subject)?;
        let head = head.ok_or_else(|| Error::config_code(STAGE, "missing_conversation"))?;
        let catalog = self
            .load_catalog_head_exact(key, subject)?
            .ok_or_else(conflict)?;
        if head.revision != catalog.revision || head.head_digest != catalog.head_digest {
            return Err(conflict());
        }
        Ok(CompactionSource {
            head,
            catalog,
            incarnation: self.load_query_keyring(&key.memory_space_id)?.incarnation,
            previous: self.stored_compaction(key, subject)?,
        })
    }

    pub(crate) fn visit_compaction_turns(
        &self,
        key: &ConversationKey,
        subject: &str,
        first: u64,
        through: u64,
        budget: &RuntimeBudgetReport,
        mut visit: impl FnMut(TranscriptTurnRecord) -> Result<()>,
    ) -> Result<()> {
        if first > through {
            return Ok(());
        }
        for page in Self::conversation_page_for_sequence(first)?
            ..=Self::conversation_page_for_sequence(through)?
        {
            // Capture one coherent page. The consumer may call a host model after we release this read session.
            let mut records = Vec::new();
            self.with_recall_immutable_read_session(budget, |session| {
                let root = ConversationRecallManifest::build(
                    1,
                    &key.memory_space_id,
                    subject,
                    &key.channel_id,
                    &key.conversation_id,
                    0,
                    0,
                )?
                .physical_key;
                let value = session
                    .read_json_value(ConversationRecallManifest::NAMESPACE, &root)?
                    .ok_or_else(conflict)?;
                let head = decode_typed_recall_index::<ConversationRecallManifest>(&root, value)?;
                let mut headers = Vec::new();
                super::transcript_page::visit_headers(
                    &head,
                    key,
                    subject,
                    page,
                    |namespace, address| session.read_json_value(namespace, address),
                    |header| {
                        if (first..=through).contains(&header.turn_seq) {
                            headers.push(header);
                        }
                    },
                )?;
                headers.sort_by_key(|header| header.turn_seq);
                for header in headers {
                    let mut items = Vec::new();
                    if header.item_count > 0 && header.first_item_seq <= header.last_item_seq {
                        for seq in header.first_item_seq..=header.last_item_seq {
                            let item_key = bm_core::memory::TranscriptItemRecord::storage_key_for(
                                &header.key,
                                &header.mounted_subject_id,
                                seq,
                            );
                            if let Some(raw) = session.read_json_value(
                                CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE,
                                &item_key,
                            )? {
                                let item: bm_core::memory::TranscriptItemRecord =
                                    bm_core::compact_runtime::json::from_value(raw)
                                        .map_err(|e| Error::config(STAGE, e.to_string()))?;
                                if item.turn_id == header.turn_id {
                                    items.push(item);
                                }
                            }
                        }
                    }
                    let record = bm_core::memory::project_settled_turn_record(
                        &header,
                        &items,
                        |blob_key| {
                            session.read_blob(CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE, blob_key)
                        },
                    )?;
                    records.push(record);
                }
                Ok(())
            })?;
            records.sort_by_key(|record| record.sequence);
            for record in records {
                visit(record)?;
            }
        }
        Ok(())
    }

    pub(crate) fn compaction_visual_authority(
        &self,
        source: &PerceptionEpisodeSourceRef,
        checks: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<bool> {
        compaction_visual_authority_with_reader(
            source,
            self.capacity().kv_max_entries,
            current_unix_secs(),
            checks,
            &mut |ns, addr| self.engine.get_json_value(ns, addr),
        )
    }

    /// A subject reset advances the Soul generation. A normal Soul revision keeps it.
    pub(crate) fn compaction_subject_generation(
        &self,
        space: &str,
        subject: &str,
        soul: Option<&str>,
        checks: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<Option<u64>> {
        compaction_subject_generation_with_reader(space, subject, soul, checks, &mut |ns, addr| {
            self.engine.get_json_value(ns, addr)
        })
    }

    pub(crate) fn visible_compaction(
        &self,
        key: &ConversationKey,
        scope: &bm_core::memory::PrivateFactScope,
        chat: &str,
        soul: Option<&str>,
        privacy: &str,
        visual: bool,
        as_of: Option<u64>,
    ) -> Result<Option<StoredCheckpoint>> {
        visible_compaction_with_reader(
            key,
            scope,
            chat,
            soul,
            privacy,
            visual,
            as_of,
            self.capacity().kv_max_entries,
            current_unix_secs(),
            &mut |ns, addr| self.engine.get_json_value(ns, addr),
        )
    }

    pub(crate) fn governed_session_window(
        &self,
        key: &ConversationKey,
        scope: &bm_core::memory::PrivateFactScope,
        view: TranscriptReplayView,
        window: SessionWindow,
        limit: usize,
    ) -> Result<bm_core::memory::TranscriptSessionSlice> {
        let subject = scope.mounted().subject_id.as_str();
        let (_, head, _) = self.load_conversation_recall_manifest(key, subject)?;
        let Some(head) = head else {
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        };
        let catalog = self
            .load_catalog_head_exact(key, subject)?
            .filter(|c| c.revision == head.revision && c.head_digest == head.head_digest)
            .ok_or_else(conflict)?;
        if !catalog.may_contain(scope) {
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        }
        let limit = catalog.recent_visible_message_limit(view, limit);
        let (through, as_of) = match window {
            SessionWindow::Projection { through, as_of } => (through, as_of),
            SessionWindow::Maintenance => (
                head.last_sequence
                    .saturating_sub(bm_core::memory::MAX_SESSION_ENTRIES as u64),
                None,
            ),
        };
        if head.last_sequence <= through || limit == 0 {
            return Ok(bm_core::memory::TranscriptSessionSlice::from_records(
                key.clone(),
                view,
                &[],
            ));
        }
        let first = Self::conversation_page_for_sequence(through + 1)?;
        let result = super::super::transcript_window::recent_session_slice(
            key,
            scope,
            view,
            limit,
            head.page_count - first,
            |relative| {
                let mut records = self.load_validated_conversation_page_records(
                    key,
                    subject,
                    &head,
                    relative + first,
                )?;
                records.retain(|record| record.sequence>through && as_of.is_none_or(|time|record.created_at<=time)
                && (!matches!(window, SessionWindow::Maintenance) || bm_core::memory::ConversationCompactionFold::permits_persistent_dialogue(record,false)));
                Ok(records)
            },
        )?;
        if self
            .load_catalog_head_exact(key, subject)?
            .is_none_or(|current| {
                current.revision != catalog.revision || current.head_digest != catalog.head_digest
            })
        {
            return Err(conflict());
        }
        Ok(result)
    }

    pub(crate) fn replay_compaction_governance(
        &self,
        req: &MemoryConversationCompactionRequest,
    ) -> Result<Option<u64>> {
        let key = req.operation.storage_key();
        let Some(value) = self.engine.get_json_value(GOVERNANCE, &key)? else {
            return Ok(None);
        };
        validate_document(GOVERNANCE, &key, &value)?;
        let row: CompactionGovernanceSource = decode(value)?;
        if row.operation != req.operation
            || row.key != req.key
            || row.sequence > req.through_sequence
        {
            return Err(conflict());
        }
        Ok(Some(row.sequence))
    }

    pub(crate) fn plan_compaction_commit(
        &self,
        req: &MemoryConversationCompactionRequest,
        initial: &CompactionSource,
        next: Option<&StoredCheckpoint>,
        governance: Option<&PostTurnGovernanceJob>,
        now: u64,
        mut checks: Vec<StoreJsonPrecondition>,
    ) -> Result<StoreOwnerMutationPlan> {
        let owner = req.operation.mounted_subject_id();
        let current = self.compaction_source(&req.key, owner)?;
        if current.catalog.mixed_relationships
            || current.catalog.source_scope != initial.catalog.source_scope
            || current.catalog.content_generation != initial.catalog.content_generation
            || current.incarnation != initial.incarnation
            || current.previous != initial.previous
        {
            return Err(conflict());
        }
        let key = catalog_head_key(&req.key, owner);
        push_exact_json_precondition(
            &mut checks,
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &key,
            Some(encode_compaction(&current.catalog)?),
        )?;
        let ring = self.load_query_keyring(&req.key.memory_space_id)?;
        if ring.incarnation != initial.incarnation {
            return Err(conflict());
        }
        push_exact_json_precondition(
            &mut checks,
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
            &keyring_key(&req.key.memory_space_id),
            Some(encode_compaction(&ring)?),
        )?;
        push_exact_json_precondition(
            &mut checks,
            CHECKPOINT,
            &key,
            initial
                .previous
                .as_ref()
                .map(encode_compaction)
                .transpose()?,
        )?;
        let mut mutations = Vec::new();
        if let Some(row) = next {
            mutations.push(put(CHECKPOINT, &key, encode_compaction(row)?));
        }
        if let Some(job) = governance {
            super::super::procedural_feedback::plan_compaction_governance_job(
                self,
                job,
                now,
                &mut mutations,
                &mut checks,
            )?;
            let address = req.operation.storage_key();
            let row = CompactionGovernanceSource {
                operation: req.operation.clone(),
                key: req.key.clone(),
                sequence: job.transcript_sequence,
            };
            push_exact_json_precondition(&mut checks, GOVERNANCE, &address, None)?;
            mutations.push(put(GOVERNANCE, &address, encode_compaction(&row)?));
        }
        Ok(StoreOwnerMutationPlan {
            mutations,
            preconditions: checks,
            ..Default::default()
        })
    }

    pub(super) fn retract_compaction(
        &self,
        key: &ConversationKey,
        subject: &str,
        first_affected: u64,
        mutations: &mut Vec<StoreMutation>,
        preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<()> {
        let address = catalog_head_key(key, subject);
        let old = self.stored_compaction(key, subject)?;
        push_exact_json_precondition(
            preconditions,
            CHECKPOINT,
            &address,
            old.as_ref().map(encode_compaction).transpose()?,
        )?;
        if old.is_some_and(|row| row.checkpoint.through_sequence >= first_affected) {
            mutations.push(StoreMutation::DeleteJson {
                namespace: CHECKPOINT.into(),
                key: address.clone(),
                event_kind: MemoryStoreEventKind::MemoryDelete,
                plane: CHECKPOINT.into(),
                record_key: address,
            });
        }
        Ok(())
    }
}

fn encode_compaction<T: Serialize>(value: &T) -> Result<serde_json::Value> {
    serde_json::to_value(value).map_err(|error| Error::config(STAGE, error.to_string()))
}
fn put(namespace: &str, key: &str, value: serde_json::Value) -> StoreMutation {
    StoreMutation::PutJson {
        namespace: namespace.into(),
        key: key.into(),
        value,
        event_kind: MemoryStoreEventKind::MemoryWrite,
        plane: namespace.into(),
        record_key: key.into(),
    }
}

fn stored_compaction_with_reader(
    key: &ConversationKey,
    subject: &str,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<Option<StoredCheckpoint>> {
    let address = catalog_head_key(key, subject);
    let Some(value) = read_json(CHECKPOINT, &address)? else {
        return Ok(None);
    };
    validate_document(CHECKPOINT, &address, &value)?;
    decode(value).map(Some)
}

fn compaction_subject_generation_with_reader(
    space: &str,
    subject: &str,
    soul: Option<&str>,
    checks: &mut Vec<StoreJsonPrecondition>,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<Option<u64>> {
    let Some(id) = soul else { return Ok(Some(0)) };
    use crate::store_internal::schema::{
        subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
    };
    let key = subject_soul_scope_key(space, subject, id)?;
    let value = read_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &key)?;
    let generation = match value.as_ref() {
        None => Some(1),
        Some(value) => {
            let head: SubjectSoulLifecycleHeadV1 = decode(value.clone())?;
            head.validate_contract()
                .map_err(|_| Error::config_code(STAGE, "invalid_subject_generation_head"))?;
            if head.soul_id != id || head.subject_id != subject || head.memory_space_id != space {
                return Err(conflict());
            }
            matches!(
                head.state,
                SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Unseeded
            )
            .then_some(head.generation)
        }
    };
    push_exact_json_precondition(checks, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &key, value)?;
    Ok(generation)
}

pub(crate) fn compaction_visual_authority_with_reader(
    source: &PerceptionEpisodeSourceRef,
    max_entries: usize,
    now_secs: u64,
    checks: &mut Vec<StoreJsonPrecondition>,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<bool> {
    use crate::store_internal::perception::{
        assert_perception_episode_replay_allowed_with_reader,
        broad_visual_retention_blocked_with_reader, perception_episode_storage_key,
        perception_policy_manifest_precondition_with_reader, perception_source_fence_key,
        PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
    };
    let owner = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    let fence = perception_source_fence_key(
        &source.memory_space_id,
        &source.subject_id,
        source.relationship_id.as_deref(),
        &source.source,
    )?;
    let policy = perception_policy_manifest_precondition_with_reader(
        &source.memory_space_id,
        max_entries,
        read_json,
    )?;
    if broad_visual_retention_blocked_with_reader(
        &source.memory_space_id,
        &source.subject_id,
        now_secs,
        max_entries,
        read_json,
    )? {
        return Ok(false);
    }
    let mut proof = Vec::new();
    for (namespace, address) in [
        (PERCEPTION_EPISODE_NAMESPACE, &owner),
        (PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE, &owner),
        (PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, &owner),
        (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE, &owner),
        (PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE, &fence),
    ] {
        push_exact_json_precondition(
            &mut proof,
            namespace,
            address,
            read_json(namespace, address)?,
        )?;
    }
    if !matches!(&proof[0], StoreJsonPrecondition::Exact { .. })
        || matches!(&proof[1], StoreJsonPrecondition::Exact { .. })
        || matches!(&proof[4], StoreJsonPrecondition::Exact { .. })
    {
        return Ok(false);
    }
    let episode = assert_perception_episode_replay_allowed_with_reader(source, read_json)?;
    if !episode.retention_ceiling.permits_durable_semantic() || episode.observation.is_none() {
        return Ok(false);
    }
    proof.push(policy);
    super::super::merge_json_preconditions(checks, proof)?;
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn visible_compaction_with_reader(
    key: &ConversationKey,
    scope: &bm_core::memory::PrivateFactScope,
    chat: &str,
    soul: Option<&str>,
    privacy: &str,
    visual: bool,
    as_of: Option<u64>,
    max_entries: usize,
    now_secs: u64,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<Option<StoredCheckpoint>> {
    let subject = scope.mounted().subject_id.as_str();
    let Some(row) = stored_compaction_with_reader(key, subject, read_json)? else {
        return Ok(None);
    };
    let head: ConversationCatalogHead = decode(
        read_json(
            TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
            &catalog_head_key(key, subject),
        )?
        .ok_or_else(conflict)?,
    )?;
    head.validate()?;
    if head.key != *key
        || !head.exclusively_owned_by(scope)
        || head.content_generation != row.checkpoint.source_revision
        || row.chat_id != chat
        || row.soul_id.as_deref() != soul
        || compaction_subject_generation_with_reader(
            &key.memory_space_id,
            subject,
            soul,
            &mut Vec::new(),
            read_json,
        )? != Some(row.subject_generation)
        || row.checkpoint.relationship_id.as_deref()
            != scope
                .relationship()
                .map(|edge| edge.relationship_id.as_str())
        || row.privacy_digest != privacy
        || as_of.is_some_and(|time| row.checkpoint.created_at > time || row.latest_source_at > time)
        || super::query_keyring::load_query_keyring_with_reader(&key.memory_space_id, read_json)?
            .incarnation
            != row.incarnation
    {
        return Ok(None);
    }
    for source in &row.visual_sources {
        if !visual
            || !compaction_visual_authority_with_reader(
                &source.source,
                max_entries,
                now_secs,
                &mut Vec::new(),
                read_json,
            )?
        {
            return Ok(None);
        }
    }
    Ok(Some(row))
}

pub(crate) fn stored_checkpoint_matches_live_state(
    stored: &StoredCheckpoint,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<bool> {
    let cp = &stored.checkpoint;
    let Some(raw_head) = read_json(
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        &catalog_head_key(&cp.key, &cp.mounted_subject_id),
    )?
    else {
        return Ok(false);
    };
    let head: ConversationCatalogHead = decode(raw_head)?;
    if head.key != cp.key || head.content_generation != cp.source_revision {
        return Ok(false);
    }
    if let Some(soul_id) = stored.soul_id.as_deref() {
        if compaction_subject_generation_with_reader(
            &cp.key.memory_space_id,
            &cp.mounted_subject_id,
            Some(soul_id),
            &mut Vec::new(),
            read_json,
        )? != Some(stored.subject_generation)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
