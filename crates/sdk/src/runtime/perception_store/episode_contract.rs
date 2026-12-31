//! `PerceptionEpisodeEvidenceV1` validation and canonical SHA-256 storage key derivations.

use bm_core::memory::{
    perception_episode_semantic_digest, MemoryLongTermGovernancePolicy, PerceptionEpisodeSourceRef,
    PerceptionModality, PerceptionRetentionCeiling, PerceptionSource, PerceptionSourceKey,
    PerceptionSourceKind, SubjectAttribution, VisualEvidenceOrigin, VisualSensitivity,
};
use bm_core::{Error, Result};
use sha2::{Digest, Sha256};

use super::types::PerceptionEpisodeEvidenceV1;
use super::{
    invalid, require_nonempty, require_sha256, MAX_DURABLE_MEDIA_BYTES, MAX_EPISODE_ID_LEN,
    MAX_OBSERVATION_CHARS, MEDIA_KEY_PREFIX, PERCEPTION_EPISODE_SCHEMA_VERSION,
};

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
        perception_episode_semantic_digest(self)
    }

    pub(crate) fn source_ref_validated(&self) -> Result<PerceptionEpisodeSourceRef> {
        Ok(PerceptionEpisodeSourceRef {
            memory_space_id: self.memory_space_id.clone(),
            subject_id: self.subject_id.clone(),
            relationship_id: self.relationship_id.clone(),
            source: self.source.clone(),
            revoke_epoch: self.revoke_epoch,
            episode_id: self.episode_id.clone(),
            content_digest: perception_episode_semantic_digest(self)?,
        })
    }

    pub(crate) fn source_ref(&self) -> Result<PerceptionEpisodeSourceRef> {
        self.validate_contract()?;
        self.source_ref_validated()
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        if self.schema_version != PERCEPTION_EPISODE_SCHEMA_VERSION {
            return Err(invalid("unsupported episode schema version"));
        }
        if self.authorization_generation == 0 {
            return Err(invalid("episode authorization generation is zero"));
        }
        self.source.validate_contract()?;
        PerceptionSource {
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
            if let VisualEvidenceOrigin::HostAttestedReply {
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
            if observation.text.chars().count() > MAX_OBSERVATION_CHARS {
                return Err(invalid("episode observation exceeds durable budget"));
            }
            if observation.classification.sensitivity != VisualSensitivity::Ordinary
                || observation.classification.minor_present
                || observation.classification.sensitive_document_present
                || observation.classification.conflicting_evidence
                || !(matches!(
                    observation.classification.subject_attribution,
                    SubjectAttribution::VerifiedCurrentUser
                        | SubjectAttribution::ContextualCurrentUser
                ) || self.source_kind == PerceptionSourceKind::HumanUserSharedMedia
                    && observation
                        .classification
                        .ordinary_nonhuman_semantic_allowed())
            {
                return Err(invalid("sensitive or unbound observation cannot persist"));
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

pub(crate) fn perception_episode_owner_prefix(
    memory_space_id: &str,
    subject_id: &str,
) -> Result<String> {
    for value in [memory_space_id, subject_id] {
        if value.is_empty() || value.len() > MAX_EPISODE_ID_LEN {
            return Err(invalid(
                "episode address contains an empty or overlong component",
            ));
        }
    }
    let bytes = bm_core::compact_runtime::json::to_vec(&(
        "perception_episode_owner_v37",
        memory_space_id,
        subject_id,
    ))
    .map_err(|error| Error::invalid_input("perception_episode_key", error.to_string()))?;
    let digest = Sha256::digest(bytes);
    let mut prefix = String::with_capacity(36);
    prefix.push_str("pe:");
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut prefix, "{byte:02x}");
    }
    prefix.push(':');
    Ok(prefix)
}

pub(crate) fn perception_episode_storage_key(
    memory_space_id: &str,
    subject_id: &str,
    source: &PerceptionSourceKey,
    episode_id: &str,
) -> Result<String> {
    source.validate_contract()?;
    if episode_id.is_empty() || episode_id.len() > MAX_EPISODE_ID_LEN {
        return Err(invalid(
            "episode address contains an empty or overlong component",
        ));
    }
    let mut out = perception_episode_owner_prefix(memory_space_id, subject_id)?;
    let bytes = bm_core::compact_runtime::json::to_vec(&(source, episode_id))
        .map_err(|error| Error::invalid_input("perception_episode_key", error.to_string()))?;
    let digest = Sha256::digest(bytes);
    out.reserve(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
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

pub(crate) fn perception_media_storage_key(episode_key: &str) -> String {
    format!("{MEDIA_KEY_PREFIX}{episode_key}")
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

pub(crate) fn policy_blocks_broad_visual(
    policy: &MemoryLongTermGovernancePolicy,
    memory_space_id: &str,
    subject_id: &str,
    at_unix_secs: u64,
) -> Result<bool> {
    policy.validate_contract()?;
    if !matches!(policy.kind.as_str(), "pause" | "suppress")
        || !policy.effective_at(at_unix_secs)
        || policy.selector.kind.is_some()
        || policy.selector.topic_pattern.is_some()
        || policy.selector.source_chat_id.is_some()
        || policy.selector.source_scope.is_some()
    {
        return Ok(false);
    }
    Ok(policy.matches_candidate(
        Some(memory_space_id),
        Some(subject_id),
        &bm_core::memory::LongTermMemoryKind::Fact,
        "",
        None,
        bm_core::memory::LongTermMemorySourceScope::User,
    ))
}
