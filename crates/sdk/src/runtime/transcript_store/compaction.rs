//! Conversation compaction checkpoints, live-state validation, and governed session windows.

use bm_core::memory::{
    ConversationCatalogHead, ConversationCompactionFold, ConversationKey,
    MemoryConversationCompactionRequest, MemoryMutationOperationIdentity,
    MemoryMutationOperationKind, PerceptionEpisodeSourceRef, PostTurnGovernanceJob,
    PrivateFactScope, SubjectSoulLifecycleHeadV1, SubjectSoulLifecycleStateV1,
    TranscriptCompactionCheckpoint, TranscriptEvidenceRef, TranscriptReplayView,
    TranscriptSessionSlice, TranscriptTurnRecord, MAX_SESSION_ENTRIES,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::runtime::recall_store::index::ConversationRecallManifest;
use crate::runtime::soul_store::keys::{
    subject_soul_scope_key, SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::{
    COMPACTION_CHECKPOINT_NAMESPACE, COMPACTION_GOVERNANCE_NAMESPACE,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE, TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
};
use crate::storage::types::{Mutation, Precondition};

use super::keyring_and_pages::{
    conversation_page_for_sequence, load_and_project_turn_record_in_snapshot,
    load_catalog_head_exact_in_snapshot, load_conversation_recall_manifest_in_snapshot,
    load_query_keyring_with_reader, load_validated_page_headers_in_snapshot,
    load_validated_page_records_in_snapshot,
};
use super::keys::{catalog_head_key, keyring_key};
use super::message_index::recent_session_slice;
use super::settlement::merge_preconditions;
use super::TranscriptStore;

pub(crate) const COMPACTION_STAGE: &str = "conversation_compaction";

#[derive(Clone, Copy)]
pub(crate) enum SessionWindow {
    Projection { through: u64, as_of: Option<u64> },
    Maintenance,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredCheckpoint {
    pub checkpoint: TranscriptCompactionCheckpoint,
    pub incarnation: String,
    pub privacy_digest: String,
    pub soul_id: Option<String>,
    pub subject_generation: u64,
    pub chat_id: String,
    pub latest_source_at: u64,
    pub visual_sources: Vec<CompactionVisualSource>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompactionVisualSource {
    pub source: PerceptionEpisodeSourceRef,
    pub message: TranscriptEvidenceRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompactionGovernanceSource {
    pub operation: MemoryMutationOperationIdentity,
    pub key: ConversationKey,
    pub sequence: u64,
}

pub(crate) struct CompactionSource {
    pub head: ConversationRecallManifest,
    pub catalog: ConversationCatalogHead,
    pub incarnation: String,
    pub previous: Option<StoredCheckpoint>,
}

pub(crate) struct CompactionCommitPlan {
    pub preconditions: Vec<Precondition>,
    pub mutations: Vec<Mutation>,
}

pub(crate) fn compaction_conflict() -> Error {
    Error::conflict(COMPACTION_STAGE, "compaction_source_or_checkpoint_changed")
}

pub(crate) fn validate_stored_checkpoint(key: &str, stored: &StoredCheckpoint) -> Result<()> {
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
                || link.message.subject_id.as_deref() != Some(cp.mounted_subject_id.as_str())
                || link.message.message_id.as_deref().is_none_or(str::is_empty)
                || link.message.turn_id.is_empty()
                || source.validate_contract().is_err()
                || source.memory_space_id != cp.key.memory_space_id
                || source.subject_id != cp.mounted_subject_id
                || source.relationship_id != cp.relationship_id
        })
    {
        return Err(Error::config_code(
            COMPACTION_STAGE,
            "checkpoint_owner_address_mismatch",
        ));
    }
    Ok(())
}

pub(crate) fn validate_compaction_document(
    namespace: &str,
    key: &str,
    value: &Value,
) -> Result<()> {
    match namespace {
        COMPACTION_CHECKPOINT_NAMESPACE => {
            let stored: StoredCheckpoint = decode_compaction(value)?;
            validate_stored_checkpoint(key, &stored)?;
        }
        COMPACTION_GOVERNANCE_NAMESPACE => {
            let row: CompactionGovernanceSource = decode_compaction(value)?;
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
                    != MemoryMutationOperationKind::ConversationCompaction
            {
                return Err(Error::config_code(
                    COMPACTION_STAGE,
                    "invalid_governance_source_address",
                ));
            }
        }
        _ => {
            return Err(Error::config_code(
                COMPACTION_STAGE,
                "unexpected_checkpoint_namespace",
            ));
        }
    }
    Ok(())
}

pub(crate) fn stored_compaction_with_reader(
    key: &ConversationKey,
    subject: &str,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<Option<StoredCheckpoint>> {
    let address = catalog_head_key(key, subject);
    let Some(value) = read_json(COMPACTION_CHECKPOINT_NAMESPACE, &address)? else {
        return Ok(None);
    };
    validate_compaction_document(COMPACTION_CHECKPOINT_NAMESPACE, &address, &value)?;
    decode_compaction(&value).map(Some)
}

pub(crate) fn stored_compaction_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
) -> Result<Option<StoredCheckpoint>> {
    stored_compaction_with_reader(key, subject, &mut |ns, k| snap.get_json(ns, k))
}

pub(crate) fn compaction_subject_generation_with_reader(
    space: &str,
    subject: &str,
    soul: Option<&str>,
    checks: &mut Vec<Precondition>,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<Option<u64>> {
    let Some(id) = soul else { return Ok(Some(0)) };
    let key = subject_soul_scope_key(space, subject, id)?;
    let value = read_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &key)?;
    let generation = match value.as_ref() {
        None => Some(1),
        Some(val) => {
            let head: SubjectSoulLifecycleHeadV1 = decode_compaction(val)?;
            head.validate_contract().map_err(|_| {
                Error::config_code(COMPACTION_STAGE, "invalid_subject_generation_head")
            })?;
            if head.soul_id != id || head.subject_id != subject || head.memory_space_id != space {
                return Err(compaction_conflict());
            }
            matches!(
                head.state,
                SubjectSoulLifecycleStateV1::Active | SubjectSoulLifecycleStateV1::Unseeded
            )
            .then_some(head.generation)
        }
    };
    merge_preconditions(
        checks,
        [match value {
            Some(expected) => Precondition::JsonExact {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key,
                expected,
            },
            None => Precondition::JsonAbsent {
                namespace: SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE.to_string(),
                key,
            },
        }],
    )?;
    Ok(generation)
}

pub(crate) fn stored_checkpoint_matches_live_state(
    stored: &StoredCheckpoint,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
) -> Result<bool> {
    let cp = &stored.checkpoint;
    let Some(raw_head) = read_json(
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        &catalog_head_key(&cp.key, &cp.mounted_subject_id),
    )?
    else {
        return Ok(false);
    };
    let head: ConversationCatalogHead = decode_compaction(&raw_head)?;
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn visible_compaction_with_reader(
    key: &ConversationKey,
    scope: &PrivateFactScope,
    chat: &str,
    soul: Option<&str>,
    privacy: &str,
    visual: bool,
    as_of: Option<u64>,
    read_json: &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
    mut check_visual_authority: impl FnMut(
        &mut dyn FnMut(&str, &str) -> Result<Option<Value>>,
        &PerceptionEpisodeSourceRef,
    ) -> Result<bool>,
) -> Result<Option<StoredCheckpoint>> {
    let subject = scope.mounted().subject_id.as_str();
    let Some(row) = stored_compaction_with_reader(key, subject, read_json)? else {
        return Ok(None);
    };
    let raw_head = read_json(
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        &catalog_head_key(key, subject),
    )?
    .ok_or_else(compaction_conflict)?;
    let head: ConversationCatalogHead = decode_compaction(&raw_head)?;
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
        || as_of.is_some_and(|t| row.checkpoint.created_at > t || row.latest_source_at > t)
        || load_query_keyring_with_reader(&key.memory_space_id, read_json)?.incarnation
            != row.incarnation
    {
        return Ok(None);
    }
    for source in &row.visual_sources {
        if !visual || !check_visual_authority(read_json, &source.source)? {
            return Ok(None);
        }
    }
    Ok(Some(row))
}

pub(crate) fn visit_compaction_turns_in_snapshot(
    snap: &dyn StorageSnapshot,
    key: &ConversationKey,
    subject: &str,
    first: u64,
    through: u64,
    mut visit: impl FnMut(TranscriptTurnRecord) -> Result<()>,
) -> Result<()> {
    if first > through {
        return Ok(());
    }
    let (_, head, _) = load_conversation_recall_manifest_in_snapshot(snap, key, subject)?;
    let head = head.ok_or_else(compaction_conflict)?;
    for page in conversation_page_for_sequence(first)?..=conversation_page_for_sequence(through)? {
        let headers = load_validated_page_headers_in_snapshot(snap, key, subject, &head, page)?;
        let mut out = Vec::new();
        for h in headers {
            if (first..=through).contains(&h.turn_seq) {
                out.push(load_and_project_turn_record_in_snapshot(snap, &h)?);
            }
        }
        out.sort_by_key(|r| r.sequence);
        for record in out {
            visit(record)?;
        }
    }
    Ok(())
}

impl TranscriptStore {
    pub(crate) fn compaction_source(
        &self,
        key: &ConversationKey,
        subject: &str,
    ) -> Result<CompactionSource> {
        self.storage().with_snapshot(|snap| {
            let (_, head, _) = load_conversation_recall_manifest_in_snapshot(snap, key, subject)?;
            let head =
                head.ok_or_else(|| Error::config_code(COMPACTION_STAGE, "missing_conversation"))?;
            let catalog = load_catalog_head_exact_in_snapshot(snap, key, subject)?
                .ok_or_else(compaction_conflict)?;
            if head.revision != catalog.revision || head.head_digest != catalog.head_digest {
                return Err(compaction_conflict());
            }
            let incarnation =
                load_query_keyring_with_reader(&key.memory_space_id, &mut |ns, k| {
                    snap.get_json(ns, k)
                })?
                .incarnation;
            let previous = stored_compaction_in_snapshot(snap, key, subject)?;
            Ok(CompactionSource {
                head,
                catalog,
                incarnation,
                previous,
            })
        })
    }

    pub(crate) fn visit_compaction_turns(
        &self,
        key: &ConversationKey,
        subject: &str,
        first: u64,
        through: u64,
        mut visit: impl FnMut(TranscriptTurnRecord) -> Result<()>,
    ) -> Result<()> {
        if first > through {
            return Ok(());
        }
        for page in
            conversation_page_for_sequence(first)?..=conversation_page_for_sequence(through)?
        {
            let records = self.storage().with_snapshot(|snap| {
                let (_, head, _) =
                    load_conversation_recall_manifest_in_snapshot(snap, key, subject)?;
                let head = head.ok_or_else(compaction_conflict)?;
                let headers =
                    load_validated_page_headers_in_snapshot(snap, key, subject, &head, page)?;
                let mut out = Vec::new();
                for h in headers {
                    if (first..=through).contains(&h.turn_seq) {
                        out.push(load_and_project_turn_record_in_snapshot(snap, &h)?);
                    }
                }
                out.sort_by_key(|r| r.sequence);
                Ok(out)
            })?;
            for record in records {
                visit(record)?;
            }
        }
        Ok(())
    }

    pub(crate) fn governed_session_window(
        &self,
        key: &ConversationKey,
        scope: &PrivateFactScope,
        view: TranscriptReplayView,
        window: SessionWindow,
        limit: usize,
    ) -> Result<TranscriptSessionSlice> {
        let subject = scope.mounted().subject_id.as_str();
        self.storage().with_snapshot(|snap| {
            let (_, Some(head), _) =
                load_conversation_recall_manifest_in_snapshot(snap, key, subject)?
            else {
                return Ok(TranscriptSessionSlice::from_records(key.clone(), view, &[]));
            };
            let catalog = load_catalog_head_exact_in_snapshot(snap, key, subject)?
                .filter(|c| c.revision == head.revision && c.head_digest == head.head_digest)
                .ok_or_else(compaction_conflict)?;
            if !catalog.may_contain(scope) {
                return Ok(TranscriptSessionSlice::from_records(key.clone(), view, &[]));
            }
            let lim = catalog.recent_visible_message_limit(view, limit);
            let (through, as_of) = match window {
                SessionWindow::Projection { through, as_of } => (through, as_of),
                SessionWindow::Maintenance => (
                    head.last_sequence
                        .saturating_sub(MAX_SESSION_ENTRIES as u64),
                    None,
                ),
            };
            if head.last_sequence <= through || lim == 0 {
                return Ok(TranscriptSessionSlice::from_records(key.clone(), view, &[]));
            }
            let first = conversation_page_for_sequence(through + 1)?;
            recent_session_slice(key, scope, view, lim, head.page_count - first, |relative| {
                let mut records = load_validated_page_records_in_snapshot(
                    snap,
                    key,
                    subject,
                    &head,
                    relative + first,
                )?;
                records.retain(|record| {
                    record.sequence > through
                        && as_of.is_none_or(|t| record.created_at <= t)
                        && (!matches!(window, SessionWindow::Maintenance)
                            || ConversationCompactionFold::permits_persistent_dialogue(
                                record, false,
                            ))
                });
                Ok(records)
            })
        })
    }

    pub(crate) fn replay_compaction_governance(
        &self,
        req: &MemoryConversationCompactionRequest,
    ) -> Result<Option<u64>> {
        let key = req.operation.storage_key();
        self.storage().with_snapshot(|snap| {
            let Some(val) = snap.get_json(COMPACTION_GOVERNANCE_NAMESPACE, &key)? else {
                return Ok(None);
            };
            validate_compaction_document(COMPACTION_GOVERNANCE_NAMESPACE, &key, &val)?;
            let row: CompactionGovernanceSource = decode_compaction(&val)?;
            if row.operation != req.operation
                || row.key != req.key
                || row.sequence > req.through_sequence
            {
                return Err(compaction_conflict());
            }
            Ok(Some(row.sequence))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_compaction_commit(
        &self,
        req: &MemoryConversationCompactionRequest,
        initial: &CompactionSource,
        next: Option<&StoredCheckpoint>,
        governance: Option<&PostTurnGovernanceJob>,
        mut checks: Vec<Precondition>,
        mut plan_governance_job: impl FnMut(
            &dyn StorageSnapshot,
            &PostTurnGovernanceJob,
            &mut Vec<Mutation>,
            &mut Vec<Precondition>,
        ) -> Result<()>,
    ) -> Result<CompactionCommitPlan> {
        let owner = req.operation.mounted_subject_id();
        self.storage().with_snapshot(|snap| {
            let (_, head, _) =
                load_conversation_recall_manifest_in_snapshot(snap, &req.key, owner)?;
            let head =
                head.ok_or_else(|| Error::config_code(COMPACTION_STAGE, "missing_conversation"))?;
            let catalog = load_catalog_head_exact_in_snapshot(snap, &req.key, owner)?
                .ok_or_else(compaction_conflict)?;
            if head.revision != catalog.revision || head.head_digest != catalog.head_digest {
                return Err(compaction_conflict());
            }
            let ring = load_query_keyring_with_reader(&req.key.memory_space_id, &mut |ns, k| {
                snap.get_json(ns, k)
            })?;
            let prev = stored_compaction_in_snapshot(snap, &req.key, owner)?;
            if catalog.mixed_relationships
                || catalog.source_scope != initial.catalog.source_scope
                || catalog.content_generation != initial.catalog.content_generation
                || ring.incarnation != initial.incarnation
                || prev != initial.previous
            {
                return Err(compaction_conflict());
            }
            let key = catalog_head_key(&req.key, owner);
            merge_preconditions(
                &mut checks,
                [
                    Precondition::JsonExact {
                        namespace: TRANSCRIPT_CATALOG_HEAD_NAMESPACE.to_string(),
                        key: key.clone(),
                        expected: encode_compaction(&catalog)?,
                    },
                    Precondition::JsonExact {
                        namespace: TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
                        key: keyring_key(&req.key.memory_space_id),
                        expected: encode_compaction(&ring)?,
                    },
                    match initial.previous.as_ref() {
                        Some(p) => Precondition::JsonExact {
                            namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
                            key: key.clone(),
                            expected: encode_compaction(p)?,
                        },
                        None => Precondition::JsonAbsent {
                            namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
                            key: key.clone(),
                        },
                    },
                ],
            )?;
            let mut mutations = Vec::new();
            if let Some(row) = next {
                mutations.push(Mutation::PutJson {
                    namespace: COMPACTION_CHECKPOINT_NAMESPACE.to_string(),
                    key,
                    value: encode_compaction(row)?,
                });
            }
            if let Some(job) = governance {
                plan_governance_job(snap, job, &mut mutations, &mut checks)?;
                let address = req.operation.storage_key();
                let row = CompactionGovernanceSource {
                    operation: req.operation.clone(),
                    key: req.key.clone(),
                    sequence: job.transcript_sequence,
                };
                merge_preconditions(
                    &mut checks,
                    [Precondition::JsonAbsent {
                        namespace: COMPACTION_GOVERNANCE_NAMESPACE.to_string(),
                        key: address.clone(),
                    }],
                )?;
                mutations.push(Mutation::PutJson {
                    namespace: COMPACTION_GOVERNANCE_NAMESPACE.to_string(),
                    key: address,
                    value: encode_compaction(&row)?,
                });
            }
            Ok(CompactionCommitPlan {
                preconditions: checks,
                mutations,
            })
        })
    }
}

fn decode_compaction<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T> {
    bm_core::compact_runtime::json::from_value_ref(value)
        .map_err(|e| Error::config(COMPACTION_STAGE, e.to_string()))
}

fn encode_compaction<T: Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| Error::config(COMPACTION_STAGE, e.to_string()))
}
