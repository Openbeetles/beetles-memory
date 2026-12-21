use super::model::{
    synthesize_transcript_item_id, PayloadRef, ToolResultItemBody, ToolResultOutcome,
    TranscriptItemPayload, TranscriptItemRecord, TranscriptTurnHeader, TurnPhase,
    TurnTerminalStatus, WorkMilestonePhase,
};
use super::*;
use sha2::{Digest, Sha256};

const ADMISSION_STAGE: &str = "conversation_transcript_admission";
const CANONICAL_TURN_DIGEST_V3_DOMAIN: &str = "canonical_turn_digest_v3";
const TRUNCATE_MARKER: &str = "\n...[truncated]...\n";
const UNKNOWN_ORPHAN_TOOL_NAME: &str = "unknown_tool";

/// Strips `<think>...</think>` and `<thinking>...</thinking>` blocks (ASCII case-insensitive,
/// supporting nesting and optional tag attributes/whitespace) from assistant/model outputs at
/// the ingestion boundary while preserving Markdown fenced/inline code spans untouched.
/// Never call this on user messages.
pub fn strip_assistant_reasoning_tags(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let bytes = raw.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut output = String::with_capacity(raw.len());
    let mut cursor = 0usize;
    let mut stripped_any = false;

    while cursor < bytes.len() {
        // Preserve Markdown fenced code blocks (``` or ~~~ at start of line).
        if let Some(fence_end) = scan_markdown_code_fence(bytes, cursor) {
            output.push_str(&raw[cursor..fence_end]);
            cursor = fence_end;
            continue;
        }
        // Preserve Markdown inline code spans (`...`).
        if bytes[cursor] == b'`' {
            if let Some(inline_end) = scan_inline_code_span(bytes, cursor) {
                output.push_str(&raw[cursor..inline_end]);
                cursor = inline_end;
                continue;
            }
        }
        // Detect reasoning opening tag (`<think>` / `<think ...>` / `<thinking>` / `<thinking ...>`).
        if bytes[cursor] == b'<' {
            if let Some((tag_name, open_end)) = match_reasoning_open_tag(lower_bytes, cursor) {
                stripped_any = true;
                let mut depth = 1usize;
                let mut scan = open_end;
                while scan < lower_bytes.len() && depth > 0 {
                    if lower_bytes[scan] == b'<' {
                        if let Some((nested_tag, nested_end)) =
                            match_reasoning_open_tag(lower_bytes, scan)
                        {
                            if nested_tag == tag_name {
                                depth += 1;
                                scan = nested_end;
                                continue;
                            }
                        }
                        if let Some(close_end) =
                            match_reasoning_close_tag(lower_bytes, scan, tag_name)
                        {
                            depth -= 1;
                            scan = close_end;
                            continue;
                        }
                    }
                    scan += 1;
                }
                if depth == 0 {
                    cursor = scan;
                    continue;
                } else {
                    // Unclosed trailing reasoning block: drop remainder safely.
                    break;
                }
            }
        }
        let ch_len = raw[cursor..].chars().next().map_or(1, char::len_utf8);
        output.push_str(&raw[cursor..cursor + ch_len]);
        cursor += ch_len;
    }

    if stripped_any {
        output.trim().to_string()
    } else {
        output
    }
}

fn scan_markdown_code_fence(bytes: &[u8], pos: usize) -> Option<usize> {
    if pos > 0 && bytes[pos - 1] != b'\n' {
        return None;
    }
    let mut start = pos;
    let mut spaces = 0usize;
    while start < bytes.len() && bytes[start] == b' ' && spaces < 3 {
        start += 1;
        spaces += 1;
    }
    if start >= bytes.len() || (bytes[start] != b'`' && bytes[start] != b'~') {
        return None;
    }
    let fence_ch = bytes[start];
    let mut fence_len = 0usize;
    while start + fence_len < bytes.len() && bytes[start + fence_len] == fence_ch {
        fence_len += 1;
    }
    if fence_len < 3 {
        return None;
    }
    // Advance past opening fence line.
    let mut i = start + fence_len;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    if i < bytes.len() {
        i += 1;
    }
    while i < bytes.len() {
        let line_start = i;
        let mut s = line_start;
        let mut lead = 0usize;
        while s < bytes.len() && bytes[s] == b' ' && lead < 3 {
            s += 1;
            lead += 1;
        }
        let mut count = 0usize;
        while s + count < bytes.len() && bytes[s + count] == fence_ch {
            count += 1;
        }
        if count >= fence_len {
            let mut end = s + count;
            while end < bytes.len() && (bytes[end] == b' ' || bytes[end] == b'\r') {
                end += 1;
            }
            if end == bytes.len() || bytes[end] == b'\n' {
                return Some(if end < bytes.len() { end + 1 } else { end });
            }
        }
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
        if i < bytes.len() {
            i += 1;
        }
    }
    // Unclosed code fence runs to EOF: keep code block intact.
    Some(bytes.len())
}

fn scan_inline_code_span(bytes: &[u8], pos: usize) -> Option<usize> {
    let mut ticks = 0usize;
    while pos + ticks < bytes.len() && bytes[pos + ticks] == b'`' {
        ticks += 1;
    }
    let mut i = pos + ticks;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let mut count = 0usize;
            while i + count < bytes.len() && bytes[i + count] == b'`' {
                count += 1;
            }
            if count == ticks {
                return Some(i + count);
            }
            i += count;
            continue;
        }
        i += 1;
    }
    None
}

fn match_reasoning_open_tag(lower: &[u8], pos: usize) -> Option<(&'static str, usize)> {
    for tag in ["thinking", "think"] {
        let prefix_end = pos + 1 + tag.len();
        if prefix_end <= lower.len() && &lower[pos + 1..prefix_end] == tag.as_bytes() {
            if prefix_end < lower.len() && lower[prefix_end] == b'>' {
                return Some((tag, prefix_end + 1));
            }
            if prefix_end < lower.len() && lower[prefix_end].is_ascii_whitespace() {
                let mut i = prefix_end + 1;
                let limit = (pos + 128).min(lower.len());
                while i < limit {
                    if lower[i] == b'>' {
                        return Some((tag, i + 1));
                    }
                    if lower[i] == b'<' {
                        return None;
                    }
                    i += 1;
                }
            }
        }
    }
    None
}

fn match_reasoning_close_tag(lower: &[u8], pos: usize, tag: &str) -> Option<usize> {
    let prefix_end = pos + 2 + tag.len();
    if prefix_end <= lower.len()
        && lower[pos] == b'<'
        && lower[pos + 1] == b'/'
        && &lower[pos + 2..prefix_end] == tag.as_bytes()
    {
        let mut i = prefix_end;
        let limit = (prefix_end + 32).min(lower.len());
        while i < limit && lower[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < limit && lower[i] == b'>' {
            return Some(i + 1);
        }
    }
    None
}

pub fn utf8_preview_prefix(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    let mut end = max_bytes.min(raw.len());
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].to_string()
}

/// UTF-8 char-boundary safe truncation keeping ~60% head and ~40% tail.
/// Guaranteed `result.len() <= max_bytes`.
pub fn head_tail_utf8_truncate(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    if max_bytes <= TRUNCATE_MARKER.len() + 2 {
        return utf8_preview_prefix(raw, max_bytes);
    }
    let available = max_bytes - TRUNCATE_MARKER.len();
    let head_budget = (available * 60) / 100;
    let tail_budget = available - head_budget;

    let mut head_end = head_budget.min(raw.len());
    while head_end > 0 && !raw.is_char_boundary(head_end) {
        head_end -= 1;
    }

    let mut tail_start = raw.len().saturating_sub(tail_budget);
    while tail_start < raw.len() && !raw.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start < head_end {
        tail_start = head_end;
    }

    let mut out =
        String::with_capacity(head_end + TRUNCATE_MARKER.len() + (raw.len() - tail_start));
    out.push_str(&raw[..head_end]);
    out.push_str(TRUNCATE_MARKER);
    out.push_str(&raw[tail_start..]);
    debug_assert!(out.len() <= max_bytes);
    out
}

pub fn build_interrupted_orphan_tool_results(
    header: &mut TranscriptTurnHeader,
    next_item_seq: u64,
    now_secs: u64,
    actor: &ActorAttribution,
) -> Result<Vec<TranscriptItemRecord>> {
    build_interrupted_orphan_tool_results_with_items(header, &[], next_item_seq, now_secs, actor)
}

pub fn build_interrupted_orphan_tool_results_with_items(
    header: &mut TranscriptTurnHeader,
    existing_items: &[TranscriptItemRecord],
    next_item_seq: u64,
    now_secs: u64,
    actor: &ActorAttribution,
) -> Result<Vec<TranscriptItemRecord>> {
    if header.open_tool_call_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut seq = next_item_seq;
    let mut ordinal = u32::try_from(header.item_count)
        .map_err(|_| Error::config_code(ADMISSION_STAGE, "turn_item_ordinal_overflow"))?;
    let empty_sha = sha256_hex(b"");
    let open_ids = std::mem::take(&mut header.open_tool_call_ids);
    let mut synthetic_items = Vec::with_capacity(open_ids.len());

    for call_id in open_ids {
        let resolved_tool_name = existing_items
            .iter()
            .rev()
            .find_map(|item| match &item.payload {
                TranscriptItemPayload::ToolCall(tc) if tc.call_id == call_id => {
                    Some(tc.tool_name.as_str())
                }
                _ => None,
            })
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(UNKNOWN_ORPHAN_TOOL_NAME)
            .to_string();
        let item_id = synthesize_transcript_item_id(
            &header.key,
            &header.mounted_subject_id,
            &header.turn_id,
            seq,
        );
        synthetic_items.push(TranscriptItemRecord {
            key: header.key.clone(),
            mounted_subject_id: header.mounted_subject_id.clone(),
            item_id,
            item_seq: seq,
            turn_id: header.turn_id.clone(),
            turn_seq: header.turn_seq,
            item_ordinal_in_turn: ordinal,
            observed_at: now_secs,
            created_at: now_secs,
            authority: MemoryEvidenceAuthority::RuntimeObservation,
            actor: actor.clone(),
            reply_to_item_id: None,
            lifecycle_state: TranscriptLifecycleState::Active,
            redaction_state: TranscriptRedactionState::RawAvailable,
            synthetic: true,
            external_content: false,
            payload: TranscriptItemPayload::ToolResult(Box::new(ToolResultItemBody {
                call_id,
                tool_name: resolved_tool_name,
                outcome: ToolResultOutcome::InterruptedOrOrphaned,
                summary: "interrupted_before_tool_result".to_string(),
                output: PayloadRef::inline(String::new()),
                exit_code: None,
                duration_ms: None,
                external_content: false,
                content_sha256: empty_sha.clone(),
            })),
        });
        seq = seq
            .checked_add(1)
            .ok_or_else(|| Error::config_code(ADMISSION_STAGE, "item_seq_overflow"))?;
        ordinal = ordinal
            .checked_add(1)
            .ok_or_else(|| Error::config_code(ADMISSION_STAGE, "turn_item_ordinal_overflow"))?;
    }

    if let (Some(first), Some(last)) = (synthetic_items.first(), synthetic_items.last()) {
        if header.first_item_seq == 0 {
            header.first_item_seq = first.item_seq;
        }
        header.last_item_seq = last.item_seq;
        header.item_count = header
            .item_count
            .saturating_add(synthetic_items.len() as u64);
    }
    header.updated_at = header.updated_at.max(now_secs);
    Ok(synthetic_items)
}

pub fn compute_canonical_turn_digest_v3(
    header: &TranscriptTurnHeader,
    items: &[TranscriptItemRecord],
) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(CANONICAL_TURN_DIGEST_V3_DOMAIN.as_bytes());
    hash.update(b"\0");
    hash_str(&mut hash, &header.key.memory_space_id);
    hash_str(&mut hash, &header.mounted_subject_id);
    hash_str(&mut hash, &header.key.channel_id);
    hash_str(&mut hash, &header.key.conversation_id);
    hash_str(&mut hash, &header.turn_id);
    hash.update(header.turn_seq.to_be_bytes());
    match header.turn_phase {
        TurnPhase::Open => hash_str(&mut hash, "open"),
        TurnPhase::Settled(status) => {
            hash_str(&mut hash, "settled");
            hash_str(&mut hash, status.as_str());
        }
    }
    hash_opt_str(&mut hash, header.parent_turn_id.as_deref());
    hash_opt_str(&mut hash, header.supersedes_turn_id.as_deref());
    hash.update([u8::from(header.external_content_used)]);
    hash_opt_str(&mut hash, header.selection_receipt_id.as_deref());
    hash.update((header.perception_source_uses.len() as u64).to_be_bytes());
    for p in &header.perception_source_uses {
        hash_str(&mut hash, &p.source.memory_space_id);
        hash_str(&mut hash, &p.source.subject_id);
        hash_str(&mut hash, &p.source.episode_id);
        hash.update(p.first_affected_item_seq.to_be_bytes());
    }
    if let Some(manifest) = &header.external_content_manifest {
        let encoded = crate::compact_runtime::json::to_vec(manifest)
            .map_err(|e| Error::config(ADMISSION_STAGE, e.to_string()))?;
        hash.update([1u8]);
        hash.update((encoded.len() as u64).to_be_bytes());
        hash.update(&encoded);
    } else {
        hash.update([0u8]);
    }
    hash.update((items.len() as u64).to_be_bytes());

    for item in items {
        hash_str(&mut hash, &item.item_id);
        hash.update(item.item_seq.to_be_bytes());
        hash_str(&mut hash, item.authority.label());
        hash_str(&mut hash, &item.actor.speaker_kind);
        hash_str(&mut hash, &item.actor.speaker_id);
        hash_opt_str(&mut hash, item.reply_to_item_id.as_deref());
        hash.update([u8::from(item.external_content), u8::from(item.synthetic)]);
        hash_str(&mut hash, item.payload.kind_label());
        match &item.payload {
            TranscriptItemPayload::UserMessage(body) => {
                hash_str(&mut hash, &body.text.content_sha256());
                hash.update([u8::from(body.steering)]);
                hash.update((body.attachments.len() as u64).to_be_bytes());
                for att in &body.attachments {
                    hash_str(&mut hash, &att.attachment_id);
                    hash_str(&mut hash, &att.sha256);
                }
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                hash_str(&mut hash, &body.text.content_sha256());
                hash.update((body.attachments.len() as u64).to_be_bytes());
                for att in &body.attachments {
                    hash_str(&mut hash, &att.attachment_id);
                    hash_str(&mut hash, &att.sha256);
                }
                let settlement = match body.settlement {
                    AssistantMessageSettlement::Complete => "complete",
                    AssistantMessageSettlement::InterruptedDeliveredPrefix => {
                        "interrupted_delivered_prefix"
                    }
                };
                hash_str(&mut hash, settlement);
            }
            TranscriptItemPayload::ToolCall(body) => {
                hash_str(&mut hash, &body.call_id);
                hash_str(&mut hash, &body.tool_name);
                hash_str(&mut hash, &body.arguments_json.content_sha256());
                hash_opt_str(&mut hash, body.risk_level.as_deref());
            }
            TranscriptItemPayload::ToolResult(body) => {
                hash_str(&mut hash, &body.call_id);
                hash_str(&mut hash, &body.tool_name);
                hash_str(&mut hash, tool_outcome_label(body.outcome));
                hash_str(&mut hash, &body.summary);
                hash_str(&mut hash, &body.content_sha256);
                match body.exit_code {
                    Some(code) => {
                        hash.update([1u8]);
                        hash.update(code.to_be_bytes());
                    }
                    None => hash.update([0u8]),
                }
                hash.update([u8::from(body.external_content)]);
            }
            TranscriptItemPayload::SystemEvent(body) => {
                hash_str(&mut hash, &body.event_kind);
                hash_str(&mut hash, &body.summary);
                hash.update([u8::from(body.external_content)]);
            }
            TranscriptItemPayload::WorkMilestone(body) => {
                hash_str(&mut hash, &body.run_id);
                hash_str(&mut hash, work_milestone_phase_label(body.phase));
                hash_str(&mut hash, &body.title);
                hash_str(&mut hash, &body.summary);
                hash.update((body.artifact_ids.len() as u64).to_be_bytes());
                for art in &body.artifact_ids {
                    hash_str(&mut hash, art);
                }
            }
        }
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

pub fn settle_turn_header(
    header: &mut TranscriptTurnHeader,
    existing_items: &[TranscriptItemRecord],
    terminal_status: TurnTerminalStatus,
    now_secs: u64,
    actor: &ActorAttribution,
) -> Result<Vec<TranscriptItemRecord>> {
    if !header.turn_phase.is_open() {
        return Err(Error::config_code(
            ADMISSION_STAGE,
            "turn_is_already_settled",
        ));
    }
    let next_seq = header.last_item_seq.saturating_add(1).max(1);
    let synthetic_items = build_interrupted_orphan_tool_results_with_items(
        header,
        existing_items,
        next_seq,
        now_secs,
        actor,
    )?;
    let settled_at = now_secs.max(header.created_at);
    header.turn_phase = TurnPhase::Settled(terminal_status);
    header.open_seen_tool_call_ids.clear();
    header.open_tool_result_digests.clear();
    header.settled_at = Some(settled_at);
    header.updated_at = header.updated_at.max(settled_at);

    let mut all_items = Vec::with_capacity(existing_items.len() + synthetic_items.len());
    all_items.extend_from_slice(existing_items);
    all_items.extend_from_slice(&synthetic_items);
    header.canonical_turn_digest = Some(compute_canonical_turn_digest_v3(header, &all_items)?);
    header.settled_summary = Some(super::projection::build_settled_summary_from_items(
        header,
        &all_items,
        None,
        Vec::new(),
    )?);
    header.validate_header()?;
    Ok(synthetic_items)
}

fn tool_outcome_label(outcome: ToolResultOutcome) -> &'static str {
    match outcome {
        ToolResultOutcome::Succeeded => "succeeded",
        ToolResultOutcome::Failed => "failed",
        ToolResultOutcome::Denied => "denied",
        ToolResultOutcome::InterruptedOrOrphaned => "interrupted_or_orphaned",
    }
}

fn work_milestone_phase_label(phase: WorkMilestonePhase) -> &'static str {
    match phase {
        WorkMilestonePhase::Started => "started",
        WorkMilestonePhase::Updated => "updated",
        WorkMilestonePhase::Completed => "completed",
        WorkMilestonePhase::Blocked => "blocked",
        WorkMilestonePhase::Cancelled => "cancelled",
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn hash_str(hash: &mut Sha256, value: &str) {
    hash.update((value.len() as u64).to_be_bytes());
    hash.update(value.as_bytes());
}

fn hash_opt_str(hash: &mut Sha256, value: Option<&str>) {
    match value {
        Some(v) => {
            hash.update([1u8]);
            hash_str(hash, v);
        }
        None => hash.update([0u8]),
    }
}
