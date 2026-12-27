//! Typed perception persistence records and canonical SHA-256 storage key derivations.

use std::sync::Arc;

use super::episode_contract::{
    perception_episode_storage_key, perception_source_fence_key, perception_turn_taint_key,
};
use super::{invalid, require_nonempty, require_sha256, PERCEPTION_EPISODE_SCHEMA_VERSION};
use bm_core::memory::{
    PerceptionEpisodeSourceRef, PerceptionModality, PerceptionRetentionCeiling, PerceptionScope,
    PerceptionSourceKey, PerceptionSourceKind, PerceptionSourceRef, PerceptionTime,
    VisualObservation,
};
use bm_core::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(crate) struct PerceptionGenerationEpochV1 {
    pub(crate) source_generation: u64,
    pub(crate) revoke_epoch: u64,
}

/// Durable, monotone privacy boundary for one mounted sensory source identity.
/// The identity key excludes generation; a reopened Runtime must advance beyond
/// the last withdrawn generation/epoch pair before admitting new input.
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
    /// Permission withdrawal blocks new capture and in-flight delivery for this generation.
    /// Lawfully retained episodes remain readable until explicitly deleted or banned.
    pub(crate) permission_revoked_through: Option<PerceptionGenerationEpochV1>,
    pub(crate) updated_at_unix_secs: u64,
}

impl PerceptionSourceFenceV1 {
    pub(crate) fn from_scope(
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

    pub(crate) fn from_episode_source(
        source: &PerceptionEpisodeSourceRef,
        now_secs: u64,
    ) -> Result<Self> {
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

    pub(crate) fn revoked_tuple(&self) -> (u64, u64) {
        (self.revoked_source_generation, self.revoked_epoch)
    }

    pub(crate) fn permission_tuple(&self) -> Option<(u64, u64)> {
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

    pub(crate) fn tuple(&self) -> (u64, u64) {
        (self.source.source_generation, self.revoke_epoch)
    }
}

/// Historical authority for one already admitted episode. Never usable as a live capture credential.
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

/// Source-identity retention ceiling that survives camera generation changes.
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

    pub(crate) fn from_episode(
        episode: &PerceptionEpisodeEvidenceV1,
        revision: u64,
        count: u64,
    ) -> Self {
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
    pub(crate) media_bytes: Option<Arc<[u8]>>,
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

/// Content-free marker preventing a previously visual turn from being retried as plain text.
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
