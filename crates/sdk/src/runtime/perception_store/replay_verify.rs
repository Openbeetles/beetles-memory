//! Replay owner availability and external visual inventory checks over `StorageSnapshot`.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key, ConversationKey,
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, LongTermMemoryHeadManifest,
    LongTermMemorySourceScope, LongTermMemoryVersionMaterial, PerceptionEpisodeSourceRef,
    PerceptionReplayOwnerV1, PerceptionReplyEvidenceV1, PerceptionSourceKind,
    TranscriptExternalContentUseV1, TranscriptTurnHeader,
};
use bm_core::Result;
use serde_json::Value;

use crate::runtime::recall_store::{
    LONG_TERM_HEAD_MANIFEST_NAMESPACE, LONG_TERM_VERSION_MATERIAL_NAMESPACE,
};
use crate::storage::backend::StorageSnapshot;
use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::Precondition;

use super::episode_contract::{perception_episode_storage_key, perception_source_fence_key};
use super::types::{PerceptionEpisodeEvidenceV1, PerceptionHistoricalAuthorizationV1};
use super::{
    invalid, PERCEPTION_EPISODE_NAMESPACE, PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE, PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE,
};

pub(crate) fn replay_relationship_allowed(
    source: &PerceptionEpisodeSourceRef,
    target_relationship_id: Option<&str>,
    long_term_scope: Option<LongTermMemorySourceScope>,
) -> bool {
    source.relationship_id.as_deref() == target_relationship_id
        || long_term_scope == Some(LongTermMemorySourceScope::User)
}

pub(crate) fn replay_owner_addresses(
    owner: &PerceptionReplayOwnerV1,
    source: &PerceptionEpisodeSourceRef,
) -> Result<Vec<(String, String)>> {
    match owner {
        PerceptionReplayOwnerV1::TranscriptMessage { reference } => {
            let key = ConversationKey::new(
                &reference.memory_space_id,
                &reference.channel_id,
                &reference.conversation_id,
            )?;
            Ok(vec![(
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                TranscriptTurnHeader::storage_key_for(&key, &source.subject_id, &reference.turn_id),
            )])
        }
        PerceptionReplayOwnerV1::LongTermMemory {
            owner_id,
            owner_revision,
        } => {
            let owner_ref =
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id.clone());
            Ok(vec![
                (
                    LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    long_term_version_head_key(
                        &source.memory_space_id,
                        &source.memory_space_id,
                        &owner_ref,
                    )?,
                ),
                (
                    LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    long_term_version_material_key(
                        &source.memory_space_id,
                        &source.memory_space_id,
                        &owner_ref,
                        *owner_revision,
                    )?,
                ),
            ])
        }
    }
}

pub(crate) fn validate_replay_owner_in_snapshot(
    snap: &dyn StorageSnapshot,
    owner: &PerceptionReplayOwnerV1,
    source: &PerceptionEpisodeSourceRef,
    source_kind: PerceptionSourceKind,
    target_relationship_id: Option<&str>,
) -> Result<Vec<Precondition>> {
    match owner {
        PerceptionReplayOwnerV1::TranscriptMessage { reference } => {
            let key = ConversationKey::new(
                &reference.memory_space_id,
                &reference.channel_id,
                &reference.conversation_id,
            )?;
            let owner_key =
                TranscriptTurnHeader::storage_key_for(&key, &source.subject_id, &reference.turn_id);
            let value = snap
                .get_json(CONVERSATION_TRANSCRIPT_TURN_NAMESPACE, &owner_key)?
                .ok_or_else(|| invalid("replay Transcript owner is missing"))?;
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(&value)
                    .map_err(|error| invalid(error.to_string()))?;
            if !header.turn_phase.is_settled()
                || !replay_relationship_allowed(source, target_relationship_id, None)
                || header.mounted_relationship_id != source.relationship_id
                || !reference.is_available_in_header(&header)
            {
                return Err(invalid("replay Transcript message is no longer available"));
            }
            let message_id = reference
                .message_id
                .as_deref()
                .ok_or_else(|| invalid("replay Transcript lacks message id"))?;
            let source_usage = header
                .perception_source_uses
                .iter()
                .find(|usage| usage.source == *source)
                .ok_or_else(|| invalid("replay Transcript lacks exact visual source"))?;
            let summary = header
                .settled_summary
                .as_ref()
                .ok_or_else(|| invalid("replay Transcript lacks settled summary"))?;
            let assistant_affected = summary.message_refs.iter().any(|item| {
                item.settlement.is_some()
                    && item.message_id == message_id
                    && item.item_seq >= source_usage.first_affected_item_seq
            });
            let user_attachment = source_kind == PerceptionSourceKind::HumanUserSharedMedia
                && summary.message_refs.iter().any(|message| {
                    message.settlement.is_none() && message.message_id == message_id
                });
            if !assistant_affected && !user_attachment {
                return Err(invalid("replay message predates visual source effect"));
            }
            Ok(vec![Precondition::JsonExact {
                namespace: CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.into(),
                key: owner_key,
                expected: value,
            }])
        }
        PerceptionReplayOwnerV1::LongTermMemory {
            owner_id,
            owner_revision,
        } => {
            let owner_ref =
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id.clone());
            let head_key = long_term_version_head_key(
                &source.memory_space_id,
                &source.memory_space_id,
                &owner_ref,
            )?;
            let material_key = long_term_version_material_key(
                &source.memory_space_id,
                &source.memory_space_id,
                &owner_ref,
                *owner_revision,
            )?;
            let head_value = snap
                .get_json(LONG_TERM_HEAD_MANIFEST_NAMESPACE, &head_key)?
                .ok_or_else(|| invalid("replay long-term head is missing"))?;
            let material_value = snap
                .get_json(LONG_TERM_VERSION_MATERIAL_NAMESPACE, &material_key)?
                .ok_or_else(|| invalid("replay long-term material is missing"))?;
            let head: LongTermMemoryHeadManifest =
                bm_core::compact_runtime::json::from_value_ref(&head_value)
                    .map_err(|error| invalid(error.to_string()))?;
            let material: LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value_ref(&material_value)
                    .map_err(|error| invalid(error.to_string()))?;
            if !head.validate_contract().accepted
                || !material.validate_contract().accepted
                || head.owner_ref != owner_ref
                || head.current_revision != *owner_revision
                || head.terminal_transition_ref.is_some()
                || material.owner_ref != owner_ref
                || material.owner_revision != *owner_revision
                || !material.governed_content.transcript_sources.is_empty()
                || !material
                    .governed_content
                    .perception_sources
                    .contains(source)
                || !replay_relationship_allowed(
                    source,
                    target_relationship_id,
                    Some(material.governed_content.source_scope),
                )
                || !head.retained_revision_digests.iter().any(|entry| {
                    entry.owner_revision == *owner_revision
                        && entry.content_digest == material.content_digest
                })
            {
                return Err(invalid(
                    "replay long-term owner is not current visual evidence",
                ));
            }
            Ok(vec![
                Precondition::JsonExact {
                    namespace: LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    key: head_key,
                    expected: head_value,
                },
                Precondition::JsonExact {
                    namespace: LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    key: material_key,
                    expected: material_value,
                },
            ])
        }
    }
}

pub(crate) fn replay_owner_available_in_map(
    json: &BTreeMap<(String, String), Value>,
    owner: &PerceptionReplayOwnerV1,
    source: &PerceptionEpisodeSourceRef,
    source_kind: PerceptionSourceKind,
    target_relationship_id: Option<&str>,
) -> Result<bool> {
    let addresses = replay_owner_addresses(owner, source)?;
    match owner {
        PerceptionReplayOwnerV1::TranscriptMessage { reference } => {
            let Some(value) = json.get(&addresses[0]) else {
                return Ok(false);
            };
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
            if !header.turn_phase.is_settled() {
                return Ok(false);
            }
            let Some(message_id) = reference.message_id.as_deref() else {
                return Ok(false);
            };
            let Some(usage) = header
                .perception_source_uses
                .iter()
                .find(|usage| usage.source == *source)
            else {
                return Ok(false);
            };
            let Some(summary) = header.settled_summary.as_ref() else {
                return Ok(false);
            };
            let assistant_affected = summary.message_refs.iter().any(|item| {
                item.settlement.is_some()
                    && item.message_id == message_id
                    && item.item_seq >= usage.first_affected_item_seq
            });
            let user_attachment = source_kind == PerceptionSourceKind::HumanUserSharedMedia
                && summary.message_refs.iter().any(|message| {
                    message.settlement.is_none() && message.message_id == message_id
                });
            Ok(
                replay_relationship_allowed(source, target_relationship_id, None)
                    && header.mounted_relationship_id == source.relationship_id
                    && reference.is_available_in_header(&header)
                    && (assistant_affected || user_attachment),
            )
        }
        PerceptionReplayOwnerV1::LongTermMemory {
            owner_id,
            owner_revision,
        } => {
            let (Some(head_value), Some(material_value)) =
                (json.get(&addresses[0]), json.get(&addresses[1]))
            else {
                return Ok(false);
            };
            let head: LongTermMemoryHeadManifest =
                bm_core::compact_runtime::json::from_value_ref(head_value)
                    .map_err(|error| invalid(error.to_string()))?;
            let material: LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value_ref(material_value)
                    .map_err(|error| invalid(error.to_string()))?;
            let owner_ref =
                GovernedMemoryOwnerRef::new(GovernedMemoryOwnerPlane::LongTerm, owner_id.clone());
            Ok(head.validate_contract().accepted
                && material.validate_contract().accepted
                && head.owner_ref == owner_ref
                && head.current_revision == *owner_revision
                && head.terminal_transition_ref.is_none()
                && material.owner_ref == owner_ref
                && material.owner_revision == *owner_revision
                && material.governed_content.transcript_sources.is_empty()
                && material
                    .governed_content
                    .perception_sources
                    .contains(source)
                && replay_relationship_allowed(
                    source,
                    target_relationship_id,
                    Some(material.governed_content.source_scope),
                )
                && head.retained_revision_digests.iter().any(|entry| {
                    entry.owner_revision == *owner_revision
                        && entry.content_digest == material.content_digest
                }))
        }
    }
}

pub(crate) fn validate_replayed_source_in_map(
    json: &BTreeMap<(String, String), Value>,
    source: &PerceptionEpisodeSourceRef,
    owner: &PerceptionReplayOwnerV1,
    target_relationship_id: Option<&str>,
) -> Result<()> {
    let episode_key = perception_episode_storage_key(
        &source.memory_space_id,
        &source.subject_id,
        &source.source,
        &source.episode_id,
    )?;
    if json.contains_key(&(
        PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
        episode_key.clone(),
    )) {
        return Err(invalid("replayed episode is withdrawn"));
    }
    let episode_value = json
        .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), episode_key.clone()))
        .ok_or_else(|| invalid("replayed episode is missing"))?;
    let episode: PerceptionEpisodeEvidenceV1 =
        bm_core::compact_runtime::json::from_value_ref(episode_value)
            .map_err(|error| invalid(error.to_string()))?;
    episode.validate_contract()?;
    if episode.source_ref()? != *source {
        return Err(invalid("replayed episode source digest differs"));
    }
    let identity_key = perception_source_fence_key(
        &source.memory_space_id,
        &source.subject_id,
        source.relationship_id.as_deref(),
        &source.source,
    )?;
    let historical_value = json
        .get(&(
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            episode_key,
        ))
        .ok_or_else(|| invalid("replayed episode lacks historical authorization"))?;
    let historical: PerceptionHistoricalAuthorizationV1 =
        bm_core::compact_runtime::json::from_value_ref(historical_value)
            .map_err(|error| invalid(error.to_string()))?;
    historical.validate_episode(&episode)?;
    if json.contains_key(&(
        PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
        identity_key,
    )) || !replay_owner_available_in_map(
        json,
        owner,
        source,
        episode.source_kind,
        target_relationship_id,
    )? {
        return Err(invalid(
            "replayed source or upstream owner is no longer available",
        ));
    }
    Ok(())
}

pub(crate) fn validate_transcript_external_visual_inventory(
    json: &BTreeMap<(String, String), Value>,
    header: &TranscriptTurnHeader,
) -> Result<()> {
    let mut actual_host = BTreeSet::new();
    let mut actual_replay = BTreeSet::new();
    for usage in &header.perception_source_uses {
        match &usage.delivery {
            PerceptionReplyEvidenceV1::HostAttested { receipt_digest } => {
                actual_host.insert((usage.source.clone(), receipt_digest.clone()));
            }
            PerceptionReplyEvidenceV1::ReplayedOwner { owner } => {
                actual_replay.insert((usage.source.clone(), owner.clone()));
            }
            PerceptionReplyEvidenceV1::BeetleObservation { .. } => {}
        }
    }
    let Some(manifest) = &header.external_content_manifest else {
        return Ok(());
    };
    manifest.validate_against_header(header)?;
    let mut declared_host = BTreeSet::new();
    let mut declared_replay = BTreeSet::new();
    for usage in &manifest.uses {
        match usage {
            TranscriptExternalContentUseV1::Visual {
                source,
                input_id,
                packet_id,
                request_sha256,
                receipt_digest,
                ..
            } => {
                let key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if json.contains_key(&(PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(), key.clone()))
                {
                    return Err(invalid("external visual source was withdrawn"));
                }
                let value = json
                    .get(&(PERCEPTION_EPISODE_NAMESPACE.into(), key))
                    .ok_or_else(|| invalid("external visual source episode is absent"))?;
                let episode: PerceptionEpisodeEvidenceV1 =
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| invalid(error.to_string()))?;
                episode.validate_contract()?;
                let delivery = episode
                    .delivery
                    .as_ref()
                    .ok_or_else(|| invalid("external visual source lacks host delivery"))?;
                if episode.source_ref()? != *source
                    || delivery.input_id != *input_id
                    || delivery.packet_id != *packet_id
                    || delivery.final_request_sha256 != *request_sha256
                    || delivery.receipt_sha256 != *receipt_digest
                    || delivery.turn_id != header.turn_id
                {
                    return Err(invalid(
                        "external visual inventory differs from exact delivery",
                    ));
                }
                if !declared_host.insert((source.clone(), receipt_digest.clone())) {
                    return Err(invalid("external visual delivery is declared twice"));
                }
            }
            TranscriptExternalContentUseV1::ReplayedVisual { source, owner, .. } => {
                validate_replayed_source_in_map(
                    json,
                    source,
                    owner,
                    header.mounted_relationship_id.as_deref(),
                )?;
                if !declared_replay.insert((source.clone(), owner.clone())) {
                    return Err(invalid("external visual replay is declared twice"));
                }
            }
            TranscriptExternalContentUseV1::Other { .. } => {}
        }
    }
    if declared_host != actual_host || declared_replay != actual_replay {
        return Err(invalid(
            "external visual inventory omits or invents a source use",
        ));
    }
    Ok(())
}
