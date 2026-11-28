#![allow(dead_code)]
use std::collections::BTreeMap;

use bm_core::memory::{PerceptionEpisodeSourceRef, PerceptionSourceKey, TranscriptTurnRecord};
use bm_core::{Error, Result};

use crate::store_internal::transaction::BackendTransactionState;
use crate::{
    StoreBlobPrecondition, StoreJsonPrecondition, StoreMutation, StoreMutationBatch, StorePlatform,
    StoreScopedProjectionScope, StoreSnapshotJsonDoc,
};

pub(crate) const PERCEPTION_EPISODE_NAMESPACE: &str = "perception_episodes";
pub(crate) const PERCEPTION_MEDIA_NAMESPACE: &str = "perception_media_evidence";
pub(crate) const PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE: &str = "perception_episode_tombstones";
pub(crate) const PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE: &str = "perception_source_dependents";
pub(crate) const PERCEPTION_TURN_TAINT_NAMESPACE: &str = "perception_turn_taints";
pub(crate) const PERCEPTION_SOURCE_FENCE_NAMESPACE: &str = "perception_source_fences";
pub(crate) const PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE: &str =
    "perception_source_authorizations";
pub(crate) const PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE: &str =
    "perception_historical_authorizations";
pub(crate) const PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE: &str =
    "perception_source_retention_bans";
pub(crate) const PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE: &str =
    "perception_source_episode_counts";

#[derive(Clone, Debug)]
pub(crate) struct PerceptionMediaOwnerRefV1 {
    pub(crate) key: String,
    pub(crate) sha256: String,
    pub(crate) mime: String,
    pub(crate) byte_len: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct PerceptionDeliveryEvidenceV1 {
    pub(crate) receipt_sha256: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PerceptionEpisodeEvidenceStub {
    pub(crate) delivery: Option<PerceptionDeliveryEvidenceV1>,
}

impl PerceptionEpisodeEvidenceStub {
    pub(crate) fn source_ref(&self) -> Result<PerceptionEpisodeSourceRef> {
        Err(unsupported())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PerceptionTurnEpisodeIntakeV1 {
    pub(crate) episode: PerceptionEpisodeEvidenceStub,
}

#[derive(Clone, Debug)]
pub(crate) struct PerceptionTurnTaintV1;

fn unsupported() -> Error {
    Error::config_code("perception_store", "unsupported_plane_on_esp")
}

pub(crate) fn is_perception_namespace(ns: &str) -> bool {
    matches!(
        ns,
        PERCEPTION_EPISODE_NAMESPACE
            | PERCEPTION_MEDIA_NAMESPACE
            | PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE
            | PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE
            | PERCEPTION_TURN_TAINT_NAMESPACE
            | PERCEPTION_SOURCE_FENCE_NAMESPACE
            | PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE
            | PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE
            | PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE
            | PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE
    )
}

pub(crate) fn decode_episode_source_identity(
    _value: &serde_json::Value,
) -> Result<(PerceptionEpisodeSourceRef, String, String)> {
    Err(unsupported())
}

pub(crate) fn perception_episode_storage_key(
    _memory_space_id: &str,
    _subject_id: &str,
    _source: &PerceptionSourceKey,
    _episode_id: &str,
) -> Result<String> {
    Err(unsupported())
}

pub(crate) fn perception_transaction_dependency_addresses(
    namespace: &str,
    _value: &serde_json::Value,
) -> Result<Vec<(String, String)>> {
    if is_perception_namespace(namespace) {
        return Err(unsupported());
    }
    Ok(Vec::new())
}

pub(crate) fn scoped_visual_media_owners(
    _scope: &StoreScopedProjectionScope,
    docs: &[StoreSnapshotJsonDoc],
) -> Result<BTreeMap<String, PerceptionMediaOwnerRefV1>> {
    if docs.iter().any(|d| is_perception_namespace(&d.namespace)) {
        return Err(unsupported());
    }
    Ok(BTreeMap::new())
}

pub(crate) fn project_perception_semantic_archive_doc(
    namespace: &str,
    _key: &str,
    _value: &serde_json::Value,
) -> Result<Option<serde_json::Value>> {
    if is_perception_namespace(namespace) {
        return Err(unsupported());
    }
    Ok(None)
}

pub(crate) fn rebuild_perception_archive_roots(snapshot: &mut crate::StoreSnapshot) -> Result<()> {
    if snapshot
        .json_docs
        .iter()
        .any(|d| is_perception_namespace(&d.namespace))
    {
        return Err(unsupported());
    }
    Ok(())
}

pub(crate) fn append_perception_soul_source_closure(
    _platform: &StorePlatform,
    _mutations: &mut Vec<StoreMutation>,
    _preconditions: &mut Vec<StoreJsonPrecondition>,
) -> Result<()> {
    Ok(())
}

pub(crate) fn plan_perception_episode_intake(
    _platform: &StorePlatform,
    record: &TranscriptTurnRecord,
    episodes: &[PerceptionTurnEpisodeIntakeV1],
) -> Result<(
    Vec<StoreMutation>,
    Vec<StoreJsonPrecondition>,
    Vec<StoreBlobPrecondition>,
)> {
    if !episodes.is_empty() || !record.perception_source_uses.is_empty() {
        return Err(unsupported());
    }
    Ok((Vec::new(), Vec::new(), Vec::new()))
}

pub(crate) fn validate_perception_transaction_post_image(
    batch: &StoreMutationBatch,
    _before: &BackendTransactionState,
    _after: &BackendTransactionState,
) -> Result<()> {
    if batch.mutations.iter().any(|m| match m {
        StoreMutation::PutJson { namespace, .. }
        | StoreMutation::DeleteJson { namespace, .. }
        | StoreMutation::PutBlob { namespace, .. }
        | StoreMutation::DeleteBlob { namespace, .. } => is_perception_namespace(namespace),
        _ => false,
    }) {
        return Err(unsupported());
    }
    Ok(())
}

pub(crate) fn validate_perception_store_image(state: &BackendTransactionState) -> Result<()> {
    if state.json.keys().any(|(ns, _)| is_perception_namespace(ns))
        || state
            .blobs
            .keys()
            .any(|(ns, _)| is_perception_namespace(ns))
    {
        return Err(unsupported());
    }
    Ok(())
}

impl StorePlatform {
    pub(crate) fn plan_perception_transcript_withdrawal(
        &self,
        changed_records: &[(TranscriptTurnRecord, TranscriptTurnRecord)],
        _material_mutations: &[StoreMutation],
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
        if changed_records
            .iter()
            .any(|(b, _)| !b.perception_source_uses.is_empty())
        {
            return Err(unsupported());
        }
        Ok((Vec::new(), Vec::new()))
    }

    pub(crate) fn assert_perception_episode_replay_allowed_observation(
        &self,
        _source: &PerceptionEpisodeSourceRef,
    ) -> Result<Option<bm_core::memory::VisualObservation>> {
        Err(unsupported())
    }

    pub(crate) fn has_perception_taint_in_session(
        &self,
        _memory_space_id: &str,
        _subject_id: &str,
        _session_id: &str,
    ) -> Result<bool> {
        Ok(false)
    }

    pub(crate) fn has_other_perception_taint_in_session(
        &self,
        _memory_space_id: &str,
        _subject_id: &str,
        _session_id: &str,
        _turn_id: &str,
    ) -> Result<bool> {
        Ok(false)
    }

    pub(crate) fn plan_perception_long_term_root_edges(
        &self,
        _mutations: &[StoreMutation],
    ) -> Result<(Vec<StoreMutation>, Vec<StoreJsonPrecondition>)> {
        Ok((Vec::new(), Vec::new()))
    }

    pub(crate) fn load_durable_perception_observation_for_long_term(
        &self,
        _source: &PerceptionEpisodeSourceRef,
        _memory_space_id: &str,
        _mounted_subject_id: &str,
        _mounted_relationship_id: Option<&str>,
        _preconditions: &mut Vec<StoreJsonPrecondition>,
    ) -> Result<(
        bm_core::memory::VisualObservation,
        bm_core::memory::PerceptionSourceKind,
    )> {
        Err(unsupported())
    }
}
