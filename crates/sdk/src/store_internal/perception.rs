//! Typed, source-owned durable perception evidence. Media bytes remain in a
//! separate blob owner and are never serialized into this JSON document.

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactBTreeExt;

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use bm_core::memory::{
    ConversationKey, PerceptionEpisodeSourceRef, PerceptionModality, PerceptionReplayOwnerV1,
    PerceptionReplyEvidenceV1, PerceptionRetentionCeiling, PerceptionScope,
    PerceptionSourceDependentEdgeV1, PerceptionSourceDependentKindV1,
    PerceptionSourceDependentsRootV1, PerceptionSourceKey, PerceptionSourceKind,
    PerceptionSourceRef, PerceptionTime, TranscriptExternalContentUseV1, TranscriptTurnRecord,
    VisualObservation,
};

use bm_core::{Error, Result};

use serde::{Deserialize, Serialize};

use sha2::{Digest, Sha256};

use std::collections::{BTreeMap, BTreeSet};

use crate::store_internal::transaction::BackendTransactionState;

use crate::{
    MemoryStoreEventKind, StoreBlobPrecondition, StoreEventScope, StoreJsonPrecondition,
    StoreMutation, StoreMutationBatch, StoreMutationBatchReport, StorePlatform,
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

pub(crate) const PERCEPTION_EPISODE_SCHEMA_VERSION: u32 = 1;

const MAX_EPISODE_ID_LEN: usize = 160;

const MAX_OBSERVATION_CHARS: usize = 4096;

const MAX_DURABLE_MEDIA_BYTES: usize = 8 * 1024 * 1024;

/// Exact Store effects for withdrawing one episode. Callers may compose these
/// with Transcript, long-term and Soul withdrawal before a single commit.
pub(crate) struct PerceptionEpisodeDeletionPlan {
    pub(crate) dependents: PerceptionSourceDependentsRootV1,
    pub(crate) mutations: Vec<StoreMutation>,
    pub(crate) preconditions: Vec<StoreJsonPrecondition>,
    pub(crate) blob_preconditions: Vec<StoreBlobPrecondition>,
}

/// Durable, monotone privacy boundary for one mounted sensory source identity.
/// The identity key excludes generation; a reopened Runtime must advance beyond
/// the last withdrawn generation/epoch pair before it can admit new input.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionSourceFenceV1 {
    pub(crate) subject_incarnation: u64,
    pub(crate) schema_version: u32,
    pub(crate) memory_space_id: String,
    pub(crate) subject_id: String,
    pub(crate) relationship_id: Option<String>,
    pub(crate) host_id: String,
    pub(crate) device_id: Option<String>,
    pub(crate) source_id: String,
    pub(crate) revoked_source_generation: u64,
    pub(crate) revoked_epoch: u64,
    /// Permission withdrawal blocks new capture and in-flight delivery for
    /// this generation. Lawfully retained episodes remain readable until
    /// their own source is explicitly deleted or banned.
    pub(crate) permission_revoked_through: Option<PerceptionGenerationEpochV1>,
    pub(crate) updated_at_unix_secs: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionGenerationEpochV1 {
    pub(crate) source_generation: u64,
    pub(crate) revoke_epoch: u64,
}

impl PerceptionSourceFenceV1 {
    fn from_scope(
        scope: &PerceptionScope,
        source: &PerceptionSourceKey,
        revoke_epoch: u64,
        now_secs: u64,
    ) -> Result<Self> {
        let fence = Self {
            subject_incarnation: source.subject_incarnation,
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: scope.memory_space_id.clone(),
            subject_id: scope.subject_id.clone(),
            relationship_id: scope.relationship_id.clone(),
            host_id: source.host_id.clone(),
            device_id: source.device_id.clone(),
            source_id: source.source_id.clone(),
            revoked_source_generation: source.source_generation,
            revoked_epoch: revoke_epoch,
            permission_revoked_through: Some(PerceptionGenerationEpochV1 {
                source_generation: source.source_generation,
                revoke_epoch,
            }),
            updated_at_unix_secs: now_secs,
        };
        fence.validate_contract()?;
        Ok(fence)
    }

    fn from_episode_source(source: &PerceptionEpisodeSourceRef, now_secs: u64) -> Result<Self> {
        let fence = Self {
            subject_incarnation: source.source.subject_incarnation,
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: source.memory_space_id.clone(),
            subject_id: source.subject_id.clone(),
            relationship_id: source.relationship_id.clone(),
            host_id: source.source.host_id.clone(),
            device_id: source.source.device_id.clone(),
            source_id: source.source.source_id.clone(),
            revoked_source_generation: source.source.source_generation,
            revoked_epoch: source.revoke_epoch,
            permission_revoked_through: None,
            updated_at_unix_secs: now_secs,
        };
        fence.validate_contract()?;
        Ok(fence)
    }
    pub(crate) fn key(&self) -> Result<String> {
        perception_source_fence_key(
            &self.memory_space_id,
            &self.subject_id,
            self.relationship_id.as_deref(),
            &PerceptionSourceKey {
                subject_incarnation: self.subject_incarnation,
                host_id: self.host_id.clone(),
                device_id: self.device_id.clone(),
                source_id: self.source_id.clone(),
                source_generation: self.revoked_source_generation,
            },
        )
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
            || self.updated_at_unix_secs == 0
            || self.memory_space_id.trim().is_empty()
            || self.subject_id.trim().is_empty()
            || self
                .relationship_id
                .as_ref()
                .is_some_and(|id| id.trim().is_empty())
            || self
                .permission_tuple()
                .is_some_and(|tuple| tuple > self.revoked_tuple())
        {
            return Err(invalid(
                "perception source fence scope or version is invalid",
            ));
        }
        self.key()?;
        Ok(())
    }

    fn revoked_tuple(&self) -> (u64, u64) {
        (self.revoked_source_generation, self.revoked_epoch)
    }

    fn permission_tuple(&self) -> Option<(u64, u64)> {
        self.permission_revoked_through
            .map(|value| (value.source_generation, value.revoke_epoch))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionSourceAuthorizationV1 {
    pub(crate) schema_version: u32,
    pub(crate) memory_space_id: String,
    pub(crate) subject_id: String,
    pub(crate) relationship_id: Option<String>,
    pub(crate) source: PerceptionSourceKey,
    pub(crate) source_kind: PerceptionSourceKind,
    pub(crate) revoke_epoch: u64,
    pub(crate) authorization_generation: u64,
    pub(crate) retention_ceiling: PerceptionRetentionCeiling,
    pub(crate) user_consent_attested: bool,
    pub(crate) policy_manifest_revision: u64,
    pub(crate) policy_manifest_digest: Option<String>,
    pub(crate) updated_at_unix_secs: u64,
}

impl PerceptionSourceAuthorizationV1 {
    pub(crate) fn key(&self) -> Result<String> {
        perception_source_fence_key(
            &self.memory_space_id,
            &self.subject_id,
            self.relationship_id.as_deref(),
            &self.source,
        )
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
            || self.authorization_generation == 0
            || self.updated_at_unix_secs == 0
            || self.memory_space_id.trim().is_empty()
            || self.subject_id.trim().is_empty()
            || self
                .relationship_id
                .as_ref()
                .is_some_and(|id| id.trim().is_empty())
            || (self.policy_manifest_revision == 0) != self.policy_manifest_digest.is_none()
        {
            return Err(invalid("perception source authorization is invalid"));
        }
        if let Some(digest) = &self.policy_manifest_digest {
            require_sha256(digest, "policy_manifest_digest")?;
        }
        self.key()?;
        Ok(())
    }

    fn tuple(&self) -> (u64, u64) {
        (self.source.source_generation, self.revoke_epoch)
    }
}

/// Historical authority for one already admitted episode. This owner is never
/// a credential for capture, new episode intake, or a higher retention ceiling.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionHistoricalAuthorizationV1 {
    pub(crate) schema_version: u32,
    pub(crate) source: PerceptionEpisodeSourceRef,
    pub(crate) source_kind: PerceptionSourceKind,
    pub(crate) authorization_generation: u64,
    pub(crate) retention_ceiling: PerceptionRetentionCeiling,
    pub(crate) user_consent_attested: bool,
    pub(crate) policy_manifest_revision: u64,
    pub(crate) policy_manifest_digest: Option<String>,
    pub(crate) authorized_at_unix_secs: u64,
}

impl PerceptionHistoricalAuthorizationV1 {
    pub(crate) fn key(&self) -> Result<String> {
        perception_episode_storage_key(
            &self.source.memory_space_id,
            &self.source.subject_id,
            &self.source.source,
            &self.source.episode_id,
        )
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        self.source.validate_contract()?;
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
            || self.authorization_generation == 0
            || !self.retention_ceiling.permits_durable_semantic()
            || !self.user_consent_attested
            || self.authorized_at_unix_secs == 0
            || (self.policy_manifest_revision == 0) != self.policy_manifest_digest.is_none()
        {
            return Err(invalid("historical visual authorization is invalid"));
        }
        if let Some(digest) = &self.policy_manifest_digest {
            require_sha256(digest, "historical policy_manifest_digest")?;
        }
        self.key()?;
        Ok(())
    }

    pub(crate) fn validate_episode(&self, episode: &PerceptionEpisodeEvidenceV1) -> Result<()> {
        self.validate_contract()?;
        episode.validate_contract()?;
        if self.source != episode.source_ref()?
            || self.source_kind != episode.source_kind
            || self.authorization_generation != episode.authorization_generation
            || episode.retention_ceiling > self.retention_ceiling
        {
            return Err(invalid("historical authorization differs from episode"));
        }
        Ok(())
    }
}

pub(crate) fn project_perception_historical_authorization(
    episode: &PerceptionEpisodeEvidenceV1,
    active: &PerceptionSourceAuthorizationV1,
) -> Result<PerceptionHistoricalAuthorizationV1> {
    episode.validate_contract()?;
    active.validate_contract()?;
    if active.memory_space_id != episode.memory_space_id
        || active.subject_id != episode.subject_id
        || active.relationship_id != episode.relationship_id
        || active.source != episode.source
        || active.source_kind != episode.source_kind
        || active.revoke_epoch != episode.revoke_epoch
        || active.authorization_generation != episode.authorization_generation
        || episode.retention_ceiling > active.retention_ceiling
        || !active.user_consent_attested
    {
        return Err(invalid(
            "active authorization cannot attest historical episode",
        ));
    }
    let historical = PerceptionHistoricalAuthorizationV1 {
        schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
        source: episode.source_ref()?,
        source_kind: active.source_kind,
        authorization_generation: active.authorization_generation,
        retention_ceiling: active.retention_ceiling,
        user_consent_attested: active.user_consent_attested,
        policy_manifest_revision: active.policy_manifest_revision,
        policy_manifest_digest: active.policy_manifest_digest.clone(),
        authorized_at_unix_secs: active.updated_at_unix_secs,
    };
    historical.validate_episode(episode)?;
    Ok(historical)
}

fn historical_authorization_for_new_episode(
    platform: &StorePlatform,
    episode: &PerceptionEpisodeEvidenceV1,
) -> Result<PerceptionHistoricalAuthorizationV1> {
    let identity = perception_source_fence_key(
        &episode.memory_space_id,
        &episode.subject_id,
        episode.relationship_id.as_deref(),
        &episode.source,
    )?;
    let value = platform
        .read_json_docs_by_keys(PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE, &[identity])?
        .into_iter()
        .next()
        .ok_or_else(|| invalid("new episode lacks current source authorization"))?
        .value;
    let active: PerceptionSourceAuthorizationV1 = bm_core::compact_runtime::json::from_value(value)
        .map_err(|error| invalid(error.to_string()))?;
    project_perception_historical_authorization(episode, &active)
}

/// A default archive carries visual semantics and provenance, never media bytes
/// or a live capture credential. Unrelated namespaces are handled elsewhere.
pub(crate) fn project_perception_semantic_archive_doc(
    namespace: &str,
    key: &str,
    value: &serde_json::Value,
) -> Result<Option<serde_json::Value>> {
    let projected = match namespace {
        PERCEPTION_EPISODE_NAMESPACE => {
            let mut episode: PerceptionEpisodeEvidenceV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            episode.validate_contract()?;
            if episode.key()? != key {
                return Err(invalid("archive episode key mismatch"));
            }
            episode.media = None;
            bm_core::compact_runtime::json::to_value(episode)
                .map_err(|error| invalid(error.to_string()))?
        }
        PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE => {
            let root: PerceptionSourceDependentsRootV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            root.validate_contract()?;
            if perception_episode_storage_key(
                &root.source.memory_space_id,
                &root.source.subject_id,
                &root.source.source,
                &root.source.episode_id,
            )? != key
            {
                return Err(invalid("archive source root key mismatch"));
            }
            let edges = root
                .edges
                .into_iter()
                .filter(|edge| edge.kind != PerceptionSourceDependentKindV1::MediaEvidence)
                .collect();
            let projected = PerceptionSourceDependentsRootV1::new(root.source, edges)?;
            bm_core::compact_runtime::json::to_value(projected)
                .map_err(|error| invalid(error.to_string()))?
        }
        PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE => {
            let historical: PerceptionHistoricalAuthorizationV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            historical.validate_contract()?;
            if historical.key()? != key {
                return Err(invalid("archive historical authorization key mismatch"));
            }
            value.clone()
        }
        PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE => {
            let count: PerceptionSourceEpisodeCountV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            count.validate_contract()?;
            if count.key()? != key {
                return Err(invalid("archive source count key mismatch"));
            }
            value.clone()
        }
        PERCEPTION_TURN_TAINT_NAMESPACE => {
            let taint: PerceptionTurnTaintV1 =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            taint.validate_contract()?;
            if taint.key()? != key {
                return Err(invalid("archive turn taint key mismatch"));
            }
            value.clone()
        }
        _ => return Ok(None),
    };
    Ok(Some(projected))
}

/// Procedural/private archive redaction may change Transcript or long-term
/// JSON digests. Rebuild only the visual reverse edges against the final
/// disclosed owners, then let the full image gate verify the entire graph.
pub(crate) fn rebuild_perception_archive_roots(snapshot: &mut crate::StoreSnapshot) -> Result<()> {
    let mut documents = BTreeMap::new();
    for document in &snapshot.json_docs {
        if documents
            .insert(
                (document.namespace.clone(), document.key.clone()),
                document.value.clone(),
            )
            .is_some()
        {
            return Err(invalid("archive contains duplicate JSON owner"));
        }
    }
    let mut episodes = BTreeMap::<String, PerceptionEpisodeEvidenceV1>::new();
    let carries_soul_owner = documents.keys().any(|(namespace, _)| {
        crate::store_internal::schema::is_subject_soul_protected_json_namespace(namespace)
    });
    for ((namespace, key), value) in &documents {
        if namespace != PERCEPTION_EPISODE_NAMESPACE {
            continue;
        }
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        if episode.key()? != *key {
            return Err(invalid("archive episode key mismatch"));
        }
        episodes.insert(key.clone(), episode);
    }
    for ((namespace, _), value) in &documents {
        if namespace
            == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
        {
            let header: bm_core::memory::TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            if header.turn_phase.is_open() {
                continue;
            }
            for usage in &header.perception_source_uses {
                let source = &usage.source;
                let key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episodes
                    .get(&key)
                    .is_none_or(|episode| episode.source_ref().ok().as_ref() != Some(source))
                {
                    return Err(invalid(
                        "archive Transcript retains a missing visual source",
                    ));
                }
            }
        } else if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
            let material: bm_core::memory::LongTermMemoryVersionMaterial =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            for source in &material.governed_content.perception_sources {
                let key = perception_episode_storage_key(
                    &source.memory_space_id,
                    &source.subject_id,
                    &source.source,
                    &source.episode_id,
                )?;
                if episodes
                    .get(&key)
                    .is_none_or(|episode| episode.source_ref().ok().as_ref() != Some(source))
                {
                    return Err(invalid(
                        "archive long-term owner retains a missing visual source",
                    ));
                }
            }
        }
    }
    let mut rebuilt = BTreeMap::new();
    for (key, episode) in &episodes {
        let source = episode.source_ref()?;
        let root_value = documents
            .get(&(PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), key.clone()))
            .ok_or_else(|| invalid("archive episode lacks source root"))?;
        let old: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(root_value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        old.validate_contract()?;
        if old.source != source
            || old.edges.iter().any(|edge| {
                match edge.kind {
                    PerceptionSourceDependentKindV1::MediaEvidence
                    | PerceptionSourceDependentKindV1::TranscriptTurn
                    | PerceptionSourceDependentKindV1::LongTermOwnerRevision => false,
                    // Ordinary memory-space archives exclude Soul material.
                    // Its reverse edges must not claim an owner absent here.
                    PerceptionSourceDependentKindV1::SoulRoot
                    | PerceptionSourceDependentKindV1::SoulRevision => carries_soul_owner,
                    _ => true,
                }
            })
        {
            return Err(invalid(
                "archive source root has unsupported or mismatched lineage",
            ));
        }
        let mut edges = Vec::new();
        if let Some(media) = &episode.media {
            edges.push(PerceptionSourceDependentEdgeV1 {
                kind: PerceptionSourceDependentKindV1::MediaEvidence,
                memory_space_id: source.memory_space_id.clone(),
                subject_id: source.subject_id.clone(),
                relationship_id: source.relationship_id.clone(),
                owner_key: media.key.clone(),
                owner_revision: None,
                content_digest: media.sha256.clone(),
            });
        }
        for ((namespace, owner_key), value) in &documents {
            if namespace
                == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            {
                let header: bm_core::memory::TranscriptTurnHeader =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                if header.turn_phase.is_open() {
                    continue;
                }
                if header
                    .perception_source_uses
                    .iter()
                    .any(|usage| usage.source == source)
                {
                    let content_digest =
                        bm_core::memory::CanonicalTurnCommitmentV1::from_turn_header(&header)?
                            .perception_dependent_digest(header.lifecycle_state)?;
                    edges.push(PerceptionSourceDependentEdgeV1 {
                        kind: PerceptionSourceDependentKindV1::TranscriptTurn,
                        memory_space_id: source.memory_space_id.clone(),
                        subject_id: source.subject_id.clone(),
                        relationship_id: source.relationship_id.clone(),
                        owner_key: owner_key.clone(),
                        owner_revision: Some(header.turn_seq),
                        content_digest,
                    });
                }
            } else if namespace == crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE {
                let material: bm_core::memory::LongTermMemoryVersionMaterial =
                    bm_core::compact_runtime::json::from_value(value.clone())
                        .map_err(|error| invalid(error.to_string()))?;
                if material
                    .governed_content
                    .perception_sources
                    .contains(&source)
                {
                    edges.push(PerceptionSourceDependentEdgeV1 {
                        kind: PerceptionSourceDependentKindV1::LongTermOwnerRevision,
                        memory_space_id: source.memory_space_id.clone(),
                        subject_id: source.subject_id.clone(),
                        relationship_id: source.relationship_id.clone(),
                        owner_key: owner_key.clone(),
                        owner_revision: Some(material.owner_revision),
                        content_digest: format!("sha256:{}", material.content_digest),
                    });
                }
            }
        }
        let root = PerceptionSourceDependentsRootV1::new(source, edges)?;
        rebuilt.insert(
            key.clone(),
            bm_core::compact_runtime::json::to_value(root)
                .map_err(|error| invalid(error.to_string()))?,
        );
    }
    for document in &mut snapshot.json_docs {
        if document.namespace == PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE {
            document.value = rebuilt
                .remove(&document.key)
                .ok_or_else(|| invalid("archive has orphan visual source root"))?;
        }
    }
    if !rebuilt.is_empty() {
        return Err(invalid(
            "archive failed to rebuild every visual source root",
        ));
    }
    Ok(())
}

/// A source-identity retention ceiling survives camera generation changes.
/// Explicit unban is a separate governed operation; registration cannot override it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionSourceRetentionBanV1 {
    pub(crate) subject_incarnation: u64,
    pub(crate) schema_version: u32,
    pub(crate) memory_space_id: String,
    pub(crate) subject_id: String,
    pub(crate) relationship_id: Option<String>,
    pub(crate) host_id: String,
    pub(crate) device_id: Option<String>,
    pub(crate) source_id: String,
    pub(crate) policy_revision: u64,
    pub(crate) retention_ceiling: PerceptionRetentionCeiling,
    pub(crate) updated_at_unix_secs: u64,
}

impl PerceptionSourceRetentionBanV1 {
    pub(crate) fn key(&self) -> Result<String> {
        perception_source_fence_key(
            &self.memory_space_id,
            &self.subject_id,
            self.relationship_id.as_deref(),
            &PerceptionSourceKey {
                subject_incarnation: self.subject_incarnation,
                host_id: self.host_id.clone(),
                device_id: self.device_id.clone(),
                source_id: self.source_id.clone(),
                source_generation: 1,
            },
        )
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
            || self.policy_revision == 0
            || self.updated_at_unix_secs == 0
            || self.retention_ceiling.permits_durable_semantic()
            || self.memory_space_id.trim().is_empty()
            || self.subject_id.trim().is_empty()
            || self
                .relationship_id
                .as_ref()
                .is_some_and(|id| id.trim().is_empty())
        {
            return Err(invalid("perception source retention ban is invalid"));
        }
        self.key()?;
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionSourceEpisodeCountV1 {
    pub(crate) subject_incarnation: u64,
    pub(crate) schema_version: u32,
    pub(crate) memory_space_id: String,
    pub(crate) subject_id: String,
    pub(crate) relationship_id: Option<String>,
    pub(crate) host_id: String,
    pub(crate) device_id: Option<String>,
    pub(crate) source_id: String,
    pub(crate) revision: u64,
    pub(crate) active_count: u64,
}

impl PerceptionSourceEpisodeCountV1 {
    pub(crate) fn key(&self) -> Result<String> {
        perception_source_fence_key(
            &self.memory_space_id,
            &self.subject_id,
            self.relationship_id.as_deref(),
            &PerceptionSourceKey {
                subject_incarnation: self.subject_incarnation,
                host_id: self.host_id.clone(),
                device_id: self.device_id.clone(),
                source_id: self.source_id.clone(),
                source_generation: 1,
            },
        )
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
            || self.revision == 0
            || self.memory_space_id.trim().is_empty()
            || self.subject_id.trim().is_empty()
        {
            return Err(invalid("perception episode count owner is invalid"));
        }
        self.key()?;
        Ok(())
    }

    fn from_episode(episode: &PerceptionEpisodeEvidenceV1, revision: u64, count: u64) -> Self {
        Self {
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: episode.memory_space_id.clone(),
            subject_id: episode.subject_id.clone(),
            relationship_id: episode.relationship_id.clone(),
            host_id: episode.source.host_id.clone(),
            device_id: episode.source.device_id.clone(),
            source_id: episode.source.source_id.clone(),
            revision,
            active_count: count,
            subject_incarnation: episode.source.subject_incarnation,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionMediaOwnerRefV1 {
    pub(crate) key: String,
    pub(crate) sha256: String,
    pub(crate) mime: String,
    pub(crate) byte_len: usize,
}

/// The SDK creates this only after checking the host's exact final request
/// bytes against its sealed packet. This is a host attestation, not a claim
/// about Provider-internal image transforms or model attention.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionDeliveryEvidenceV1 {
    pub(crate) input_id: String,
    pub(crate) packet_id: String,
    pub(crate) turn_id: String,
    pub(crate) final_request_sha256: String,
    pub(crate) sent_media_sha256: String,
    pub(crate) receipt_sha256: String,
}

impl PerceptionDeliveryEvidenceV1 {
    pub(crate) fn validate_contract(&self) -> Result<()> {
        for (name, value) in [
            ("input_id", self.input_id.as_str()),
            ("packet_id", self.packet_id.as_str()),
            ("turn_id", self.turn_id.as_str()),
        ] {
            require_nonempty(value, name)?;
        }
        for (name, digest) in [
            ("final_request_sha256", &self.final_request_sha256),
            ("sent_media_sha256", &self.sent_media_sha256),
            ("receipt_sha256", &self.receipt_sha256),
        ] {
            require_sha256(digest, name)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionEpisodeEvidenceV1 {
    pub(crate) schema_version: u32,
    pub(crate) memory_space_id: String,
    pub(crate) subject_id: String,
    pub(crate) relationship_id: Option<String>,
    pub(crate) source: PerceptionSourceKey,
    pub(crate) revoke_epoch: u64,
    pub(crate) authorization_generation: u64,
    pub(crate) episode_id: String,
    pub(crate) input_id: String,
    pub(crate) modality: PerceptionModality,
    pub(crate) source_kind: PerceptionSourceKind,
    pub(crate) origin_ref: PerceptionSourceRef,
    pub(crate) time: PerceptionTime,
    pub(crate) retention_ceiling: PerceptionRetentionCeiling,
    pub(crate) audio_free_video_sha256: Option<String>,
    pub(crate) observation: Option<VisualObservation>,
    pub(crate) delivery: Option<PerceptionDeliveryEvidenceV1>,
    pub(crate) media: Option<PerceptionMediaOwnerRefV1>,
}

#[derive(Clone, Debug)]
pub(crate) struct PerceptionTurnEpisodeIntakeV1 {
    pub(crate) episode: PerceptionEpisodeEvidenceV1,
    pub(crate) media_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionEpisodeTombstoneV1 {
    pub(crate) schema_version: u32,
    pub(crate) memory_space_id: String,
    pub(crate) subject_id: String,
    pub(crate) source: PerceptionSourceKey,
    pub(crate) revoke_epoch: u64,
    pub(crate) episode_id: String,
    pub(crate) withdrawn_content_digest: String,
    pub(crate) deleted_at_unix_secs: u64,
}

/// Content-free marker that prevents a previously visual turn from being
/// retried as an ordinary text turn after media TTL or process restart.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionTurnTaintV1 {
    pub(crate) subject_incarnation: u64,
    pub(crate) schema_version: u32,
    pub(crate) memory_space_id: String,
    pub(crate) subject_id: String,
    pub(crate) session_id: String,
    pub(crate) turn_id: String,
    pub(crate) source_commitments: Vec<String>,
    pub(crate) retention_ceiling: PerceptionRetentionCeiling,
    pub(crate) first_seen_at_unix_secs: u64,
    pub(crate) updated_at_unix_secs: u64,
}

pub(crate) struct PerceptionTurnTaintInput<'a> {
    pub(crate) source: &'a PerceptionSourceKey,
    pub(crate) input_id: &'a str,
    pub(crate) revoke_epoch: u64,
    pub(crate) retention_ceiling: PerceptionRetentionCeiling,
}

impl PerceptionTurnTaintV1 {
    pub(crate) fn key(&self) -> Result<String> {
        perception_turn_taint_key(
            &self.memory_space_id,
            &self.subject_id,
            self.subject_incarnation,
            &self.session_id,
            &self.turn_id,
        )
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
            || self.first_seen_at_unix_secs == 0
            || self.updated_at_unix_secs < self.first_seen_at_unix_secs
            || self.source_commitments.is_empty()
            || self.source_commitments.len() > 64
            || self
                .source_commitments
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
        {
            return Err(invalid("perception turn taint shape is invalid"));
        }
        self.key()?;
        for digest in &self.source_commitments {
            require_sha256(digest, "source_commitment")?;
        }
        Ok(())
    }
}

impl PerceptionEpisodeTombstoneV1 {
    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION
            || self.deleted_at_unix_secs == 0
        {
            return Err(invalid("episode tombstone version or time is invalid"));
        }
        require_sha256(&self.withdrawn_content_digest, "withdrawn_content_digest")?;
        perception_episode_storage_key(
            &self.memory_space_id,
            &self.subject_id,
            &self.source,
            &self.episode_id,
        )?;
        Ok(())
    }

    pub(crate) fn key(&self) -> Result<String> {
        self.validate_contract()?;
        perception_episode_storage_key(
            &self.memory_space_id,
            &self.subject_id,
            &self.source,
            &self.episode_id,
        )
    }
}

impl PerceptionEpisodeEvidenceV1 {
    pub(crate) fn key(&self) -> Result<String> {
        perception_episode_storage_key(
            &self.memory_space_id,
            &self.subject_id,
            &self.source,
            &self.episode_id,
        )
    }

    pub(crate) fn content_digest(&self) -> Result<String> {
        self.validate_contract()?;
        bm_core::memory::perception_episode_semantic_digest(self)
    }

    pub(crate) fn source_ref(&self) -> Result<PerceptionEpisodeSourceRef> {
        self.validate_contract()?;
        Ok(PerceptionEpisodeSourceRef {
            memory_space_id: self.memory_space_id.clone(),
            subject_id: self.subject_id.clone(),
            relationship_id: self.relationship_id.clone(),
            source: self.source.clone(),
            revoke_epoch: self.revoke_epoch,
            episode_id: self.episode_id.clone(),
            content_digest: self.content_digest()?,
        })
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION {
            return Err(invalid("unsupported episode schema version"));
        }
        if self.authorization_generation == 0 {
            return Err(invalid("episode authorization generation is zero"));
        }
        self.source.validate_contract()?;
        bm_core::memory::PerceptionSource {
            key: self.source.clone(),
            kind: self.source_kind,
            source_ref: self.origin_ref.clone(),
        }
        .validate_contract()?;
        if let Some(digest) = &self.audio_free_video_sha256 {
            require_sha256(digest, "audio_free_video_sha256")?;
        }
        for (name, value) in [
            ("memory_space_id", self.memory_space_id.as_str()),
            ("subject_id", self.subject_id.as_str()),
            ("episode_id", self.episode_id.as_str()),
            ("input_id", self.input_id.as_str()),
        ] {
            if value.is_empty() || value.len() > MAX_EPISODE_ID_LEN {
                return Err(invalid(format!("{name} is empty or too long")));
            }
        }
        if self
            .relationship_id
            .as_ref()
            .is_some_and(|id| id.is_empty())
        {
            return Err(invalid("relationship_id cannot be empty"));
        }
        if self.modality != PerceptionModality::Visual
            || !matches!(
                self.source_kind,
                PerceptionSourceKind::HostVisualObservation
                    | PerceptionSourceKind::HumanUserSharedMedia
            )
        {
            return Err(invalid("durable episode must be typed visual input"));
        }
        if self.source_kind == PerceptionSourceKind::HostVisualObservation
            && self.source.device_id.is_none()
        {
            return Err(invalid("host visual source requires device_id"));
        }
        if self.retention_ceiling < PerceptionRetentionCeiling::DurableSemantic {
            return Err(invalid("ephemeral input cannot create a durable episode"));
        }
        if self.observation.is_none() && self.delivery.is_none() {
            return Err(invalid(
                "episode needs a visual observation or verified delivery",
            ));
        }
        if let Some(delivery) = &self.delivery {
            delivery.validate_contract()?;
            if delivery.input_id != self.input_id {
                return Err(invalid("delivery input differs from episode"));
            }
        }
        if let Some(observation) = &self.observation {
            observation.validate_contract()?;
            if observation.scope.memory_space_id != self.memory_space_id
                || observation.scope.subject_id != self.subject_id
                || observation.scope.relationship_id != self.relationship_id
                || observation.source_key != self.source
                || observation.revoke_epoch != self.revoke_epoch
                || observation.observed_at_unix_ms != self.time.observed_at_unix_ms
                || observation.input_id != self.input_id
                || self
                    .delivery
                    .as_ref()
                    .is_some_and(|delivery| delivery.input_id != observation.input_id)
            {
                return Err(invalid("observation differs from exact episode owner"));
            }
            if let bm_core::memory::VisualEvidenceOrigin::HostAttestedReply {
                delivery_receipt_digest,
                ..
            } = &observation.evidence_origin
            {
                if self
                    .delivery
                    .as_ref()
                    .is_none_or(|delivery| delivery.receipt_sha256 != *delivery_receipt_digest)
                {
                    return Err(invalid("reply observation lacks matching delivery proof"));
                }
            }
        }
        if self.time.presented_at_unix_ms == 0
            || self
                .time
                .observed_at_unix_ms
                .is_some_and(|at| at > self.time.presented_at_unix_ms)
        {
            return Err(invalid("episode time is invalid"));
        }
        if self
            .observation
            .as_ref()
            .is_some_and(|observation| observation.text.chars().count() > MAX_OBSERVATION_CHARS)
        {
            return Err(invalid("episode observation exceeds durable budget"));
        }
        if let Some(observation) = &self.observation {
            if observation.classification.sensitivity
                != bm_core::memory::VisualSensitivity::Ordinary
                || observation.classification.minor_present
                || observation.classification.sensitive_document_present
                || observation.classification.conflicting_evidence
                || !(matches!(
                    observation.classification.subject_attribution,
                    bm_core::memory::SubjectAttribution::VerifiedCurrentUser
                        | bm_core::memory::SubjectAttribution::ContextualCurrentUser
                ) || self.source_kind == PerceptionSourceKind::HumanUserSharedMedia
                    && observation
                        .classification
                        .ordinary_nonhuman_semantic_allowed())
            {
                return Err(invalid("sensitive or unbound observation cannot persist"));
            }
        }
        if let Some(media) = &self.media {
            if self.retention_ceiling != PerceptionRetentionCeiling::DurableMedia
                || self.observation.as_ref().is_none_or(|observation| {
                    !observation
                        .classification
                        .media_evidence_allowed_for_source(self.source_kind)
                })
                || media.key != perception_media_storage_key(&self.key()?)
                || media.byte_len == 0
                || media.byte_len > MAX_DURABLE_MEDIA_BYTES
            {
                return Err(invalid("media owner exceeds retention or privacy gate"));
            }
            require_sha256(&media.sha256, "media.sha256")?;
            require_nonempty(&media.mime, "media.mime")?;
            if media.mime.starts_with("video/")
                && self.audio_free_video_sha256.as_deref() != Some(media.sha256.as_str())
            {
                return Err(invalid(
                    "durable video lacks exact audio-free host attestation",
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn perception_episode_storage_key(
    memory_space_id: &str,
    subject_id: &str,
    source: &PerceptionSourceKey,
    episode_id: &str,
) -> Result<String> {
    source.validate_contract()?;
    for value in [memory_space_id, subject_id, episode_id] {
        if value.is_empty() || value.len() > MAX_EPISODE_ID_LEN {
            return Err(invalid(
                "episode address contains an empty or overlong component",
            ));
        }
    }
    let bytes =
        bm_core::compact_runtime::json::to_vec(&(memory_space_id, subject_id, source, episode_id))
            .map_err(|error| Error::invalid_input("perception_episode_key", error.to_string()))?;
    Ok(format!("episode:sha256:{:x}", Sha256::digest(bytes)))
}

pub(crate) fn perception_source_fence_key(
    memory_space_id: &str,
    subject_id: &str,
    relationship_id: Option<&str>,
    source: &PerceptionSourceKey,
) -> Result<String> {
    source.validate_contract()?;
    for value in [
        memory_space_id,
        subject_id,
        source.host_id.as_str(),
        source.source_id.as_str(),
    ] {
        require_nonempty(value, "source fence identity")?;
    }
    if relationship_id.is_some_and(|id| id.trim().is_empty()) {
        return Err(invalid("source fence relationship is empty"));
    }
    let identity = (
        memory_space_id,
        subject_id,
        relationship_id,
        source.subject_incarnation,
        source.host_id.as_str(),
        source.device_id.as_deref(),
        source.source_id.as_str(),
    );
    let bytes = bm_core::compact_runtime::json::to_vec(&identity)
        .map_err(|error| invalid(error.to_string()))?;
    Ok(format!("source-fence:sha256:{:x}", Sha256::digest(bytes)))
}

const MEDIA_KEY_PREFIX: &str = "media:";
pub(crate) fn perception_media_storage_key(episode_key: &str) -> String {
    format!("{MEDIA_KEY_PREFIX}{episode_key}")
}

fn policy_snapshot_from_precondition(
    precondition: &StoreJsonPrecondition,
) -> Result<(u64, Option<String>)> {
    match precondition {
        StoreJsonPrecondition::PrefixCount { .. } => {
            Err(invalid("expected a policy document precondition"))
        }
        StoreJsonPrecondition::Absent { .. } => Ok((0, None)),
        StoreJsonPrecondition::Exact { value, .. } => {
            let manifest: crate::store_internal::schema::ControlPlaneScopeManifest =
                bm_core::compact_runtime::json::from_value(value.clone())
                    .map_err(|error| invalid(error.to_string()))?;
            Ok((manifest.revision, Some(manifest.entries_digest)))
        }
    }
}

fn policy_snapshot_from_state(
    state: &BackendTransactionState,
    memory_space_id: &str,
) -> Result<(u64, Option<String>)> {
    let key = crate::store_internal::schema::control_plane_scope_manifest_key(
        memory_space_id,
        memory_space_id,
    )?;
    let Some(value) = state.json.get(&(
        crate::store_internal::schema::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
        key.clone(),
    )) else {
        return Ok((0, None));
    };
    let manifest: crate::store_internal::schema::ControlPlaneScopeManifest =
        bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    if manifest.physical_key != key
        || manifest.memory_space_id != memory_space_id
        || manifest.mounted_subject_id != memory_space_id
    {
        return Err(invalid("policy manifest scope mismatch"));
    }
    Ok((manifest.revision, Some(manifest.entries_digest)))
}

fn broad_visual_retention_blocked_by_policy(
    state: &BackendTransactionState,
    memory_space_id: &str,
    subject_id: &str,
    at_unix_secs: u64,
) -> Result<bool> {
    use crate::store_internal::schema::{
        control_plane_scope_manifest_key, ControlPlaneScopeManifest,
        CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE,
    };
    let key = control_plane_scope_manifest_key(memory_space_id, memory_space_id)?;
    let Some(value) = state
        .json
        .get(&(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(), key))
    else {
        return Ok(false);
    };
    let manifest: ControlPlaneScopeManifest =
        bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    for entry in manifest
        .entries
        .iter()
        .filter(|entry| entry.namespace == bm_core::memory::LONG_TERM_GOVERNANCE_POLICY_NAMESPACE)
    {
        let value = state
            .json
            .get(&(entry.namespace.clone(), entry.key.clone()))
            .ok_or_else(|| invalid("visual policy manifest has unread policy"))?;
        entry.validate_value(value)?;
        let policy: bm_core::memory::MemoryLongTermGovernancePolicy =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        policy.validate_contract()?;
        if !matches!(policy.kind.as_str(), "pause" | "suppress")
            || !policy.effective_at(at_unix_secs)
            || policy.selector.kind.is_some()
            || policy.selector.topic_pattern.is_some()
            || policy.selector.source_chat_id.is_some()
            || policy.selector.source_scope.is_some()
        {
            continue;
        }
        if policy.matches_candidate(
            Some(memory_space_id),
            Some(subject_id),
            &bm_core::memory::LongTermMemoryKind::Fact,
            "",
            None,
            bm_core::memory::LongTermMemorySourceScope::User,
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn replay_owner_addresses(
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
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
                    .into(),
                bm_core::memory::TranscriptTurnHeader::storage_key_for(
                    &key,
                    &source.subject_id,
                    &reference.turn_id,
                ),
            )])
        }
        PerceptionReplayOwnerV1::LongTermMemory {
            owner_id,
            owner_revision,
        } => {
            let owner_ref = bm_core::memory::GovernedMemoryOwnerRef::new(
                bm_core::memory::GovernedMemoryOwnerPlane::LongTerm,
                owner_id.clone(),
            );
            Ok(vec![
                (
                    crate::store_internal::LONG_TERM_HEAD_MANIFEST_NAMESPACE.into(),
                    bm_core::memory::long_term_version_head_key(
                        &source.memory_space_id,
                        &source.memory_space_id,
                        &owner_ref,
                    )?,
                ),
                (
                    crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE.into(),
                    bm_core::memory::long_term_version_material_key(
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

/// Root updates are validated against the immutable episode and every retained
/// JSON dependent. The transaction backend reads only declared addresses, so
/// these owners must be added to its read graph before post-image validation.
pub(crate) fn perception_transaction_dependency_addresses(
    namespace: &str,
    value: &serde_json::Value,
) -> Result<Vec<(String, String)>> {
    if namespace
        == crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
    {
        let header: bm_core::memory::TranscriptTurnHeader =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        if header.turn_phase.is_open() {
            return Ok(Vec::new());
        }
        let mut addresses = Vec::new();
        for usage in &header.perception_source_uses {
            let source = &usage.source;
            let episode_key = perception_episode_storage_key(
                &source.memory_space_id,
                &source.subject_id,
                &source.source,
                &source.episode_id,
            )?;
            addresses.extend([
                (PERCEPTION_EPISODE_NAMESPACE.into(), episode_key.clone()),
                (
                    PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                    episode_key.clone(),
                ),
                (
                    PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                    episode_key.clone(),
                ),
                (PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(), episode_key),
            ]);
            if let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery {
                addresses.extend(replay_owner_addresses(owner, source)?);
            }
        }
        return Ok(addresses);
    }
    if namespace == crate::store_internal::schema::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE {
        let manifest: crate::store_internal::schema::ControlPlaneScopeManifest =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        return Ok(manifest
            .entries
            .into_iter()
            .filter(|entry| {
                entry.namespace == bm_core::memory::LONG_TERM_GOVERNANCE_POLICY_NAMESPACE
            })
            .map(|entry| (entry.namespace, entry.key))
            .collect());
    }
    if namespace == PERCEPTION_EPISODE_NAMESPACE {
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        let identity_key = perception_source_fence_key(
            &episode.memory_space_id,
            &episode.subject_id,
            episode.relationship_id.as_deref(),
            &episode.source,
        )?;
        return Ok(vec![
            (
                PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                identity_key.clone(),
            ),
            (
                PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
                episode.key()?,
            ),
            (
                PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE.into(),
                identity_key.clone(),
            ),
            (
                PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                identity_key.clone(),
            ),
            (
                PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
                identity_key,
            ),
        ]);
    }
    if namespace == PERCEPTION_SOURCE_AUTHORIZATION_NAMESPACE {
        let authorization: PerceptionSourceAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        authorization.validate_contract()?;
        return Ok(vec![
            (
                PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
                authorization.key()?,
            ),
            (
                PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE.into(),
                authorization.key()?,
            ),
            (
                crate::store_internal::schema::CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.into(),
                crate::store_internal::schema::control_plane_scope_manifest_key(
                    &authorization.memory_space_id,
                    &authorization.memory_space_id,
                )?,
            ),
        ]);
    }
    if namespace == PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE {
        let historical: PerceptionHistoricalAuthorizationV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        historical.validate_contract()?;
        return Ok(vec![
            (PERCEPTION_EPISODE_NAMESPACE.into(), historical.key()?),
            (
                PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
                historical.key()?,
            ),
        ]);
    }
    if namespace == PERCEPTION_SOURCE_RETENTION_BAN_NAMESPACE {
        let ban: PerceptionSourceRetentionBanV1 =
            bm_core::compact_runtime::json::from_value(value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        ban.validate_contract()?;
        return Ok(vec![(
            PERCEPTION_SOURCE_EPISODE_COUNT_NAMESPACE.into(),
            ban.key()?,
        )]);
    }
    if namespace != PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE {
        return Ok(Vec::new());
    }
    let root: PerceptionSourceDependentsRootV1 =
        bm_core::compact_runtime::json::from_value(value.clone())
            .map_err(|error| invalid(error.to_string()))?;
    root.validate_contract()?;
    let mut addresses = vec![(
        PERCEPTION_EPISODE_NAMESPACE.into(),
        perception_episode_storage_key(
            &root.source.memory_space_id,
            &root.source.subject_id,
            &root.source.source,
            &root.source.episode_id,
        )?,
    )];
    addresses.push((
        PERCEPTION_SOURCE_FENCE_NAMESPACE.into(),
        perception_source_fence_key(
            &root.source.memory_space_id,
            &root.source.subject_id,
            root.source.relationship_id.as_deref(),
            &root.source.source,
        )?,
    ));
    for edge in root.edges {
        let owner_namespace = match edge.kind {
            PerceptionSourceDependentKindV1::TranscriptTurn => {
                crate::store_internal::unified_transcript::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE
            }
            PerceptionSourceDependentKindV1::LongTermOwnerRevision => {
                crate::store_internal::LONG_TERM_VERSION_MATERIAL_NAMESPACE
            }
            _ => continue,
        };
        addresses.push((owner_namespace.into(), edge.owner_key));
    }
    Ok(addresses)
}

pub(crate) fn perception_turn_taint_key(
    memory_space_id: &str,
    subject_id: &str,
    subject_incarnation: u64,
    session_id: &str,
    turn_id: &str,
) -> Result<String> {
    if subject_incarnation == 0 {
        return Err(invalid("turn taint requires a subject incarnation"));
    }
    for value in [memory_space_id, subject_id, session_id, turn_id] {
        require_nonempty(value, "turn taint scope")?;
    }
    let bytes = bm_core::compact_runtime::json::to_vec(&(
        memory_space_id,
        subject_id,
        subject_incarnation,
        session_id,
        turn_id,
    ))
    .map_err(|error| invalid(error.to_string()))?;
    Ok(format!("turn:sha256:{:x}", Sha256::digest(bytes)))
}

pub(crate) fn perception_source_commitment(
    source: &PerceptionSourceKey,
    input_id: &str,
    revoke_epoch: u64,
) -> Result<String> {
    source.validate_contract()?;
    require_nonempty(input_id, "input_id")?;
    let bytes = bm_core::compact_runtime::json::to_vec(&(source, input_id, revoke_epoch))
        .map_err(|error| invalid(error.to_string()))?;
    Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
}

pub(crate) fn plan_perception_episode_intake(
    platform: &StorePlatform,
    record: &TranscriptTurnRecord,
    episodes: &[PerceptionTurnEpisodeIntakeV1],
) -> Result<(
    Vec<StoreMutation>,
    Vec<StoreJsonPrecondition>,
    Vec<StoreBlobPrecondition>,
)> {
    let fresh_uses = record
        .perception_source_uses
        .iter()
        .filter(|usage| {
            !matches!(
                &usage.delivery,
                PerceptionReplyEvidenceV1::ReplayedOwner { .. }
            )
        })
        .count();
    if episodes.len() != fresh_uses {
        return Err(invalid(
            "Transcript fresh visual sources and episode count differ",
        ));
    }
    let mut mutations = Vec::new();
    let mut preconditions = Vec::new();
    let mut blob_preconditions = Vec::new();
    let mut seen = BTreeSet::new();
    for intake in episodes {
        let episode = &intake.episode;
        episode.validate_contract()?;
        if episode.memory_space_id != record.key.memory_space_id
            || episode.subject_id != record.subject
        {
            return Err(invalid("turn intake episode escapes canonical owner scope"));
        }
        if let PerceptionSourceRef::UserAttachment { message_id, .. } = &episode.origin_ref {
            if !record.input_messages.iter().any(|message| {
                message.message_id == *message_id
                    && message.role == "user"
                    && message.authority == bm_core::memory::MemoryEvidenceAuthority::UserAsserted
            }) {
                return Err(invalid("user-shared visual lacks exact user message owner"));
            }
        }
        if episode
            .delivery
            .as_ref()
            .is_some_and(|delivery| delivery.turn_id != record.turn_id)
            || episode.observation.as_ref().is_some_and(|observation| {
                observation.scope.turn_id.as_deref() != Some(record.turn_id.as_str())
                    || !matches!(
                        observation.evidence_origin,
                        bm_core::memory::VisualEvidenceOrigin::BeetleInference { .. }
                    )
            })
        {
            return Err(invalid(
                "episode observation or delivery belongs to another turn or authority",
            ));
        }
        let source_ref = episode.source_ref()?;
        let matches_delivery = record.perception_source_uses.iter().any(|usage| {
            usage.source == source_ref && episode.delivery.as_ref().is_some_and(|delivery| {
                matches!(&usage.delivery, PerceptionReplyEvidenceV1::HostAttested { receipt_digest }
                        if receipt_digest == &delivery.receipt_sha256)
            })
        });
        let observation_digest = episode
            .observation
            .as_ref()
            .map(|observation| {
                bm_core::compact_runtime::json::to_vec(observation)
                    .map(|bytes| format!("sha256:{:x}", Sha256::digest(bytes)))
                    .map_err(|error| invalid(error.to_string()))
            })
            .transpose()?;
        let matches_observation = record.perception_source_uses.iter().any(|usage| {
            usage.source == source_ref && observation_digest.as_ref().is_some_and(|digest| {
                matches!(&usage.delivery, PerceptionReplyEvidenceV1::BeetleObservation { observation_digest }
                    if observation_digest == digest)
            })
        });
        if !seen.insert(source_ref.clone()) || !(matches_delivery || matches_observation) {
            return Err(invalid(
                "episode lacks exact Transcript source and receipt binding",
            ));
        }
        let key = episode.key()?;
        let transcript_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
            &record.key,
            &record.subject,
            &record.turn_id,
        );
        let transcript_digest =
            bm_core::memory::CanonicalTurnCommitmentV1::from_turn_record(record)?
                .perception_dependent_digest(record.lifecycle_state)?;
        let mut edges = vec![PerceptionSourceDependentEdgeV1 {
            kind: PerceptionSourceDependentKindV1::TranscriptTurn,
            memory_space_id: record.key.memory_space_id.clone(),
            subject_id: record.subject.clone(),
            relationship_id: episode.relationship_id.clone(),
            owner_key: transcript_key,
            owner_revision: Some(record.sequence),
            content_digest: transcript_digest,
        }];
        match (&episode.media, &intake.media_bytes) {
            (Some(media), Some(bytes)) => {
                if bytes.len() != media.byte_len
                    || format!("sha256:{:x}", Sha256::digest(bytes)) != media.sha256
                {
                    return Err(invalid("turn media bytes differ from typed owner"));
                }
                edges.push(PerceptionSourceDependentEdgeV1 {
                    kind: PerceptionSourceDependentKindV1::MediaEvidence,
                    memory_space_id: episode.memory_space_id.clone(),
                    subject_id: episode.subject_id.clone(),
                    relationship_id: episode.relationship_id.clone(),
                    owner_key: media.key.clone(),
                    owner_revision: None,
                    content_digest: media.sha256.clone(),
                });
                mutations.push(StoreMutation::PutBlob {
                    namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                    key: media.key.clone(),
                    value: bytes.clone(),
                    event_kind: MemoryStoreEventKind::MemoryWrite,
                    plane: "perception_evidence".into(),
                    record_key: episode.episode_id.clone(),
                });
                blob_preconditions.push(StoreBlobPrecondition::Absent {
                    namespace: PERCEPTION_MEDIA_NAMESPACE.into(),
                    key: media.key.clone(),
                });
            }
            (None, None) => {}
            _ => return Err(invalid("turn media bytes and typed owner must match")),
        }
        let root = PerceptionSourceDependentsRootV1::new(source_ref, edges)?;
        let historical = historical_authorization_for_new_episode(platform, episode)?;
        mutations.push(StoreMutation::PutJson {
            namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(episode)
                .map_err(|error| invalid(error.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "perception_evidence".into(),
            record_key: episode.episode_id.clone(),
        });
        mutations.push(StoreMutation::PutJson {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(root)
                .map_err(|error| invalid(error.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "perception_evidence".into(),
            record_key: episode.episode_id.clone(),
        });
        mutations.push(StoreMutation::PutJson {
            namespace: PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(historical)
                .map_err(|error| invalid(error.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "perception_evidence".into(),
            record_key: episode.episode_id.clone(),
        });
        for namespace in [
            PERCEPTION_EPISODE_NAMESPACE,
            PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE,
            PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
            PERCEPTION_HISTORICAL_AUTHORIZATION_NAMESPACE,
        ] {
            preconditions.push(StoreJsonPrecondition::Absent {
                namespace: namespace.into(),
                key: key.clone(),
            });
        }
    }
    for usage in &record.perception_source_uses {
        let PerceptionReplyEvidenceV1::ReplayedOwner { owner } = &usage.delivery else {
            continue;
        };
        if !seen.insert(usage.source.clone()) {
            return Err(invalid("replayed source duplicates fresh episode"));
        }
        let source = &usage.source;
        let key = perception_episode_storage_key(
            &source.memory_space_id,
            &source.subject_id,
            &source.source,
            &source.episode_id,
        )?;
        let episode_doc = platform
            .read_json_docs_by_keys(PERCEPTION_EPISODE_NAMESPACE, std::slice::from_ref(&key))?
            .into_iter()
            .next()
            .ok_or_else(|| invalid("replayed episode is absent"))?;
        let episode: PerceptionEpisodeEvidenceV1 =
            bm_core::compact_runtime::json::from_value(episode_doc.value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        episode.validate_contract()?;
        if episode.source_ref()? != *source {
            return Err(invalid("replayed episode differs from exact source"));
        }
        platform.assert_perception_episode_replay_allowed(source)?;
        let mut owner_preconditions = validate_replay_owner_in_store(
            platform,
            owner,
            source,
            episode.source_kind,
            record.mounted_relationship_id.as_deref(),
        )?;
        preconditions.append(&mut owner_preconditions);
        let root_doc = platform
            .read_json_docs_by_keys(
                PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE,
                std::slice::from_ref(&key),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| invalid("replayed episode lacks dependents root"))?;
        let root: PerceptionSourceDependentsRootV1 =
            bm_core::compact_runtime::json::from_value(root_doc.value.clone())
                .map_err(|error| invalid(error.to_string()))?;
        root.validate_contract()?;
        if root.source != *source {
            return Err(invalid("replayed root differs from exact source"));
        }
        let mut edges = root.edges;
        edges.push(transcript_edge_for_episode(record, source)?);
        let next_root = PerceptionSourceDependentsRootV1::new(source.clone(), edges)?;
        mutations.push(StoreMutation::PutJson {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key: key.clone(),
            value: bm_core::compact_runtime::json::to_value(next_root)
                .map_err(|error| invalid(error.to_string()))?,
            event_kind: MemoryStoreEventKind::MemoryWrite,
            plane: "perception_source_dependents".into(),
            record_key: key.clone(),
        });
        preconditions.push(StoreJsonPrecondition::Exact {
            namespace: PERCEPTION_EPISODE_NAMESPACE.into(),
            key: key.clone(),
            value: episode_doc.value,
        });
        preconditions.push(StoreJsonPrecondition::Absent {
            namespace: PERCEPTION_EPISODE_TOMBSTONE_NAMESPACE.into(),
            key: key.clone(),
        });
        preconditions.push(StoreJsonPrecondition::Exact {
            namespace: PERCEPTION_SOURCE_DEPENDENTS_NAMESPACE.into(),
            key,
            value: root_doc.value,
        });
    }
    let (count_mutations, count_preconditions) =
        platform.plan_perception_source_episode_count_delta(&mutations)?;
    mutations.extend(count_mutations);
    preconditions.extend(count_preconditions);
    Ok((mutations, preconditions, blob_preconditions))
}

fn transcript_edge_for_episode(
    record: &TranscriptTurnRecord,
    source: &PerceptionEpisodeSourceRef,
) -> Result<PerceptionSourceDependentEdgeV1> {
    let owner_key = bm_core::memory::TranscriptTurnHeader::storage_key_for(
        &record.key,
        &record.subject,
        &record.turn_id,
    );
    let content_digest = bm_core::memory::CanonicalTurnCommitmentV1::from_turn_record(record)?
        .perception_dependent_digest(record.lifecycle_state)?;
    Ok(PerceptionSourceDependentEdgeV1 {
        kind: PerceptionSourceDependentKindV1::TranscriptTurn,
        memory_space_id: source.memory_space_id.clone(),
        subject_id: source.subject_id.clone(),
        relationship_id: source.relationship_id.clone(),
        owner_key,
        owner_revision: Some(record.sequence),
        content_digest,
    })
}

fn replay_relationship_allowed(
    source: &PerceptionEpisodeSourceRef,
    target_relationship_id: Option<&str>,
    long_term_scope: Option<bm_core::memory::LongTermMemorySourceScope>,
) -> bool {
    source.relationship_id.as_deref() == target_relationship_id
        || long_term_scope == Some(bm_core::memory::LongTermMemorySourceScope::User)
}

#[cfg(test)]
mod deletion_tests;

mod replay_validation;
#[allow(unused_imports)]
use self::replay_validation::append_live_long_term_edges;
#[allow(unused_imports)]
pub(crate) use self::replay_validation::append_perception_soul_source_closure;
#[allow(unused_imports)]
use self::replay_validation::invalid;
#[allow(unused_imports)]
use self::replay_validation::live_soul_edges_for_source;
#[allow(unused_imports)]
use self::replay_validation::replay_owner_available_in_state;
#[allow(unused_imports)]
use self::replay_validation::require_nonempty;
#[allow(unused_imports)]
use self::replay_validation::require_sha256;
#[allow(unused_imports)]
use self::replay_validation::validate_replay_owner_in_store;
#[allow(unused_imports)]
use self::replay_validation::validate_replayed_source_in_state;
#[allow(unused_imports)]
use self::replay_validation::validate_transcript_external_visual_inventory;
mod episode_graph;
mod episode_store_ops;
pub(crate) use episode_graph::EpisodeDependents;
mod retention_and_fence;
#[allow(unused_imports)]
pub(crate) use self::episode_store_ops::validate_perception_store_image;
#[allow(unused_imports)]
pub(crate) use self::episode_store_ops::validate_perception_transaction_post_image;
#[cfg(feature = "sqlite-store")]
pub(crate) use self::episode_store_ops::{
    validate_perception_graph_at, verify_media_content, verify_media_owner,
};
#[allow(unused_imports)]
pub(crate) use self::retention_and_fence::{
    assert_perception_episode_replay_allowed_with_reader,
    broad_visual_retention_blocked_with_reader,
    perception_policy_manifest_precondition_with_reader,
};

mod visual_media_owners;
#[allow(unused_imports)]
pub(crate) use self::visual_media_owners::{
    decode_episode_source_identity, scoped_visual_media_owners,
};
