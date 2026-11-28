use std::fmt;
use std::sync::Arc;

use bm_core::memory::{
    PerceptionCapabilitySnapshot, PerceptionEpisodeSourceRef, PerceptionReplayOwnerV1,
    PerceptionRetentionCeiling, PerceptionScope, PerceptionSourceKey, PerceptionSourceKind,
    PerceptionTime, TranscriptInputMessage, VisualCaptureContext,
};
use serde::{Deserialize, Serialize};

#[cfg(not(feature = "target-esp"))]
use crate::store_internal::perception::PerceptionTurnEpisodeIntakeV1;

#[cfg(not(feature = "target-esp"))]
pub(crate) type VisualTurnEpisodeCandidates = (
    Option<PerceptionRetentionCeiling>,
    Vec<(PerceptionTurnEpisodeIntakeV1, u32)>,
);

#[cfg(feature = "target-esp")]
pub(crate) type VisualTurnEpisodeCandidates = (Option<PerceptionRetentionCeiling>, Vec<((), u32)>);

#[derive(Clone)]
#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub struct PerceptionHostHandle {
    pub(super) host_id: String,
    pub(super) device_id: Option<String>,
    pub(super) secret: [u8; 32],
}

impl fmt::Debug for PerceptionHostHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PerceptionHostHandle")
            .field("host_id", &self.host_id)
            .field("device_id", &self.device_id)
            .field("secret", &"[redacted]")
            .finish()
    }
}

impl PerceptionHostHandle {
    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    pub fn device_id(&self) -> Option<&str> {
        self.device_id.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualSubmissionReport {
    pub input_id: String,
    pub revision: u64,
    pub admitted_media_bytes: usize,
    pub evicted_input_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualSourceRevocation {
    pub host_id: String,
    pub device_id: Option<String>,
    pub source_id: String,
    pub prior_source_generation: u64,
    pub revoke_epoch: u64,
}

/// The host's ordered turn position at which the visual step was submitted.
/// A mid-turn position is bound to the same step_id in the media receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualTurnPosition {
    BeforeFirstAssistant,
    AfterAssistantMessages { completed_count: u32 },
}

impl VisualTurnPosition {
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(super) fn completed_count(self) -> u32 {
        match self {
            Self::BeforeFirstAssistant => 0,
            Self::AfterAssistantMessages { completed_count } => completed_count,
        }
    }
}

#[derive(Clone)]
pub struct ProviderVisualPart {
    pub input_id: String,
    pub source_key: PerceptionSourceKey,
    pub source_kind: PerceptionSourceKind,
    pub ordinal: usize,
    pub step_id: Option<String>,
    pub mime: String,
    pub sha256: String,
    pub frame_sequence: Option<u64>,
    pub observed_at_unix_ms: Option<u64>,
    pub(super) bytes: Arc<[u8]>,
}

impl fmt::Debug for ProviderVisualPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderVisualPart")
            .field("input_id", &self.input_id)
            .field("source_key", &self.source_key)
            .field("source_kind", &self.source_kind)
            .field("ordinal", &self.ordinal)
            .field("step_id", &self.step_id)
            .field("mime", &self.mime)
            .field("sha256", &self.sha256)
            .field("byte_len", &self.bytes.len())
            .finish()
    }
}

impl ProviderVisualPart {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Clone, Debug)]
pub struct ProviderVisualDeliveryPacket {
    pub packet_id: String,
    pub turn_id: String,
    pub revision: u64,
    pub parts: Vec<ProviderVisualPart>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum ProviderVisualWireRole {
    User,
    Tool,
}

#[derive(Clone)]
pub struct HostSentVisualPart {
    pub input_id: String,
    pub source_key: PerceptionSourceKey,
    pub ordinal: usize,
    pub step_id: Option<String>,
    pub message_index: usize,
    pub content_index: usize,
    pub wire_role: ProviderVisualWireRole,
    pub synthetic_user_role: bool,
    /// Digest of the SDK-prepared visual part, before any host conversion.
    pub parent_sha256: String,
    /// Exact media bytes in the final host API request, before Provider internals.
    pub sent_bytes: Vec<u8>,
    /// Declared host transformation steps; required if sent bytes differ.
    pub transform_steps: Vec<String>,
}

impl fmt::Debug for HostSentVisualPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostSentVisualPart")
            .field("input_id", &self.input_id)
            .field("source_key", &self.source_key)
            .field("ordinal", &self.ordinal)
            .field("message_index", &self.message_index)
            .field("content_index", &self.content_index)
            .field("sent_byte_len", &self.sent_bytes.len())
            .finish()
    }
}

#[derive(Clone)]
pub struct HostVisualDeliveryReceipt {
    pub packet_id: String,
    pub turn_id: String,
    /// Host attestation of the entire ordered request at its API boundary.
    /// The SDK cannot independently inspect text parts not included below.
    pub final_request_sha256: String,
    pub final_request_body: Vec<u8>,
    pub ordered_parts: Vec<HostSentVisualPart>,
}

impl fmt::Debug for HostVisualDeliveryReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostVisualDeliveryReceipt")
            .field("packet_id", &self.packet_id)
            .field("turn_id", &self.turn_id)
            .field("final_request_sha256", &self.final_request_sha256)
            .field("final_request_byte_len", &self.final_request_body.len())
            .field("ordered_parts", &self.ordered_parts)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualDeliveryProofLevel {
    SdkPrepared,
    HostAttested,
    ProviderResponded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualInferenceAuthorization {
    pub recipient_id: String,
    pub source_key: PerceptionSourceKey,
    pub media_sha256: Vec<String>,
    pub authorization_generation: u64,
    pub user_consent_attested: bool,
}

/// Host-attested consent ceiling for one exact source generation. The Runtime
/// verifies the grant against the registered host handle and revocation state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualSourceAuthorization {
    pub source_key: PerceptionSourceKey,
    pub source_kind: PerceptionSourceKind,
    pub revoke_epoch: u64,
    pub authorization_generation: u64,
    pub retention_ceiling: PerceptionRetentionCeiling,
    pub user_consent_attested: bool,
    pub user_attachment: Option<UserVisualAttachmentBinding>,
    /// Exact media digest after the host removed every audio track from Video.
    /// This is a host attestation, not an SDK container inspection claim.
    pub audio_free_video_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserVisualAttachmentBinding {
    pub turn_id: String,
    pub message_id: String,
    pub attachment_id: String,
    pub input_message_index: usize,
    pub user_message: TranscriptInputMessage,
    pub media_sha256: Vec<String>,
}

/// The host's single device tool/permission registry snapshot. The Runtime
/// derives subject-visible capability from this record only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualToolRegistrySnapshot {
    pub capability: PerceptionCapabilitySnapshot,
    pub retention_ceiling: PerceptionRetentionCeiling,
    pub user_consent_attested: bool,
}

impl VisualToolRegistrySnapshot {
    pub fn new(
        capability: PerceptionCapabilitySnapshot,
        retention_ceiling: PerceptionRetentionCeiling,
        user_consent_attested: bool,
    ) -> Self {
        Self {
            capability,
            retention_ceiling,
            user_consent_attested,
        }
    }
}

#[derive(Clone)]
#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(crate) struct VerifiedVisualInferenceInput {
    pub input_id: String,
    pub source_key: PerceptionSourceKey,
    pub source_kind: PerceptionSourceKind,
    pub scope: PerceptionScope,
    pub time: PerceptionTime,
    pub revoke_epoch: u64,
    pub retention: PerceptionRetentionCeiling,
    pub authorization_generation: u64,
    pub capture_context: Option<VisualCaptureContext>,
    pub recipient_id: String,
    pub media_parts: Vec<ProviderVisualPart>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualDeliveryProof {
    pub packet_id: String,
    pub turn_id: String,
    pub level: VisualDeliveryProofLevel,
    pub receipt_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct VisualReplayUse {
    pub source: PerceptionEpisodeSourceRef,
    pub owner: PerceptionReplayOwnerV1,
}
