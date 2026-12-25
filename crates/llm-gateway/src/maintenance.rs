use bm_entry::EntryOperationCapability;
#[cfg(test)]
use bm_sdk::MaintenanceBudget;
use bm_sdk::{
    ConversationScope, MemoryTurnDeliveryStatus, MemoryTurnProtocol, MemoryTurnSource,
    TranscriptInputMessage,
};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::budget_io::{SseFraming, SsePart};
use crate::turn_lifecycle::{
    GatewayActiveTurnSession, GatewayModelStepOutput, GatewayToolCallOutput,
};
use crate::{GatewayAuditOutcome, Result};
use bm_sdk::TurnTerminalStatus;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GatewayInputTranscript {
    pub(crate) latest_user_text: String,
    pub(crate) messages: Vec<TranscriptInputMessage>,
}

impl GatewayInputTranscript {
    pub(crate) fn from_protocol_window(messages: &[TranscriptInputMessage]) -> Self {
        let messages = bm_sdk::protocol_window_user_delta(messages);
        let latest_user_text = messages
            .last()
            .map(|message| message.content.clone())
            .unwrap_or_default();
        Self {
            messages,
            latest_user_text,
        }
    }
}

pub(crate) const TURN_CAPABILITIES: &[EntryOperationCapability] = &[
    EntryOperationCapability::Project,
    EntryOperationCapability::Maintain,
    EntryOperationCapability::FinalizeTurn,
];

pub(crate) fn ensure_gateway_request_id(request_id: &mut Option<String>) -> Result<String> {
    if let Some(existing) = request_id.as_deref() {
        if existing.is_empty()
            || existing != existing.trim()
            || existing.chars().any(char::is_control)
        {
            return Err(crate::GatewayError::invalid_request(
                "x-request-id must be a canonical non-empty value",
            ));
        }
        return Ok(existing.to_string());
    }

    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| {
        crate::GatewayError::runtime_unavailable("gateway request identity authority unavailable")
    })?;
    let mut encoded = String::with_capacity(random.len() * 2);
    for byte in random {
        use std::fmt::Write as _;
        write!(&mut encoded, "{byte:02x}").expect("writing to String cannot fail");
    }
    let generated = format!("generated-{encoded}");
    *request_id = Some(generated.clone());
    Ok(generated)
}

pub(crate) fn canonical_gateway_turn_id(
    conversation: &ConversationScope,
    source: &MemoryTurnSource,
) -> Result<String> {
    let request_id = source
        .request_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            crate::GatewayError::invalid_request(
                "gateway execution turn requires a request identity",
            )
        })?;
    let mut hasher = Sha256::new();
    hasher.update(b"bm.llm-gateway.execution-turn-id.v2\0");
    hash_canonical_field(&mut hasher, "channel", &conversation.channel);
    hash_canonical_field(&mut hasher, "chat_id", &conversation.chat_id);
    hash_canonical_field(
        &mut hasher,
        "conversation_id",
        conversation
            .conversation_id
            .as_deref()
            .unwrap_or(&conversation.chat_id),
    );
    hash_canonical_field(
        &mut hasher,
        "protocol",
        memory_turn_protocol_label(source.protocol),
    );
    hash_canonical_field(
        &mut hasher,
        "endpoint",
        source.endpoint.as_deref().unwrap_or_default(),
    );
    hash_canonical_field(&mut hasher, "request_id", request_id);
    let digest = hasher.finalize();
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut encoded, "{byte:02x}").expect("writing to String cannot fail");
    }
    Ok(format!("gateway-request-sha256:{encoded}"))
}

fn hash_canonical_field(hasher: &mut Sha256, name: &str, value: &str) {
    hash_length_prefixed(hasher, name.as_bytes());
    hash_length_prefixed(hasher, value.as_bytes());
}

fn hash_length_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

const fn memory_turn_protocol_label(protocol: MemoryTurnProtocol) -> &'static str {
    match protocol {
        MemoryTurnProtocol::OpenAiChat => "openai_chat",
        MemoryTurnProtocol::OpenAiResponses => "openai_responses",
        MemoryTurnProtocol::OllamaChat => "ollama_chat",
        MemoryTurnProtocol::OllamaGenerate => "ollama_generate",
        MemoryTurnProtocol::Native => "native",
    }
}

impl From<GatewayMaintenanceRunOutcome> for GatewayAuditOutcome {
    fn from(value: GatewayMaintenanceRunOutcome) -> Self {
        match value {
            GatewayMaintenanceRunOutcome::Queued => Self::Queued,
            GatewayMaintenanceRunOutcome::Failed => Self::Failed,
            GatewayMaintenanceRunOutcome::Skipped => Self::Skipped,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GatewayMaintenanceRunOutcome {
    Queued,
    Failed,
    Skipped,
}

pub(crate) struct OpenAiDeferredMaintenance {
    session: Option<GatewayActiveTurnSession>,
    accumulator: OpenAiReplyAccumulator,
}

impl OpenAiDeferredMaintenance {
    pub(crate) fn new(session: GatewayActiveTurnSession, protocol: MemoryTurnProtocol) -> Self {
        let max_bytes = session.reply_max_bytes().max(1);
        let max_tool_calls = session.max_tool_calls();
        let tool_payload_max_bytes = session.tool_payload_max_bytes();
        Self {
            accumulator: OpenAiReplyAccumulator::new_with_limits(
                max_bytes,
                max_tool_calls,
                tool_payload_max_bytes,
                protocol,
            ),
            session: Some(session),
        }
    }

    pub(crate) fn observe_sse_chunk(&mut self, chunk: &str) {
        self.accumulator.observe_sse_chunk(chunk);
    }

    pub(crate) fn finish(mut self) -> GatewayMaintenanceRunOutcome {
        let Some(session) = self.session.take() else {
            return GatewayMaintenanceRunOutcome::Skipped;
        };
        let (output, completed) = self.accumulator.take_step_output();
        session.apply_model_output(output, completed)
    }

    pub(crate) fn finish_interrupted(mut self) -> GatewayMaintenanceRunOutcome {
        let Some(session) = self.session.take() else {
            return GatewayMaintenanceRunOutcome::Skipped;
        };
        let (mut output, _) = self.accumulator.take_step_output();
        output.terminal_status = Some(TurnTerminalStatus::IncompleteStream);
        session.apply_model_output(output, false)
    }
}

impl Drop for OpenAiDeferredMaintenance {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            let (mut output, _) = self.accumulator.take_step_output();
            output.terminal_status = Some(TurnTerminalStatus::IncompleteStream);
            let _ = session.apply_model_output(output, false);
        }
    }
}

pub(crate) fn run_openai_json_session(
    session: GatewayActiveTurnSession,
    protocol: MemoryTurnProtocol,
    body: &Value,
) -> GatewayMaintenanceRunOutcome {
    let max_bytes = session.reply_max_bytes().max(1);
    let mut accumulator = OpenAiReplyAccumulator::new_with_limits(
        max_bytes,
        session.max_tool_calls(),
        session.tool_payload_max_bytes(),
        protocol,
    );
    accumulator.observe_json_response(body);
    let (output, completed) = accumulator.take_step_output();
    session.apply_model_output(output, completed)
}

pub(crate) const TOOL_CALL_IDENT_MAX_BYTES: usize = 512;

pub(crate) fn sanitize_tool_call_ident(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    BoundedText::truncate_to_string(cleaned.trim(), TOOL_CALL_IDENT_MAX_BYTES)
}

#[cfg(test)]
#[derive(Debug)]
struct MaintenanceSnapshot {
    delivery_status: MemoryTurnDeliveryStatus,
    reply_content: String,
}

struct PartialToolCall {
    call_id: BoundedText,
    tool_name: BoundedText,
    arguments_json: BoundedText,
}

impl PartialToolCall {
    fn new(payload_max_bytes: usize) -> Self {
        Self {
            call_id: BoundedText::new(TOOL_CALL_IDENT_MAX_BYTES, TOOL_CALL_IDENT_MAX_BYTES),
            tool_name: BoundedText::new(TOOL_CALL_IDENT_MAX_BYTES, TOOL_CALL_IDENT_MAX_BYTES),
            arguments_json: BoundedText::new(payload_max_bytes, payload_max_bytes),
        }
    }

    fn from_parts(call_id: &str, tool_name: &str, args: &str, payload_max_bytes: usize) -> Self {
        let mut entry = Self::new(payload_max_bytes);
        entry.call_id.set_bounded(call_id);
        entry.tool_name.set_bounded(tool_name);
        entry.arguments_json.set_bounded(args);
        entry
    }
}

struct OpenAiReplyAccumulator {
    reply: BoundedText,
    sse_buffer: String,
    framing: SseFraming,
    sse_event_parts: Vec<String>,
    protocol: MemoryTurnProtocol,
    terminal: Option<MemoryTurnDeliveryStatus>,
    response_id: Option<String>,
    finish_reason: Option<String>,
    max_tool_calls: usize,
    tool_payload_max_bytes: usize,
    tool_calls: BTreeMap<usize, PartialToolCall>,
}

impl OpenAiReplyAccumulator {
    #[cfg(test)]
    fn new(budget: MaintenanceBudget, protocol: MemoryTurnProtocol) -> Self {
        Self {
            reply: BoundedText::new(budget.reply_input_max_chars, budget.reply_input_max_bytes),
            sse_buffer: String::new(),
            framing: SseFraming::default(),
            sse_event_parts: Vec::new(),
            protocol,
            terminal: None,
            response_id: None,
            finish_reason: None,
            max_tool_calls: 63,
            tool_payload_max_bytes: 8 * 1024,
            tool_calls: BTreeMap::new(),
        }
    }

    fn new_with_limits(
        max_bytes: usize,
        max_tool_calls: usize,
        tool_payload_max_bytes: usize,
        protocol: MemoryTurnProtocol,
    ) -> Self {
        Self {
            reply: BoundedText::new(max_bytes, max_bytes),
            sse_buffer: String::new(),
            framing: SseFraming::default(),
            sse_event_parts: Vec::new(),
            protocol,
            terminal: None,
            response_id: None,
            finish_reason: None,
            max_tool_calls,
            tool_payload_max_bytes,
            tool_calls: BTreeMap::new(),
        }
    }

    fn insert_tool_call(&mut self, idx: usize, call_id: &str, tool_name: &str, args: &str) {
        if !self.tool_calls.contains_key(&idx) && self.tool_calls.len() >= self.max_tool_calls {
            return;
        }
        if !call_id.trim().is_empty() && !tool_name.trim().is_empty() {
            self.tool_calls.insert(
                idx,
                PartialToolCall::from_parts(call_id, tool_name, args, self.tool_payload_max_bytes),
            );
        }
    }

    fn observe_json_response(&mut self, body: &Value) {
        if self.protocol == MemoryTurnProtocol::OpenAiResponses {
            self.terminal = Some(Self::response_status(body));
            self.observe_responses_json(body);
            return;
        }
        self.terminal = Some(MemoryTurnDeliveryStatus::Delivered);
        // Restrict strictly to choices[0] to prevent cross-choice text contamination.
        let Some(choice) = body
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return;
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_string());
        }
        let Some(message) = choice.get("message") else {
            return;
        };
        if let Some(content) = message.get("content").and_then(Value::as_str) {
            self.reply.push_str(content);
        }
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for (idx, call) in calls.iter().enumerate() {
                let id = call.get("id").and_then(Value::as_str).unwrap_or_default();
                let func = call.get("function");
                let name = func
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let args = func
                    .and_then(|f| f.get("arguments"))
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "{}".to_string());
                self.insert_tool_call(idx, id, name, &args);
            }
        }
    }

    fn observe_responses_json(&mut self, body: &Value) {
        if let Some(id) = body.get("id").and_then(Value::as_str) {
            if !id.trim().is_empty() {
                self.response_id = Some(id.to_string());
            }
        }
        if let Some(output_text) = body.get("output_text").and_then(Value::as_str) {
            self.reply.push_str(output_text);
        }
        let Some(output) = body.get("output").and_then(Value::as_array) else {
            return;
        };
        for item in output {
            if item.get("type").and_then(Value::as_str) == Some("function_call") {
                let call_id = item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let tool_name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                let args = item
                    .get("arguments")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_else(|| "{}".to_string());
                let next_idx = self.tool_calls.len();
                self.insert_tool_call(next_idx, call_id, tool_name, &args);
                continue;
            }
            if !self.reply.text.is_empty() && body.get("output_text").is_some() {
                continue;
            }
            let Some(content) = item.get("content").and_then(Value::as_array) else {
                continue;
            };
            for content_item in content {
                if content_item.get("type").and_then(Value::as_str) == Some("output_text") {
                    if let Some(text) = content_item.get("text").and_then(Value::as_str) {
                        self.reply.push_str(text);
                    }
                }
            }
        }
    }

    fn observe_sse_chunk(&mut self, chunk: &str) {
        let mut start = 0;
        for (index, byte) in chunk.bytes().enumerate() {
            match self.framing.push(byte) {
                SsePart::Data => continue,
                SsePart::Continuation => {}
                SsePart::EventEnd => self.flush_sse_event(),
                SsePart::LineEnd => {
                    self.sse_buffer.push_str(&chunk[start..index]);
                    if let Some(data) = self.sse_buffer.strip_prefix("data:") {
                        self.sse_event_parts
                            .push(data.strip_prefix(' ').unwrap_or(data).to_owned());
                    } else if self.sse_buffer == "data" {
                        self.sse_event_parts.push(String::new());
                    }
                    self.sse_buffer.clear();
                }
            }
            start = index + 1;
        }
        self.sse_buffer.push_str(&chunk[start..]);
    }

    fn flush_sse_event(&mut self) {
        if self.sse_event_parts.is_empty() {
            return;
        }
        let data = self.sse_event_parts.join("\n");
        self.sse_event_parts.clear();
        if self.terminal.is_some() {
            return;
        }
        if data.trim() == "[DONE]" {
            if self.protocol == MemoryTurnProtocol::OpenAiChat {
                self.terminal = Some(MemoryTurnDeliveryStatus::Delivered);
            }
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            return;
        };
        if self.protocol == MemoryTurnProtocol::OpenAiResponses {
            self.observe_response_event(&value);
        } else {
            self.observe_stream_delta(&value);
        }
    }

    fn response_status(response: &Value) -> MemoryTurnDeliveryStatus {
        match response.get("status") {
            None => MemoryTurnDeliveryStatus::Delivered,
            Some(value) => match value.as_str() {
                Some("completed") => MemoryTurnDeliveryStatus::Delivered,
                Some("failed") => MemoryTurnDeliveryStatus::UpstreamFailed,
                Some("cancelled") => MemoryTurnDeliveryStatus::Cancelled,
                _ => MemoryTurnDeliveryStatus::IncompleteStream,
            },
        }
    }

    fn observe_response_event(&mut self, event: &Value) {
        match event.get("type").and_then(Value::as_str) {
            Some("response.created") => {
                if let Some(id) = event
                    .get("response")
                    .and_then(|r| r.get("id"))
                    .and_then(Value::as_str)
                {
                    if !id.trim().is_empty() {
                        self.response_id = Some(id.to_string());
                    }
                }
            }
            Some("response.output_text.delta") => {
                if let Some(text) = event.get("delta").and_then(Value::as_str) {
                    self.reply.push_str(text);
                }
            }
            Some("response.output_item.done") => {
                if let Some(item) = event.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("function_call") {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let tool_name =
                            item.get("name").and_then(Value::as_str).unwrap_or_default();
                        let args = item
                            .get("arguments")
                            .map(|v| match v {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .unwrap_or_else(|| "{}".to_string());
                        let idx = event
                            .get("output_index")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize)
                            .unwrap_or(self.tool_calls.len());
                        self.insert_tool_call(idx, call_id, tool_name, &args);
                    }
                }
            }
            Some("response.completed") => {
                let response = &event["response"];
                self.terminal = Some(Self::response_status(response));
                if let Some(id) = response.get("id").and_then(Value::as_str) {
                    if !id.trim().is_empty() {
                        self.response_id = Some(id.to_string());
                    }
                }
                // The terminal response repeats deltas. Use it only for snapshot-only streams,
                // probing into a bounded temporary accumulator so already-streamed tool calls
                // (at arbitrary output_index values) are never overwritten.
                if self.reply.text.is_empty() || self.tool_calls.is_empty() {
                    let saved_reply_empty = self.reply.text.is_empty();
                    let saved_tools_empty = self.tool_calls.is_empty();
                    let mut probe = Self::new_with_limits(
                        self.reply.max_bytes,
                        self.max_tool_calls,
                        self.tool_payload_max_bytes,
                        self.protocol,
                    );
                    probe.reply = BoundedText::new(self.reply.max_chars, self.reply.max_bytes);
                    probe.observe_responses_json(response);
                    if saved_reply_empty {
                        self.reply = probe.reply;
                    }
                    if saved_tools_empty {
                        self.tool_calls = probe.tool_calls;
                    }
                }
            }
            Some("response.failed" | "error") => {
                self.terminal = Some(MemoryTurnDeliveryStatus::UpstreamFailed)
            }
            Some("response.incomplete") => {
                self.terminal = Some(MemoryTurnDeliveryStatus::IncompleteStream)
            }
            Some("response.cancelled") => self.terminal = Some(MemoryTurnDeliveryStatus::Cancelled),
            _ => {}
        }
    }

    fn observe_stream_delta(&mut self, value: &Value) {
        if value.get("error").is_some() {
            self.terminal = Some(MemoryTurnDeliveryStatus::UpstreamFailed);
            return;
        }
        // Restrict strictly to choices[0] to prevent cross-choice text contamination.
        let Some(choice) = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return;
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_string());
        }
        let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
            return;
        };
        if let Some(content) = delta.get("content").and_then(Value::as_str) {
            self.reply.push_str(content);
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            let payload_limit = self.tool_payload_max_bytes;
            for (fallback_idx, call) in calls.iter().enumerate() {
                let idx = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .unwrap_or(fallback_idx);
                if !self.tool_calls.contains_key(&idx)
                    && self.tool_calls.len() >= self.max_tool_calls
                {
                    continue;
                }
                let entry = self
                    .tool_calls
                    .entry(idx)
                    .or_insert_with(|| PartialToolCall::new(payload_limit));
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        entry.call_id.set_bounded(id);
                    }
                }
                if let Some(func) = call.get("function") {
                    if let Some(name) = func.get("name").and_then(Value::as_str) {
                        entry.tool_name.push_str(name);
                    }
                    if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                        entry.arguments_json.push_str(args);
                    }
                }
            }
        }
    }

    fn take_step_output(&mut self) -> (GatewayModelStepOutput, bool) {
        let completed = self.terminal == Some(MemoryTurnDeliveryStatus::Delivered);
        let terminal_status = match self.terminal {
            Some(MemoryTurnDeliveryStatus::Delivered) => Some(TurnTerminalStatus::Completed),
            Some(MemoryTurnDeliveryStatus::UpstreamFailed) => {
                Some(TurnTerminalStatus::UpstreamFailed)
            }
            Some(MemoryTurnDeliveryStatus::Cancelled) => Some(TurnTerminalStatus::Cancelled),
            Some(MemoryTurnDeliveryStatus::IncompleteStream) | None => {
                Some(TurnTerminalStatus::IncompleteStream)
            }
            Some(MemoryTurnDeliveryStatus::UserOnly) => Some(TurnTerminalStatus::UserOnly),
            Some(MemoryTurnDeliveryStatus::RejectedByPolicy) => {
                Some(TurnTerminalStatus::RejectedByPolicy)
            }
        };
        let mut seen_call_ids = std::collections::BTreeSet::new();
        let tool_calls = std::mem::take(&mut self.tool_calls)
            .into_values()
            .filter_map(|mut tc| {
                let call_id = sanitize_tool_call_ident(&tc.call_id.take_string());
                let tool_name = sanitize_tool_call_ident(&tc.tool_name.take_string());
                if call_id.is_empty()
                    || tool_name.is_empty()
                    || !seen_call_ids.insert(call_id.clone())
                {
                    return None;
                }
                let args = tc.arguments_json.take_string();
                Some(GatewayToolCallOutput {
                    call_id,
                    tool_name,
                    arguments_json: if args.is_empty() {
                        "{}".to_string()
                    } else {
                        args
                    },
                })
            })
            .collect();
        let reply = self.reply.take_string();
        (
            GatewayModelStepOutput {
                assistant_text: reply,
                tool_calls,
                response_id: self.response_id.take(),
                finish_reason: self.finish_reason.take(),
                terminal_status,
            },
            completed,
        )
    }

    #[cfg(test)]
    fn into_snapshot(self) -> MaintenanceSnapshot {
        MaintenanceSnapshot {
            delivery_status: self
                .terminal
                .unwrap_or(MemoryTurnDeliveryStatus::IncompleteStream),
            reply_content: self.reply.into_string(),
        }
    }
}

pub(crate) struct BoundedText {
    text: String,
    max_chars: usize,
    max_bytes: usize,
    chars: usize,
}

impl BoundedText {
    pub(crate) fn new(max_chars: usize, max_bytes: usize) -> Self {
        Self {
            text: String::new(),
            max_chars,
            max_bytes,
            chars: 0,
        }
    }

    pub(crate) fn push_str(&mut self, value: &str) {
        for ch in value.chars() {
            if self.chars >= self.max_chars {
                break;
            }
            let ch_len = ch.len_utf8();
            if self.text.len().saturating_add(ch_len) > self.max_bytes {
                break;
            }
            self.text.push(ch);
            self.chars += 1;
        }
    }

    pub(crate) fn set_bounded(&mut self, value: &str) {
        self.text.clear();
        self.chars = 0;
        self.push_str(value);
    }

    pub(crate) fn truncate_to_string(value: &str, max_bytes: usize) -> String {
        let mut bounded = Self::new(max_bytes, max_bytes);
        bounded.push_str(value);
        bounded.take_string()
    }

    pub(crate) fn take_string(&mut self) -> String {
        self.chars = 0;
        std::mem::take(&mut self.text).trim().to_string()
    }

    #[cfg(test)]
    pub(crate) fn into_string(self) -> String {
        self.text.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn_source(request_id: &str) -> MemoryTurnSource {
        MemoryTurnSource {
            ingress: bm_sdk::IngressKind::User,
            channel: "llm.gateway".to_string(),
            provider: Some("openai-compatible".to_string()),
            protocol: MemoryTurnProtocol::OpenAiChat,
            endpoint: Some("/v1/chat/completions".to_string()),
            model_alias: Some("model-alias".to_string()),
            model_resolved: Some("model-resolved".to_string()),
            request_id: Some(request_id.to_string()),
            client_conversation_hint: Some("conversation-hint".to_string()),
        }
    }

    fn small_budget() -> MaintenanceBudget {
        MaintenanceBudget {
            user_input_max_chars: 32,
            user_input_max_bytes: 128,
            reply_input_max_chars: 5,
            reply_input_max_bytes: 128,
        }
    }

    #[test]
    fn request_identity_authority_preserves_explicit_and_mints_distinct_missing_ids() {
        let mut explicit = Some("request-123".to_string());
        assert_eq!(
            ensure_gateway_request_id(&mut explicit).expect("explicit request id"),
            "request-123"
        );

        let mut first = None;
        let mut second = None;
        let first = ensure_gateway_request_id(&mut first).expect("first generated request id");
        let second = ensure_gateway_request_id(&mut second).expect("second generated request id");
        assert!(first.starts_with("generated-"));
        assert!(second.starts_with("generated-"));
        assert_ne!(first, second);
    }

    #[test]
    fn execution_turn_id_is_stable_for_retry_and_bound_to_scope_and_protocol() {
        let conversation = ConversationScope {
            channel: "llm.gateway".to_string(),
            chat_id: "chat-123".to_string(),
            conversation_id: Some("conversation-123".to_string()),
        };
        let source = turn_source("request-123");
        let turn_id = canonical_gateway_turn_id(&conversation, &source).expect("turn id");
        assert!(turn_id.starts_with("gateway-request-sha256:"));
        assert_eq!(
            turn_id,
            canonical_gateway_turn_id(&conversation, &source).expect("retry turn id")
        );

        let changed_conversation = ConversationScope {
            channel: "llm.gateway.changed".to_string(),
            ..conversation.clone()
        };
        assert_ne!(
            turn_id,
            canonical_gateway_turn_id(&changed_conversation, &source).expect("scope-bound turn id")
        );
        let changed_source = MemoryTurnSource {
            protocol: MemoryTurnProtocol::OpenAiResponses,
            endpoint: Some("/v1/responses".to_string()),
            ..source.clone()
        };
        assert_ne!(
            turn_id,
            canonical_gateway_turn_id(&conversation, &changed_source)
                .expect("protocol-bound turn id")
        );
    }

    #[test]
    fn protocol_labels_are_stable() {
        assert_eq!(
            memory_turn_protocol_label(MemoryTurnProtocol::OpenAiChat),
            "openai_chat"
        );
        assert_eq!(
            memory_turn_protocol_label(MemoryTurnProtocol::OpenAiResponses),
            "openai_responses"
        );
        assert_eq!(
            memory_turn_protocol_label(MemoryTurnProtocol::OllamaChat),
            "ollama_chat"
        );
        assert_eq!(
            memory_turn_protocol_label(MemoryTurnProtocol::OllamaGenerate),
            "ollama_generate"
        );
        assert_eq!(
            memory_turn_protocol_label(MemoryTurnProtocol::Native),
            "native"
        );
    }

    #[test]
    fn chat_done_requires_a_real_blank_line_even_across_chunks() {
        for (ending, complete) in [
            ("", false),
            ("\r", false),
            ("\n", false),
            ("\r\n", false),
            ("\n \n", false),
            ("\n\n", true),
            ("\r\r", true),
            ("\r\n\r\n", true),
            ("\n\r", true),
        ] {
            let mut accumulator =
                OpenAiReplyAccumulator::new(small_budget(), MemoryTurnProtocol::OpenAiChat);
            accumulator.observe_sse_chunk("data: [DONE]");
            for part in ending.as_bytes().chunks(1) {
                accumulator.observe_sse_chunk(std::str::from_utf8(part).unwrap());
            }
            let expected = if complete {
                MemoryTurnDeliveryStatus::Delivered
            } else {
                MemoryTurnDeliveryStatus::IncompleteStream
            };
            assert_eq!(
                accumulator.into_snapshot().delivery_status,
                expected,
                "{ending:?}"
            );
        }
    }

    #[test]
    fn responses_stream_terminals_are_protocol_specific_and_sticky() {
        use MemoryTurnDeliveryStatus::*;
        for (event, expected) in [
            (json!({"type":"response.failed"}), UpstreamFailed),
            (json!({"type":"response.incomplete"}), IncompleteStream),
            (json!({"type":"response.cancelled"}), Cancelled),
            (
                json!({"type":"response.completed","response":{"status":"incomplete"}}),
                IncompleteStream,
            ),
            (json!({"type":"error"}), UpstreamFailed),
        ] {
            let mut accumulator =
                OpenAiReplyAccumulator::new(small_budget(), MemoryTurnProtocol::OpenAiResponses);
            accumulator.observe_sse_chunk(&format!(
                "data: {event}\n\ndata: {{\"type\":\"response.completed\"}}\n\ndata: [DONE]\n\n"
            ));
            assert_eq!(accumulator.into_snapshot().delivery_status, expected);
        }
        let mut accumulator =
            OpenAiReplyAccumulator::new(small_budget(), MemoryTurnProtocol::OpenAiResponses);
        let event = json!({"type":"response.completed","response":{"output":[{"content":[{"type":"output_text","text":"abcdef"}]}]}});
        accumulator.observe_sse_chunk(&format!("data: {event}\n\n"));
        let snapshot = accumulator.into_snapshot();
        assert_eq!(snapshot.delivery_status, Delivered);
        assert_eq!(snapshot.reply_content, "abcde");
    }

    #[test]
    fn sse_accumulator_retains_bounded_reply_without_interpreting_tool_proposals() {
        let mut accumulator =
            OpenAiReplyAccumulator::new(small_budget(), MemoryTurnProtocol::OpenAiChat);

        accumulator.observe_sse_chunk(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hel\"}}]}\n\n",
        );
        accumulator.observe_sse_chunk(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo!\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"query\\\"\"}}]}}]}\n\n",
        );
        accumulator.observe_sse_chunk(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\":\\\"release\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        );
        accumulator.observe_sse_chunk("data: [DONE]\n\n");

        let snapshot = accumulator.into_snapshot();
        assert_eq!(snapshot.reply_content, "hello");
        assert_eq!(
            snapshot.delivery_status,
            MemoryTurnDeliveryStatus::Delivered
        );
    }

    #[test]
    fn sse_accumulator_keeps_partial_events_until_json_is_complete() {
        let mut accumulator =
            OpenAiReplyAccumulator::new(small_budget(), MemoryTurnProtocol::OpenAiChat);

        accumulator
            .observe_sse_chunk("data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"he");
        accumulator.observe_sse_chunk("llo\"}}]}\n\n");

        let snapshot = accumulator.into_snapshot();
        assert_eq!(snapshot.reply_content, "hello");
    }

    #[test]
    fn json_accumulator_retains_reply_without_collecting_tool_arguments() {
        let mut accumulator =
            OpenAiReplyAccumulator::new(small_budget(), MemoryTurnProtocol::OpenAiChat);

        accumulator.observe_json_response(&json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "done",
                    "tool_calls": [
                        { "id": "call_a", "type": "function", "function": { "name": "a", "arguments": "{\"x\":1}" } },
                        { "id": "call_b", "type": "function", "function": { "name": "b", "arguments": "{\"y\":2}" } }
                    ]
                }
            }]
        }));

        let snapshot = accumulator.into_snapshot();
        assert_eq!(snapshot.reply_content, "done");
        assert_eq!(
            snapshot.delivery_status,
            MemoryTurnDeliveryStatus::Delivered
        );
    }

    #[test]
    fn responses_completed_with_empty_reply_preserves_streamed_tool_calls_at_offset_indices() {
        let mut accumulator = OpenAiReplyAccumulator::new_with_limits(
            4096,
            8,
            4096,
            MemoryTurnProtocol::OpenAiResponses,
        );
        accumulator.observe_sse_chunk(
            "data: {\"type\":\"response.output_item.done\",\"output_index\":2,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"lookup\",\"arguments\":\"{\\\"k\\\":1}\"}}\n\n",
        );
        accumulator.observe_sse_chunk(
            "data: {\"type\":\"response.output_item.done\",\"output_index\":3,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_2\",\"name\":\"fetch\",\"arguments\":\"{\\\"k\\\":2}\"}}\n\n",
        );
        accumulator.observe_sse_chunk(
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[{\"type\":\"reasoning\"},{\"type\":\"web_search_call\"},{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"lookup\",\"arguments\":\"{\\\"k\\\":1}\"},{\"type\":\"function_call\",\"call_id\":\"call_2\",\"name\":\"fetch\",\"arguments\":\"{\\\"k\\\":2}\"}]}}\n\n",
        );
        let (step, _) = accumulator.take_step_output();
        assert_eq!(step.tool_calls.len(), 2);
        assert_eq!(step.tool_calls[0].call_id, "call_1");
        assert_eq!(step.tool_calls[1].call_id, "call_2");
    }
}
