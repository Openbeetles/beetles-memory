//! Split-Boxed Compact Turn Document for `target-esp` (`SPEH1` Stack-Frame Hardening).
//!
//! Keeps every serde deserialization frame `<= 1.2 KiB` on 32-bit Xtensa by splitting
//! `TranscriptTurnRecord` into heap-boxed header, message/attachment body, and optional
//! `PostTurnLearningEvidenceV3` components.

use bm_core::memory::{
    ActorAttribution, ConversationKey, ExternalContentCategoryV1, ExternalContentCompletenessV1,
    HostOpaqueRef, MemoryTurnDeliveryStatus, MemoryTurnProjectionReceiptV2, MemoryTurnSource,
    PerceptionEpisodeSourceRef, PerceptionReplayOwnerV1, PerceptionReplyEvidenceV1,
    PostTurnLearningEvidenceV3, ProceduralFeedbackAuthorityV2, ToolObservationDigest,
    TranscriptAssistantMessageRecord, TranscriptEvidenceRef, TranscriptExternalContentManifestV1,
    TranscriptExternalContentUseV1, TranscriptLifecycleState, TranscriptMessageRecord,
    TranscriptPerceptionSourceUseV1, TranscriptRedactionState, TranscriptTurnRecord, TurnPhase,
    TurnTerminalStatus,
};
use bm_core::Result;
use serde::{Deserialize, Serialize};

use super::compact_turn_items::{
    append_compact_item_to_session_parts, item_chunk_key, CompactTurnItemChunkV1, NS_TX_ITEM,
};
use super::store::CompactMutation;

use super::store::CompactEspStore;
use super::turn_transcript_ops::NS_TX_TURN;
use super::MemoryRuntime;

fn is_false(v: &bool) -> bool {
    !*v
}
fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}
fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}
fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnV32ExtV1 {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_tool_call_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_seen_tool_call_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_execution_observation: bool,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub append_pages: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_result_digests: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_receipt_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnHeadV1 {
    pub factual_admission_revision: u64,
    pub key: ConversationKey,
    pub turn_id: String,
    pub session_chat_id: String,
    pub canonical_turn_digest: String,
    pub sequence: u64,
    pub delivery_status: MemoryTurnDeliveryStatus,
    pub source: MemoryTurnSource,
    pub subject: String,
    pub source_scope: Option<Box<bm_core::memory::PrivateFactScope>>,
    pub learning_ceiling: bm_core::memory::authorization::LearningControls,
    pub mounted_relationship_id: Option<String>,
    pub actor: ActorAttribution,
    pub external_content_used: bool,
    pub lifecycle_state: TranscriptLifecycleState,
    pub redaction_state: TranscriptRedactionState,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_status: Option<TurnTerminalStatus>,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub item_chunk_count: u16,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub first_item_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub last_item_seq: u64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub item_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v32_ext: Option<Box<CompactTurnV32ExtV1>>,
}

impl CompactTurnHeadV1 {
    pub(super) fn turn_phase(&self) -> TurnPhase {
        if self.open {
            TurnPhase::Open
        } else {
            TurnPhase::Settled(
                self.terminal_status
                    .unwrap_or(TurnTerminalStatus::Completed),
            )
        }
    }

    pub(super) fn set_turn_phase(&mut self, phase: TurnPhase) {
        match phase {
            TurnPhase::Open => {
                self.open = true;
                self.terminal_status = None;
            }
            TurnPhase::Settled(status) => {
                self.open = false;
                self.terminal_status = Some(status);
            }
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnBodyV1 {
    pub input_messages: Vec<TranscriptMessageRecord>,
    pub assistant_messages: Vec<TranscriptAssistantMessageRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perception_source_uses_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_content_manifest_json: Option<String>,
    pub tool_observations: Vec<ToolObservationDigest>,
    pub host_refs: Vec<HostOpaqueRef>,
    pub candidate_ids: Vec<String>,
}

/// Externally-tagged ESP-private storage DTOs avoiding serde's internally-tagged
/// `ContentDeserializer`/`SeqDeserializer` stack buffers on 32-bit Xtensa while
/// round-tripping 100% losslessly with `bm_core`'s public domain types.
#[derive(Serialize, Deserialize)]
enum CompactPerceptionReplayOwnerV1 {
    TranscriptMessage(Box<TranscriptEvidenceRef>),
    LongTermMemory(String, u64),
}

#[derive(Serialize, Deserialize)]
enum CompactPerceptionReplyEvidenceV1 {
    HostAttested(String),
    BeetleObservation(String),
    ReplayedOwner(CompactPerceptionReplayOwnerV1),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactPerceptionSourceUseV1 {
    source: PerceptionEpisodeSourceRef,
    first_affected_assistant_sequence: u64,
    delivery: CompactPerceptionReplyEvidenceV1,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactExternalVisualUseV1 {
    source: PerceptionEpisodeSourceRef,
    input_id: String,
    packet_id: String,
    request_sha256: String,
    receipt_digest: String,
    tool_observation_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactExternalReplayedVisualUseV1 {
    source: PerceptionEpisodeSourceRef,
    owner: CompactPerceptionReplayOwnerV1,
    request_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactExternalOtherUseV1 {
    category: ExternalContentCategoryV1,
    content_digest: String,
    request_sha256: String,
    tool_observation_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
enum CompactExternalContentUseV1 {
    Visual(Box<CompactExternalVisualUseV1>),
    ReplayedVisual(Box<CompactExternalReplayedVisualUseV1>),
    Other(Box<CompactExternalOtherUseV1>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactExternalContentManifestV1 {
    completeness: ExternalContentCompletenessV1,
    request_sha256: Vec<String>,
    uses: Vec<CompactExternalContentUseV1>,
}

impl From<&PerceptionReplayOwnerV1> for CompactPerceptionReplayOwnerV1 {
    fn from(v: &PerceptionReplayOwnerV1) -> Self {
        match v {
            PerceptionReplayOwnerV1::TranscriptMessage { reference } => {
                Self::TranscriptMessage(Box::new(reference.clone()))
            }
            PerceptionReplayOwnerV1::LongTermMemory {
                owner_id,
                owner_revision,
            } => Self::LongTermMemory(owner_id.clone(), *owner_revision),
        }
    }
}

impl From<CompactPerceptionReplayOwnerV1> for PerceptionReplayOwnerV1 {
    fn from(v: CompactPerceptionReplayOwnerV1) -> Self {
        match v {
            CompactPerceptionReplayOwnerV1::TranscriptMessage(reference) => {
                Self::TranscriptMessage {
                    reference: *reference,
                }
            }
            CompactPerceptionReplayOwnerV1::LongTermMemory(owner_id, owner_revision) => {
                Self::LongTermMemory {
                    owner_id,
                    owner_revision,
                }
            }
        }
    }
}

#[inline(never)]
pub(super) fn encode_external_content_manifest(
    manifest: &Option<TranscriptExternalContentManifestV1>,
) -> Result<Option<String>> {
    let Some(m) = manifest else {
        return Ok(None);
    };
    let dto = CompactExternalContentManifestV1 {
        completeness: m.completeness,
        request_sha256: m.request_sha256.clone(),
        uses: m
            .uses
            .iter()
            .map(|u| match u {
                TranscriptExternalContentUseV1::Visual {
                    source,
                    input_id,
                    packet_id,
                    request_sha256,
                    receipt_digest,
                    tool_observation_id,
                } => CompactExternalContentUseV1::Visual(Box::new(CompactExternalVisualUseV1 {
                    source: source.clone(),
                    input_id: input_id.clone(),
                    packet_id: packet_id.clone(),
                    request_sha256: request_sha256.clone(),
                    receipt_digest: receipt_digest.clone(),
                    tool_observation_id: tool_observation_id.clone(),
                })),
                TranscriptExternalContentUseV1::ReplayedVisual {
                    source,
                    owner,
                    request_sha256,
                } => CompactExternalContentUseV1::ReplayedVisual(Box::new(
                    CompactExternalReplayedVisualUseV1 {
                        source: source.clone(),
                        owner: owner.into(),
                        request_sha256: request_sha256.clone(),
                    },
                )),
                TranscriptExternalContentUseV1::Other {
                    category,
                    content_digest,
                    request_sha256,
                    tool_observation_id,
                } => CompactExternalContentUseV1::Other(Box::new(CompactExternalOtherUseV1 {
                    category: *category,
                    content_digest: content_digest.clone(),
                    request_sha256: request_sha256.clone(),
                    tool_observation_id: tool_observation_id.clone(),
                })),
            })
            .collect(),
    };
    Ok(Some(
        bm_core::compact_runtime::json::to_string(&dto)
            .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))?,
    ))
}

#[inline(never)]
pub(super) fn decode_external_content_manifest(
    raw: Option<&str>,
) -> Result<Option<TranscriptExternalContentManifestV1>> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let dto = bm_core::compact_runtime::json::from_slice::<Box<CompactExternalContentManifestV1>>(
        s.as_bytes(),
    )
    .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))?;
    Ok(Some(TranscriptExternalContentManifestV1 {
        completeness: dto.completeness,
        request_sha256: dto.request_sha256,
        uses: dto
            .uses
            .into_iter()
            .map(|u| match u {
                CompactExternalContentUseV1::Visual(v) => TranscriptExternalContentUseV1::Visual {
                    source: v.source,
                    input_id: v.input_id,
                    packet_id: v.packet_id,
                    request_sha256: v.request_sha256,
                    receipt_digest: v.receipt_digest,
                    tool_observation_id: v.tool_observation_id,
                },
                CompactExternalContentUseV1::ReplayedVisual(v) => {
                    TranscriptExternalContentUseV1::ReplayedVisual {
                        source: v.source,
                        owner: v.owner.into(),
                        request_sha256: v.request_sha256,
                    }
                }
                CompactExternalContentUseV1::Other(v) => TranscriptExternalContentUseV1::Other {
                    category: v.category,
                    content_digest: v.content_digest,
                    request_sha256: v.request_sha256,
                    tool_observation_id: v.tool_observation_id,
                },
            })
            .collect(),
    }))
}

#[inline(never)]
fn encode_perception_source_uses(
    uses: &[TranscriptPerceptionSourceUseV1],
) -> Result<Option<String>> {
    if uses.is_empty() {
        return Ok(None);
    }
    let dtos: Vec<CompactPerceptionSourceUseV1> = uses
        .iter()
        .map(|u| CompactPerceptionSourceUseV1 {
            source: u.source.clone(),
            first_affected_assistant_sequence: u.first_affected_assistant_sequence,
            delivery: match &u.delivery {
                PerceptionReplyEvidenceV1::HostAttested { receipt_digest } => {
                    CompactPerceptionReplyEvidenceV1::HostAttested(receipt_digest.clone())
                }
                PerceptionReplyEvidenceV1::BeetleObservation { observation_digest } => {
                    CompactPerceptionReplyEvidenceV1::BeetleObservation(observation_digest.clone())
                }
                PerceptionReplyEvidenceV1::ReplayedOwner { owner } => {
                    CompactPerceptionReplyEvidenceV1::ReplayedOwner(owner.into())
                }
            },
        })
        .collect();
    Ok(Some(
        bm_core::compact_runtime::json::to_string(&dtos)
            .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))?,
    ))
}

#[inline(never)]
fn decode_perception_source_uses(
    raw: Option<&str>,
) -> Result<Vec<TranscriptPerceptionSourceUseV1>> {
    let Some(s) = raw else {
        return Ok(Vec::new());
    };
    let dtos = bm_core::compact_runtime::json::from_slice::<Vec<CompactPerceptionSourceUseV1>>(
        s.as_bytes(),
    )
    .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))?;
    Ok(dtos
        .into_iter()
        .map(|u| TranscriptPerceptionSourceUseV1 {
            source: u.source,
            first_affected_assistant_sequence: u.first_affected_assistant_sequence,
            delivery: match u.delivery {
                CompactPerceptionReplyEvidenceV1::HostAttested(receipt_digest) => {
                    PerceptionReplyEvidenceV1::HostAttested { receipt_digest }
                }
                CompactPerceptionReplyEvidenceV1::BeetleObservation(observation_digest) => {
                    PerceptionReplyEvidenceV1::BeetleObservation { observation_digest }
                }
                CompactPerceptionReplyEvidenceV1::ReplayedOwner(owner) => {
                    PerceptionReplyEvidenceV1::ReplayedOwner {
                        owner: owner.into(),
                    }
                }
            },
        })
        .collect())
}

/// Flat ESP-private storage DTO for `PostTurnLearningEvidenceV3` separating
/// `selection_receipt` and `authority` into sibling JSON strings so their
/// `stream_de` frames never nest inside `PostTurnLearningEvidenceV3` on Xtensa.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactLearningEvidenceV1 {
    schema_version: u32,
    memory_space_id: String,
    mounted_subject_id: String,
    conversation_id: String,
    turn_id: String,
    canonical_turn_digest: String,
    tool_call_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    submitted_input_commitment: Option<String>,
    learning_evidence_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection_receipt_json: Option<String>,
    authority_json: String,
}

#[inline(never)]
fn encode_selection_receipt_json(
    receipt: Option<&MemoryTurnProjectionReceiptV2>,
) -> Result<Option<String>> {
    match receipt {
        Some(r) => Ok(Some(bm_core::compact_runtime::json::to_string(r).map_err(
            |e| bm_core::Error::config("compact_esp_transcript", e.to_string()),
        )?)),
        None => Ok(None),
    }
}

#[inline(never)]
fn decode_selection_receipt_json_boxed(
    raw: Option<&str>,
) -> Result<Option<Box<MemoryTurnProjectionReceiptV2>>> {
    match raw {
        Some(s) => Ok(Some(
            bm_core::compact_runtime::json::from_slice::<Box<MemoryTurnProjectionReceiptV2>>(
                s.as_bytes(),
            )
            .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))?,
        )),
        None => Ok(None),
    }
}

#[inline(never)]
fn encode_feedback_authority_json(auth: &ProceduralFeedbackAuthorityV2) -> Result<String> {
    bm_core::compact_runtime::json::to_string(auth)
        .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))
}

#[inline(never)]
fn decode_feedback_authority_json_boxed(raw: &str) -> Result<Box<ProceduralFeedbackAuthorityV2>> {
    bm_core::compact_runtime::json::from_slice::<Box<ProceduralFeedbackAuthorityV2>>(raw.as_bytes())
        .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))
}

#[inline(never)]
fn assemble_learning_evidence_boxed(
    dto: Box<CompactLearningEvidenceV1>,
    selection_receipt: Option<Box<MemoryTurnProjectionReceiptV2>>,
    authority: Box<ProceduralFeedbackAuthorityV2>,
) -> Box<PostTurnLearningEvidenceV3> {
    Box::new(PostTurnLearningEvidenceV3 {
        schema_version: dto.schema_version,
        memory_space_id: dto.memory_space_id,
        mounted_subject_id: dto.mounted_subject_id,
        conversation_id: dto.conversation_id,
        turn_id: dto.turn_id,
        canonical_turn_digest: dto.canonical_turn_digest,
        tool_call_count: dto.tool_call_count,
        selection_receipt: selection_receipt.map(|r| *r),
        runtime_skill_feedback: Vec::new(),
        agent_skill_feedback: Vec::new(),
        task_learning_feedback: Vec::new(),
        agent_tool_feedback: Vec::new(),
        method_learning_inputs: Vec::new(),
        method_adoptions: Vec::new(),
        method_task_evaluations: Vec::new(),
        submitted_input_commitment: dto.submitted_input_commitment,
        authority: *authority,
        learning_evidence_digest: dto.learning_evidence_digest,
    })
}

#[inline(never)]
pub(super) fn encode_learning_evidence(
    ev: Option<&PostTurnLearningEvidenceV3>,
) -> Result<Option<String>> {
    let Some(ev) = ev else {
        return Ok(None);
    };
    if !ev.runtime_skill_feedback.is_empty()
        || !ev.agent_skill_feedback.is_empty()
        || !ev.task_learning_feedback.is_empty()
        || !ev.agent_tool_feedback.is_empty()
        || !ev.method_learning_inputs.is_empty()
        || !ev.method_adoptions.is_empty()
        || !ev.method_task_evaluations.is_empty()
    {
        return Err(bm_core::Error::config_code(
            "compact_esp_transcript",
            "esp_learning_evidence_feedback_must_be_empty",
        ));
    }
    let selection_receipt_json = encode_selection_receipt_json(ev.selection_receipt.as_ref())?;
    let authority_json = encode_feedback_authority_json(&ev.authority)?;
    let dto = CompactLearningEvidenceV1 {
        schema_version: ev.schema_version,
        memory_space_id: ev.memory_space_id.clone(),
        mounted_subject_id: ev.mounted_subject_id.clone(),
        conversation_id: ev.conversation_id.clone(),
        turn_id: ev.turn_id.clone(),
        canonical_turn_digest: ev.canonical_turn_digest.clone(),
        tool_call_count: ev.tool_call_count,
        submitted_input_commitment: ev.submitted_input_commitment.clone(),
        learning_evidence_digest: ev.learning_evidence_digest.clone(),
        selection_receipt_json,
        authority_json,
    };
    Ok(Some(
        bm_core::compact_runtime::json::to_string(&dto)
            .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))?,
    ))
}

#[inline(never)]
pub(super) fn decode_learning_evidence_boxed(
    raw: Option<&str>,
) -> Result<Option<Box<PostTurnLearningEvidenceV3>>> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let dto =
        bm_core::compact_runtime::json::from_slice::<Box<CompactLearningEvidenceV1>>(s.as_bytes())
            .map_err(|e| bm_core::Error::config("compact_esp_transcript", e.to_string()))?;
    let selection_receipt =
        decode_selection_receipt_json_boxed(dto.selection_receipt_json.as_deref())?;
    let authority = decode_feedback_authority_json_boxed(&dto.authority_json)?;
    Ok(Some(assemble_learning_evidence_boxed(
        dto,
        selection_receipt,
        authority,
    )))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactStoredTurnV1 {
    pub head: Box<CompactTurnHeadV1>,
    pub body: Box<CompactTurnBodyV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learning_evidence_json: Option<String>,
}

#[derive(Serialize)]
struct CompactTurnHeadRefV1<'a> {
    factual_admission_revision: u64,
    key: &'a ConversationKey,
    turn_id: &'a str,
    session_chat_id: &'a str,
    canonical_turn_digest: &'a str,
    sequence: u64,
    delivery_status: MemoryTurnDeliveryStatus,
    source: &'a MemoryTurnSource,
    subject: &'a str,
    source_scope: &'a Option<Box<bm_core::memory::PrivateFactScope>>,
    learning_ceiling: bm_core::memory::authorization::LearningControls,
    mounted_relationship_id: &'a Option<String>,
    actor: &'a ActorAttribution,
    external_content_used: bool,
    lifecycle_state: TranscriptLifecycleState,
    redaction_state: TranscriptRedactionState,
    created_at: u64,
    updated_at: u64,
}

#[derive(Serialize)]
struct CompactTurnBodyRefV1<'a> {
    input_messages: &'a [TranscriptMessageRecord],
    assistant_messages: &'a [TranscriptAssistantMessageRecord],
    perception_source_uses_json: Option<String>,
    external_content_manifest_json: Option<String>,
    tool_observations: &'a [ToolObservationDigest],
    host_refs: &'a [HostOpaqueRef],
    candidate_ids: &'a [String],
}

#[derive(Serialize)]
struct CompactStoredTurnRefV1<'a> {
    head: CompactTurnHeadRefV1<'a>,
    body: CompactTurnBodyRefV1<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    learning_evidence_json: Option<String>,
}

#[inline(never)]
pub(super) fn into_turn_record_with_evidence_boxed(
    stored: Box<CompactStoredTurnV1>,
    learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
) -> Result<Box<TranscriptTurnRecord>> {
    let perception_source_uses =
        decode_perception_source_uses(stored.body.perception_source_uses_json.as_deref())?;
    let external_content_manifest =
        decode_external_content_manifest(stored.body.external_content_manifest_json.as_deref())?;
    Ok(assemble_turn_record_boxed(
        stored,
        perception_source_uses,
        external_content_manifest,
        learning_evidence,
    ))
}

#[inline(never)]
pub(super) fn into_turn_record_boxed(
    stored: CompactStoredTurnV1,
) -> Result<Box<TranscriptTurnRecord>> {
    let learning_evidence =
        decode_learning_evidence_boxed(stored.learning_evidence_json.as_deref())?;
    into_turn_record_with_evidence_boxed(Box::new(stored), learning_evidence)
}

#[inline(never)]
fn assemble_turn_record_boxed(
    stored: Box<CompactStoredTurnV1>,
    perception_source_uses: Vec<TranscriptPerceptionSourceUseV1>,
    external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
) -> Box<TranscriptTurnRecord> {
    let h = stored.head;
    let b = stored.body;
    Box::new(TranscriptTurnRecord {
        factual_admission_revision: h.factual_admission_revision,
        key: h.key,
        turn_id: h.turn_id,
        session_chat_id: h.session_chat_id,
        canonical_turn_digest: h.canonical_turn_digest,
        sequence: h.sequence,
        delivery_status: h.delivery_status,
        source: h.source,
        subject: h.subject,
        source_scope: h.source_scope,
        learning_ceiling: h.learning_ceiling,
        mounted_relationship_id: h.mounted_relationship_id,
        actor: h.actor,
        input_messages: b.input_messages,
        assistant_messages: b.assistant_messages,
        perception_source_uses,
        external_content_manifest,
        tool_observations: b.tool_observations,
        host_refs: b.host_refs,
        learning_evidence: learning_evidence.map(|e| *e),
        external_content_used: h.external_content_used,
        candidate_ids: b.candidate_ids,
        lifecycle_state: h.lifecycle_state,
        redaction_state: h.redaction_state,
        created_at: h.created_at,
        updated_at: h.updated_at,
        settled_at: h.v32_ext.as_deref().and_then(|e| e.settled_at),
    })
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn build_turn_record_from_delta_boxed(
    key: &ConversationKey,
    sequence: u64,
    delta: &bm_core::memory::CanonicalTurnDelta,
    _prepared_messages: &[bm_core::memory::TranscriptInputMessage],
    _committed_messages: &[bm_core::memory::CommittedSessionMessage],
    host_refs: Vec<HostOpaqueRef>,
    learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
    now_secs: u64,
) -> Result<Box<TranscriptTurnRecord>> {
    let (actor, input_messages, assistant_messages, canonical_turn_digest) =
        TranscriptTurnRecord::prepare_delta_turn_parts(key, delta, now_secs)?;
    let head = Box::new(CompactTurnHeadV1 {
        factual_admission_revision: 0,
        key: key.clone(),
        turn_id: delta.turn_id.clone(),
        session_chat_id: delta.conversation.chat_id.clone(),
        canonical_turn_digest,
        sequence,
        delivery_status: delta.delivery_status,
        source: delta.source.clone(),
        subject: delta.subject.clone(),
        source_scope: None,
        learning_ceiling: bm_core::memory::authorization::LearningControls::DISABLED,
        mounted_relationship_id: None,
        actor,
        external_content_used: delta.external_content_used,
        lifecycle_state: TranscriptLifecycleState::Active,
        redaction_state: TranscriptRedactionState::RawAvailable,
        created_at: now_secs,
        updated_at: now_secs,
        open: false,
        terminal_status: None,
        item_chunk_count: 0,
        first_item_seq: 0,
        last_item_seq: 0,
        item_count: 0,
        supersedes_turn_id: None,
        v32_ext: None,
    });
    let body = Box::new(CompactTurnBodyV1 {
        input_messages,
        assistant_messages,
        perception_source_uses_json: None,
        external_content_manifest_json: None,
        tool_observations: delta.tool_observations.clone(),
        host_refs,
        candidate_ids: delta.candidate_ids.clone(),
    });
    let record = assemble_turn_record_boxed(
        Box::new(CompactStoredTurnV1 {
            head,
            body,
            learning_evidence_json: None,
        }),
        Vec::new(),
        None,
        learning_evidence,
    );
    record.validate_canonical_intake()?;
    Ok(record)
}

/// Applies a lifecycle/redaction state update to an existing `CompactStoredTurnV1`
/// in place while preserving all v32 header metadata, `item_chunk_count`, `supersedes_turn_id`,
/// and `v32_ext` (erasing raw bodies/metadata strictly on `RawDeleted`).
#[inline(never)]
pub(super) fn update_stored_turn_lifecycle_boxed(
    stored: &mut CompactStoredTurnV1,
    turn: &TranscriptTurnRecord,
) {
    stored.head.lifecycle_state = turn.lifecycle_state;
    stored.head.redaction_state = turn.redaction_state;
    stored.head.updated_at = stored.head.updated_at.max(turn.updated_at);
    if turn.lifecycle_state == TranscriptLifecycleState::RawDeleted
        || turn.redaction_state == TranscriptRedactionState::RawDeleted
    {
        stored.head.item_chunk_count = 0;
        stored.body.input_messages.clear();
        stored.body.assistant_messages.clear();
        stored.body.perception_source_uses_json = None;
        stored.body.external_content_manifest_json = None;
        stored.body.tool_observations.clear();
        for host_ref in &mut stored.body.host_refs {
            host_ref.label = None;
        }
        stored.learning_evidence_json = None;
        if let Some(ext) = stored.head.v32_ext.as_deref_mut() {
            ext.has_execution_observation = false;
            ext.open_tool_call_ids.clear();
            ext.open_seen_tool_call_ids.clear();
            ext.tool_result_digests.clear();
            ext.selection_receipt_id = None;
        }
    }
}

#[inline(never)]
pub(super) fn put_stored_turn_boxed(
    key: &str,
    stored: &CompactStoredTurnV1,
) -> Result<CompactMutation> {
    CompactEspStore::put_json_serialized(NS_TX_TURN, key, stored)
}

#[inline(never)]
pub(super) fn put_turn_record_serialized(
    key: &str,
    r: &TranscriptTurnRecord,
) -> Result<CompactMutation> {
    let view = CompactStoredTurnRefV1 {
        head: CompactTurnHeadRefV1 {
            factual_admission_revision: r.factual_admission_revision,
            key: &r.key,
            turn_id: &r.turn_id,
            session_chat_id: &r.session_chat_id,
            canonical_turn_digest: &r.canonical_turn_digest,
            sequence: r.sequence,
            delivery_status: r.delivery_status,
            source: &r.source,
            subject: &r.subject,
            source_scope: &r.source_scope,
            learning_ceiling: r.learning_ceiling,
            mounted_relationship_id: &r.mounted_relationship_id,
            actor: &r.actor,
            external_content_used: r.external_content_used,
            lifecycle_state: r.lifecycle_state,
            redaction_state: r.redaction_state,
            created_at: r.created_at,
            updated_at: r.updated_at,
        },
        body: CompactTurnBodyRefV1 {
            input_messages: &r.input_messages,
            assistant_messages: &r.assistant_messages,
            perception_source_uses_json: encode_perception_source_uses(&r.perception_source_uses)?,
            external_content_manifest_json: encode_external_content_manifest(
                &r.external_content_manifest,
            )?,
            tool_observations: &r.tool_observations,
            host_refs: &r.host_refs,
            candidate_ids: &r.candidate_ids,
        },
        learning_evidence_json: encode_learning_evidence(r.learning_evidence.as_ref())?,
    };
    CompactEspStore::put_json_serialized(NS_TX_TURN, key, &view)
}

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn load_stored_turn_raw_boxed(
        &self,
        key: &str,
        limit: usize,
    ) -> Result<Option<Box<CompactStoredTurnV1>>> {
        self.config
            .store
            .get_json_boxed_with_limit::<CompactStoredTurnV1>(NS_TX_TURN, key, limit)
    }

    #[inline(never)]
    pub(super) fn load_turn_chunk_boxed(
        &self,
        head_hash: &str,
        turn_seq: u64,
        chunk_idx: u16,
        limit: usize,
    ) -> Result<Box<CompactTurnItemChunkV1>> {
        let key = item_chunk_key(head_hash, turn_seq, chunk_idx);
        self.config
            .store
            .get_json_boxed_with_limit::<CompactTurnItemChunkV1>(NS_TX_ITEM, &key, limit)?
            .filter(|chunk| chunk.chunk_index == chunk_idx && !chunk.items.is_empty())
            .ok_or_else(|| {
                bm_core::Error::config_code(
                    "compact_esp_transcript",
                    "missing_or_invalid_item_chunk",
                )
            })
    }

    #[inline(never)]
    pub(super) fn load_stored_turn_boxed(
        &self,
        key: &str,
        limit: usize,
    ) -> Result<Option<Box<TranscriptTurnRecord>>> {
        let Some(stored) = self.load_stored_turn_raw_boxed(key, limit)? else {
            return Ok(None);
        };
        let chunk_count = stored.head.item_chunk_count;
        let head_hash = key.split(':').next().unwrap_or("");
        let seq = stored.head.sequence;
        let mut record = into_turn_record_boxed(*stored)?;
        if chunk_count > 0
            && record.redaction_state != TranscriptRedactionState::RawDeleted
            && record.input_messages.is_empty()
            && record.assistant_messages.is_empty()
        {
            for idx in 0..chunk_count {
                let chunk = self.load_turn_chunk_boxed(head_hash, seq, idx, limit)?;
                for item in &chunk.items {
                    append_compact_item_to_session_parts(
                        item,
                        &record.turn_id,
                        &record.actor,
                        &mut record.input_messages,
                        &mut record.assistant_messages,
                    );
                }
            }
        }
        Ok(Some(record))
    }
}
