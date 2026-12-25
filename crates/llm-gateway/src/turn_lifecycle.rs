//! Unified v32 turn-lifecycle state machine and RAII stream guard for `bm-llm-gateway` (Batch U5B).

use std::collections::BTreeMap;
use std::sync::Arc;

use bm_entry::EntryRuntime;
use bm_sdk::{
    ActorAttribution, AppendTurnItemsIntent, AssistantMessageSettlement, BeginTurnIntent,
    ConversationKey, ConversationScope, FinishTurnIntent, MemoryTurnProjectionReceiptV2,
    MemoryTurnSource, StaleOpenTurnPolicy, ToolResultOutcome, TranscriptGovernanceBudget,
    TranscriptInputMessage, TranscriptItemInput, TranscriptItemPayload, TranscriptReplayView,
    TurnTerminalStatus,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::maintenance::GatewayMaintenanceRunOutcome;
use crate::runtime::GatewayConversationLockGuard;
use crate::{GatewayError, GatewayRuntime, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GatewayTurnProtocolMode {
    ContinuationCapable,
    SingleShotOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GatewayToolResultInput {
    pub(crate) call_id: String,
    pub(crate) tool_name: String,
    pub(crate) content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GatewayToolCallOutput {
    pub(crate) call_id: String,
    pub(crate) tool_name: String,
    pub(crate) arguments_json: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GatewayModelStepOutput {
    pub(crate) assistant_text: String,
    pub(crate) tool_calls: Vec<GatewayToolCallOutput>,
    pub(crate) response_id: Option<String>,
    pub(crate) finish_reason: Option<String>,
    pub(crate) terminal_status: Option<TurnTerminalStatus>,
}

pub(crate) struct GatewayTurnBeginInput {
    pub(crate) runtime: Arc<EntryRuntime>,
    pub(crate) conversation: ConversationScope,
    pub(crate) has_explicit_conversation_scope: bool,
    pub(crate) previous_response_id: Option<String>,
    pub(crate) turn_source: MemoryTurnSource,
    pub(crate) default_turn_id: String,
    pub(crate) request_id: String,
    pub(crate) input_messages: Vec<TranscriptInputMessage>,
    pub(crate) trailing_tool_results: Vec<GatewayToolResultInput>,
    pub(crate) external_content_used: bool,
    pub(crate) selection_receipt: Option<MemoryTurnProjectionReceiptV2>,
    pub(crate) reply_max_bytes: usize,
    pub(crate) transcript_budget: TranscriptGovernanceBudget,
    pub(crate) mode: GatewayTurnProtocolMode,
}

pub(crate) struct GatewayActiveTurnSession {
    _lock: GatewayConversationLockGuard,
    runtime: Arc<EntryRuntime>,
    key: ConversationKey,
    turn_id: String,
    request_id: String,
    external_content_used: bool,
    selection_receipt: Option<MemoryTurnProjectionReceiptV2>,
    reply_max_bytes: usize,
    max_tool_calls: usize,
    tool_payload_max_bytes: usize,
    can_continue: bool,
    continued_existing_turn: bool,
    v32_write_enabled: bool,
    settled: bool,
}

impl GatewayActiveTurnSession {
    pub(crate) fn begin_or_continue(
        gateway: &GatewayRuntime,
        input: GatewayTurnBeginInput,
    ) -> Result<Self> {
        let rt = input.runtime.runtime();
        let default_key = ConversationKey::new(
            rt.memory_space_id(),
            input.conversation.channel.clone(),
            input
                .conversation
                .conversation_id
                .clone()
                .unwrap_or_else(|| input.conversation.chat_id.clone()),
        )
        .map_err(|e| GatewayError::scope_resolution_failed(e.to_string()))?;

        let mapped_prev = if input.mode == GatewayTurnProtocolMode::ContinuationCapable {
            if let Some(prev_id) = input.previous_response_id.as_deref() {
                rt.lookup_gateway_response_turn(prev_id)
                    .map_err(|e| GatewayError::runtime_unavailable(e.to_string()))?
            } else {
                None
            }
        } else {
            None
        };

        let (key, mapped_turn_id) = match mapped_prev {
            Some((mapped_key, mapped_turn)) => (mapped_key, Some(mapped_turn)),
            None => (default_key, None),
        };
        let lock = gateway.lock_conversation(&key)?;
        let can_continue = input.mode == GatewayTurnProtocolMode::ContinuationCapable
            && (input.has_explicit_conversation_scope || mapped_turn_id.is_some());

        let meta = rt
            .read_conversation_meta(&key)
            .map_err(|e| GatewayError::runtime_unavailable(e.to_string()))?;
        let active_open_id = meta.and_then(|m| m.active_turn_id);
        let now_secs = now_unix_secs();

        let has_new_user = input
            .input_messages
            .iter()
            .any(|m| !m.content.trim().is_empty());
        let v32_write_enabled = rt.capabilities().write.visible;

        let (turn_id, continued_existing_turn) = if !v32_write_enabled {
            (input.default_turn_id, false)
        } else if can_continue
            && !has_new_user
            && !input.trailing_tool_results.is_empty()
            && active_open_id.is_some()
            && (mapped_turn_id.is_none() || mapped_turn_id == active_open_id)
        {
            let open_id = active_open_id.expect("checked Some");
            let mut existing_results = BTreeMap::<String, String>::new();
            let mut open_calls: Vec<(String, String)> = Vec::new();
            let mut cursor = None;
            loop {
                let page = rt
                    .read_turn_items_page(
                        &key,
                        &open_id,
                        cursor.as_ref(),
                        256,
                        TranscriptReplayView::HostUi,
                    )
                    .map_err(|e| GatewayError::runtime_unavailable(e.to_string()))?;
                for item in &page.items_page.items {
                    match &item.payload {
                        TranscriptItemPayload::ToolCall(body) => {
                            open_calls.push((body.call_id.clone(), body.tool_name.clone()));
                        }
                        TranscriptItemPayload::ToolResult(body) => {
                            let digest = if !body.content_sha256.is_empty() {
                                body.content_sha256.clone()
                            } else {
                                body.output.content_sha256()
                            };
                            existing_results.insert(body.call_id.clone(), digest);
                        }
                        _ => {}
                    }
                }
                if !page.items_page.has_more {
                    break;
                }
                cursor = page.items_page.next_item_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            open_calls.retain(|(cid, _)| !existing_results.contains_key(cid));
            let mut items = Vec::new();
            for tr in &input.trailing_tool_results {
                // When Ollama omits `tool_call_id` on `role: "tool"` messages, match against
                // the earliest unclosed `ToolCall` in this open turn (by tool name, else FIFO).
                let resolved_call_id = if tr.call_id == "call-unknown" {
                    if let Some(pos) = open_calls
                        .iter()
                        .position(|(_, name)| name == &tr.tool_name)
                        .or_else(|| (!open_calls.is_empty()).then_some(0))
                    {
                        open_calls.remove(pos).0
                    } else {
                        tr.call_id.clone()
                    }
                } else {
                    open_calls.retain(|(cid, _)| cid != &tr.call_id);
                    tr.call_id.clone()
                };
                let incoming_digest = sha256_hex(tr.content.as_bytes());
                if let Some(prev_digest) = existing_results.get(&resolved_call_id) {
                    if prev_digest == &incoming_digest {
                        continue;
                    }
                    return Err(GatewayError::invalid_request("tool_result_digest_conflict"));
                }
                existing_results.insert(resolved_call_id.clone(), incoming_digest);
                items.push(TranscriptItemInput::ToolResult {
                    call_id: resolved_call_id,
                    tool_name: tr.tool_name.clone(),
                    outcome: ToolResultOutcome::Succeeded,
                    summary: truncate_summary(&tr.content, 240),
                    output: tr.content.clone(),
                    exit_code: None,
                    duration_ms: None,
                    external_content: true,
                    external_spill_hint: None,
                    observed_at: now_secs,
                    reply_to_item_id: None,
                    actor: None,
                });
            }
            if !items.is_empty() {
                rt.append_turn_items(AppendTurnItemsIntent {
                    key: key.clone(),
                    turn_id: open_id.clone(),
                    append_op_id: format!("gw-tool-in:{}", input.request_id),
                    items,
                    perception_source_uses: Vec::new(),
                    external_content_manifest: None,
                    now_secs,
                })
                .map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("conflicting_tool_result_for_call_id") {
                        GatewayError::invalid_request("tool_result_digest_conflict")
                    } else {
                        GatewayError::runtime_unavailable(msg)
                    }
                })?;
            }
            (open_id, true)
        } else {
            if can_continue {
                if let Some(old_open_id) = active_open_id {
                    let finish_res = rt.finish_turn(
                        FinishTurnIntent {
                            key: key.clone(),
                            turn_id: old_open_id.clone(),
                            terminal_status: TurnTerminalStatus::Completed,
                            execution_observation: None,
                            learning_input: None,
                            selection_receipt_id: None,
                            now_secs,
                        },
                        None,
                    );
                    if finish_res.is_err() {
                        let _ = rt.finish_turn(
                            FinishTurnIntent {
                                key: key.clone(),
                                turn_id: old_open_id,
                                terminal_status: TurnTerminalStatus::InterruptedByCrash,
                                execution_observation: None,
                                learning_input: None,
                                selection_receipt_id: None,
                                now_secs,
                            },
                            None,
                        );
                    }
                }
            }
            let mut initial_items = Vec::new();
            // User messages MUST NEVER be stripped of `<think>`/`<thinking>` tags;
            // reasoning-tag stripping happens strictly on AssistantMessage at Core admission.
            for msg in &input.input_messages {
                if !msg.content.trim().is_empty() {
                    let actor = (!msg.speaker_id.trim().is_empty())
                        .then(|| ActorAttribution::from_message(msg, rt.subject_id()));
                    initial_items.push(TranscriptItemInput::UserMessage {
                        text: msg.content.clone(),
                        attachments: Vec::new(),
                        steering: false,
                        external_content: input.external_content_used,
                        observed_at: now_secs,
                        reply_to_item_id: None,
                        actor,
                    });
                }
            }
            for tr in &input.trailing_tool_results {
                initial_items.push(TranscriptItemInput::ToolResult {
                    call_id: tr.call_id.clone(),
                    tool_name: tr.tool_name.clone(),
                    outcome: ToolResultOutcome::Succeeded,
                    summary: truncate_summary(&tr.content, 240),
                    output: tr.content.clone(),
                    exit_code: None,
                    duration_ms: None,
                    external_content: true,
                    external_spill_hint: None,
                    observed_at: now_secs,
                    reply_to_item_id: None,
                    actor: None,
                });
            }
            rt.begin_turn(BeginTurnIntent {
                key: key.clone(),
                turn_id: input.default_turn_id.clone(),
                parent_turn_id: mapped_turn_id,
                supersedes_turn_id: None,
                stale_open_turn_policy: StaleOpenTurnPolicy::AutoInterrupt,
                initial_items,
                source: input.turn_source,
                actor: None,
                mounted_relationship_id: None,
                host_refs: Vec::new(),
                now_secs,
            })
            .map_err(|e| GatewayError::runtime_unavailable(e.to_string()))?;
            (input.default_turn_id, false)
        };

        let max_tool_calls = input
            .transcript_budget
            .max_items_per_append_batch
            .saturating_sub(1);
        let tool_payload_max_bytes = if input.transcript_budget.tool_payload_blob_max_bytes > 0 {
            input.transcript_budget.tool_payload_blob_max_bytes
        } else {
            input.transcript_budget.tool_payload_inline_max_bytes
        };

        Ok(Self {
            _lock: lock,
            runtime: input.runtime,
            key,
            turn_id,
            request_id: input.request_id,
            external_content_used: input.external_content_used,
            selection_receipt: input.selection_receipt,
            reply_max_bytes: input.reply_max_bytes,
            max_tool_calls,
            tool_payload_max_bytes,
            can_continue,
            continued_existing_turn,
            v32_write_enabled,
            settled: false,
        })
    }

    pub(crate) fn reply_max_bytes(&self) -> usize {
        self.reply_max_bytes
    }

    pub(crate) fn max_tool_calls(&self) -> usize {
        self.max_tool_calls
    }

    pub(crate) fn tool_payload_max_bytes(&self) -> usize {
        self.tool_payload_max_bytes
    }

    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(crate) fn settle_upstream_failure(mut self) -> GatewayMaintenanceRunOutcome {
        self.settled = true;
        if !self.v32_write_enabled {
            return GatewayMaintenanceRunOutcome::Skipped;
        }
        let now_secs = now_unix_secs();
        match self.runtime.runtime().finish_turn(
            FinishTurnIntent {
                key: self.key.clone(),
                turn_id: self.turn_id.clone(),
                terminal_status: TurnTerminalStatus::UpstreamFailed,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: None,
                now_secs,
            },
            None,
        ) {
            Ok(_) => GatewayMaintenanceRunOutcome::Skipped,
            Err(_) => GatewayMaintenanceRunOutcome::Failed,
        }
    }

    pub(crate) fn apply_model_output(
        mut self,
        output: GatewayModelStepOutput,
        stream_completed: bool,
    ) -> GatewayMaintenanceRunOutcome {
        self.apply_model_output_inner(output, stream_completed)
    }

    fn apply_model_output_inner(
        &mut self,
        output: GatewayModelStepOutput,
        stream_completed: bool,
    ) -> GatewayMaintenanceRunOutcome {
        if !self.v32_write_enabled {
            self.settled = true;
            return GatewayMaintenanceRunOutcome::Skipped;
        }
        let now_secs = now_unix_secs();
        let rt = self.runtime.runtime();
        let terminal_override = output.terminal_status;
        let is_interrupted = !stream_completed
            || matches!(
                terminal_override,
                Some(
                    TurnTerminalStatus::IncompleteStream
                        | TurnTerminalStatus::Cancelled
                        | TurnTerminalStatus::UpstreamFailed
                )
            );
        let mut model_items = Vec::new();
        if !output.assistant_text.trim().is_empty()
            && terminal_override != Some(TurnTerminalStatus::UpstreamFailed)
        {
            // Core admission (`admit_turn_items_batch`) is the single source of truth for
            // stripping `<think>`/`<thinking>` tags from AssistantMessage.
            let assistant_actor = ActorAttribution::from_message(
                &TranscriptInputMessage::assistant("assistant"),
                rt.subject_id(),
            );
            model_items.push(TranscriptItemInput::AssistantMessage {
                text: output.assistant_text,
                attachments: Vec::new(),
                settlement: if is_interrupted {
                    AssistantMessageSettlement::InterruptedDeliveredPrefix
                } else {
                    AssistantMessageSettlement::Complete
                },
                observed_at: now_secs,
                reply_to_item_id: None,
                actor: Some(assistant_actor),
                external_content: self.external_content_used,
            });
        }
        let proposed_tool_calls =
            !output.tool_calls.is_empty() || output.finish_reason.as_deref() == Some("tool_calls");
        for tc in &output.tool_calls {
            model_items.push(TranscriptItemInput::ToolCall {
                call_id: tc.call_id.clone(),
                tool_name: tc.tool_name.clone(),
                arguments_json: tc.arguments_json.clone(),
                risk_level: None,
                observed_at: now_secs,
                reply_to_item_id: None,
                actor: None,
            });
        }
        if !model_items.is_empty()
            && rt
                .append_turn_items(AppendTurnItemsIntent {
                    key: self.key.clone(),
                    turn_id: self.turn_id.clone(),
                    append_op_id: format!("gw-model-out:{}", self.request_id),
                    items: model_items,
                    perception_source_uses: Vec::new(),
                    external_content_manifest: None,
                    now_secs,
                })
                .is_err()
        {
            let _ = rt.finish_turn(
                FinishTurnIntent {
                    key: self.key.clone(),
                    turn_id: self.turn_id.clone(),
                    terminal_status: TurnTerminalStatus::IncompleteStream,
                    execution_observation: None,
                    learning_input: None,
                    selection_receipt_id: None,
                    now_secs,
                },
                None,
            );
            self.settled = true;
            return GatewayMaintenanceRunOutcome::Failed;
        }
        let mut response_bind_error = false;
        if let Some(resp_id) = output.response_id.as_deref() {
            if !resp_id.trim().is_empty() {
                match rt.bind_gateway_response_turn(resp_id, &self.key, &self.turn_id) {
                    Ok(()) => {}
                    // Upstream providers (e.g. local models or proxies) may reuse a response id.
                    // Keep the original binding immutable and still settle this turn cleanly.
                    Err(bm_sdk::Error::Conflict { .. }) => {}
                    Err(_) => {
                        response_bind_error = true;
                    }
                }
            }
        }
        // Only leave a turn Open awaiting tool results when the conversation can actually be
        // continued (explicit conversation scope or previous_response_id). Anonymous scopes
        // MUST NEVER leak orphaned Open turns.
        let awaiting_tools =
            self.can_continue && stream_completed && !is_interrupted && proposed_tool_calls;
        if awaiting_tools {
            self.settled = true;
            return if response_bind_error {
                GatewayMaintenanceRunOutcome::Failed
            } else {
                GatewayMaintenanceRunOutcome::Skipped
            };
        }
        let mut terminal_status = match terminal_override {
            Some(TurnTerminalStatus::Cancelled) => TurnTerminalStatus::Cancelled,
            Some(TurnTerminalStatus::UpstreamFailed) => TurnTerminalStatus::UpstreamFailed,
            Some(TurnTerminalStatus::IncompleteStream) => TurnTerminalStatus::IncompleteStream,
            _ if !stream_completed => TurnTerminalStatus::IncompleteStream,
            _ => TurnTerminalStatus::Completed,
        };
        // If an anonymous (non-continuable) request proposed tool_calls, settle via
        // IncompleteStream so orphan tool calls synthesize InterruptedOrOrphaned results cleanly.
        if terminal_status == TurnTerminalStatus::Completed && !output.tool_calls.is_empty() {
            terminal_status = TurnTerminalStatus::IncompleteStream;
        }
        let report = match rt.finish_turn(
            FinishTurnIntent {
                key: self.key.clone(),
                turn_id: self.turn_id.clone(),
                terminal_status,
                execution_observation: None,
                learning_input: None,
                selection_receipt_id: if self.continued_existing_turn {
                    None
                } else {
                    self.selection_receipt
                        .as_ref()
                        .map(|r| r.selection_digest.clone())
                },
                now_secs,
            },
            None,
        ) {
            Ok(report) => report,
            Err(_) => {
                self.settled = true;
                return GatewayMaintenanceRunOutcome::Failed;
            }
        };
        self.settled = true;
        if response_bind_error {
            return GatewayMaintenanceRunOutcome::Failed;
        }
        if report.permits_post_turn_learning {
            GatewayMaintenanceRunOutcome::Queued
        } else {
            GatewayMaintenanceRunOutcome::Skipped
        }
    }
}

impl Drop for GatewayActiveTurnSession {
    fn drop(&mut self) {
        if !self.settled {
            self.settled = true;
            let _ = self.apply_model_output_inner(
                GatewayModelStepOutput {
                    terminal_status: Some(TurnTerminalStatus::IncompleteStream),
                    ..GatewayModelStepOutput::default()
                },
                false,
            );
        }
    }
}

pub(crate) fn extract_chat_trailing_tool_results(
    messages: Option<&Value>,
) -> Vec<GatewayToolResultInput> {
    let Some(items) = messages.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut reversed = Vec::new();
    for item in items.iter().rev() {
        let role = item
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !role.eq_ignore_ascii_case("tool") {
            break;
        }
        let call_id = item
            .get("tool_call_id")
            .or_else(|| item.get("call_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("call-unknown")
            .to_string();
        let tool_name = item
            .get("name")
            .or_else(|| item.get("tool_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("tool")
            .to_string();
        let content = extract_tool_content_string(item.get("content"));
        reversed.push(GatewayToolResultInput {
            call_id,
            tool_name,
            content,
        });
    }
    reversed.reverse();
    reversed
}

pub(crate) fn extract_responses_trailing_tool_results(
    input: Option<&Value>,
) -> Vec<GatewayToolResultInput> {
    let Some(items) = input.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut reversed = Vec::new();
    for item in items.iter().rev() {
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if kind != "function_call_output" {
            break;
        }
        let call_id = item
            .get("call_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("call-unknown")
            .to_string();
        let content = extract_tool_content_string(item.get("output"));
        reversed.push(GatewayToolResultInput {
            call_id,
            tool_name: "function_call".to_string(),
            content,
        });
    }
    reversed.reverse();
    reversed
}

fn extract_tool_content_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn truncate_summary(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.trim().to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim().to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().max(1))
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GatewayConfig;
    use bm_entry::{EntryIdentity, EntryRuntimeScope, EntryScope};
    use bm_sdk::{IngressKind, MemoryTurnProtocol, TurnPhase};

    #[test]
    fn append_turn_items_failure_settles_open_turn_as_incomplete_stream() {
        let config = GatewayConfig::default_for_local_dev();
        let gateway = GatewayRuntime::open(config).expect("gateway");
        let context = gateway.begin_request().expect("context");
        let entry = gateway
            .runtime_for_scope(EntryRuntimeScope {
                identity: EntryIdentity {
                    owner_id: "owner-default".to_string(),
                    agent_id: "agent-main".to_string(),
                },
                scope: EntryScope {
                    channel: "llm.gateway".to_string(),
                    chat_id: "chat-append-fail".to_string(),
                    conversation_id: Some("conv-append-fail".to_string()),
                },
            })
            .expect("entry");
        let rt_scope = entry.runtime().scope();
        let key = ConversationKey::new(
            entry.runtime().memory_space_id(),
            rt_scope.channel.clone(),
            rt_scope
                .conversation_id
                .clone()
                .unwrap_or_else(|| rt_scope.chat_id.clone()),
        )
        .expect("key");
        let session = GatewayActiveTurnSession::begin_or_continue(
            &gateway,
            GatewayTurnBeginInput {
                runtime: Arc::clone(&entry),
                conversation: ConversationScope {
                    channel: rt_scope.channel.clone(),
                    chat_id: rt_scope.chat_id.clone(),
                    conversation_id: rt_scope.conversation_id.clone(),
                },
                has_explicit_conversation_scope: true,
                previous_response_id: None,
                turn_source: MemoryTurnSource {
                    ingress: IngressKind::User,
                    channel: "llm.gateway".to_string(),
                    provider: Some("open_ai_compatible".to_string()),
                    protocol: MemoryTurnProtocol::OpenAiChat,
                    endpoint: Some("/v1/chat/completions".to_string()),
                    model_alias: Some("local".to_string()),
                    model_resolved: Some("local".to_string()),
                    request_id: Some("req-append-fail".to_string()),
                    client_conversation_hint: Some("conv-append-fail".to_string()),
                },
                default_turn_id: "turn-append-fail-1".to_string(),
                request_id: "req-append-fail".to_string(),
                input_messages: vec![TranscriptInputMessage::user("hello")],
                trailing_tool_results: Vec::new(),
                external_content_used: false,
                selection_receipt: None,
                reply_max_bytes: 4096,
                transcript_budget: context.report().transcript_governance_budget,
                mode: GatewayTurnProtocolMode::ContinuationCapable,
            },
        )
        .expect("begin session");

        // Bypass accumulator limits to force Core `append_turn_items` admission rejection
        // via duplicate call_ids, and verify the turn settles cleanly instead of sticking Open.
        let outcome = session.apply_model_output(
            GatewayModelStepOutput {
                assistant_text: "attempting tools".to_string(),
                tool_calls: vec![
                    GatewayToolCallOutput {
                        call_id: "dup-call".to_string(),
                        tool_name: "lookup".to_string(),
                        arguments_json: "{}".to_string(),
                    },
                    GatewayToolCallOutput {
                        call_id: "dup-call".to_string(),
                        tool_name: "lookup".to_string(),
                        arguments_json: "{}".to_string(),
                    },
                ],
                response_id: None,
                finish_reason: Some("tool_calls".to_string()),
                terminal_status: Some(TurnTerminalStatus::Completed),
            },
            true,
        );
        assert_eq!(outcome, GatewayMaintenanceRunOutcome::Failed);

        let meta = entry
            .runtime()
            .read_conversation_meta(&key)
            .expect("meta")
            .expect("meta exists");
        assert_eq!(
            meta.active_turn_id, None,
            "failed append_turn_items MUST NOT leave an active Open turn"
        );
        let page = entry
            .runtime()
            .read_turn_items_page(
                &key,
                "turn-append-fail-1",
                None,
                16,
                TranscriptReplayView::HostUi,
            )
            .expect("turn page");
        assert_eq!(
            page.header.turn_phase,
            TurnPhase::Settled(TurnTerminalStatus::IncompleteStream)
        );
    }
}
