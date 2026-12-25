use super::*;
pub use crate::perception_memory_types::{
    BeetleVisualInferenceClient, BeetleVisualInferenceRequest, BeetleVisualInferenceResponse,
    VisualMemoryDeleteReport, VisualMemoryEntry, VisualMemoryObservationDecision,
};
use bm_core::memory::PerceptionEpisodeSourceRef;
use bm_core::{Error, Result};

fn unsupported() -> Error {
    Error::capability_unavailable(
        "visual_memory_management",
        "visual_perception",
        bm_core::CapabilityUnavailableReason::ForbiddenByProfile,
    )
}

impl MemoryRuntime {
    pub fn infer_visual_for_memory(
        &self,
        _input_id: &str,
        _client: &mut dyn BeetleVisualInferenceClient,
    ) -> Result<VisualMemoryObservationDecision> {
        Err(unsupported())
    }

    pub fn list_visual_memory(
        &self,
        _requester_subject_id: &str,
    ) -> Result<Vec<VisualMemoryEntry>> {
        Err(unsupported())
    }

    pub fn read_visual_memory_media(
        &self,
        _requester_subject_id: &str,
        _source: &PerceptionEpisodeSourceRef,
    ) -> Result<Option<(String, Vec<u8>)>> {
        Err(unsupported())
    }

    pub fn forget_visual_memory(
        &self,
        _requester_subject_id: &str,
        _source: PerceptionEpisodeSourceRef,
        _operation_id: &str,
    ) -> Result<VisualMemoryDeleteReport> {
        Err(unsupported())
    }

    pub fn forbid_visual_source_memory(
        &self,
        _requester_subject_id: &str,
        _source: PerceptionEpisodeSourceRef,
        _operation_id: &str,
    ) -> Result<VisualMemoryDeleteReport> {
        Err(unsupported())
    }

    pub fn consolidate_visual_long_term_episode(
        &self,
        _source: &PerceptionEpisodeSourceRef,
    ) -> Result<bool> {
        Err(unsupported())
    }
}
