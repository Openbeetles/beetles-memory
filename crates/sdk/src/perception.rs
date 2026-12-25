//! Runtime-owned, bounded visual delivery. The host owns capture and the final
//! Provider request; this module only admits sources and checks host receipts.

#[allow(unused_imports)]
use bm_core::compact_runtime::CompactSortExt;

use std::collections::{HashMap, HashSet, VecDeque};

use std::sync::Arc;

mod bounded_turn_map;
use bounded_turn_map::BoundedTurnMap;
mod turn_batch;
pub(crate) use turn_batch::BatchPerception;

use bm_core::memory::{
    GovernedMemoryOwnerPlane, GovernedMemoryOwnerRef, LongTermMemorySourceScope,
    LongTermMemoryVersionMaterial, LongTermVisualReplayLineage, PerceptionCapabilitySnapshot,
    PerceptionCapabilityState, PerceptionEpisodeSourceRef, PerceptionInputEnvelope,
    PerceptionReplayOwnerV1, PerceptionRetentionCeiling, PerceptionScope, PerceptionSourceKey,
    PerceptionSourceKind, PerceptionSourceRef, PerceptionTime, SessionMessage,
    SessionMessageReplayLineage, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, VisualCaptureContext, VisualCaptureForm, VisualEvidenceOrigin,
    VisualInput, VisualObservation, VisualObservationUncertainty, VisualView,
};

use sha2::{Digest, Sha256};

use crate::store_internal::perception::{
    perception_media_storage_key, perception_source_commitment, PerceptionDeliveryEvidenceV1,
    PerceptionEpisodeEvidenceV1, PerceptionMediaOwnerRefV1, PerceptionTurnEpisodeIntakeV1,
    PerceptionTurnTaintInput, PerceptionTurnTaintV1, PERCEPTION_EPISODE_SCHEMA_VERSION,
};

use crate::{CanonicalTurnDelta, Error, MemoryRuntime, Result, StoreEventScope};

const MAX_ACTIVE_INPUTS: usize = 128;

const MAX_PROVIDER_RESPONSE_BYTES: usize = 64 * 1024;

const MAX_PREPARED_PACKETS: usize = 128;

#[path = "perception/types.rs"]
mod types;

pub use types::*;

pub(crate) use types::{
    VerifiedVisualInferenceInput, VisualReplayUse, VisualTurnEpisodeCandidates,
};

#[derive(Clone)]
struct RegisteredHost {
    device_id: Option<String>,
    secret: [u8; 32],
}

#[derive(Clone)]
struct ActiveVisual {
    input_id: String,
    scope: PerceptionScope,
    time: PerceptionTime,
    source_kind: PerceptionSourceKind,
    source_key: PerceptionSourceKey,
    source_ref: PerceptionSourceRef,
    revoke_epoch: u64,
    view: VisualView,
    parts: Vec<ProviderVisualPart>,
    retention: PerceptionRetentionCeiling,
    authorization_generation: u64,
    position: VisualTurnPosition,
    revision: u64,
    admitted_at_secs: u64,
    media_bytes: usize,
    capture_context: Option<VisualCaptureContext>,
    audio_free_video_sha256: Option<String>,
    inference_authorization: Option<VisualInferenceAuthorization>,
    observation: Option<VisualObservation>,
    retain_media: bool,
    independent_persisted: bool,
    delivery_attested: bool,
    delivery_turn_id: Option<String>,
}

#[derive(Clone)]
struct PreparedPacket {
    packet: ProviderVisualDeliveryPacket,
    level: VisualDeliveryProofLevel,
    receipt_sha256: Option<String>,
    final_request_sha256: Option<String>,
    response_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SourceIdentity {
    host_id: String,
    device_id: Option<String>,
    source_id: String,
}

impl SourceIdentity {
    fn from_key(key: &PerceptionSourceKey) -> Self {
        Self {
            host_id: key.host_id.clone(),
            device_id: key.device_id.clone(),
            source_id: key.source_id.clone(),
        }
    }
}

#[derive(Clone)]
struct SourceEpoch {
    generation: u64,
    revoke_epoch: u64,
    revoked: bool,
    kind: Option<PerceptionSourceKind>,
    sensor_id: Option<String>,
}

#[derive(Clone)]
struct TaintedVisual {
    input_id: String,
    source_key: PerceptionSourceKey,
    source_kind: PerceptionSourceKind,
    source_ref: PerceptionSourceRef,
    scope: PerceptionScope,
    time: PerceptionTime,
    revoke_epoch: u64,
    retention: PerceptionRetentionCeiling,
    authorization_generation: u64,
    position: VisualTurnPosition,
    delivery: Option<PerceptionDeliveryEvidenceV1>,
    revoked: bool,
    observation: Option<VisualObservation>,
    retain_media: bool,
    audio_free_video_sha256: Option<String>,
    independent_persisted: bool,
}

#[derive(Clone)]
struct EphemeralVisualTurn {
    turn_id: String,
    source_keys: Vec<PerceptionSourceKey>,
    messages: Vec<SessionMessage>,
    text_bytes: usize,
    admitted_at_secs: u64,
}

#[derive(Clone, Default)]
struct TurnReplayReceipt {
    uses: Vec<VisualReplayUse>,
    ephemeral_context_present: bool,
    ephemeral_source_keys: Vec<PerceptionSourceKey>,
    subject_visual_unresolved: bool,
    unresolved_subject_sources: Vec<PerceptionEpisodeSourceRef>,
}

#[derive(Clone, Default)]
pub(crate) struct RuntimePerceptionState {
    hosts: HashMap<(String, Option<String>), RegisteredHost>,
    tool_registry: Vec<VisualToolRegistrySnapshot>,
    source_authorizations: HashMap<SourceIdentity, VisualSourceAuthorization>,
    sources: HashMap<SourceIdentity, SourceEpoch>,
    active: VecDeque<ActiveVisual>,
    packets: HashMap<String, PreparedPacket>,
    tainted_turns: BoundedTurnMap<Vec<TaintedVisual>>,
    ephemeral_turns: VecDeque<EphemeralVisualTurn>,
    ephemeral_finalized_turns: BoundedTurnMap<()>,
    suppressed_turns: BoundedTurnMap<()>,
    replay_receipts: BoundedTurnMap<TurnReplayReceipt>,
    external_content_manifests:
        BoundedTurnMap<(PerceptionHostHandle, TranscriptExternalContentManifestV1)>,
    next_revision: u64,
    media_bytes: usize,
    pub(super) budget: bm_core::VisualPerceptionRuntimeBudget,
}

impl RuntimePerceptionState {
    pub(crate) fn authorize_source(
        &mut self,
        handle: &PerceptionHostHandle,
        authorization: VisualSourceAuthorization,
    ) -> Result<()> {
        self.validate_handle(handle)?;
        let key = &authorization.source_key;
        valid_id(&key.source_id, "source_id")?;
        if key.host_id != handle.host_id
            || key.device_id != handle.device_id
            || key.source_generation == 0
            || authorization.authorization_generation == 0
            || !authorization.user_consent_attested
            || authorization.source_kind == PerceptionSourceKind::HostStructuredObservation
        {
            return Err(invalid(
                "visual source authorization lacks trusted host consent",
            ));
        }
        match authorization.source_kind {
            PerceptionSourceKind::HumanUserSharedMedia => {
                let binding = authorization.user_attachment.as_ref().ok_or_else(|| {
                    invalid("user-shared visual lacks canonical attachment binding")
                })?;
                valid_id(&binding.turn_id, "turn_id")?;
                valid_id(&binding.message_id, "message_id")?;
                valid_id(&binding.attachment_id, "attachment_id")?;
                if binding.user_message.role != "user"
                    || binding.user_message.authority
                        != bm_core::memory::MemoryEvidenceAuthority::UserAsserted
                    || binding.media_sha256.is_empty()
                    || binding
                        .media_sha256
                        .iter()
                        .any(|digest| !valid_sha256(digest))
                    || authorization
                        .audio_free_video_sha256
                        .as_ref()
                        .is_some_and(|digest| !valid_sha256(digest))
                {
                    return Err(invalid(
                        "user visual attachment is not a canonical user ingress",
                    ));
                }
            }
            PerceptionSourceKind::HostVisualObservation => {
                if authorization.user_attachment.is_some()
                    || authorization
                        .audio_free_video_sha256
                        .as_ref()
                        .is_some_and(|digest| !valid_sha256(digest))
                {
                    return Err(invalid(
                        "camera authorization contains invalid attachment or video proof",
                    ));
                }
            }
            PerceptionSourceKind::HostStructuredObservation => unreachable!(),
        }
        let identity = SourceIdentity::from_key(key);
        if let Some(epoch) = self.sources.get(&identity) {
            if key.source_generation < epoch.generation
                || (epoch.revoked && key.source_generation <= epoch.generation)
                || authorization.revoke_epoch != epoch.revoke_epoch
            {
                return Err(invalid(
                    "visual source authorization uses a revoked generation",
                ));
            }
        }
        if self.source_authorizations.contains_key(&identity) {
            return Err(invalid(
                "visual source authorization is immutable until revocation",
            ));
        }
        self.source_authorizations.insert(identity, authorization);
        Ok(())
    }

    fn check_source_authorization(
        &self,
        input: &PerceptionInputEnvelope<VisualInput>,
        retention: PerceptionRetentionCeiling,
        media_sha256: &[String],
        video_sha256: Option<&str>,
    ) -> Result<()> {
        let source_key = &input.source.key;
        let source_kind = input.source.kind;
        let grant = self
            .source_authorizations
            .get(&SourceIdentity::from_key(source_key));
        if grant.is_none()
            && retention == PerceptionRetentionCeiling::CurrentTurn
            && source_kind == PerceptionSourceKind::HostVisualObservation
            && video_sha256.is_none()
        {
            return Ok(());
        }
        let grant = grant.ok_or_else(|| invalid("visual source has no consent authorization"))?;
        if grant.source_key != *source_key
            || grant.source_kind != source_kind
            || grant.revoke_epoch != input.revoke_epoch
            || !grant.user_consent_attested
            || retention > grant.retention_ceiling
            || video_sha256 != grant.audio_free_video_sha256.as_deref()
        {
            return Err(invalid("visual use exceeds its exact source authorization"));
        }
        match source_kind {
            PerceptionSourceKind::HostVisualObservation => {
                let PerceptionSourceRef::Sensor { sensor_id } = &input.source.source_ref else {
                    return Err(invalid("visual sensor identity is absent"));
                };
                if !self.tool_registry.iter().any(|snapshot| {
                    let capability = &snapshot.capability;
                    capability.host_id == source_key.host_id
                        && source_key.device_id.as_deref() == Some(capability.device_id.as_str())
                        && capability.sensor_id.as_str() == sensor_id.as_str()
                        && capability.state == PerceptionCapabilityState::Available
                        && capability.authorization_generation == grant.authorization_generation
                        && snapshot.user_consent_attested
                        && grant.retention_ceiling <= snapshot.retention_ceiling
                }) {
                    return Err(invalid(
                        "visual grant differs from current sensor permission",
                    ));
                }
            }
            PerceptionSourceKind::HumanUserSharedMedia => {
                let PerceptionSourceRef::UserAttachment {
                    message_id,
                    attachment_id,
                } = &input.source.source_ref
                else {
                    return Err(invalid("user attachment identity is absent"));
                };
                let turn_id = input
                    .scope
                    .turn_id
                    .as_deref()
                    .ok_or_else(|| invalid("user attachment lacks turn"))?;
                let binding = grant
                    .user_attachment
                    .as_ref()
                    .ok_or_else(|| invalid("canonical user attachment is not registered"))?;
                if binding.turn_id != turn_id
                    || binding.message_id.as_str() != message_id.as_str()
                    || binding.attachment_id.as_str() != attachment_id.as_str()
                    || binding.media_sha256 != media_sha256
                {
                    return Err(invalid(
                        "visual media differs from registered user attachment",
                    ));
                }
            }
            PerceptionSourceKind::HostStructuredObservation => {
                return Err(invalid("structured source cannot carry visual media"))
            }
        }
        Ok(())
    }

    pub(crate) fn record_beetle_observation(
        &mut self,
        input_id: &str,
        response_body: &[u8],
        request_receipt_digest: &str,
        observation: VisualObservation,
        retain_media: bool,
        now_secs: u64,
    ) -> Result<()> {
        self.prune_expired(now_secs);
        observation.validate_contract()?;
        if response_body.is_empty() || response_body.len() > MAX_PROVIDER_RESPONSE_BYTES {
            return Err(invalid(
                "Beetle visual inference response is unavailable or oversized",
            ));
        }
        let entry = self
            .active
            .iter()
            .find(|entry| entry.input_id == input_id)
            .ok_or_else(|| invalid("visual media expired before Beetle observation"))?;
        let authorization = entry
            .inference_authorization
            .as_ref()
            .ok_or_else(|| invalid("Beetle inference recipient was not authorized"))?;
        let VisualEvidenceOrigin::BeetleInference {
            provider_id,
            request_receipt_digest: origin_receipt_digest,
            inference_digest,
        } = &observation.evidence_origin
        else {
            return Err(invalid(
                "Beetle observation needs independent inference provenance",
            ));
        };
        if provider_id != &authorization.recipient_id
            || !valid_sha256(request_receipt_digest)
            || origin_receipt_digest != request_receipt_digest
            || inference_digest != &format!("sha256:{:x}", Sha256::digest(response_body))
            || observation.input_id != entry.input_id
            || observation.source_key != entry.source_key
            || observation.scope != entry.scope
            || observation.revoke_epoch != entry.revoke_epoch
            || observation.observed_at_unix_ms != entry.time.observed_at_unix_ms
            || !entry.retention.permits_durable_semantic()
        {
            return Err(invalid(
                "Beetle observation differs from authorized visual inference",
            ));
        }
        if retain_media
            && (!entry.retention.permits_durable_media()
                || !observation
                    .classification
                    .media_evidence_allowed_for_source(entry.source_kind)
                || observation.uncertainty != VisualObservationUncertainty::Low
                || entry.parts.len() != 1
                || entry.parts[0].bytes().len() > self.budget.max_durable_media_bytes)
        {
            return Err(invalid(
                "Beetle observation cannot retain this visual media",
            ));
        }
        if let Some(existing) = &entry.observation {
            if existing == &observation && entry.retain_media == retain_media {
                return Ok(());
            }
            return Err(invalid("Beetle visual observation cannot be replaced"));
        }
        if !self
            .sources
            .get(&SourceIdentity::from_key(&entry.source_key))
            .is_some_and(|epoch| !epoch.revoked && epoch.revoke_epoch == entry.revoke_epoch)
            || self.tainted_turns.values().flatten().any(|taint| {
                taint.input_id == input_id
                    && (taint.revoked || taint.source_key != entry.source_key)
            })
        {
            return Err(invalid("visual source was revoked before observation"));
        }
        let entry = self
            .active
            .iter_mut()
            .find(|entry| entry.input_id == input_id)
            .expect("validated active visual input remains in the same state mutation");
        entry.observation = Some(observation.clone());
        entry.retain_media = retain_media;
        for taints in self.tainted_turns.values_mut() {
            for taint in taints.iter_mut().filter(|taint| taint.input_id == input_id) {
                taint.observation = Some(observation.clone());
                taint.retain_media = retain_media;
            }
        }
        Ok(())
    }

    pub(crate) fn authorize_inference(
        &mut self,
        handle: &PerceptionHostHandle,
        input_id: &str,
        authorization: VisualInferenceAuthorization,
        now_secs: u64,
    ) -> Result<()> {
        self.validate_handle(handle)?;
        self.prune_expired(now_secs);
        valid_id(&authorization.recipient_id, "recipient_id")?;
        if !authorization.user_consent_attested || authorization.authorization_generation == 0 {
            return Err(invalid(
                "additional visual inference recipient lacks host-attested consent",
            ));
        }
        let entry = self
            .active
            .iter_mut()
            .find(|entry| entry.input_id == input_id)
            .ok_or_else(|| invalid("visual input is unavailable for inference"))?;
        if entry.source_key.host_id != handle.host_id
            || entry.source_key.device_id != handle.device_id
            || entry.source_key != authorization.source_key
            || entry
                .parts
                .iter()
                .map(|part| part.sha256.clone())
                .collect::<Vec<_>>()
                != authorization.media_sha256
        {
            return Err(invalid(
                "inference authorization differs from visual source or media",
            ));
        }
        if entry.inference_authorization.as_ref().is_some_and(|old| {
            old.authorization_generation >= authorization.authorization_generation
        }) {
            return Err(invalid(
                "inference authorization generation did not advance",
            ));
        }
        entry.inference_authorization = Some(authorization);
        Ok(())
    }

    pub(crate) fn inference_input(
        &mut self,
        input_id: &str,
        now_secs: u64,
    ) -> Result<VerifiedVisualInferenceInput> {
        self.prune_expired(now_secs);
        let entry = self
            .active
            .iter()
            .find(|entry| entry.input_id == input_id)
            .ok_or_else(|| invalid("visual media expired before inference"))?;
        let authorization = entry
            .inference_authorization
            .as_ref()
            .ok_or_else(|| invalid("additional visual inference recipient is not authorized"))?;
        let source = self
            .sources
            .get(&SourceIdentity::from_key(&entry.source_key))
            .ok_or_else(|| invalid("visual inference source state is unavailable"))?;
        if source.revoked
            || source.generation != entry.source_key.source_generation
            || source.revoke_epoch != entry.revoke_epoch
        {
            return Err(invalid("visual inference source was revoked"));
        }
        Ok(VerifiedVisualInferenceInput {
            input_id: entry.input_id.clone(),
            source_key: entry.source_key.clone(),
            source_kind: entry.source_kind,
            scope: entry.scope.clone(),
            time: entry.time,
            revoke_epoch: entry.revoke_epoch,
            retention: entry.retention,
            authorization_generation: entry.authorization_generation,
            capture_context: entry.capture_context.clone(),
            recipient_id: authorization.recipient_id.clone(),
            media_parts: entry.parts.clone(),
        })
    }

    pub(crate) fn independent_episode_intake(
        &mut self,
        input_id: &str,
        now_secs: u64,
    ) -> Result<PerceptionTurnEpisodeIntakeV1> {
        let input = self.inference_input(input_id, now_secs)?;
        let active = self
            .active
            .iter()
            .find(|entry| entry.input_id == input_id)
            .ok_or_else(|| invalid("independent visual episode lost its media owner"))?;
        if active.independent_persisted {
            return Err(invalid("independent visual episode is already persisted"));
        }
        let observation = active
            .observation
            .clone()
            .ok_or_else(|| invalid("independent visual episode has no Beetle observation"))?;
        let episode_id = format!(
            "visual-independent:sha256:{:x}",
            Sha256::digest(
                bm_core::compact_runtime::json::to_vec(&(
                    &input.input_id,
                    &input.source_key,
                    input.revoke_epoch
                ))
                .map_err(|error| invalid(error.to_string()))?
            )
        );
        let mut episode = PerceptionEpisodeEvidenceV1 {
            schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
            memory_space_id: input.scope.memory_space_id,
            subject_id: input.scope.subject_id,
            relationship_id: input.scope.relationship_id,
            source: input.source_key,
            revoke_epoch: input.revoke_epoch,
            episode_id,
            input_id: input.input_id,
            modality: bm_core::memory::PerceptionModality::Visual,
            source_kind: input.source_kind,
            origin_ref: active.source_ref.clone(),
            time: input.time,
            retention_ceiling: input.retention,
            authorization_generation: active.authorization_generation,
            audio_free_video_sha256: active.audio_free_video_sha256.clone(),
            observation: Some(observation),
            delivery: None,
            media: None,
        };
        let media_bytes = if active.retain_media {
            if input.media_parts.len() != 1
                || input.media_parts[0].bytes().len() > self.budget.max_durable_media_bytes
            {
                return Err(invalid("independent visual media shape is not admissible"));
            }
            let part = &input.media_parts[0];
            let bytes = part.bytes().to_vec();
            episode.media = Some(PerceptionMediaOwnerRefV1 {
                key: perception_media_storage_key(&episode.key()?),
                sha256: format!("sha256:{:x}", Sha256::digest(&bytes)),
                mime: part.mime.clone(),
                byte_len: bytes.len(),
            });
            Some(bytes)
        } else {
            None
        };
        episode.validate_contract()?;
        Ok(PerceptionTurnEpisodeIntakeV1 {
            episode,
            media_bytes,
        })
    }

    pub(crate) fn mark_independent_persisted(&mut self, input_id: &str) -> Result<()> {
        let entry = self
            .active
            .iter_mut()
            .find(|entry| entry.input_id == input_id)
            .ok_or_else(|| {
                invalid("independent visual source expired before persistence acknowledgement")
            })?;
        if entry.observation.is_none() {
            return Err(invalid("independent visual source lacks observation"));
        }
        entry.independent_persisted = true;
        for taints in self.tainted_turns.values_mut() {
            for taint in taints.iter_mut().filter(|taint| taint.input_id == input_id) {
                taint.independent_persisted = true;
            }
        }
        Ok(())
    }

    pub(crate) fn register_host(
        &mut self,
        host_id: String,
        device_id: Option<String>,
    ) -> Result<PerceptionHostHandle> {
        valid_id(&host_id, "host_id")?;
        if let Some(id) = &device_id {
            valid_id(id, "device_id")?;
        }
        let registration_key = (host_id.clone(), device_id.clone());
        if self.hosts.contains_key(&registration_key) {
            return Err(invalid("host/device is already registered in this Runtime"));
        }
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret)
            .map_err(|_| invalid("host registration secret is unavailable"))?;
        self.hosts.insert(
            registration_key,
            RegisteredHost {
                device_id: device_id.clone(),
                secret,
            },
        );
        Ok(PerceptionHostHandle {
            host_id,
            device_id,
            secret,
        })
    }

    pub(crate) fn set_tool_registry(
        &mut self,
        handle: &PerceptionHostHandle,
        snapshot: VisualToolRegistrySnapshot,
    ) -> Result<()> {
        self.validate_handle(handle)?;
        let capability = &snapshot.capability;
        capability.validate_contract()?;
        if capability.state == PerceptionCapabilityState::Available
            && !snapshot.user_consent_attested
        {
            return Err(invalid(
                "available visual tool lacks host-attested permission",
            ));
        }
        if capability.host_id != handle.host_id
            || handle.device_id.as_deref() != Some(capability.device_id.as_str())
        {
            return Err(invalid(
                "capability does not belong to the registered host device",
            ));
        }
        let updated_host_id = capability.host_id.clone();
        let updated_device_id = capability.device_id.clone();
        let updated_sensor_id = capability.sensor_id.clone();
        let updated_state = capability.state;
        let index = self.tool_registry.iter().position(|old| {
            let old = &old.capability;
            old.host_id == capability.host_id
                && old.device_id == capability.device_id
                && old.sensor_id == capability.sensor_id
        });
        let changed_existing_sensor = index.is_some();
        if let Some(index) = index {
            let old = &self.tool_registry[index].capability;
            if capability.tool_registry_revision <= old.tool_registry_revision
                || capability.authorization_generation < old.authorization_generation
            {
                return Err(invalid("capability or authorization revision regressed"));
            }
            self.tool_registry[index] = snapshot;
        } else {
            self.tool_registry.push(snapshot);
        }
        if changed_existing_sensor || updated_state != PerceptionCapabilityState::Available {
            self.revoke_sensor_sources(&updated_host_id, &updated_device_id, &updated_sensor_id);
        }
        Ok(())
    }

    pub(crate) fn capabilities(&self) -> Vec<PerceptionCapabilitySnapshot> {
        self.tool_registry
            .iter()
            .map(|entry| entry.capability.clone())
            .collect()
    }

    pub(crate) fn visual_views(&mut self, now_secs: u64) -> Vec<VisualView> {
        self.prune_expired(now_secs);
        self.active
            .iter()
            .filter(|entry| {
                entry.delivery_attested
                    && self
                        .sources
                        .get(&SourceIdentity::from_key(&entry.source_key))
                        .is_some_and(|epoch| {
                            !epoch.revoked && epoch.revoke_epoch == entry.revoke_epoch
                        })
            })
            .map(|entry| entry.view.clone())
            .collect()
    }

    pub(crate) fn submit_visual(
        &mut self,
        handle: &PerceptionHostHandle,
        input: PerceptionInputEnvelope<VisualInput>,
        retention: PerceptionRetentionCeiling,
        position: VisualTurnPosition,
        capture_context: Option<VisualCaptureContext>,
        now_secs: u64,
    ) -> Result<VisualSubmissionReport> {
        self.validate_handle(handle)?;
        input.validate_contract()?;
        if input.source.key.host_id != handle.host_id
            || input.source.key.device_id != handle.device_id
        {
            return Err(invalid(
                "visual source is outside the registered host device",
            ));
        }
        let media_sha256 = input
            .payload
            .media_parts()
            .iter()
            .map(|part| part.sha256.to_string())
            .collect::<Vec<_>>();
        let video_sha256 = match &input.payload {
            VisualInput::Video(video) => Some(video.media.sha256.as_str()),
            _ => None,
        };
        self.check_source_authorization(&input, retention, &media_sha256, video_sha256)?;
        if let Some(context) = &capture_context {
            context.validate_contract()?;
            if input.source.kind != PerceptionSourceKind::HostVisualObservation
                || context.source_key != input.source.key
                || input.time.observed_at_unix_ms != Some(context.captured_at_unix_ms)
                || input.scope.turn_id.as_deref() != context.active_interaction_turn_id.as_deref()
            {
                return Err(invalid(
                    "capture context differs from the admitted visual source",
                ));
            }
        }
        if input.source.kind == PerceptionSourceKind::HostVisualObservation {
            let PerceptionSourceRef::Sensor { sensor_id } = &input.source.source_ref else {
                return Err(invalid("host visual source lacks sensor identity"));
            };
            let form = match &input.payload {
                VisualInput::Image(_) => VisualCaptureForm::Image,
                VisualInput::Video(_) => VisualCaptureForm::Video,
                VisualInput::FrameStream(_) => VisualCaptureForm::FrameStream,
            };
            if !self.tool_registry.iter().any(|snapshot| {
                let capability = &snapshot.capability;
                capability.host_id == handle.host_id
                    && handle.device_id.as_deref() == Some(capability.device_id.as_str())
                    && capability.sensor_id == *sensor_id
                    && capability.state == PerceptionCapabilityState::Available
                    && snapshot.user_consent_attested
                    && capability.visual_forms.contains(&form)
            }) {
                return Err(invalid(
                    "host visual source has no current available capability",
                ));
            }
        }
        if matches!(
            position,
            VisualTurnPosition::AfterAssistantMessages { completed_count: 0 }
        ) || (matches!(position, VisualTurnPosition::AfterAssistantMessages { .. })
            != input.scope.step_id.is_some())
            || (input.scope.turn_id.is_none()
                && position != VisualTurnPosition::BeforeFirstAssistant)
        {
            return Err(invalid(
                "visual turn position does not match its step binding",
            ));
        }
        self.prune_expired(now_secs);
        if self
            .active
            .iter()
            .any(|entry| entry.input_id == input.input_id)
        {
            return Err(invalid("visual input_id has already been admitted"));
        }
        let source = SourceIdentity::from_key(&input.source.key);
        let authorization_generation = self
            .source_authorizations
            .get(&source)
            .map_or(0, |grant| grant.authorization_generation);
        let sensor_id = match &input.source.source_ref {
            PerceptionSourceRef::Sensor { sensor_id } => Some(sensor_id.clone()),
            _ => None,
        };
        let audio_free_video_sha256 = self
            .source_authorizations
            .get(&source)
            .and_then(|authorization| authorization.audio_free_video_sha256.clone());
        let epoch = self.sources.entry(source).or_insert(SourceEpoch {
            generation: input.source.key.source_generation,
            revoke_epoch: input.revoke_epoch,
            revoked: false,
            kind: Some(input.source.kind),
            sensor_id: sensor_id.clone(),
        });
        if input.revoke_epoch != epoch.revoke_epoch
            || input.source.key.source_generation < epoch.generation
            || (epoch.revoked && input.source.key.source_generation <= epoch.generation)
            || epoch.kind.is_some_and(|kind| kind != input.source.kind)
            || epoch.sensor_id != sensor_id
        {
            return Err(invalid(
                "visual input uses a revoked or stale source generation",
            ));
        }
        epoch.generation = input.source.key.source_generation;
        epoch.revoked = false;
        epoch.kind = Some(input.source.kind);
        let view = VisualView::from_input(&input)?;
        let parts: Vec<ProviderVisualPart> = input
            .payload
            .media_parts()
            .into_iter()
            .map(|part| ProviderVisualPart {
                input_id: input.input_id.clone(),
                source_key: input.source.key.clone(),
                source_kind: input.source.kind,
                ordinal: part.ordinal,
                step_id: input.scope.step_id.clone(),
                mime: part.mime.to_string(),
                sha256: part.sha256.to_string(),
                frame_sequence: part.frame_sequence,
                observed_at_unix_ms: part.observed_at_unix_ms,
                bytes: Arc::from(part.bytes),
            })
            .collect();
        if parts.len() > self.budget.max_frames_per_stream {
            return Err(invalid(
                "visual input exceeds Runtime stream frame capacity",
            ));
        }
        let media_bytes = parts.iter().map(|part| part.bytes.len()).sum::<usize>();
        if media_bytes > self.budget.max_runtime_media_bytes {
            return Err(invalid("visual input exceeds Runtime media capacity"));
        }
        let mut evicted_input_ids = Vec::new();
        while self.media_bytes.saturating_add(media_bytes) > self.budget.max_runtime_media_bytes
            || self.active.len() >= MAX_ACTIVE_INPUTS
        {
            let Some(old) = self.active.pop_front() else {
                return Err(invalid("visual Runtime media capacity is unavailable"));
            };
            self.media_bytes = self.media_bytes.saturating_sub(old.media_bytes);
            evicted_input_ids.push(old.input_id);
        }
        self.remove_packets_using_inputs(&evicted_input_ids);
        self.next_revision = self.next_revision.saturating_add(1);
        let revision = self.next_revision;
        let input_id = input.input_id.clone();
        self.active.push_back(ActiveVisual {
            input_id: input_id.clone(),
            scope: input.scope,
            time: input.time,
            source_kind: input.source.kind,
            source_key: input.source.key,
            source_ref: input.source.source_ref,
            revoke_epoch: input.revoke_epoch,
            view,
            parts,
            retention,
            authorization_generation,
            position,
            revision,
            admitted_at_secs: now_secs,
            media_bytes,
            capture_context: capture_context.clone(),
            audio_free_video_sha256,
            inference_authorization: None,
            observation: None,
            retain_media: false,
            independent_persisted: false,
            delivery_attested: false,
            delivery_turn_id: None,
        });
        self.media_bytes = self.media_bytes.saturating_add(media_bytes);
        let taint_item = self.active.back().and_then(|entry| {
            entry.scope.turn_id.as_ref().map(|turn_id| {
                (
                    turn_id.clone(),
                    TaintedVisual {
                        input_id: entry.input_id.clone(),
                        source_key: entry.source_key.clone(),
                        source_kind: entry.source_kind,
                        source_ref: entry.source_ref.clone(),
                        scope: entry.scope.clone(),
                        time: entry.time,
                        revoke_epoch: entry.revoke_epoch,
                        retention,
                        authorization_generation: entry.authorization_generation,
                        position,
                        delivery: None,
                        revoked: false,
                        observation: None,
                        retain_media: false,
                        audio_free_video_sha256: entry.audio_free_video_sha256.clone(),
                        independent_persisted: false,
                    },
                )
            })
        });
        if let Some((turn_id, taint)) = taint_item {
            let max_turns = self.budget.max_tracked_turns;
            let ttl_secs = self.budget.turn_state_ttl_secs;
            let (slot, evicted_turns) = self
                .tainted_turns
                .get_or_insert_default_bounded(&turn_id, now_secs, max_turns, ttl_secs);
            if let Some(taints) = slot {
                taints.push(taint);
            }
            self.remove_packets_for_turns(&evicted_turns);
        }
        Ok(VisualSubmissionReport {
            input_id,
            revision,
            admitted_media_bytes: media_bytes,
            evicted_input_ids,
        })
    }

    pub(crate) fn prepare_turn(
        &mut self,
        session_id: &str,
        turn_id: &str,
        since_revision: u64,
        now_secs: u64,
    ) -> Result<Option<ProviderVisualDeliveryPacket>> {
        self.prune_expired(now_secs);
        let selected: Vec<&ActiveVisual> = self
            .active
            .iter()
            .filter(|entry| {
                entry.revision > since_revision
                    && entry.scope.session_id == session_id
                    && entry
                        .scope
                        .turn_id
                        .as_deref()
                        .is_none_or(|bound| bound == turn_id)
            })
            .collect();
        if selected.is_empty() {
            return Ok(None);
        }
        let first_source = &selected[0].source_key;
        if selected.iter().any(|entry| {
            entry.source_key.host_id != first_source.host_id
                || entry.source_key.device_id != first_source.device_id
        }) {
            return Err(invalid(
                "one visual delivery packet cannot span multiple host devices",
            ));
        }
        let new_taints: Vec<TaintedVisual> = selected
            .iter()
            .map(|entry| TaintedVisual {
                input_id: entry.input_id.clone(),
                source_key: entry.source_key.clone(),
                source_kind: entry.source_kind,
                source_ref: entry.source_ref.clone(),
                scope: entry.scope.clone(),
                time: entry.time,
                revoke_epoch: entry.revoke_epoch,
                retention: entry.retention,
                authorization_generation: entry.authorization_generation,
                position: entry.position,
                delivery: None,
                revoked: false,
                observation: entry.observation.clone(),
                retain_media: entry.retain_media,
                audio_free_video_sha256: entry.audio_free_video_sha256.clone(),
                independent_persisted: entry.independent_persisted,
            })
            .collect();
        let revision = selected
            .iter()
            .map(|entry| entry.revision)
            .max()
            .unwrap_or(0);
        let parts: Vec<ProviderVisualPart> = selected
            .iter()
            .flat_map(|entry| entry.parts.iter().cloned())
            .collect();
        let max_turns = self.budget.max_tracked_turns;
        let ttl_secs = self.budget.turn_state_ttl_secs;
        let (slot, evicted_turns) = self
            .tainted_turns
            .get_or_insert_default_bounded(turn_id, now_secs, max_turns, ttl_secs);
        if let Some(taints) = slot {
            for new_taint in new_taints {
                if !taints
                    .iter()
                    .any(|taint| taint.input_id == new_taint.input_id)
                {
                    taints.push(new_taint);
                }
            }
        }
        self.remove_packets_for_turns(&evicted_turns);
        let packet_id = packet_digest(turn_id, revision, &parts);
        if !self.packets.contains_key(&packet_id) && self.packets.len() >= MAX_PREPARED_PACKETS {
            return Err(invalid("visual delivery packet capacity is exhausted"));
        }
        let packet = ProviderVisualDeliveryPacket {
            packet_id: packet_id.clone(),
            turn_id: turn_id.to_string(),
            revision,
            parts,
        };
        self.packets
            .entry(packet_id)
            .or_insert_with(|| PreparedPacket {
                packet: packet.clone(),
                level: VisualDeliveryProofLevel::SdkPrepared,
                receipt_sha256: None,
                final_request_sha256: None,
                response_sha256: None,
            });
        Ok(Some(packet))
    }

    pub(crate) fn attest_host_send(
        &mut self,
        handle: &PerceptionHostHandle,
        receipt: HostVisualDeliveryReceipt,
        now_secs: u64,
    ) -> Result<VisualDeliveryProof> {
        self.validate_handle(handle)?;
        self.prune_expired(now_secs);
        let prepared = self
            .packets
            .get(&receipt.packet_id)
            .ok_or_else(|| invalid("visual delivery packet is unknown or expired"))?;
        if prepared.packet.turn_id != receipt.turn_id
            || prepared.packet.parts.len() != receipt.ordered_parts.len()
            || !valid_sha256(&receipt.final_request_sha256)
            || receipt.final_request_body.is_empty()
            || receipt.final_request_body.len() > self.budget.max_final_request_bytes
            || receipt.final_request_sha256
                != format!("sha256:{:x}", Sha256::digest(&receipt.final_request_body))
        {
            return Err(invalid(
                "visual delivery receipt does not match the prepared packet",
            ));
        }
        let mut hasher = Sha256::new();
        hasher.update(receipt.final_request_sha256.as_bytes());
        let mut last_position: Option<(usize, usize)> = None;
        let mut total_sent_media_bytes = 0usize;
        let mut sent_media_by_input: HashMap<String, Vec<String>> = HashMap::new();
        for (expected, sent) in prepared.packet.parts.iter().zip(&receipt.ordered_parts) {
            if expected.input_id != sent.input_id
                || expected.source_key != sent.source_key
                || expected.ordinal != sent.ordinal
                || expected.step_id != sent.step_id
                || expected.sha256 != sent.parent_sha256
                || expected.source_key.host_id != handle.host_id
                || expected.source_key.device_id != handle.device_id
                || sent.sent_bytes.is_empty()
                || sent.sent_bytes.len() > self.budget.max_runtime_media_bytes
            {
                return Err(invalid("visual sent part differs from the prepared source"));
            }
            total_sent_media_bytes = total_sent_media_bytes
                .checked_add(sent.sent_bytes.len())
                .ok_or_else(|| invalid("visual receipt media size overflow"))?;
            if total_sent_media_bytes > self.budget.max_runtime_media_bytes {
                return Err(invalid("visual receipt media exceeds the runtime limit"));
            }
            let position = (sent.message_index, sent.content_index);
            if last_position.is_some_and(|previous| position <= previous) {
                return Err(invalid(
                    "visual sent positions must be in exact request order",
                ));
            }
            last_position = Some(position);
            let source = SourceIdentity::from_key(&sent.source_key);
            let Some(epoch) = self.sources.get(&source) else {
                return Err(invalid("visual source state is unavailable"));
            };
            if epoch.revoked || epoch.generation != sent.source_key.source_generation {
                return Err(invalid("visual source was revoked before host receipt"));
            }
            let current = self.active.iter().any(|entry| {
                entry.input_id == sent.input_id
                    && entry.source_key == sent.source_key
                    && entry.revoke_epoch == epoch.revoke_epoch
            });
            if !current {
                return Err(invalid(
                    "visual media expired or was evicted before host receipt",
                ));
            }
            match expected.source_kind {
                PerceptionSourceKind::HumanUserSharedMedia => {
                    if sent.wire_role != ProviderVisualWireRole::User || sent.synthetic_user_role {
                        return Err(invalid(
                            "user-shared visual must remain a real user message",
                        ));
                    }
                    let entry = self
                        .active
                        .iter()
                        .find(|entry| {
                            entry.input_id == sent.input_id && entry.source_key == sent.source_key
                        })
                        .ok_or_else(|| invalid("user visual source expired before delivery"))?;
                    let binding = self
                        .source_authorizations
                        .get(&SourceIdentity::from_key(&sent.source_key))
                        .and_then(|grant| grant.user_attachment.as_ref())
                        .ok_or_else(|| invalid("user visual attachment binding was revoked"))?;
                    if entry.scope.turn_id.as_deref() != Some(binding.turn_id.as_str())
                        || sent.message_index != binding.input_message_index
                    {
                        return Err(invalid("user visual part is not on its canonical message"));
                    }
                }
                PerceptionSourceKind::HostVisualObservation => {
                    if (sent.wire_role == ProviderVisualWireRole::User) != sent.synthetic_user_role
                    {
                        return Err(invalid(
                            "host visual wire role needs exact synthetic marker",
                        ));
                    }
                }
                PerceptionSourceKind::HostStructuredObservation => {
                    return Err(invalid("structured input is not a visual media part"));
                }
            }
            let actual = format!("sha256:{:x}", Sha256::digest(&sent.sent_bytes));
            if actual != expected.sha256 && sent.transform_steps.is_empty() {
                return Err(invalid(
                    "changed media needs a declared host transformation",
                ));
            }
            if sent.transform_steps.len() > 16
                || sent
                    .transform_steps
                    .iter()
                    .any(|step| step.is_empty() || step.len() > 160)
            {
                return Err(invalid("host transformation descriptor is invalid"));
            }
            hasher.update(sent.input_id.as_bytes());
            hasher.update(sent.message_index.to_be_bytes());
            hasher.update(sent.content_index.to_be_bytes());
            hasher.update([match sent.wire_role {
                ProviderVisualWireRole::User => 1,
                ProviderVisualWireRole::Tool => 2,
            }]);
            hasher.update([u8::from(sent.synthetic_user_role)]);
            if let Some(step_id) = &sent.step_id {
                hasher.update(step_id.as_bytes());
            }
            hasher.update(sent.parent_sha256.as_bytes());
            hasher.update(actual.as_bytes());
            sent_media_by_input
                .entry(sent.input_id.clone())
                .or_default()
                .push(actual);
            for step in &sent.transform_steps {
                hasher.update(step.as_bytes());
            }
        }
        let digest = format!("sha256:{:x}", hasher.finalize());
        if prepared.level != VisualDeliveryProofLevel::SdkPrepared {
            if prepared.receipt_sha256.as_deref() == Some(digest.as_str()) {
                return Ok(VisualDeliveryProof {
                    packet_id: receipt.packet_id,
                    turn_id: receipt.turn_id,
                    level: prepared.level,
                    receipt_sha256: prepared.receipt_sha256.clone(),
                });
            }
            return Err(invalid("visual delivery receipt cannot be replaced"));
        }
        let prepared = self
            .packets
            .get_mut(&receipt.packet_id)
            .ok_or_else(|| invalid("visual delivery packet disappeared"))?;
        prepared.level = VisualDeliveryProofLevel::HostAttested;
        prepared.receipt_sha256 = Some(digest.clone());
        prepared.final_request_sha256 = Some(receipt.final_request_sha256.clone());
        for entry in &mut self.active {
            if sent_media_by_input.contains_key(&entry.input_id) {
                entry.delivery_attested = true;
                entry.delivery_turn_id = Some(receipt.turn_id.clone());
            }
        }
        if let Some(taints) = self.tainted_turns.get_mut(&receipt.turn_id) {
            for taint in taints {
                if let Some(sent_digests) = sent_media_by_input.get(&taint.input_id) {
                    let sent_media_sha256 = if sent_digests.len() == 1 {
                        sent_digests[0].clone()
                    } else {
                        let mut media_hasher = Sha256::new();
                        for sent_digest in sent_digests {
                            media_hasher.update(sent_digest.as_bytes());
                        }
                        format!("sha256:{:x}", media_hasher.finalize())
                    };
                    taint.delivery = Some(PerceptionDeliveryEvidenceV1 {
                        input_id: taint.input_id.clone(),
                        packet_id: receipt.packet_id.clone(),
                        turn_id: receipt.turn_id.clone(),
                        final_request_sha256: receipt.final_request_sha256.clone(),
                        sent_media_sha256,
                        receipt_sha256: digest.clone(),
                    });
                }
            }
        }
        Ok(VisualDeliveryProof {
            packet_id: receipt.packet_id,
            turn_id: receipt.turn_id,
            level: VisualDeliveryProofLevel::HostAttested,
            receipt_sha256: Some(digest),
        })
    }

    pub(crate) fn turn_sources(
        &mut self,
        turn_id: &str,
        now_secs: u64,
    ) -> Vec<(
        PerceptionSourceKey,
        PerceptionRetentionCeiling,
        Option<String>,
    )> {
        self.prune_expired(now_secs);
        self.tainted_turns
            .get(turn_id)
            .into_iter()
            .flat_map(|taints| taints.iter())
            .map(|taint| {
                (
                    taint.source_key.clone(),
                    taint.retention,
                    if taint.revoked {
                        None
                    } else {
                        taint
                            .delivery
                            .as_ref()
                            .map(|delivery| delivery.receipt_sha256.clone())
                    },
                )
            })
            .collect()
    }

    pub(crate) fn turn_episode_candidates(
        &mut self,
        turn_id: &str,
        now_secs: u64,
    ) -> Result<VisualTurnEpisodeCandidates> {
        let Some(taints) = self.tainted_turns.get(turn_id) else {
            return Ok((None, Vec::new()));
        };
        let retention = taints
            .iter()
            .map(|taint| taint.retention)
            .min()
            .ok_or_else(|| invalid("visual turn has an empty source lineage"))?;
        if self.suppressed_turns.contains_key(turn_id)
            || taints.iter().any(|taint| {
                taint.revoked
                    || taint.delivery.is_none()
                    || (taint.retention.permits_durable_semantic()
                        && self
                            .source_authorizations
                            .get(&SourceIdentity::from_key(&taint.source_key))
                            .is_none_or(|grant| {
                                grant.source_key != taint.source_key
                                    || grant.revoke_epoch != taint.revoke_epoch
                                    || taint.retention > grant.retention_ceiling
                            }))
            })
        {
            let max_turns = self.budget.max_tracked_turns;
            let ttl_secs = self.budget.turn_state_ttl_secs;
            self.suppressed_turns.insert_or_touch(
                turn_id.into(),
                (),
                now_secs,
                max_turns,
                ttl_secs,
            );
            return Ok((Some(PerceptionRetentionCeiling::CurrentTurn), Vec::new()));
        }
        if !retention.permits_durable_semantic() {
            return Ok((Some(retention), Vec::new()));
        }
        let mut episodes = Vec::with_capacity(taints.len());
        for taint in taints {
            let delivery = taint
                .delivery
                .clone()
                .ok_or_else(|| invalid("durable visual reply lacks a verified host receipt"))?;
            let mut hasher = Sha256::new();
            hasher.update(turn_id.as_bytes());
            hasher.update(taint.input_id.as_bytes());
            hasher.update(taint.source_key.host_id.as_bytes());
            hasher.update(taint.source_key.source_id.as_bytes());
            let episode_id = format!("visual:sha256:{:x}", hasher.finalize());
            let mut episode = PerceptionEpisodeEvidenceV1 {
                schema_version: PERCEPTION_EPISODE_SCHEMA_VERSION,
                memory_space_id: taint.scope.memory_space_id.clone(),
                subject_id: taint.scope.subject_id.clone(),
                relationship_id: taint.scope.relationship_id.clone(),
                source: taint.source_key.clone(),
                revoke_epoch: taint.revoke_epoch,
                episode_id,
                input_id: taint.input_id.clone(),
                modality: bm_core::memory::PerceptionModality::Visual,
                source_kind: taint.source_kind,
                origin_ref: taint.source_ref.clone(),
                time: taint.time,
                retention_ceiling: taint.retention,
                authorization_generation: taint.authorization_generation,
                audio_free_video_sha256: taint.audio_free_video_sha256.clone(),
                observation: (!taint.independent_persisted)
                    .then(|| taint.observation.clone())
                    .flatten(),
                delivery: Some(delivery),
                media: None,
            };
            let media_bytes = if taint.retain_media && !taint.independent_persisted {
                let active = self
                    .active
                    .iter()
                    .find(|entry| {
                        entry.input_id == taint.input_id
                            && entry.source_key == taint.source_key
                            && entry.revoke_epoch == taint.revoke_epoch
                    })
                    .ok_or_else(|| {
                        invalid("durable visual media expired before canonical intake")
                    })?;
                if active.parts.len() != 1
                    || active.parts[0].bytes().len() > self.budget.max_durable_media_bytes
                {
                    return Err(invalid("durable visual media shape is not admissible"));
                }
                let part = &active.parts[0];
                let bytes = part.bytes().to_vec();
                episode.media = Some(PerceptionMediaOwnerRefV1 {
                    key: perception_media_storage_key(&episode.key()?),
                    sha256: format!("sha256:{:x}", Sha256::digest(&bytes)),
                    mime: part.mime.clone(),
                    byte_len: bytes.len(),
                });
                Some(bytes)
            } else {
                None
            };
            episode.validate_contract()?;
            episodes.push((
                PerceptionTurnEpisodeIntakeV1 {
                    episode,
                    media_bytes,
                },
                taint.position.completed_count(),
            ));
        }
        Ok((Some(retention), episodes))
    }

    pub(crate) fn mark_provider_response(
        &mut self,
        handle: &PerceptionHostHandle,
        packet_id: &str,
        final_request_sha256: &str,
        response_body: Vec<u8>,
    ) -> Result<VisualDeliveryProof> {
        self.validate_handle(handle)?;
        if response_body.is_empty() || response_body.len() > MAX_PROVIDER_RESPONSE_BYTES {
            return Err(invalid(
                "provider response exceeds the bounded receipt size",
            ));
        }
        let response_sha256 = format!("sha256:{:x}", Sha256::digest(&response_body));
        let packet = self
            .packets
            .get_mut(packet_id)
            .ok_or_else(|| invalid("visual delivery packet is unavailable"))?;
        if packet.packet.parts.iter().any(|part| {
            part.source_key.host_id != handle.host_id
                || part.source_key.device_id != handle.device_id
        }) {
            return Err(invalid(
                "provider response is outside the registered host device",
            ));
        }
        if packet.final_request_sha256.as_deref() != Some(final_request_sha256) {
            return Err(invalid(
                "provider response request differs from host receipt",
            ));
        }
        if packet.level == VisualDeliveryProofLevel::ProviderResponded {
            if packet.response_sha256.as_ref() == Some(&response_sha256) {
                return Ok(VisualDeliveryProof {
                    packet_id: packet_id.to_string(),
                    turn_id: packet.packet.turn_id.clone(),
                    level: VisualDeliveryProofLevel::ProviderResponded,
                    receipt_sha256: packet.receipt_sha256.clone(),
                });
            }
            return Err(invalid("provider response cannot be replaced"));
        }
        if packet.level != VisualDeliveryProofLevel::HostAttested {
            return Err(invalid(
                "provider response cannot replace missing host receipt",
            ));
        }
        packet.level = VisualDeliveryProofLevel::ProviderResponded;
        packet.response_sha256 = Some(response_sha256);
        Ok(VisualDeliveryProof {
            packet_id: packet_id.to_string(),
            turn_id: packet.packet.turn_id.clone(),
            level: VisualDeliveryProofLevel::ProviderResponded,
            receipt_sha256: packet.receipt_sha256.clone(),
        })
    }

    pub(crate) fn clear_session(&mut self) -> Vec<VisualSourceRevocation> {
        let mut revoked = self
            .sources
            .iter_mut()
            .map(|(key, source)| {
                source.revoke_epoch = source.revoke_epoch.saturating_add(1);
                source.revoked = true;
                VisualSourceRevocation {
                    host_id: key.host_id.clone(),
                    device_id: key.device_id.clone(),
                    source_id: key.source_id.clone(),
                    prior_source_generation: source.generation,
                    revoke_epoch: source.revoke_epoch,
                }
            })
            .collect::<Vec<_>>();
        revoked.compact_sort_by(|left, right| {
            (&left.host_id, &left.device_id, &left.source_id).cmp(&(
                &right.host_id,
                &right.device_id,
                &right.source_id,
            ))
        });
        self.active.clear();
        self.packets.clear();
        self.source_authorizations.clear();
        self.ephemeral_turns.clear();
        self.replay_receipts.clear();
        self.external_content_manifests.clear();
        self.tainted_turns.clear();
        self.media_bytes = 0;
        revoked
    }

    pub(crate) fn revoke_all_current_visual_sources(
        &mut self,
        unavailable_capabilities: Vec<PerceptionCapabilitySnapshot>,
    ) -> Result<Vec<VisualSourceRevocation>> {
        if unavailable_capabilities.len() != self.tool_registry.len() {
            return Err(invalid(
                "global visual revoke must cover every registered sensor",
            ));
        }
        let mut seen = HashSet::new();
        for capability in &unavailable_capabilities {
            capability.validate_contract()?;
            if capability.state == PerceptionCapabilityState::Available
                || !seen.insert((
                    capability.host_id.clone(),
                    capability.device_id.clone(),
                    capability.sensor_id.clone(),
                ))
            {
                return Err(invalid(
                    "global visual revoke contains available or duplicate sensor",
                ));
            }
            let old = self
                .tool_registry
                .iter()
                .map(|snapshot| &snapshot.capability)
                .find(|old| {
                    old.host_id == capability.host_id
                        && old.device_id == capability.device_id
                        && old.sensor_id == capability.sensor_id
                })
                .ok_or_else(|| invalid("global visual revoke contains an unregistered sensor"))?;
            if capability.tool_registry_revision <= old.tool_registry_revision
                || capability.authorization_generation < old.authorization_generation
            {
                return Err(invalid(
                    "global visual revoke revision or authorization regressed",
                ));
            }
        }
        for capability in unavailable_capabilities {
            let snapshot = self
                .tool_registry
                .iter_mut()
                .find(|snapshot| {
                    snapshot.capability.host_id == capability.host_id
                        && snapshot.capability.device_id == capability.device_id
                        && snapshot.capability.sensor_id == capability.sensor_id
                })
                .expect("validated registered sensor");
            snapshot.capability = capability;
            snapshot.user_consent_attested = false;
        }
        Ok(self.clear_session())
    }

    pub(crate) fn revoke_source(
        &mut self,
        handle: &PerceptionHostHandle,
        source_id: &str,
    ) -> Result<u64> {
        self.validate_handle(handle)?;
        valid_id(source_id, "source_id")?;
        let key = SourceIdentity {
            host_id: handle.host_id.clone(),
            device_id: handle.device_id.clone(),
            source_id: source_id.to_string(),
        };
        let epoch = self.sources.entry(key).or_insert(SourceEpoch {
            generation: 0,
            revoke_epoch: 0,
            revoked: false,
            kind: None,
            sensor_id: None,
        });
        epoch.revoke_epoch = epoch.revoke_epoch.saturating_add(1);
        epoch.revoked = true;
        let new_epoch = epoch.revoke_epoch;
        self.source_authorizations.remove(&SourceIdentity {
            host_id: handle.host_id.clone(),
            device_id: handle.device_id.clone(),
            source_id: source_id.to_string(),
        });
        self.mark_source_taints_revoked(&handle.host_id, &handle.device_id, source_id);
        self.remove_source_inputs(&handle.host_id, &handle.device_id, source_id);
        self.ephemeral_turns.retain(|turn| {
            !turn.source_keys.iter().any(|key| {
                key.host_id == handle.host_id
                    && key.device_id == handle.device_id
                    && key.source_id == source_id
            })
        });
        Ok(new_epoch)
    }

    fn revoke_sensor_sources(&mut self, host_id: &str, device_id: &str, sensor_id: &str) {
        let ids: Vec<String> = self
            .sources
            .iter()
            .filter(|(key, epoch)| {
                key.host_id == host_id
                    && key.device_id.as_deref() == Some(device_id)
                    && epoch.kind == Some(PerceptionSourceKind::HostVisualObservation)
                    && epoch.sensor_id.as_deref() == Some(sensor_id)
            })
            .map(|(key, _)| key.source_id.clone())
            .collect();
        for source_id in ids {
            let key = SourceIdentity {
                host_id: host_id.to_string(),
                device_id: Some(device_id.to_string()),
                source_id: source_id.clone(),
            };
            if let Some(epoch) = self.sources.get_mut(&key) {
                if !epoch.revoked {
                    epoch.revoke_epoch = epoch.revoke_epoch.saturating_add(1);
                    epoch.revoked = true;
                }
            }
            self.source_authorizations.remove(&key);
            self.mark_source_taints_revoked(host_id, &Some(device_id.to_string()), &source_id);
            self.remove_source_inputs(host_id, &Some(device_id.to_string()), &source_id);
            self.ephemeral_turns.retain(|turn| {
                !turn.source_keys.iter().any(|key| {
                    key.host_id == host_id
                        && key.device_id.as_deref() == Some(device_id)
                        && key.source_id == source_id
                })
            });
        }
    }

    fn remove_source_inputs(&mut self, host_id: &str, device_id: &Option<String>, source_id: &str) {
        self.external_content_manifests.retain(|_, (_, manifest)| {
            !manifest.uses.iter().any(|usage| {
                matches!(usage, TranscriptExternalContentUseV1::Visual { source, .. }
                    if source.source.host_id == host_id
                        && source.source.device_id == *device_id
                        && source.source.source_id == source_id)
            })
        });
        self.active.retain(|entry| {
            let key = &entry.source_key;
            let keep =
                key.host_id != host_id || key.device_id != *device_id || key.source_id != source_id;
            if !keep {
                self.media_bytes = self.media_bytes.saturating_sub(entry.media_bytes);
            }
            keep
        });
        self.packets.retain(|_, packet| {
            !packet.packet.parts.iter().any(|part| {
                part.source_key.host_id == host_id
                    && part.source_key.device_id == *device_id
                    && part.source_key.source_id == source_id
            })
        });
    }

    fn mark_source_taints_revoked(
        &mut self,
        host_id: &str,
        device_id: &Option<String>,
        source_id: &str,
    ) {
        for taints in self.tainted_turns.values_mut() {
            for taint in taints {
                if taint.source_key.host_id == host_id
                    && taint.source_key.device_id == *device_id
                    && taint.source_key.source_id == source_id
                {
                    taint.revoked = true;
                    taint.delivery = None;
                }
            }
        }
    }

    fn prune_expired(&mut self, now_secs: u64) {
        let ttl_secs = self.budget.turn_state_ttl_secs;
        let evicted_tainted = self.tainted_turns.prune_expired(now_secs, ttl_secs);
        self.remove_packets_for_turns(&evicted_tainted);
        self.replay_receipts.prune_expired(now_secs, ttl_secs);
        self.external_content_manifests
            .prune_expired(now_secs, ttl_secs);
        self.ephemeral_finalized_turns
            .prune_expired(now_secs, ttl_secs);
        self.suppressed_turns.prune_expired(now_secs, ttl_secs);
        self.ephemeral_turns.retain(|turn| {
            now_secs.saturating_sub(turn.admitted_at_secs) < self.budget.ephemeral_ttl_secs
        });
        let expired: Vec<String> = self
            .active
            .iter()
            .filter(|entry| {
                now_secs.saturating_sub(entry.admitted_at_secs) >= self.budget.media_ttl_secs
            })
            .map(|entry| entry.input_id.clone())
            .collect();
        if expired.is_empty() {
            return;
        }
        self.active.retain(|entry| {
            let keep = !expired.contains(&entry.input_id);
            if !keep {
                self.media_bytes = self.media_bytes.saturating_sub(entry.media_bytes);
            }
            keep
        });
        self.remove_packets_using_inputs(&expired);
    }

    pub(crate) fn clear_settled_turn(&mut self, turn_id: &str) {
        self.tainted_turns.remove(turn_id);
        self.replay_receipts.remove(turn_id);
        self.external_content_manifests.remove(turn_id);
        self.suppressed_turns.remove(turn_id);
        self.packets
            .retain(|_, packet| packet.packet.turn_id != turn_id);
    }

    pub(crate) fn remember_ephemeral_turn(
        &mut self,
        turn_id: &str,
        messages: Vec<SessionMessage>,
        inherited_source_keys: &[PerceptionSourceKey],
        now_secs: u64,
    ) -> Result<()> {
        self.prune_expired(now_secs);
        if self.ephemeral_finalized_turns.contains_key(turn_id) {
            return Ok(());
        }
        let taints = self.tainted_turns.get(turn_id);
        if taints.is_some_and(|taints| {
            taints.iter().any(|taint| {
                taint.revoked
                    || taint.delivery.is_none()
                    || taint.retention < PerceptionRetentionCeiling::EphemeralSession
            })
        }) {
            return Err(invalid(
                "ephemeral turn has revoked or unverified visual sources",
            ));
        }
        let mut source_keys = taints
            .into_iter()
            .flatten()
            .map(|taint| taint.source_key.clone())
            .collect::<Vec<_>>();
        let mut admitted_at_secs = now_secs;
        for key in inherited_source_keys {
            let origin = self
                .ephemeral_turns
                .iter()
                .find(|turn| turn.source_keys.contains(key))
                .ok_or_else(|| invalid("inherited ephemeral visual source expired"))?;
            admitted_at_secs = admitted_at_secs.min(origin.admitted_at_secs);
            source_keys.push(key.clone());
        }
        source_keys.compact_sort_by(|left, right| {
            (
                &left.host_id,
                &left.device_id,
                &left.source_id,
                left.source_generation,
            )
                .cmp(&(
                    &right.host_id,
                    &right.device_id,
                    &right.source_id,
                    right.source_generation,
                ))
        });
        source_keys.dedup();
        if source_keys.is_empty() {
            return Err(invalid("ephemeral turn lacks visual source lineage"));
        }
        let text_bytes = messages
            .iter()
            .map(|message| message.content.len())
            .sum::<usize>();
        if text_bytes > self.budget.max_ephemeral_text_bytes
            || messages.len() > self.budget.max_ephemeral_messages
        {
            return Err(invalid("ephemeral turn exceeds the in-memory text limit"));
        }
        if self
            .ephemeral_turns
            .iter()
            .any(|turn| turn.turn_id == turn_id)
        {
            return Ok(());
        }
        while self
            .ephemeral_turns
            .iter()
            .map(|turn| turn.messages.len())
            .sum::<usize>()
            .saturating_add(messages.len())
            > self.budget.max_ephemeral_messages
            || self
                .ephemeral_turns
                .iter()
                .map(|turn| turn.text_bytes)
                .sum::<usize>()
                .saturating_add(text_bytes)
                > self.budget.max_ephemeral_text_bytes
        {
            self.ephemeral_turns.pop_front();
        }
        self.ephemeral_turns.push_back(EphemeralVisualTurn {
            turn_id: turn_id.into(),
            source_keys,
            messages,
            text_bytes,
            admitted_at_secs,
        });
        let max_turns = self.budget.max_tracked_turns;
        let ttl_secs = self.budget.turn_state_ttl_secs;
        self.ephemeral_finalized_turns.insert_or_touch(
            turn_id.into(),
            (),
            now_secs,
            max_turns,
            ttl_secs,
        );
        Ok(())
    }

    pub(crate) fn ephemeral_context(
        &mut self,
        now_secs: u64,
    ) -> (Vec<SessionMessage>, Vec<PerceptionSourceKey>) {
        self.prune_expired(now_secs);
        let messages = self
            .ephemeral_turns
            .iter()
            .flat_map(|turn| turn.messages.clone())
            .collect();
        let mut source_keys = self
            .ephemeral_turns
            .iter()
            .flat_map(|turn| turn.source_keys.clone())
            .collect::<Vec<_>>();
        source_keys.compact_sort_by(|left, right| {
            (
                &left.host_id,
                &left.device_id,
                &left.source_id,
                left.source_generation,
            )
                .cmp(&(
                    &right.host_id,
                    &right.device_id,
                    &right.source_id,
                    right.source_generation,
                ))
        });
        source_keys.dedup();
        (messages, source_keys)
    }
}

impl RuntimePerceptionState {
    fn remove_packets_using_inputs(&mut self, input_ids: &[String]) {
        if input_ids.is_empty() {
            return;
        }
        self.packets.retain(|_, packet| {
            !packet
                .packet
                .parts
                .iter()
                .any(|part| input_ids.contains(&part.input_id))
        });
    }

    fn remove_packets_for_turns(&mut self, turn_ids: &[String]) {
        if turn_ids.is_empty() {
            return;
        }
        self.packets
            .retain(|_, packet| !turn_ids.contains(&packet.packet.turn_id));
    }

    fn validate_handle(&self, handle: &PerceptionHostHandle) -> Result<()> {
        let Some(registered) = self
            .hosts
            .get(&(handle.host_id.clone(), handle.device_id.clone()))
        else {
            return Err(invalid("perception host is not registered"));
        };
        if registered.device_id != handle.device_id || registered.secret != handle.secret {
            return Err(invalid(
                "perception host capability does not match registration",
            ));
        }
        Ok(())
    }
}

mod manifest_and_episode_ops;
#[allow(unused_imports)]
use self::manifest_and_episode_ops::hash_framed;
#[allow(unused_imports)]
use self::manifest_and_episode_ops::invalid;
#[allow(unused_imports)]
use self::manifest_and_episode_ops::packet_digest;
#[allow(unused_imports)]
use self::manifest_and_episode_ops::valid_id;
#[allow(unused_imports)]
use self::manifest_and_episode_ops::valid_sha256;

#[cfg(test)]
mod budget_enforcement_tests {
    use super::*;
    use bm_core::memory::{
        PerceptionModality, PerceptionSource, VisualFrame, VisualFrameStream, VisualImage,
        VisualMediaUnit,
    };

    fn tiny_png(len: usize) -> Vec<u8> {
        let mut bytes: Vec<u8> = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f00050001ff89993d1d0000000049454e44ae426082"
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        bytes.resize(len.max(bytes.len()), 0xAB);
        bytes
    }

    #[test]
    fn linux_device_embedded_budget_enforces_16_frame_and_8_mib_runtime_caps() {
        let mut state = RuntimePerceptionState::default();
        state.budget = bm_core::VisualPerceptionRuntimeBudget {
            max_runtime_media_bytes: 8 * 1024 * 1024,
            max_frames_per_stream: 16,
            max_durable_media_bytes: 2 * 1024 * 1024,
            max_final_request_bytes: 16 * 1024 * 1024,
            max_ephemeral_messages: 16,
            max_ephemeral_text_bytes: 32 * 1024,
            media_ttl_secs: 300,
            ephemeral_ttl_secs: 1800,
            max_tracked_turns: 256,
            turn_state_ttl_secs: 1800,
        };
        let handle = state
            .register_host("host-linux".into(), Some("cam-0".into()))
            .unwrap();
        state
            .set_tool_registry(
                &handle,
                VisualToolRegistrySnapshot::new(
                    PerceptionCapabilitySnapshot {
                        host_id: "host-linux".into(),
                        device_id: "cam-0".into(),
                        sensor_id: "camera".into(),
                        tool_id: "cam-tool".into(),
                        tool_registry_revision: 1,
                        authorization_generation: 1,
                        state: PerceptionCapabilityState::Available,
                        unavailable_reason: None,
                        visual_forms: vec![VisualCaptureForm::FrameStream],
                    },
                    PerceptionRetentionCeiling::CurrentTurn,
                    true,
                ),
            )
            .unwrap();

        let make_stream = |input_id: &str, source_id: &str, count: usize, frame_bytes: usize| {
            let key = PerceptionSourceKey {
                subject_incarnation: 1,
                host_id: "host-linux".into(),
                device_id: Some("cam-0".into()),
                source_id: source_id.into(),
                source_generation: 1,
            };
            let img = VisualImage {
                media: VisualMediaUnit::new("image/png", tiny_png(frame_bytes)).unwrap(),
                width: 1,
                height: 1,
                derivation: None,
            };
            let env = PerceptionInputEnvelope {
                input_id: input_id.into(),
                modality: PerceptionModality::Visual,
                source: PerceptionSource {
                    key: key.clone(),
                    kind: PerceptionSourceKind::HostVisualObservation,
                    source_ref: PerceptionSourceRef::Sensor {
                        sensor_id: "camera".into(),
                    },
                },
                scope: PerceptionScope {
                    memory_space_id: "space:owner-default".into(),
                    subject_id: "subject-default".into(),
                    relationship_id: None,
                    session_id: "chat-1".into(),
                    turn_id: Some("turn-1".into()),
                    step_id: None,
                },
                time: PerceptionTime {
                    observed_at_unix_ms: Some(1_000),
                    presented_at_unix_ms: 1_000,
                },
                revoke_epoch: 0,
                payload: VisualInput::FrameStream(VisualFrameStream {
                    stream_id: format!("stream-{source_id}"),
                    stopped: false,
                    frames: (0..count)
                        .map(|idx| VisualFrame {
                            sequence: (idx + 1) as u64,
                            observed_at_unix_ms: 1_000 + idx as u64,
                            image: img.clone(),
                        })
                        .collect(),
                }),
            };
            (key, env)
        };

        let (key_frames, env_frames) = make_stream("in-17-frames", "s-frames", 17, 67);
        state
            .authorize_source(
                &handle,
                VisualSourceAuthorization {
                    source_key: key_frames,
                    source_kind: PerceptionSourceKind::HostVisualObservation,
                    revoke_epoch: 0,
                    authorization_generation: 1,
                    retention_ceiling: PerceptionRetentionCeiling::CurrentTurn,
                    user_consent_attested: true,
                    user_attachment: None,
                    audio_free_video_sha256: None,
                },
            )
            .unwrap();
        let err = state
            .submit_visual(
                &handle,
                env_frames,
                PerceptionRetentionCeiling::CurrentTurn,
                VisualTurnPosition::BeforeFirstAssistant,
                None,
                100,
            )
            .unwrap_err();
        assert!(err.to_string().contains("stream frame capacity"), "{err}");

        let (key_bytes, env_bytes) = make_stream("in-over-8m", "s-bytes", 2, 4 * 1024 * 1024 + 1);
        state
            .authorize_source(
                &handle,
                VisualSourceAuthorization {
                    source_key: key_bytes,
                    source_kind: PerceptionSourceKind::HostVisualObservation,
                    revoke_epoch: 0,
                    authorization_generation: 1,
                    retention_ceiling: PerceptionRetentionCeiling::CurrentTurn,
                    user_consent_attested: true,
                    user_attachment: None,
                    audio_free_video_sha256: None,
                },
            )
            .unwrap();
        let err = state
            .submit_visual(
                &handle,
                env_bytes,
                PerceptionRetentionCeiling::CurrentTurn,
                VisualTurnPosition::BeforeFirstAssistant,
                None,
                100,
            )
            .unwrap_err();
        assert!(err.to_string().contains("Runtime media capacity"), "{err}");
    }
}
