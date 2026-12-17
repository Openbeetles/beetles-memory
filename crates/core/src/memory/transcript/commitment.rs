//! Single canonical cross-plane commitment payload (`CanonicalTurnCommitmentV1`) shared
//! identically by `TranscriptTurnHeader` (`conversation_transcript_turn`) and in-memory
//! `TranscriptTurnRecord` views. Guarantees bit-for-bit identical governance, Soul lineage,
//! PFI2 reconciliation, and visual perception digests across both representations.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::memory::{authorization::LearningControls, PrivateFactScope};

use super::projection::map_header_perception_uses_to_canonical;
use super::reasoning_and_digest::sha256_hex;
use super::turn_header::TranscriptTurnHeader;
use super::*;

const COMMITMENT_STAGE: &str = "canonical_turn_commitment";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalTurnMessageCommitmentV1 {
    pub message_id: String,
    pub sequence: u64,
    pub role: String,
    pub authority: MemoryEvidenceAuthority,
    pub content_sha256: String,
    pub observed_at: u64,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<AssistantMessageSettlement>,
}

/// Lifecycle-presentation-independent commitment over a settled turn (excludes `lifecycle_state`
/// and `updated_at` so Archive/Restore remain invariant while Mask/DeleteRaw and any content or
/// authority change immediately invalidate the commitment).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalTurnCommitmentV1 {
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    pub turn_id: String,
    pub sequence: u64,
    pub factual_admission_revision: u64,
    pub canonical_turn_digest: String,
    pub delivery_status: MemoryTurnDeliveryStatus,
    pub session_chat_id: String,
    pub source: MemoryTurnSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scope: Option<Box<PrivateFactScope>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_relationship_id: Option<String>,
    pub learning_ceiling: LearningControls,
    pub actor: ActorAttribution,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<CanonicalTurnMessageCommitmentV1>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub perception_source_uses: Vec<TranscriptPerceptionSourceUseV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_observations: Vec<ToolObservationDigest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_refs: Vec<HostOpaqueRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learning_evidence: Option<PostTurnLearningEvidenceV3>,
    pub external_content_used: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_ids: Vec<String>,
    pub redaction_state: TranscriptRedactionState,
    pub created_at: u64,
}

impl CanonicalTurnCommitmentV1 {
    pub fn from_turn_header(header: &TranscriptTurnHeader) -> Result<Self> {
        if header.turn_phase.is_open() {
            return Err(Error::config_code(
                COMMITMENT_STAGE,
                "cannot_commit_open_turn",
            ));
        }
        let summary = header
            .settled_summary
            .as_ref()
            .ok_or_else(|| Error::config_code(COMMITMENT_STAGE, "settled_turn_missing_summary"))?;
        let canonical_turn_digest = header
            .canonical_turn_digest
            .clone()
            .ok_or_else(|| Error::config_code(COMMITMENT_STAGE, "settled_turn_missing_digest"))?;
        let mut actor = header.actor.clone();
        actor.subject_id = Some(header.mounted_subject_id.clone());

        let mut messages = Vec::with_capacity(summary.message_refs.len());
        for (idx, msg) in summary.message_refs.iter().enumerate() {
            messages.push(CanonicalTurnMessageCommitmentV1 {
                message_id: msg.message_id.clone(),
                sequence: (idx as u64).saturating_add(1),
                role: msg.role.clone(),
                authority: msg.authority,
                content_sha256: msg.content_sha256.clone(),
                observed_at: msg.observed_at,
                created_at: msg.created_at,
                settlement: msg.settlement,
            });
        }

        let mut perception_source_uses = map_header_perception_uses_to_canonical(header);
        perception_source_uses.sort();
        perception_source_uses.dedup();

        Ok(Self {
            key: header.key.clone(),
            mounted_subject_id: header.mounted_subject_id.clone(),
            turn_id: header.turn_id.clone(),
            sequence: header.turn_seq,
            factual_admission_revision: header.factual_admission_revision,
            canonical_turn_digest,
            delivery_status: summary.delivery_status,
            session_chat_id: header.session_chat_id().to_string(),
            source: header.source.clone(),
            source_scope: header.source_scope.clone(),
            mounted_relationship_id: header.mounted_relationship_id.clone(),
            learning_ceiling: header.learning_ceiling,
            actor,
            messages,
            perception_source_uses,
            external_content_manifest: header.external_content_manifest.clone(),
            tool_observations: summary.tool_observations.clone(),
            host_refs: header.host_refs.clone(),
            learning_evidence: header.learning_evidence.as_deref().cloned(),
            external_content_used: header.external_content_used,
            candidate_ids: summary.candidate_ids.clone(),
            redaction_state: header.redaction_state,
            created_at: header.created_at,
        })
    }

    pub fn from_turn_record(record: &TranscriptTurnRecord) -> Result<Self> {
        let mut actor = record.actor.clone();
        actor.subject_id = Some(record.subject.clone());

        let mut messages =
            Vec::with_capacity(record.input_messages.len() + record.assistant_messages.len());
        let mut seq = 0u64;
        for msg in &record.input_messages {
            seq = seq.saturating_add(1);
            messages.push(CanonicalTurnMessageCommitmentV1 {
                message_id: msg.message_id.clone(),
                sequence: seq,
                role: msg.role.clone(),
                authority: msg.authority,
                content_sha256: sha256_hex(msg.content.as_bytes()),
                observed_at: msg.observed_at,
                created_at: msg.created_at,
                settlement: None,
            });
        }
        for asst in &record.assistant_messages {
            seq = seq.saturating_add(1);
            let msg = &asst.message;
            messages.push(CanonicalTurnMessageCommitmentV1 {
                message_id: msg.message_id.clone(),
                sequence: seq,
                role: msg.role.clone(),
                authority: msg.authority,
                content_sha256: sha256_hex(msg.content.as_bytes()),
                observed_at: msg.observed_at,
                created_at: msg.created_at,
                settlement: Some(asst.settlement),
            });
        }

        let mut perception_source_uses = record.perception_source_uses.clone();
        perception_source_uses.sort();
        perception_source_uses.dedup();

        let session_chat_id = if record.session_chat_id.trim().is_empty() {
            record.key.conversation_id.clone()
        } else {
            record.session_chat_id.clone()
        };

        Ok(Self {
            key: record.key.clone(),
            mounted_subject_id: record.subject.clone(),
            turn_id: record.turn_id.clone(),
            sequence: record.sequence,
            factual_admission_revision: record.factual_admission_revision,
            canonical_turn_digest: record.canonical_turn_digest.clone(),
            delivery_status: record.delivery_status,
            session_chat_id,
            source: record.source.clone(),
            source_scope: record.source_scope.clone(),
            mounted_relationship_id: record.mounted_relationship_id.clone(),
            learning_ceiling: record.learning_ceiling,
            actor,
            messages,
            perception_source_uses,
            external_content_manifest: record.external_content_manifest.clone(),
            tool_observations: record.tool_observations.clone(),
            host_refs: record.host_refs.clone(),
            learning_evidence: record.learning_evidence.clone(),
            external_content_used: record.external_content_used,
            candidate_ids: record.candidate_ids.clone(),
            redaction_state: record.redaction_state,
            created_at: record.created_at,
        })
    }

    pub fn governance_digest(&self) -> Result<String> {
        domain_sha256("post_turn_governance_transcript_commitment_v2", self)
    }

    pub fn soul_content_digest(&self) -> Result<String> {
        domain_sha256("subject_soul_transcript_commitment_v2", self)
    }

    pub fn procedural_state_digest(
        &self,
        lifecycle_state: TranscriptLifecycleState,
        updated_at: u64,
    ) -> Result<String> {
        domain_sha256(
            "procedural_transcript_state_v2",
            &(self, lifecycle_state, updated_at),
        )
    }

    pub fn perception_dependent_digest(
        &self,
        lifecycle_state: TranscriptLifecycleState,
    ) -> Result<String> {
        domain_sha256(
            "perception_transcript_dependent_v2",
            &(self, lifecycle_state),
        )
    }
}

fn domain_sha256<T: Serialize>(domain: &str, payload: &T) -> Result<String> {
    let bytes = crate::compact_runtime::json::to_vec(payload)
        .map_err(|error| Error::config(COMMITMENT_STAGE, error.to_string()))?;
    let mut hash = Sha256::new();
    hash.update(domain.as_bytes());
    hash.update([0]);
    hash.update(bytes);
    Ok(format!("sha256:{:x}", hash.finalize()))
}
