//! Compact item-chunked transcript storage for `target-esp` (Batch U4).
//!
//! Packs multiple `CompactTurnItemV1` entries into `<= 3.5 KiB` `tx_item` chunks
//! (`<head_sha256>:<turn_seq:016x>:<chunk:04x>`) so every multi-item chunk fits
//! inside a single `4096 B` Flash page without exhausting `kv_max_entries` or
//! Xtensa stack frames.

use bm_core::memory::{
    ActorAttribution, AssistantItemBody, AssistantMessageSettlement, ConversationKey,
    MemoryEvidenceAuthority, PayloadRef, SystemEventItemBody, TextBodyRef, ToolCallItemBody,
    ToolResultItemBody, ToolResultOutcome, TranscriptAssistantMessageRecord,
    TranscriptAttachmentRef, TranscriptItemPayload, TranscriptItemRecord, TranscriptLifecycleState,
    TranscriptMessageRecord, TranscriptRedactionState, UserItemBody, WorkMilestoneItemBody,
    WorkMilestonePhase,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};

use super::store::{CompactEspStore, CompactMutation};

pub(super) const NS_TX_ITEM: &str = "tx_item";
pub(super) const NS_TX_META: &str = "tx_meta";
pub(super) const NS_TX_OBS: &str = "tx_obs";
pub(super) const MAX_TX_ITEM_CHUNK_BYTES: usize = 3584;
pub(super) const MAX_RECLAIM_CHUNKS_PER_STEP: u16 = 4;

pub(super) const KIND_USER: u8 = 0;
pub(super) const KIND_ASSISTANT: u8 = 1;
pub(super) const KIND_TOOL_CALL: u8 = 2;
pub(super) const KIND_TOOL_RESULT: u8 = 3;
pub(super) const KIND_SYSTEM_EVENT: u8 = 4;
pub(super) const KIND_WORK_MILESTONE: u8 = 5;

const FLAG_STEERING: u8 = 1 << 0;
const FLAG_SYNTHETIC: u8 = 1 << 1;
const FLAG_EXTERNAL: u8 = 1 << 2;
const FLAG_SUMMARY_ONLY: u8 = 1 << 3;
const FLAG_MASKED: u8 = 1 << 4;
const FLAG_RAW_DELETED: u8 = 1 << 5;
const FLAG_ARCHIVED: u8 = 1 << 6;
const FLAG_SUPERSEDED: u8 = 1 << 7;

pub(super) fn item_chunk_key(head_hash: &str, turn_seq: u64, chunk_idx: u16) -> String {
    format!("{head_hash}:{turn_seq:016x}:{chunk_idx:04x}")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnItemMetaV1 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<ActorAttribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<TranscriptAttachmentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_byte_len: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spill_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub ordinal: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnItemBodyV1 {
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Box<CompactTurnItemMetaV1>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnItemV1 {
    pub kind: u8,
    pub flags: u8,
    pub authority: u8,
    pub status: u8,
    pub item_seq: u64,
    pub observed_at: u64,
    pub body: Box<CompactTurnItemBodyV1>,
}

const _: () = assert!(std::mem::size_of::<CompactTurnItemV1>() <= 96);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompactTurnItemChunkV1 {
    pub chunk_index: u16,
    pub items: Vec<CompactTurnItemV1>,
}

fn encode_authority(a: MemoryEvidenceAuthority) -> u8 {
    match a {
        MemoryEvidenceAuthority::UserAsserted => 0,
        MemoryEvidenceAuthority::ModelInferred => 1,
        MemoryEvidenceAuthority::AssistantUtterance => 2,
        MemoryEvidenceAuthority::AssistantSelfClaim => 3,
        MemoryEvidenceAuthority::RuntimeObservation => 4,
        MemoryEvidenceAuthority::WorldObservation => 5,
        MemoryEvidenceAuthority::ProgramMemoryCanonical => 6,
        MemoryEvidenceAuthority::ArchiveEvidence => 7,
        MemoryEvidenceAuthority::SubjectProjection => 8,
        MemoryEvidenceAuthority::SoulGovernance => 9,
        MemoryEvidenceAuthority::PrivateGardenInternal => 10,
        MemoryEvidenceAuthority::OperatorDiagnostic => 11,
        MemoryEvidenceAuthority::ExternalContent => 12,
        MemoryEvidenceAuthority::LegacyTranscript => 13,
    }
}

fn decode_authority(code: u8) -> MemoryEvidenceAuthority {
    match code {
        0 => MemoryEvidenceAuthority::UserAsserted,
        1 => MemoryEvidenceAuthority::ModelInferred,
        2 => MemoryEvidenceAuthority::AssistantUtterance,
        3 => MemoryEvidenceAuthority::AssistantSelfClaim,
        4 => MemoryEvidenceAuthority::RuntimeObservation,
        5 => MemoryEvidenceAuthority::WorldObservation,
        6 => MemoryEvidenceAuthority::ProgramMemoryCanonical,
        7 => MemoryEvidenceAuthority::ArchiveEvidence,
        8 => MemoryEvidenceAuthority::SubjectProjection,
        9 => MemoryEvidenceAuthority::SoulGovernance,
        10 => MemoryEvidenceAuthority::PrivateGardenInternal,
        11 => MemoryEvidenceAuthority::OperatorDiagnostic,
        12 => MemoryEvidenceAuthority::ExternalContent,
        _ => MemoryEvidenceAuthority::LegacyTranscript,
    }
}

fn encode_payload_ref(
    payload: &PayloadRef,
    flags: &mut u8,
    meta: &mut CompactTurnItemMetaV1,
) -> Option<String> {
    match payload {
        PayloadRef::Inline { text } => Some(text.clone()),
        PayloadRef::SummaryOnly {
            summary,
            original_byte_len,
            external_spill_hint,
        } => {
            *flags |= FLAG_SUMMARY_ONLY;
            meta.original_byte_len = Some(*original_byte_len);
            meta.spill_hint = external_spill_hint.clone();
            Some(summary.clone())
        }
        PayloadRef::BlobBacked {
            head_tail_preview,
            byte_len,
            ..
        } => {
            *flags |= FLAG_SUMMARY_ONLY;
            meta.original_byte_len = Some(*byte_len);
            Some(head_tail_preview.clone())
        }
    }
}

fn decode_payload_ref(
    raw: Option<String>,
    flags: u8,
    meta: Option<&CompactTurnItemMetaV1>,
) -> PayloadRef {
    let text = raw.unwrap_or_default();
    if flags & FLAG_SUMMARY_ONLY != 0 {
        let original_byte_len = meta
            .and_then(|m| m.original_byte_len)
            .unwrap_or(text.len() as u64);
        let external_spill_hint = meta.and_then(|m| m.spill_hint.clone());
        PayloadRef::SummaryOnly {
            summary: text,
            original_byte_len,
            external_spill_hint,
        }
    } else {
        PayloadRef::Inline { text }
    }
}

#[inline(never)]
pub(super) fn compact_from_transcript_item(item: &TranscriptItemRecord) -> CompactTurnItemV1 {
    let mut flags = 0u8;
    if item.synthetic {
        flags |= FLAG_SYNTHETIC;
    }
    if item.external_content {
        flags |= FLAG_EXTERNAL;
    }
    match item.lifecycle_state {
        TranscriptLifecycleState::Archived => flags |= FLAG_ARCHIVED,
        TranscriptLifecycleState::Superseded => flags |= FLAG_SUPERSEDED,
        TranscriptLifecycleState::Masked => flags |= FLAG_MASKED,
        TranscriptLifecycleState::RawDeleted => flags |= FLAG_RAW_DELETED,
        TranscriptLifecycleState::Active => {}
    }
    if item.redaction_state == TranscriptRedactionState::Masked {
        flags |= FLAG_MASKED;
    } else if item.redaction_state == TranscriptRedactionState::RawDeleted {
        flags |= FLAG_RAW_DELETED;
    }

    let mut meta = CompactTurnItemMetaV1 {
        actor: Some(item.actor.clone()),
        attachments: Vec::new(),
        content_digest: None,
        reply_to_item_id: item.reply_to_item_id.clone(),
        exit_code: None,
        duration_ms: None,
        original_byte_len: None,
        spill_hint: None,
        artifact_ids: Vec::new(),
        created_at: item.created_at,
        ordinal: item.item_ordinal_in_turn,
    };

    let (kind, status, text, name, call_id, detail) = match &item.payload {
        TranscriptItemPayload::UserMessage(body) => {
            if body.steering {
                flags |= FLAG_STEERING;
            }
            meta.attachments = body.attachments.clone();
            (
                KIND_USER,
                0,
                Some(body.text.preview_str().to_owned()),
                None,
                None,
                None,
            )
        }
        TranscriptItemPayload::AssistantMessage(body) => {
            meta.attachments = body.attachments.clone();
            let status = match body.settlement {
                AssistantMessageSettlement::Complete => 0,
                AssistantMessageSettlement::InterruptedDeliveredPrefix => 1,
            };
            (
                KIND_ASSISTANT,
                status,
                Some(body.text.preview_str().to_owned()),
                None,
                None,
                None,
            )
        }
        TranscriptItemPayload::ToolCall(body) => {
            let args = encode_payload_ref(&body.arguments_json, &mut flags, &mut meta);
            (
                KIND_TOOL_CALL,
                0,
                body.risk_level.clone(),
                Some(body.tool_name.clone()),
                Some(body.call_id.clone()),
                args,
            )
        }
        TranscriptItemPayload::ToolResult(body) => {
            if body.external_content {
                flags |= FLAG_EXTERNAL;
            }
            meta.exit_code = body.exit_code;
            meta.duration_ms = body.duration_ms;
            meta.content_digest = Some(body.content_sha256.clone());
            let out = encode_payload_ref(&body.output, &mut flags, &mut meta);
            let status = match body.outcome {
                ToolResultOutcome::Succeeded => 0,
                ToolResultOutcome::Failed => 1,
                ToolResultOutcome::Denied => 2,
                ToolResultOutcome::InterruptedOrOrphaned => 3,
            };
            (
                KIND_TOOL_RESULT,
                status,
                Some(body.summary.clone()),
                Some(body.tool_name.clone()),
                Some(body.call_id.clone()),
                out,
            )
        }
        TranscriptItemPayload::SystemEvent(body) => {
            if body.external_content {
                flags |= FLAG_EXTERNAL;
            }
            (
                KIND_SYSTEM_EVENT,
                0,
                Some(body.summary.clone()),
                Some(body.event_kind.clone()),
                None,
                None,
            )
        }
        TranscriptItemPayload::WorkMilestone(body) => {
            meta.artifact_ids = body.artifact_ids.clone();
            let status = match body.phase {
                WorkMilestonePhase::Started => 0,
                WorkMilestonePhase::Updated => 1,
                WorkMilestonePhase::Completed => 2,
                WorkMilestonePhase::Blocked => 3,
                WorkMilestonePhase::Cancelled => 4,
            };
            (
                KIND_WORK_MILESTONE,
                status,
                Some(body.summary.clone()),
                Some(body.title.clone()),
                Some(body.run_id.clone()),
                None,
            )
        }
    };

    CompactTurnItemV1 {
        kind,
        flags,
        authority: encode_authority(item.authority),
        status,
        item_seq: item.item_seq,
        observed_at: item.observed_at,
        body: Box::new(CompactTurnItemBodyV1 {
            item_id: item.item_id.clone(),
            text,
            name,
            call_id,
            detail,
            meta: Some(Box::new(meta)),
        }),
    }
}

#[inline(never)]
pub(super) fn compact_to_transcript_item(
    item: &CompactTurnItemV1,
    key: &ConversationKey,
    subject_id: &str,
    turn_id: &str,
    turn_seq: u64,
    fallback_actor: &ActorAttribution,
) -> TranscriptItemRecord {
    let flags = item.flags;
    let body = &item.body;
    let meta = body.meta.as_deref();
    let (lifecycle_state, redaction_state) = if flags & FLAG_RAW_DELETED != 0 {
        (
            TranscriptLifecycleState::RawDeleted,
            TranscriptRedactionState::RawDeleted,
        )
    } else if flags & FLAG_MASKED != 0 {
        let lc = if flags & FLAG_ARCHIVED != 0 {
            TranscriptLifecycleState::Archived
        } else if flags & FLAG_SUPERSEDED != 0 {
            TranscriptLifecycleState::Superseded
        } else {
            TranscriptLifecycleState::Masked
        };
        (lc, TranscriptRedactionState::Masked)
    } else if flags & FLAG_ARCHIVED != 0 {
        (
            TranscriptLifecycleState::Archived,
            TranscriptRedactionState::RawAvailable,
        )
    } else if flags & FLAG_SUPERSEDED != 0 {
        (
            TranscriptLifecycleState::Superseded,
            TranscriptRedactionState::RawAvailable,
        )
    } else {
        (
            TranscriptLifecycleState::Active,
            TranscriptRedactionState::RawAvailable,
        )
    };
    let external = flags & FLAG_EXTERNAL != 0;
    let payload = match item.kind {
        KIND_USER => TranscriptItemPayload::UserMessage(Box::new(UserItemBody {
            text: TextBodyRef::inline(body.text.clone().unwrap_or_default()),
            attachments: meta.map(|m| m.attachments.clone()).unwrap_or_default(),
            steering: flags & FLAG_STEERING != 0,
            original_role: None,
        })),
        KIND_ASSISTANT => TranscriptItemPayload::AssistantMessage(Box::new(AssistantItemBody {
            text: TextBodyRef::inline(body.text.clone().unwrap_or_default()),
            attachments: meta.map(|m| m.attachments.clone()).unwrap_or_default(),
            settlement: if item.status == 1 {
                AssistantMessageSettlement::InterruptedDeliveredPrefix
            } else {
                AssistantMessageSettlement::Complete
            },
        })),
        KIND_TOOL_CALL => TranscriptItemPayload::ToolCall(Box::new(ToolCallItemBody {
            call_id: body.call_id.clone().unwrap_or_default(),
            tool_name: body.name.clone().unwrap_or_default(),
            arguments_json: decode_payload_ref(body.detail.clone(), flags, meta),
            risk_level: body.text.clone(),
        })),
        KIND_TOOL_RESULT => {
            let output = decode_payload_ref(body.detail.clone(), flags, meta);
            let content_sha256 = meta
                .and_then(|m| m.content_digest.clone())
                .unwrap_or_else(|| output.content_sha256());
            let outcome = match item.status {
                1 => ToolResultOutcome::Failed,
                2 => ToolResultOutcome::Denied,
                3 => ToolResultOutcome::InterruptedOrOrphaned,
                _ => ToolResultOutcome::Succeeded,
            };
            TranscriptItemPayload::ToolResult(Box::new(ToolResultItemBody {
                call_id: body.call_id.clone().unwrap_or_default(),
                tool_name: body.name.clone().unwrap_or_default(),
                outcome,
                summary: body.text.clone().unwrap_or_default(),
                output,
                exit_code: meta.and_then(|m| m.exit_code),
                duration_ms: meta.and_then(|m| m.duration_ms),
                external_content: external,
                content_sha256,
            }))
        }
        KIND_SYSTEM_EVENT => TranscriptItemPayload::SystemEvent(Box::new(SystemEventItemBody {
            event_kind: body.name.clone().unwrap_or_default(),
            summary: body.text.clone().unwrap_or_default(),
            external_content: external,
        })),
        _ => {
            let phase = match item.status {
                1 => WorkMilestonePhase::Updated,
                2 => WorkMilestonePhase::Completed,
                3 => WorkMilestonePhase::Blocked,
                4 => WorkMilestonePhase::Cancelled,
                _ => WorkMilestonePhase::Started,
            };
            TranscriptItemPayload::WorkMilestone(Box::new(WorkMilestoneItemBody {
                run_id: body.call_id.clone().unwrap_or_default(),
                phase,
                title: body.name.clone().unwrap_or_default(),
                summary: body.text.clone().unwrap_or_default(),
                artifact_ids: meta.map(|m| m.artifact_ids.clone()).unwrap_or_default(),
            }))
        }
    };
    TranscriptItemRecord {
        key: key.clone(),
        mounted_subject_id: subject_id.to_owned(),
        item_id: body.item_id.clone(),
        item_seq: item.item_seq,
        turn_id: turn_id.to_owned(),
        turn_seq,
        item_ordinal_in_turn: meta.map_or(0, |m| m.ordinal),
        observed_at: item.observed_at,
        created_at: meta.map_or(item.observed_at, |m| m.created_at),
        authority: decode_authority(item.authority),
        actor: meta
            .and_then(|m| m.actor.clone())
            .unwrap_or_else(|| fallback_actor.clone()),
        reply_to_item_id: meta.and_then(|m| m.reply_to_item_id.clone()),
        lifecycle_state,
        redaction_state,
        synthetic: flags & FLAG_SYNTHETIC != 0,
        external_content: external,
        payload,
    }
}

#[inline(never)]
pub(super) fn mark_compact_item_superseded(item: &mut CompactTurnItemV1) {
    if item.flags & FLAG_RAW_DELETED == 0 {
        item.flags |= FLAG_SUPERSEDED;
        item.flags &= !FLAG_ARCHIVED;
    }
}

#[inline(never)]
pub(super) fn append_compact_item_to_session_parts(
    item: &CompactTurnItemV1,
    turn_id: &str,
    fallback_actor: &ActorAttribution,
    inputs: &mut Vec<TranscriptMessageRecord>,
    assistants: &mut Vec<TranscriptAssistantMessageRecord>,
) {
    if item.flags & (FLAG_RAW_DELETED | FLAG_MASKED | FLAG_SUPERSEDED) != 0 {
        return;
    }
    let body = &item.body;
    let meta = body.meta.as_deref();
    let actor = meta
        .and_then(|m| m.actor.clone())
        .unwrap_or_else(|| fallback_actor.clone());
    let created_at = meta.map_or(item.observed_at, |m| m.created_at);
    let authority = decode_authority(item.authority);
    match item.kind {
        KIND_USER => inputs.push(TranscriptMessageRecord {
            message_id: body.item_id.clone(),
            turn_id: turn_id.to_owned(),
            sequence: item.item_seq,
            role: "user".to_owned(),
            authority,
            content: body.text.clone().unwrap_or_default(),
            observed_at: item.observed_at,
            created_at,
            actor,
        }),
        KIND_ASSISTANT => assistants.push(TranscriptAssistantMessageRecord {
            message: TranscriptMessageRecord {
                message_id: body.item_id.clone(),
                turn_id: turn_id.to_owned(),
                sequence: item.item_seq,
                role: "assistant".to_owned(),
                authority,
                content: body.text.clone().unwrap_or_default(),
                observed_at: item.observed_at,
                created_at,
                actor,
            },
            settlement: if item.status == 1 {
                AssistantMessageSettlement::InterruptedDeliveredPrefix
            } else {
                AssistantMessageSettlement::Complete
            },
        }),
        _ => {}
    }
}

/// Pack `new_items` into `<= 3.5 KiB` `tx_item` chunks, appending to `tail_chunk` if it fits.
/// A single valid item exceeding 3.5 KiB (up to ESP 4 KiB `inline_text`) lives alone in 1 chunk.
#[inline(never)]
pub(super) fn pack_turn_item_chunks(
    head_hash: &str,
    turn_seq: u64,
    existing_chunk_count: u16,
    tail_chunk: Option<Box<CompactTurnItemChunkV1>>,
    new_items: Vec<CompactTurnItemV1>,
) -> Result<(u16, Vec<CompactMutation>)> {
    if new_items.is_empty() {
        return Ok((existing_chunk_count, Vec::new()));
    }
    let mut chunk_count = existing_chunk_count;
    let mut active = match tail_chunk {
        Some(chunk) => *chunk,
        None => {
            let idx = chunk_count;
            chunk_count = chunk_count
                .checked_add(1)
                .ok_or_else(|| Error::config_code("compact_esp_transcript", "chunk_overflow"))?;
            CompactTurnItemChunkV1 {
                chunk_index: idx,
                items: Vec::new(),
            }
        }
    };
    let mut mutations = Vec::new();
    for item in new_items {
        active.items.push(item);
        let bytes = bm_core::compact_runtime::json::to_vec(&active)
            .map_err(|e| Error::config("compact_esp_store_encode", e.to_string()))?;
        if bytes.len() <= MAX_TX_ITEM_CHUNK_BYTES || active.items.len() == 1 {
            continue;
        }
        let spilled = active.items.pop().expect("nonempty chunk");
        let prev_key = item_chunk_key(head_hash, turn_seq, active.chunk_index);
        mutations.push(CompactEspStore::put_json_serialized(
            NS_TX_ITEM, &prev_key, &active,
        )?);
        let next_idx = chunk_count;
        chunk_count = chunk_count
            .checked_add(1)
            .ok_or_else(|| Error::config_code("compact_esp_transcript", "chunk_overflow"))?;
        active = CompactTurnItemChunkV1 {
            chunk_index: next_idx,
            items: vec![spilled],
        };
    }
    if !active.items.is_empty() {
        let key = item_chunk_key(head_hash, turn_seq, active.chunk_index);
        mutations.push(CompactEspStore::put_json_serialized(
            NS_TX_ITEM, &key, &active,
        )?);
    }
    Ok((chunk_count, mutations))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_turn_item_meta_v1_deserializes_legacy_json_without_duration_ms() {
        let legacy = r#"{"exit_code":0,"created_at":100,"ordinal":2}"#;
        let meta: CompactTurnItemMetaV1 =
            bm_core::compact_runtime::json::from_str(legacy).expect("legacy meta decodes");
        assert_eq!(meta.exit_code, Some(0));
        assert_eq!(meta.duration_ms, None);
        let encoded = bm_core::compact_runtime::json::to_string(&meta).expect("meta encodes");
        assert!(!encoded.contains("duration_ms"));
    }

    #[test]
    fn compact_tool_result_round_trips_duration_ms_losslessly() {
        let key = ConversationKey::new("space-1", "sdk.direct", "conv-1").unwrap();
        let actor = ActorAttribution::for_subject("subject-1");
        let record = TranscriptItemRecord {
            key: key.clone(),
            mounted_subject_id: "subject-1".to_string(),
            item_id: "item-1".to_string(),
            item_seq: 1,
            turn_id: "turn-1".to_string(),
            turn_seq: 1,
            item_ordinal_in_turn: 0,
            observed_at: 100,
            created_at: 100,
            authority: MemoryEvidenceAuthority::RuntimeObservation,
            actor: actor.clone(),
            reply_to_item_id: None,
            lifecycle_state: TranscriptLifecycleState::Active,
            redaction_state: TranscriptRedactionState::RawAvailable,
            synthetic: false,
            external_content: false,
            payload: TranscriptItemPayload::ToolResult(Box::new(ToolResultItemBody {
                call_id: "call-1".to_string(),
                tool_name: "read_file".to_string(),
                outcome: ToolResultOutcome::Succeeded,
                summary: "ok".to_string(),
                output: PayloadRef::inline("done"),
                exit_code: Some(0),
                duration_ms: Some(1234),
                external_content: false,
                content_sha256: "a".repeat(64),
            })),
        };
        let compact = compact_from_transcript_item(&record);
        let encoded = bm_core::compact_runtime::json::to_vec(&compact).unwrap();
        let decoded_compact: CompactTurnItemV1 =
            bm_core::compact_runtime::json::from_slice(&encoded).unwrap();
        let round_tripped =
            compact_to_transcript_item(&decoded_compact, &key, "subject-1", "turn-1", 1, &actor);
        assert_eq!(round_tripped, record);
    }

    #[test]
    fn compact_turn_types_reject_unknown_fields() {
        let meta_err = bm_core::compact_runtime::json::from_str::<CompactTurnItemMetaV1>(
            r#"{"exit_code":0,"created_at":100,"ordinal":2,"__unexpected_extra_field":1}"#,
        )
        .unwrap_err();
        assert!(meta_err.to_string().contains("unknown field"), "{meta_err}");

        let item_err = bm_core::compact_runtime::json::from_str::<CompactTurnItemV1>(
            r#"{"__unexpected_extra_field":1,"i":"item-1"}"#,
        )
        .unwrap_err();
        assert!(item_err.to_string().contains("unknown field"), "{item_err}");

        let body_err = bm_core::compact_runtime::json::from_str::<
            super::super::compact_turn_doc::CompactTurnBodyV1,
        >(r#"{"__unexpected_extra_field":1,"input_messages":[]}"#)
        .err()
        .expect("CompactTurnBodyV1 must reject unknown field");
        assert!(body_err.to_string().contains("unknown field"), "{body_err}");
    }
}
