use super::model::{
    synthesize_transcript_item_id, transcript_blob_storage_key, AssistantItemBody, PayloadRef,
    SystemEventItemBody, TextBodyRef, ToolCallItemBody, ToolResultItemBody, TranscriptBlobSlot,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptTurnHeader, UserItemBody,
    WorkMilestoneItemBody, MAX_TEXT_PREVIEW_BYTES,
};
use super::operations::TranscriptItemInput;
use super::reasoning_and_digest::sha256_hex;
pub use super::reasoning_and_digest::{
    build_interrupted_orphan_tool_results, build_interrupted_orphan_tool_results_with_items,
    compute_canonical_turn_digest_v3, head_tail_utf8_truncate, settle_turn_header,
    strip_assistant_reasoning_tags, utf8_preview_prefix,
};
use super::*;
use crate::budget::TranscriptGovernanceBudget;
use std::collections::{BTreeSet, HashMap, HashSet};

const ADMISSION_STAGE: &str = "conversation_transcript_admission";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedBlobWrite {
    pub blob_key: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub slot: TranscriptBlobSlot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmittedItemBundle {
    pub item: TranscriptItemRecord,
    pub blobs: Vec<PreparedBlobWrite>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmittedBatchResult {
    pub items: Vec<TranscriptItemRecord>,
    pub blobs: Vec<PreparedBlobWrite>,
    pub skipped_duplicate_tool_results: usize,
}

pub fn admit_text_body(
    raw: &str,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: &str,
    item_id: &str,
    budget: &TranscriptGovernanceBudget,
) -> Result<(TextBodyRef, Option<PreparedBlobWrite>)> {
    if raw.len() > budget.transcript_message_max_bytes {
        return Err(Error::config_code(
            ADMISSION_STAGE,
            "transcript_message_exceeds_profile_max_bytes",
        ));
    }
    if raw.len() <= budget.transcript_inline_text_max_bytes {
        return Ok((TextBodyRef::inline(raw), None));
    }
    let sha256 = sha256_hex(raw.as_bytes());
    let blob_key = transcript_blob_storage_key(
        key,
        mounted_subject_id,
        turn_id,
        item_id,
        TranscriptBlobSlot::TextBody,
    );
    let preview_cap = MAX_TEXT_PREVIEW_BYTES.min(budget.transcript_inline_text_max_bytes);
    let preview = utf8_preview_prefix(raw, preview_cap);
    let blob = PreparedBlobWrite {
        blob_key: blob_key.clone(),
        bytes: raw.as_bytes().to_vec(),
        sha256: sha256.clone(),
        slot: TranscriptBlobSlot::TextBody,
    };
    Ok((
        TextBodyRef::BlobBacked {
            preview,
            blob_key,
            byte_len: raw.len() as u64,
            sha256,
        },
        Some(blob),
    ))
}

/// Admits tool arguments or tool output under the compiled profile budget.
/// Never rejects oversized tool payloads: degrades inline -> exclusive blob -> 60%/40% truncated blob
/// (or `SummaryOnly` on ESP profiles where `tool_payload_blob_max_bytes == 0`).
#[allow(clippy::too_many_arguments)]
pub fn admit_tool_payload(
    raw: &str,
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: &str,
    item_id: &str,
    slot: TranscriptBlobSlot,
    budget: &TranscriptGovernanceBudget,
    external_spill_hint: Option<String>,
) -> (PayloadRef, Option<PreparedBlobWrite>) {
    if raw.len() <= budget.tool_payload_inline_max_bytes {
        return (PayloadRef::inline(raw), None);
    }
    if budget.tool_payload_blob_max_bytes == 0
        || (raw.len() > budget.tool_payload_blob_max_bytes && external_spill_hint.is_some())
    {
        return (
            PayloadRef::SummaryOnly {
                summary: head_tail_utf8_truncate(raw, budget.tool_payload_inline_max_bytes),
                original_byte_len: raw.len() as u64,
                external_spill_hint,
            },
            None,
        );
    }
    let truncated = raw.len() > budget.tool_payload_blob_max_bytes;
    let stored_text = if truncated {
        head_tail_utf8_truncate(raw, budget.tool_payload_blob_max_bytes)
    } else {
        raw.to_string()
    };
    let preview_cap = MAX_TEXT_PREVIEW_BYTES.min(budget.tool_payload_inline_max_bytes);
    let head_tail_preview = head_tail_utf8_truncate(&stored_text, preview_cap);
    let sha256 = sha256_hex(stored_text.as_bytes());
    let blob_key = transcript_blob_storage_key(key, mounted_subject_id, turn_id, item_id, slot);
    let byte_len = stored_text.len() as u64;
    let blob = PreparedBlobWrite {
        blob_key: blob_key.clone(),
        bytes: stored_text.into_bytes(),
        sha256: sha256.clone(),
        slot,
    };
    (
        PayloadRef::BlobBacked {
            head_tail_preview,
            blob_key,
            byte_len,
            sha256,
            truncated,
        },
        Some(blob),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn admit_turn_items_batch(
    header: &mut TranscriptTurnHeader,
    inputs: &[TranscriptItemInput],
    next_item_seq: u64,
    existing_tool_call_ids: &[String],
    existing_tool_results: &[(String, String)],
    budget: &TranscriptGovernanceBudget,
    now_secs: u64,
) -> Result<AdmittedBatchResult> {
    if !header.turn_phase.is_open() {
        return Err(Error::config_code(
            ADMISSION_STAGE,
            "cannot_append_items_to_settled_turn",
        ));
    }
    if inputs.is_empty() || inputs.len() > budget.max_items_per_append_batch {
        return Err(Error::config_code(
            ADMISSION_STAGE,
            "append_batch_size_outside_profile_budget",
        ));
    }
    if next_item_seq == 0 || (header.last_item_seq > 0 && next_item_seq <= header.last_item_seq) {
        return Err(Error::config_code(
            ADMISSION_STAGE,
            "non_monotonic_item_sequence",
        ));
    }

    let mut seen_call_ids: HashSet<String> = existing_tool_call_ids.iter().cloned().collect();
    for id in &header.open_seen_tool_call_ids {
        seen_call_ids.insert(id.clone());
    }
    for open_id in &header.open_tool_call_ids {
        seen_call_ids.insert(open_id.clone());
    }
    let mut seen_results: HashMap<String, String> = existing_tool_results.iter().cloned().collect();
    for (call_id, digest) in &header.open_tool_result_digests {
        seen_results
            .entry(call_id.clone())
            .or_insert_with(|| digest.clone());
    }

    let mut staged_items = Vec::with_capacity(inputs.len());
    let mut staged_blobs = Vec::new();
    let mut skipped_duplicate_tool_results = 0usize;
    let mut next_open_calls = header.open_tool_call_ids.clone();
    let mut seq = next_item_seq;
    let mut ordinal = u32::try_from(header.item_count)
        .map_err(|_| Error::config_code(ADMISSION_STAGE, "turn_item_ordinal_overflow"))?;
    let mut external_taint = header.external_content_used;

    for input in inputs {
        let item_id = synthesize_transcript_item_id(
            &header.key,
            &header.mounted_subject_id,
            &header.turn_id,
            seq,
        );
        let default_actor = header.actor.clone();
        match input {
            TranscriptItemInput::UserMessage {
                text,
                attachments,
                steering,
                observed_at,
                reply_to_item_id,
                actor,
                external_content,
            } => {
                if let Some(reply_to) = reply_to_item_id.as_deref() {
                    require_canonical_transcript_query_component(reply_to, "reply_to_item_id")?;
                }
                let mut seen_attachment_ids = BTreeSet::new();
                for att in attachments {
                    att.validate_for_item(
                        &header.key,
                        &header.mounted_subject_id,
                        &header.turn_id,
                        &item_id,
                    )?;
                    if !seen_attachment_ids.insert(att.attachment_id.as_str()) {
                        return Err(Error::config_code(
                            ADMISSION_STAGE,
                            "duplicate_attachment_id_in_item",
                        ));
                    }
                }
                let (text_ref, maybe_blob) = admit_text_body(
                    text,
                    &header.key,
                    &header.mounted_subject_id,
                    &header.turn_id,
                    &item_id,
                    budget,
                )?;
                if let Some(blob) = maybe_blob {
                    staged_blobs.push(blob);
                }
                let observed = if *observed_at == 0 {
                    now_secs
                } else {
                    *observed_at
                };
                external_taint |= *external_content;
                staged_items.push(TranscriptItemRecord {
                    key: header.key.clone(),
                    mounted_subject_id: header.mounted_subject_id.clone(),
                    item_id,
                    item_seq: seq,
                    turn_id: header.turn_id.clone(),
                    turn_seq: header.turn_seq,
                    item_ordinal_in_turn: ordinal,
                    observed_at: observed,
                    created_at: now_secs.max(observed),
                    authority: if *external_content {
                        MemoryEvidenceAuthority::ExternalContent
                    } else {
                        MemoryEvidenceAuthority::UserAsserted
                    },
                    actor: actor.clone().unwrap_or(default_actor),
                    reply_to_item_id: reply_to_item_id.clone(),
                    lifecycle_state: TranscriptLifecycleState::Active,
                    redaction_state: TranscriptRedactionState::RawAvailable,
                    synthetic: false,
                    external_content: *external_content,
                    payload: TranscriptItemPayload::UserMessage(Box::new(UserItemBody {
                        text: text_ref,
                        attachments: attachments.clone(),
                        steering: *steering,
                        original_role: None,
                    })),
                });
            }
            TranscriptItemInput::AssistantMessage {
                text,
                attachments,
                settlement,
                observed_at,
                reply_to_item_id,
                actor,
                external_content,
            } => {
                if let Some(reply_to) = reply_to_item_id.as_deref() {
                    require_canonical_transcript_query_component(reply_to, "reply_to_item_id")?;
                }
                let mut seen_attachment_ids = BTreeSet::new();
                for att in attachments {
                    att.validate_for_item(
                        &header.key,
                        &header.mounted_subject_id,
                        &header.turn_id,
                        &item_id,
                    )?;
                    if !seen_attachment_ids.insert(att.attachment_id.as_str()) {
                        return Err(Error::config_code(
                            ADMISSION_STAGE,
                            "duplicate_attachment_id_in_item",
                        ));
                    }
                }
                let stripped = strip_assistant_reasoning_tags(text);
                let (text_ref, maybe_blob) = admit_text_body(
                    &stripped,
                    &header.key,
                    &header.mounted_subject_id,
                    &header.turn_id,
                    &item_id,
                    budget,
                )?;
                if let Some(blob) = maybe_blob {
                    staged_blobs.push(blob);
                }
                let observed = if *observed_at == 0 {
                    now_secs
                } else {
                    *observed_at
                };
                external_taint |= *external_content;
                staged_items.push(TranscriptItemRecord {
                    key: header.key.clone(),
                    mounted_subject_id: header.mounted_subject_id.clone(),
                    item_id,
                    item_seq: seq,
                    turn_id: header.turn_id.clone(),
                    turn_seq: header.turn_seq,
                    item_ordinal_in_turn: ordinal,
                    observed_at: observed,
                    created_at: now_secs.max(observed),
                    authority: MemoryEvidenceAuthority::AssistantUtterance,
                    actor: actor.clone().unwrap_or(default_actor),
                    reply_to_item_id: reply_to_item_id.clone(),
                    lifecycle_state: TranscriptLifecycleState::Active,
                    redaction_state: TranscriptRedactionState::RawAvailable,
                    synthetic: false,
                    external_content: *external_content,
                    payload: TranscriptItemPayload::AssistantMessage(Box::new(AssistantItemBody {
                        text: text_ref,
                        attachments: attachments.clone(),
                        settlement: *settlement,
                    })),
                });
            }
            TranscriptItemInput::ToolCall {
                call_id,
                tool_name,
                arguments_json,
                risk_level,
                observed_at,
                reply_to_item_id,
                actor,
            } => {
                if let Some(reply_to) = reply_to_item_id.as_deref() {
                    require_canonical_transcript_query_component(reply_to, "reply_to_item_id")?;
                }
                require_canonical_transcript_query_component(call_id, "call_id")?;
                require_canonical_transcript_query_component(tool_name, "tool_name")?;
                if !seen_call_ids.insert(call_id.clone()) {
                    return Err(Error::config_code(
                        ADMISSION_STAGE,
                        "duplicate_tool_call_id_in_turn",
                    ));
                }
                let (args_ref, maybe_blob) = admit_tool_payload(
                    arguments_json,
                    &header.key,
                    &header.mounted_subject_id,
                    &header.turn_id,
                    &item_id,
                    TranscriptBlobSlot::ToolArguments,
                    budget,
                    None,
                );
                if let Some(blob) = maybe_blob {
                    staged_blobs.push(blob);
                }
                next_open_calls.push(call_id.clone());
                let observed = if *observed_at == 0 {
                    now_secs
                } else {
                    *observed_at
                };
                staged_items.push(TranscriptItemRecord {
                    key: header.key.clone(),
                    mounted_subject_id: header.mounted_subject_id.clone(),
                    item_id,
                    item_seq: seq,
                    turn_id: header.turn_id.clone(),
                    turn_seq: header.turn_seq,
                    item_ordinal_in_turn: ordinal,
                    observed_at: observed,
                    created_at: now_secs.max(observed),
                    authority: MemoryEvidenceAuthority::AssistantUtterance,
                    actor: actor.clone().unwrap_or(default_actor),
                    reply_to_item_id: reply_to_item_id.clone(),
                    lifecycle_state: TranscriptLifecycleState::Active,
                    redaction_state: TranscriptRedactionState::RawAvailable,
                    synthetic: false,
                    external_content: false,
                    payload: TranscriptItemPayload::ToolCall(Box::new(ToolCallItemBody {
                        call_id: call_id.clone(),
                        tool_name: tool_name.clone(),
                        arguments_json: args_ref,
                        risk_level: risk_level.clone(),
                    })),
                });
            }
            TranscriptItemInput::ToolResult {
                call_id,
                tool_name,
                outcome,
                summary,
                output,
                exit_code,
                duration_ms,
                external_content,
                external_spill_hint,
                observed_at,
                reply_to_item_id,
                actor,
            } => {
                if let Some(reply_to) = reply_to_item_id.as_deref() {
                    require_canonical_transcript_query_component(reply_to, "reply_to_item_id")?;
                }
                require_canonical_transcript_query_component(call_id, "call_id")?;
                require_canonical_transcript_query_component(tool_name, "tool_name")?;
                super::item_validation::validate_spill_hint(external_spill_hint.as_deref())?;
                let content_sha256 = sha256_hex(output.as_bytes());
                // The full output hash remains available for the host. Bind only retained
                // locators to the separate open-turn deduplication commitment.
                let retained_hint = external_spill_hint.as_deref().filter(|_| {
                    output.len() > budget.tool_payload_inline_max_bytes
                        && output.len() > budget.tool_payload_blob_max_bytes
                });
                let result_digest = match retained_hint {
                    Some(hint) => {
                        sha256_hex(format!("bm.tool.spill.v1:{content_sha256}:{hint}").as_bytes())
                    }
                    None => content_sha256.clone(),
                };
                if let Some(previous_sha) = seen_results.get(call_id) {
                    if previous_sha == &result_digest {
                        skipped_duplicate_tool_results += 1;
                        continue;
                    }
                    return Err(Error::config_code(
                        ADMISSION_STAGE,
                        "conflicting_tool_result_for_call_id",
                    ));
                }
                seen_results.insert(call_id.clone(), result_digest);
                next_open_calls.retain(|id| id != call_id);
                let (output_ref, maybe_blob) = admit_tool_payload(
                    output,
                    &header.key,
                    &header.mounted_subject_id,
                    &header.turn_id,
                    &item_id,
                    TranscriptBlobSlot::ToolOutput,
                    budget,
                    external_spill_hint.clone(),
                );
                if let Some(blob) = maybe_blob {
                    staged_blobs.push(blob);
                }
                let observed = if *observed_at == 0 {
                    now_secs
                } else {
                    *observed_at
                };
                external_taint |= *external_content;
                staged_items.push(TranscriptItemRecord {
                    key: header.key.clone(),
                    mounted_subject_id: header.mounted_subject_id.clone(),
                    item_id,
                    item_seq: seq,
                    turn_id: header.turn_id.clone(),
                    turn_seq: header.turn_seq,
                    item_ordinal_in_turn: ordinal,
                    observed_at: observed,
                    created_at: now_secs.max(observed),
                    authority: if *external_content {
                        MemoryEvidenceAuthority::ExternalContent
                    } else {
                        MemoryEvidenceAuthority::RuntimeObservation
                    },
                    actor: actor.clone().unwrap_or(default_actor),
                    reply_to_item_id: reply_to_item_id.clone(),
                    lifecycle_state: TranscriptLifecycleState::Active,
                    redaction_state: TranscriptRedactionState::RawAvailable,
                    synthetic: false,
                    external_content: *external_content,
                    payload: TranscriptItemPayload::ToolResult(Box::new(ToolResultItemBody {
                        call_id: call_id.clone(),
                        tool_name: tool_name.clone(),
                        outcome: *outcome,
                        summary: summary.clone(),
                        output: output_ref,
                        exit_code: *exit_code,
                        duration_ms: *duration_ms,
                        external_content: *external_content,
                        content_sha256,
                    })),
                });
            }
            TranscriptItemInput::SystemEvent {
                event_kind,
                summary,
                external_content,
                observed_at,
                reply_to_item_id,
                actor,
            } => {
                if let Some(reply_to) = reply_to_item_id.as_deref() {
                    require_canonical_transcript_query_component(reply_to, "reply_to_item_id")?;
                }
                require_canonical_transcript_query_component(event_kind, "event_kind")?;
                let observed = if *observed_at == 0 {
                    now_secs
                } else {
                    *observed_at
                };
                external_taint |= *external_content;
                staged_items.push(TranscriptItemRecord {
                    key: header.key.clone(),
                    mounted_subject_id: header.mounted_subject_id.clone(),
                    item_id,
                    item_seq: seq,
                    turn_id: header.turn_id.clone(),
                    turn_seq: header.turn_seq,
                    item_ordinal_in_turn: ordinal,
                    observed_at: observed,
                    created_at: now_secs.max(observed),
                    authority: MemoryEvidenceAuthority::RuntimeObservation,
                    actor: actor.clone().unwrap_or(default_actor),
                    reply_to_item_id: reply_to_item_id.clone(),
                    lifecycle_state: TranscriptLifecycleState::Active,
                    redaction_state: TranscriptRedactionState::RawAvailable,
                    synthetic: false,
                    external_content: *external_content,
                    payload: TranscriptItemPayload::SystemEvent(Box::new(SystemEventItemBody {
                        event_kind: event_kind.clone(),
                        summary: summary.clone(),
                        external_content: *external_content,
                    })),
                });
            }
            TranscriptItemInput::WorkMilestone {
                run_id,
                phase,
                title,
                summary,
                artifact_ids,
                observed_at,
                reply_to_item_id,
                actor,
            } => {
                if let Some(reply_to) = reply_to_item_id.as_deref() {
                    require_canonical_transcript_query_component(reply_to, "reply_to_item_id")?;
                }
                require_canonical_transcript_query_component(run_id, "run_id")?;
                for art in artifact_ids {
                    require_canonical_transcript_query_component(art, "artifact_id")?;
                }
                let observed = if *observed_at == 0 {
                    now_secs
                } else {
                    *observed_at
                };
                staged_items.push(TranscriptItemRecord {
                    key: header.key.clone(),
                    mounted_subject_id: header.mounted_subject_id.clone(),
                    item_id,
                    item_seq: seq,
                    turn_id: header.turn_id.clone(),
                    turn_seq: header.turn_seq,
                    item_ordinal_in_turn: ordinal,
                    observed_at: observed,
                    created_at: now_secs.max(observed),
                    authority: MemoryEvidenceAuthority::RuntimeObservation,
                    actor: actor.clone().unwrap_or(default_actor),
                    reply_to_item_id: reply_to_item_id.clone(),
                    lifecycle_state: TranscriptLifecycleState::Active,
                    redaction_state: TranscriptRedactionState::RawAvailable,
                    synthetic: false,
                    external_content: false,
                    payload: TranscriptItemPayload::WorkMilestone(Box::new(
                        WorkMilestoneItemBody {
                            run_id: run_id.clone(),
                            phase: *phase,
                            title: title.clone(),
                            summary: summary.clone(),
                            artifact_ids: artifact_ids.clone(),
                        },
                    )),
                });
            }
        }
        seq = seq
            .checked_add(1)
            .ok_or_else(|| Error::config_code(ADMISSION_STAGE, "item_seq_overflow"))?;
        ordinal = ordinal
            .checked_add(1)
            .ok_or_else(|| Error::config_code(ADMISSION_STAGE, "turn_item_ordinal_overflow"))?;
    }

    if let (Some(first), Some(last)) = (staged_items.first(), staged_items.last()) {
        if header.first_item_seq == 0 {
            header.first_item_seq = first.item_seq;
        }
        header.last_item_seq = last.item_seq;
        header.item_count = header.item_count.saturating_add(staged_items.len() as u64);
    }
    header.open_tool_call_ids = next_open_calls;
    let mut next_seen_calls: Vec<String> = seen_call_ids.into_iter().collect();
    next_seen_calls.sort();
    header.open_seen_tool_call_ids = next_seen_calls;
    let mut next_result_digests: Vec<(String, String)> = seen_results.into_iter().collect();
    next_result_digests.sort();
    header.open_tool_result_digests = next_result_digests;
    header.external_content_used = external_taint;
    header.updated_at = header.updated_at.max(now_secs);

    Ok(AdmittedBatchResult {
        items: staged_items,
        blobs: staged_blobs,
        skipped_duplicate_tool_results,
    })
}
