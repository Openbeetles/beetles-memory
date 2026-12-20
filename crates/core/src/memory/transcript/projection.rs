//! Lossless in-memory projection between Store v33 physical `(header, items, blobs)` records
//! and read-only `TranscriptTurnRecord` views, plus lossless canonical turn admission into v33.

use std::collections::{BTreeMap, BTreeSet};

use crate::budget::TranscriptGovernanceBudget;
use crate::error::{Error, Result};

use super::admission::admit_text_body;
use super::model::{
    AssistantItemBody, TextBodyRef, TranscriptItemPayload, TranscriptItemRecord,
    TranscriptPerceptionItemUse, TurnPhase, TurnTerminalStatus, UserItemBody,
};
use super::reasoning_and_digest::sha256_hex;
use super::turn_header::{
    TranscriptTurnHeader, TranscriptTurnMessageRefV1, TranscriptTurnSettledSummaryV1,
    EMPTY_TEXT_SHA256_HEX, RAW_DELETED_ASSISTANT_PLACEHOLDER,
};
use super::*;

const PROJECTION_STAGE: &str = "conversation_transcript_projection";

/// Builds the compact settled summary from a settled turn's header and items without storing
/// any message text. Prioritizes `ToolResult` over `ToolCall` per `call_id` so real tool
/// summaries and `external_content` taint flags are never shadowed.
pub fn build_settled_summary_from_items(
    header: &TranscriptTurnHeader,
    items: &[TranscriptItemRecord],
    external_thread_id: Option<&str>,
    candidate_ids: Vec<String>,
) -> Result<TranscriptTurnSettledSummaryV1> {
    let status = match header.turn_phase {
        TurnPhase::Open => {
            return Err(Error::config_code(
                PROJECTION_STAGE,
                "cannot_summarize_open_turn",
            ));
        }
        TurnPhase::Settled(status) => status,
    };

    let mut input_refs = Vec::new();
    let mut assistant_refs = Vec::new();
    let mut tool_observations = Vec::new();
    let mut seen_tool_call_ids = BTreeSet::new();

    // Pass 1: collect ToolResult observations first so real output summaries & external_content
    // taint flags always win over earlier ToolCall items for the same call_id.
    for item in items {
        if item.synthetic || item.redaction_state != TranscriptRedactionState::RawAvailable {
            continue;
        }
        if let TranscriptItemPayload::ToolResult(body) = &item.payload {
            if tool_observations.len() < crate::memory::MAX_PROCEDURAL_EVIDENCE_ITEMS
                && seen_tool_call_ids.insert(body.call_id.clone())
            {
                let summary = if body.summary.is_empty() {
                    body.output.summary_or_preview().to_string()
                } else {
                    body.summary.clone()
                };
                tool_observations.push(ToolObservationDigest {
                    observation_id: item.item_id.clone(),
                    call_id: body.call_id.clone(),
                    tool_name: body.tool_name.clone(),
                    summary,
                    external_content: body.external_content,
                });
            }
        }
    }

    // Pass 2: collect conversational messages (user & assistant) and orphan ToolCall fallback.
    for item in items {
        if item.synthetic {
            continue;
        }
        match &item.payload {
            TranscriptItemPayload::UserMessage(body) => {
                let text = body.text.preview_str();
                if item.redaction_state == TranscriptRedactionState::RawAvailable
                    && text.trim().is_empty()
                {
                    continue;
                }
                let raw_deleted = item.redaction_state == TranscriptRedactionState::RawDeleted
                    || header.redaction_state == TranscriptRedactionState::RawDeleted;
                let content_sha256 = if raw_deleted {
                    EMPTY_TEXT_SHA256_HEX.to_string()
                } else {
                    body.text.content_sha256()
                };
                let role = body.original_role.as_deref().unwrap_or("user").to_string();
                input_refs.push(TranscriptTurnMessageRefV1 {
                    message_id: item.item_id.clone(),
                    item_seq: item.item_seq,
                    role,
                    authority: item.authority,
                    content_sha256,
                    observed_at: item.observed_at,
                    created_at: item.created_at,
                    settlement: None,
                    raw_deleted,
                });
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                let text = body.text.preview_str();
                if item.redaction_state == TranscriptRedactionState::RawAvailable
                    && text.trim().is_empty()
                {
                    continue;
                }
                let authority = if matches!(
                    item.authority,
                    MemoryEvidenceAuthority::AssistantUtterance
                        | MemoryEvidenceAuthority::AssistantSelfClaim
                ) {
                    item.authority
                } else {
                    MemoryEvidenceAuthority::AssistantUtterance
                };
                let raw_deleted = item.redaction_state == TranscriptRedactionState::RawDeleted
                    || header.redaction_state == TranscriptRedactionState::RawDeleted;
                let content_sha256 =
                    if header.redaction_state == TranscriptRedactionState::RawDeleted {
                        EMPTY_TEXT_SHA256_HEX.to_string()
                    } else if raw_deleted {
                        sha256_hex(RAW_DELETED_ASSISTANT_PLACEHOLDER.as_bytes())
                    } else {
                        body.text.content_sha256()
                    };
                assistant_refs.push(TranscriptTurnMessageRefV1 {
                    message_id: item.item_id.clone(),
                    item_seq: item.item_seq,
                    role: "assistant".to_string(),
                    authority,
                    content_sha256,
                    observed_at: item.observed_at,
                    created_at: item.created_at,
                    settlement: Some(body.settlement),
                    raw_deleted,
                });
            }
            TranscriptItemPayload::ToolCall(body) => {
                if item.redaction_state == TranscriptRedactionState::RawAvailable
                    && tool_observations.len() < crate::memory::MAX_PROCEDURAL_EVIDENCE_ITEMS
                    && seen_tool_call_ids.insert(body.call_id.clone())
                {
                    tool_observations.push(ToolObservationDigest {
                        observation_id: item.item_id.clone(),
                        call_id: body.call_id.clone(),
                        tool_name: body.tool_name.clone(),
                        summary: body.arguments_json.summary_or_preview().to_string(),
                        external_content: false,
                    });
                }
            }
            TranscriptItemPayload::ToolResult(_)
            | TranscriptItemPayload::SystemEvent(_)
            | TranscriptItemPayload::WorkMilestone(_) => {}
        }
    }

    let has_interrupted_prefix = assistant_refs
        .iter()
        .any(|m| m.settlement == Some(AssistantMessageSettlement::InterruptedDeliveredPrefix));
    let delivery_status = match status {
        TurnTerminalStatus::Completed => {
            if has_interrupted_prefix {
                MemoryTurnDeliveryStatus::IncompleteStream
            } else if assistant_refs.is_empty() && tool_observations.is_empty() {
                MemoryTurnDeliveryStatus::UserOnly
            } else {
                MemoryTurnDeliveryStatus::Delivered
            }
        }
        TurnTerminalStatus::UserOnly => {
            assistant_refs.clear();
            MemoryTurnDeliveryStatus::UserOnly
        }
        TurnTerminalStatus::Cancelled => MemoryTurnDeliveryStatus::Cancelled,
        TurnTerminalStatus::UpstreamFailed => MemoryTurnDeliveryStatus::UpstreamFailed,
        TurnTerminalStatus::IncompleteStream | TurnTerminalStatus::InterruptedByCrash => {
            MemoryTurnDeliveryStatus::IncompleteStream
        }
        TurnTerminalStatus::RejectedByPolicy => {
            assistant_refs.clear();
            MemoryTurnDeliveryStatus::RejectedByPolicy
        }
    };

    if matches!(
        delivery_status,
        MemoryTurnDeliveryStatus::Cancelled
            | MemoryTurnDeliveryStatus::UpstreamFailed
            | MemoryTurnDeliveryStatus::IncompleteStream
    ) {
        let len = assistant_refs.len();
        for (idx, asst) in assistant_refs.iter_mut().enumerate() {
            if idx + 1 < len
                && asst.settlement == Some(AssistantMessageSettlement::InterruptedDeliveredPrefix)
            {
                asst.settlement = Some(AssistantMessageSettlement::Complete);
            }
        }
    }

    let mut message_refs = Vec::with_capacity(input_refs.len() + assistant_refs.len());
    message_refs.extend(input_refs);
    message_refs.extend(assistant_refs);
    if header.lifecycle_state == TranscriptLifecycleState::RawDeleted {
        tool_observations.clear();
    }

    let (first_observed_at, last_observed_at) =
        message_refs
            .iter()
            .fold((0u64, 0u64), |(first, last), msg| {
                let next_first = if first == 0 {
                    msg.observed_at
                } else {
                    first.min(msg.observed_at)
                };
                (next_first, last.max(msg.observed_at))
            });
    let session_chat_id = external_thread_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != header.key.conversation_id)
        .map(str::to_owned);

    let mut summary = TranscriptTurnSettledSummaryV1 {
        delivery_status,
        session_chat_id,
        visible_message_count: message_refs.len() as u64,
        first_observed_at,
        last_observed_at,
        host_ui_visible_count: 0,
        host_ui_first_observed_at: None,
        host_ui_last_observed_at: None,
        message_refs,
        tool_observations,
        candidate_ids,
    };
    summary.refresh_host_ui_stats(header.lifecycle_state, header.redaction_state);
    Ok(summary)
}

/// Maps `TranscriptTurnHeader.perception_source_uses` (`first_affected_item_seq`) back into
/// canonical `TranscriptPerceptionSourceUseV1` (`first_affected_assistant_sequence`) using the
/// header's `settled_summary.message_refs`.
pub fn map_header_perception_uses_to_canonical(
    header: &TranscriptTurnHeader,
) -> Vec<TranscriptPerceptionSourceUseV1> {
    let Some(summary) = header.settled_summary.as_ref() else {
        return Vec::new();
    };
    if header.perception_source_uses.is_empty() {
        return Vec::new();
    }
    let input_count = summary
        .message_refs
        .iter()
        .filter(|m| m.settlement.is_none())
        .count() as u64;
    let assistant_seqs: Vec<(u64, u64)> = summary
        .message_refs
        .iter()
        .filter(|m| m.settlement.is_some())
        .enumerate()
        .map(|(idx, m)| (m.item_seq, input_count + 1 + idx as u64))
        .collect();
    let mut uses = Vec::with_capacity(header.perception_source_uses.len());
    for usage in &header.perception_source_uses {
        if let Some(&(_, asst_seq)) = assistant_seqs
            .iter()
            .find(|(item_seq, _)| *item_seq >= usage.first_affected_item_seq)
        {
            uses.push(TranscriptPerceptionSourceUseV1 {
                source: usage.source.clone(),
                first_affected_assistant_sequence: asst_seq,
                delivery: usage.delivery.clone(),
            });
        }
    }
    uses.sort();
    uses.dedup();
    uses
}

fn hydrate_text_body<F>(text: &TextBodyRef, resolve_blob: &mut F) -> Result<String>
where
    F: FnMut(&str) -> Result<Option<Vec<u8>>>,
{
    match text {
        TextBodyRef::Inline { text } => Ok(text.clone()),
        TextBodyRef::BlobBacked {
            preview, blob_key, ..
        } => {
            if let Some(bytes) = resolve_blob(blob_key)? {
                if let Ok(full) = String::from_utf8(bytes) {
                    return Ok(full);
                }
            }
            Ok(preview.clone())
        }
    }
}

/// Projects a settled v33 `(header, items)` pair into a read-only in-memory `TranscriptTurnRecord`
/// with optional blob hydration for `BlobBacked` items. Never writes to storage.
pub fn project_settled_turn_record<F>(
    header: &TranscriptTurnHeader,
    items: &[TranscriptItemRecord],
    mut resolve_blob: F,
) -> Result<TranscriptTurnRecord>
where
    F: FnMut(&str) -> Result<Option<Vec<u8>>>,
{
    if header.turn_phase.is_open() {
        return Err(Error::config_code(
            PROJECTION_STAGE,
            "cannot_project_open_turn_to_canonical_record",
        ));
    }
    let summary = header
        .settled_summary
        .as_ref()
        .ok_or_else(|| Error::config_code(PROJECTION_STAGE, "settled_turn_missing_summary"))?;
    let canonical_turn_digest = header
        .canonical_turn_digest
        .clone()
        .ok_or_else(|| Error::config_code(PROJECTION_STAGE, "settled_turn_missing_digest"))?;

    let mut actor = header.actor.clone();
    actor.subject_id = Some(header.mounted_subject_id.clone());

    let item_by_seq: BTreeMap<u64, &TranscriptItemRecord> =
        items.iter().map(|item| (item.item_seq, item)).collect();

    let mut input_messages = Vec::new();
    let mut assistant_messages = Vec::new();
    let mut seq = 0u64;

    for msg_ref in &summary.message_refs {
        seq = seq.saturating_add(1);
        let item = item_by_seq.get(&msg_ref.item_seq).copied();
        let is_turn_deleted = header.redaction_state == TranscriptRedactionState::RawDeleted;
        match msg_ref.settlement {
            None => {
                let content = if is_turn_deleted || msg_ref.raw_deleted {
                    String::new()
                } else if let Some(TranscriptItemPayload::UserMessage(body)) =
                    item.map(|i| &i.payload)
                {
                    hydrate_text_body(&body.text, &mut resolve_blob)?
                } else {
                    String::new()
                };
                let msg_actor = item
                    .map(|i| i.actor.clone())
                    .unwrap_or_else(|| header.actor.clone());
                input_messages.push(TranscriptMessageRecord {
                    message_id: msg_ref.message_id.clone(),
                    turn_id: header.turn_id.clone(),
                    sequence: seq,
                    role: msg_ref.role.clone(),
                    authority: msg_ref.authority,
                    content,
                    observed_at: msg_ref.observed_at,
                    created_at: msg_ref.created_at,
                    actor: msg_actor,
                });
            }
            Some(settlement) => {
                let content = if is_turn_deleted {
                    String::new()
                } else if msg_ref.raw_deleted {
                    RAW_DELETED_ASSISTANT_PLACEHOLDER.to_string()
                } else if let Some(TranscriptItemPayload::AssistantMessage(body)) =
                    item.map(|i| &i.payload)
                {
                    hydrate_text_body(&body.text, &mut resolve_blob)?
                } else {
                    String::new()
                };
                let mut asst_actor = item
                    .map(|i| i.actor.clone())
                    .unwrap_or_else(|| header.actor.clone());
                asst_actor.subject_id = Some(header.mounted_subject_id.clone());
                asst_actor.speaker_kind = "llm_agent".to_string();
                if asst_actor.speaker_id.trim().is_empty()
                    || asst_actor.speaker_id.len() > 256
                    || asst_actor.speaker_id.chars().any(char::is_control)
                {
                    asst_actor.speaker_id = header.mounted_subject_id.clone();
                }
                assistant_messages.push(TranscriptAssistantMessageRecord {
                    message: TranscriptMessageRecord {
                        message_id: msg_ref.message_id.clone(),
                        turn_id: header.turn_id.clone(),
                        sequence: seq,
                        role: "assistant".to_string(),
                        authority: msg_ref.authority,
                        content,
                        observed_at: msg_ref.observed_at,
                        created_at: msg_ref.created_at,
                        actor: asst_actor,
                    },
                    settlement,
                });
            }
        }
    }

    let perception_source_uses = map_header_perception_uses_to_canonical(header);
    let record = TranscriptTurnRecord {
        factual_admission_revision: header.factual_admission_revision,
        key: header.key.clone(),
        turn_id: header.turn_id.clone(),
        session_chat_id: header.session_chat_id().to_string(),
        canonical_turn_digest,
        sequence: header.turn_seq,
        delivery_status: summary.delivery_status,
        source: header.source.clone(),
        subject: header.mounted_subject_id.clone(),
        mounted_relationship_id: header.mounted_relationship_id.clone(),
        source_scope: header.source_scope.clone(),
        learning_ceiling: header.learning_ceiling,
        actor,
        input_messages,
        assistant_messages,
        perception_source_uses,
        external_content_manifest: header.external_content_manifest.clone(),
        tool_observations: summary.tool_observations.clone(),
        host_refs: header.host_refs.clone(),
        learning_evidence: header.learning_evidence.as_deref().cloned(),
        external_content_used: header.external_content_used,
        candidate_ids: summary.candidate_ids.clone(),
        lifecycle_state: header.lifecycle_state,
        redaction_state: header.redaction_state,
        created_at: header.created_at,
        updated_at: header.updated_at,
        settled_at: header.settled_at,
    };
    record.validate_canonical_intake()?;
    Ok(record)
}

/// Losslessly converts a validated `TranscriptTurnRecord` (from `finalize_turn` or
/// `append_canonical_turn_intent`) into Store v33 authoritative `(header, items, blobs)` records.
pub fn canonical_turn_to_v33_records(
    record: &TranscriptTurnRecord,
    turn_seq: u64,
    start_item_seq: u64,
    budget: &TranscriptGovernanceBudget,
) -> Result<(
    TranscriptTurnHeader,
    Vec<TranscriptItemRecord>,
    Vec<PreparedBlobWrite>,
)> {
    record.validate_canonical_intake()?;
    if turn_seq == 0 {
        return Err(Error::config_code(
            PROJECTION_STAGE,
            "turn_seq_must_be_positive",
        ));
    }
    let mut items =
        Vec::with_capacity(record.input_messages.len() + record.assistant_messages.len());
    let mut blobs = Vec::new();
    let mut message_refs =
        Vec::with_capacity(record.input_messages.len() + record.assistant_messages.len());
    let mut next_item_seq = start_item_seq.max(1);
    let mut ordinal = 0u32;
    let is_deleted = record.redaction_state == TranscriptRedactionState::RawDeleted;

    for msg in &record.input_messages {
        let item_seq = next_item_seq;
        next_item_seq = next_item_seq.saturating_add(1);
        ordinal = ordinal.saturating_add(1);
        let (text_ref, blob) = if is_deleted {
            (TextBodyRef::inline(""), None)
        } else {
            admit_text_body(
                &msg.content,
                &record.key,
                &record.subject,
                &record.turn_id,
                &msg.message_id,
                budget,
            )?
        };
        if let Some(blob) = blob {
            blobs.push(blob);
        }
        let content_sha256 = if is_deleted {
            EMPTY_TEXT_SHA256_HEX.to_string()
        } else {
            text_ref.content_sha256()
        };
        let original_role = (!msg.role.eq_ignore_ascii_case("user")).then(|| msg.role.clone());
        let external = msg.authority == MemoryEvidenceAuthority::ExternalContent;
        items.push(TranscriptItemRecord {
            key: record.key.clone(),
            mounted_subject_id: record.subject.clone(),
            item_id: msg.message_id.clone(),
            item_seq,
            turn_id: record.turn_id.clone(),
            turn_seq,
            item_ordinal_in_turn: ordinal,
            observed_at: msg.observed_at,
            created_at: msg.created_at,
            authority: msg.authority,
            actor: msg.actor.clone(),
            reply_to_item_id: None,
            lifecycle_state: record.lifecycle_state,
            redaction_state: record.redaction_state,
            synthetic: false,
            external_content: external,
            payload: TranscriptItemPayload::UserMessage(Box::new(UserItemBody {
                text: text_ref,
                attachments: Vec::new(),
                steering: false,
                original_role,
            })),
        });
        message_refs.push(TranscriptTurnMessageRefV1 {
            message_id: msg.message_id.clone(),
            item_seq,
            role: msg.role.clone(),
            authority: msg.authority,
            content_sha256,
            observed_at: msg.observed_at,
            created_at: msg.created_at,
            settlement: None,
            raw_deleted: is_deleted,
        });
    }

    let mut assistant_seq_to_item_seq = BTreeMap::new();
    for asst in &record.assistant_messages {
        let msg = &asst.message;
        let item_seq = next_item_seq;
        next_item_seq = next_item_seq.saturating_add(1);
        ordinal = ordinal.saturating_add(1);
        assistant_seq_to_item_seq.insert(msg.sequence, item_seq);
        let (text_ref, blob) = if is_deleted {
            (TextBodyRef::inline(""), None)
        } else {
            admit_text_body(
                &msg.content,
                &record.key,
                &record.subject,
                &record.turn_id,
                &msg.message_id,
                budget,
            )?
        };
        if let Some(blob) = blob {
            blobs.push(blob);
        }
        let content_sha256 = if is_deleted {
            EMPTY_TEXT_SHA256_HEX.to_string()
        } else {
            text_ref.content_sha256()
        };
        items.push(TranscriptItemRecord {
            key: record.key.clone(),
            mounted_subject_id: record.subject.clone(),
            item_id: msg.message_id.clone(),
            item_seq,
            turn_id: record.turn_id.clone(),
            turn_seq,
            item_ordinal_in_turn: ordinal,
            observed_at: msg.observed_at,
            created_at: msg.created_at,
            authority: msg.authority,
            actor: msg.actor.clone(),
            reply_to_item_id: None,
            lifecycle_state: record.lifecycle_state,
            redaction_state: record.redaction_state,
            synthetic: false,
            external_content: false,
            payload: TranscriptItemPayload::AssistantMessage(Box::new(AssistantItemBody {
                text: text_ref,
                attachments: Vec::new(),
                settlement: asst.settlement,
            })),
        });
        message_refs.push(TranscriptTurnMessageRefV1 {
            message_id: msg.message_id.clone(),
            item_seq,
            role: "assistant".to_string(),
            authority: msg.authority,
            content_sha256,
            observed_at: msg.observed_at,
            created_at: msg.created_at,
            settlement: Some(asst.settlement),
            raw_deleted: is_deleted,
        });
    }

    let perception_source_uses = record
        .perception_source_uses
        .iter()
        .filter_map(|usage| {
            let item_seq = assistant_seq_to_item_seq
                .range(usage.first_affected_assistant_sequence..)
                .next()
                .map(|(_, seq)| *seq)?;
            Some(TranscriptPerceptionItemUse {
                source: usage.source.clone(),
                first_affected_item_seq: item_seq,
                delivery: usage.delivery.clone(),
            })
        })
        .collect::<Vec<_>>();

    let terminal = match record.delivery_status {
        MemoryTurnDeliveryStatus::Delivered => TurnTerminalStatus::Completed,
        MemoryTurnDeliveryStatus::UserOnly => TurnTerminalStatus::UserOnly,
        MemoryTurnDeliveryStatus::Cancelled => TurnTerminalStatus::Cancelled,
        MemoryTurnDeliveryStatus::UpstreamFailed => TurnTerminalStatus::UpstreamFailed,
        MemoryTurnDeliveryStatus::IncompleteStream => TurnTerminalStatus::IncompleteStream,
        MemoryTurnDeliveryStatus::RejectedByPolicy => TurnTerminalStatus::RejectedByPolicy,
    };
    let (first_observed_at, last_observed_at) =
        message_refs
            .iter()
            .fold((0u64, 0u64), |(first, last), msg| {
                let next_first = if first == 0 {
                    msg.observed_at
                } else {
                    first.min(msg.observed_at)
                };
                (next_first, last.max(msg.observed_at))
            });
    let session_chat_id = (!record.session_chat_id.trim().is_empty()
        && record.session_chat_id != record.key.conversation_id)
        .then(|| record.session_chat_id.clone());
    let mut summary = TranscriptTurnSettledSummaryV1 {
        delivery_status: record.delivery_status,
        session_chat_id,
        visible_message_count: message_refs.len() as u64,
        first_observed_at,
        last_observed_at,
        host_ui_visible_count: 0,
        host_ui_first_observed_at: None,
        host_ui_last_observed_at: None,
        message_refs,
        tool_observations: if is_deleted {
            Vec::new()
        } else {
            record.tool_observations.clone()
        },
        candidate_ids: record.candidate_ids.clone(),
    };
    summary.refresh_host_ui_stats(record.lifecycle_state, record.redaction_state);

    let (first_item_seq, last_item_seq) = match (items.first(), items.last()) {
        (Some(first), Some(last)) => (first.item_seq, last.item_seq),
        _ => (0, 0),
    };
    let settled_at = record
        .settled_at
        .unwrap_or(record.updated_at)
        .max(record.created_at);
    let header = TranscriptTurnHeader {
        key: record.key.clone(),
        mounted_subject_id: record.subject.clone(),
        turn_id: record.turn_id.clone(),
        turn_seq,
        first_item_seq,
        last_item_seq,
        item_count: items.len() as u64,
        turn_phase: TurnPhase::Settled(terminal),
        lifecycle_state: record.lifecycle_state,
        redaction_state: record.redaction_state,
        parent_turn_id: None,
        supersedes_turn_id: None,
        open_tool_call_ids: Vec::new(),
        open_seen_tool_call_ids: Vec::new(),
        open_tool_result_digests: Vec::new(),
        actor: record.actor.clone(),
        source: record.source.clone(),
        source_scope: record.source_scope.clone(),
        mounted_relationship_id: record.mounted_relationship_id.clone(),
        learning_ceiling: record.learning_ceiling,
        factual_admission_revision: record.factual_admission_revision,
        canonical_turn_digest: Some(record.canonical_turn_digest.clone()),
        external_content_used: record.external_content_used,
        external_content_manifest: if is_deleted {
            None
        } else {
            record.external_content_manifest.clone()
        },
        perception_source_uses: if is_deleted {
            Vec::new()
        } else {
            perception_source_uses
        },
        execution_observation: None,
        host_refs: record.host_refs.clone(),
        learning_evidence: if is_deleted {
            None
        } else {
            record.learning_evidence.clone().map(Box::new)
        },
        selection_receipt_id: if is_deleted {
            None
        } else {
            record
                .learning_evidence
                .as_ref()
                .and_then(|e| e.selection_receipt.as_ref())
                .map(|r| r.selection_digest.clone())
        },
        created_at: record.created_at,
        updated_at: record.updated_at,
        settled_at: Some(settled_at),
        settled_summary: Some(summary),
    };
    header.validate_header()?;
    for item in &items {
        item.validate_item()?;
    }
    Ok((header, items, blobs))
}
