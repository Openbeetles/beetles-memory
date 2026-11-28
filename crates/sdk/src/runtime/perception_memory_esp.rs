use super::*;
use bm_core::memory::PerceptionEpisodeSourceRef;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VisualMemoryEntry {
    pub source: PerceptionEpisodeSourceRef,
    pub observed_at_unix_ms: Option<u64>,
    pub observation: Option<String>,
    pub media_available: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VisualMemoryDeleteReport {
    pub source: PerceptionEpisodeSourceRef,
    pub deleted: bool,
    pub redacted_turns: usize,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VisualMemoryObservationDecision {
    Ignored,
    SemanticCandidate,
    MediaCandidate,
}

#[derive(Clone)]
pub struct BeetleVisualInferenceRequest {
    pub recipient_id: String,
    pub prompt: String,
    pub request_commitment: String,
    pub media_parts: Vec<crate::ProviderVisualPart>,
}

#[derive(Clone)]
pub struct BeetleVisualInferenceResponse {
    pub recipient_id: String,
    pub request_commitment: String,
    pub sent_request_body: Vec<u8>,
    pub ordered_sent_parts: Vec<crate::HostSentVisualPart>,
    pub response_request_sha256: String,
    pub response_body: Vec<u8>,
}

pub trait BeetleVisualInferenceClient {
    fn infer(
        &mut self,
        request: &BeetleVisualInferenceRequest,
    ) -> Result<BeetleVisualInferenceResponse>;
}

fn unsupported() -> Error {
    Error::config_code("visual_memory_management", "unsupported_plane_on_esp")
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
    ) -> Result<VisualMemoryDeleteReport> {
        Err(unsupported())
    }

    pub fn forbid_visual_source_memory(
        &self,
        _requester_subject_id: &str,
        _source: PerceptionEpisodeSourceRef,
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
