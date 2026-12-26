#![allow(dead_code)]
use bm_core::memory::{
    LongTermVisualReplayLineage, PerceptionCapabilitySnapshot, PerceptionEpisodeSourceRef,
    PerceptionInputEnvelope, PerceptionRetentionCeiling, PerceptionSourceKey, SessionMessage,
    SessionMessageReplayLineage, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, VisualCaptureContext, VisualInput, VisualView,
};

use crate::{CanonicalTurnDelta, Error, MemoryRuntime, Result};

#[path = "perception/types.rs"]
mod types;
pub use types::*;
#[allow(unused_imports)]
pub(crate) use types::{
    VerifiedVisualInferenceInput, VisualReplayUse, VisualTurnEpisodeCandidates,
};

#[derive(Clone, Default)]
pub(crate) struct RuntimePerceptionState;

#[derive(Default)]
pub(crate) struct PerceptionStateCoordinator;

fn unsupported() -> Error {
    Error::capability_unavailable(
        "perception_runtime",
        "visual_perception",
        bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
    )
}

impl MemoryRuntime {
    pub fn authorize_visual_source(
        &self,
        _handle: &PerceptionHostHandle,
        _authorization: VisualSourceAuthorization,
    ) -> Result<()> {
        Err(unsupported())
    }

    pub(crate) fn verify_visual_user_attachments(&self, _turn: &CanonicalTurnDelta) -> Result<()> {
        Ok(())
    }

    pub(crate) fn record_visual_projection_replay(
        &self,
        _turn_id: &str,
        _recent: &[SessionMessageReplayLineage],
        _long_term: &[LongTermVisualReplayLineage],
        _ephemeral_source_keys: &[PerceptionSourceKey],
        _subject_visual_sources: &[PerceptionEpisodeSourceRef],
    ) -> Result<()> {
        Ok(())
    }

    pub(crate) fn visual_replay_receipt(
        &self,
        _turn_id: &str,
    ) -> Result<Option<(Vec<VisualReplayUse>, bool, bool)>> {
        Ok(None)
    }

    pub fn prepare_turn_visual_external_uses(
        &self,
        _handle: &PerceptionHostHandle,
        _turn_id: &str,
        _replay_request_sha256: Option<&str>,
    ) -> Result<Vec<TranscriptExternalContentUseV1>> {
        Err(unsupported())
    }

    pub fn submit_turn_external_content_manifest(
        &self,
        _handle: &PerceptionHostHandle,
        _turn_id: &str,
        _manifest: TranscriptExternalContentManifestV1,
    ) -> Result<()> {
        Err(unsupported())
    }

    pub(crate) fn turn_external_content_manifest(
        &self,
        _turn_id: &str,
    ) -> Result<Option<TranscriptExternalContentManifestV1>> {
        Ok(None)
    }

    pub(crate) fn clear_turn_external_content_manifest(&self, _turn_id: &str) -> Result<()> {
        Ok(())
    }

    pub(crate) fn downgrade_visual_turn_taint_to_current_turn(
        &self,
        _turn_id: &str,
    ) -> Result<bool> {
        Ok(false)
    }

    pub(crate) fn clear_settled_visual_turn(&self, _turn_id: &str) -> Result<()> {
        Ok(())
    }

    pub(crate) fn is_visual_turn_suppressed(&self, _turn_id: &str) -> Result<bool> {
        Ok(false)
    }

    pub(crate) fn ephemeral_replay_source_keys(
        &self,
        _turn_id: &str,
    ) -> Result<Vec<PerceptionSourceKey>> {
        Ok(Vec::new())
    }

    pub fn authorize_visual_inference(
        &self,
        _handle: &PerceptionHostHandle,
        _input_id: &str,
        _authorization: VisualInferenceAuthorization,
    ) -> Result<()> {
        Err(unsupported())
    }

    pub fn register_perception_host(
        &self,
        _host_id: impl Into<String>,
        _device_id: Option<String>,
    ) -> Result<PerceptionHostHandle> {
        Err(unsupported())
    }

    pub fn register_visual_tool_snapshot(
        &self,
        _handle: &PerceptionHostHandle,
        _snapshot: VisualToolRegistrySnapshot,
    ) -> Result<()> {
        Err(unsupported())
    }

    pub fn submit_visual_input(
        &self,
        _handle: &PerceptionHostHandle,
        _input: PerceptionInputEnvelope<VisualInput>,
        _retention: PerceptionRetentionCeiling,
        _position: VisualTurnPosition,
        _capture_context: Option<VisualCaptureContext>,
    ) -> Result<VisualSubmissionReport> {
        Err(unsupported())
    }

    pub fn append_visual_delivery(
        &self,
        _handle: &PerceptionHostHandle,
        _turn_id: &str,
        _since_revision: u64,
    ) -> Result<Option<ProviderVisualDeliveryPacket>> {
        Err(unsupported())
    }

    pub fn attest_visual_delivery(
        &self,
        _handle: &PerceptionHostHandle,
        _receipt: HostVisualDeliveryReceipt,
    ) -> Result<VisualDeliveryProof> {
        Err(unsupported())
    }

    pub fn record_visual_provider_response(
        &self,
        _handle: &PerceptionHostHandle,
        _packet_id: &str,
        _final_request_sha256: &str,
        _response_body: Vec<u8>,
    ) -> Result<VisualDeliveryProof> {
        Err(unsupported())
    }

    pub fn revoke_visual_source(
        &self,
        _handle: &PerceptionHostHandle,
        _source_id: &str,
    ) -> Result<u64> {
        Err(unsupported())
    }

    pub fn clear_perception_session(&self) -> Result<Vec<VisualSourceRevocation>> {
        Err(unsupported())
    }

    pub fn revoke_all_current_visual_sources(
        &self,
        _unavailable_capabilities: Vec<PerceptionCapabilitySnapshot>,
    ) -> Result<Vec<VisualSourceRevocation>> {
        Err(unsupported())
    }
}

impl MemoryRuntime {
    pub fn current_visual_views(&self) -> Result<Vec<VisualView>> {
        Err(unsupported())
    }

    pub(crate) fn remember_ephemeral_visual_turn(
        &self,
        _turn: &CanonicalTurnDelta,
        _inherited_source_keys: &[PerceptionSourceKey],
    ) -> Result<()> {
        Ok(())
    }

    pub(crate) fn ephemeral_visual_context(
        &self,
    ) -> Result<(Vec<SessionMessage>, Vec<PerceptionSourceKey>)> {
        Ok((Vec::new(), Vec::new()))
    }

    pub(crate) fn current_perception_capabilities(
        &self,
        _active_host: Option<&PerceptionHostHandle>,
    ) -> Result<Vec<PerceptionCapabilitySnapshot>> {
        Ok(Vec::new())
    }

    pub(crate) fn prepare_visual_for_project(
        &self,
        _binding: &bm_core::memory::ProceduralProjectionBindingV1,
        _handle: Option<&PerceptionHostHandle>,
    ) -> Result<Option<ProviderVisualDeliveryPacket>> {
        Ok(None)
    }

    pub(crate) fn visual_turn_sources(
        &self,
        _turn_id: &str,
    ) -> Result<
        Vec<(
            PerceptionSourceKey,
            PerceptionRetentionCeiling,
            Option<String>,
        )>,
    > {
        Ok(Vec::new())
    }

    pub(crate) fn visual_turn_episode_candidates(
        &self,
        _turn_id: &str,
        _include_media_bytes: bool,
    ) -> Result<VisualTurnEpisodeCandidates> {
        Ok((None, Vec::new()))
    }

    #[allow(dead_code)]
    pub(crate) fn visual_sdk_profile_supported(&self) -> bool {
        false
    }
}
