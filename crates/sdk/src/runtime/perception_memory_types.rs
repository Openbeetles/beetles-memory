//! Shared visual memory facade types for both full and compact runtimes.

use bm_core::memory::PerceptionEpisodeSourceRef;
use bm_core::Result;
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
    pub replayed: bool,
    pub receipt: bm_core::memory::MemoryMutationReceipt,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VisualMemoryObservationDecision {
    Ignored,
    SemanticCandidate,
    MediaCandidate,
}

/// Beetle owns this prompt and the admission policy. The host adapter only
/// sends the request to an explicitly authorized recipient and returns its
/// raw response. Media bytes stay in memory until that call completes.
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
    /// Host-attested exact API request boundary; never persisted.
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
