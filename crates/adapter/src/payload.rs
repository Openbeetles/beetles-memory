use bm_sdk::{
    AgentToolRegistryRef, CanonicalTurnDelta, IngressKind, LongTermMemoryQuery, MemoryCloseRequest,
    MemoryGovernancePolicyMutation, MemoryInspectionRequest, MemoryLongTermControlView,
    MemoryLongTermDetailRequest, MemoryLongTermListRequest, MemoryLongTermMutation,
    MemoryLongTermMutationRequest, MemoryLongTermPolicyRequest, MemoryLongTermTarget,
    MemoryMaintenanceRequest, MemoryProjectionRequest, MemoryRecallRequest,
    MemoryRecallTemporalOperation, MemoryRecoverRequest, MemoryReplayRequest,
    MemoryTranscriptAttrWriteRequest, MemoryTurnFinalizeRequest, PostTurnLearningInputV3,
    PressureLevel, ProceduralProjectionBindingV1, QueryFacetInput, Result,
    RuntimeLifecycleModeInput, RuntimeLifecycleTrigger, TranscriptAttrEnvelope,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{AdapterCommand, AdapterOperation};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GovernedAdapterJsonCommandSchema {
    pub field_names: &'static [&'static str],
    /// Top-level transport discovery only. Nested typed payloads are deliberately
    /// shallow here; `decode_json_adapter_command` remains their single strict
    /// serde authority instead of duplicating Core contracts in hand-written JSON Schema.
    pub input_schema: Value,
}

pub fn governed_adapter_json_command_schema(
    operation: AdapterOperation,
) -> Option<GovernedAdapterJsonCommandSchema> {
    let temporal_operation = json!({
        "oneOf": [
            {
                "type": "object",
                "properties": {
                    "kind": {"const": "current"}
                },
                "required": ["kind"],
                "additionalProperties": false
            },
            {
                "type": "object",
                "properties": {
                    "kind": {"const": "historical_as_of"},
                    "as_of_time": {"type": "integer", "minimum": 1}
                },
                "required": ["kind", "as_of_time"],
                "additionalProperties": false
            }
        ]
    });
    match operation {
        AdapterOperation::Capabilities => Some(GovernedAdapterJsonCommandSchema {
            field_names: &[],
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }),
        AdapterOperation::Inspect => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["query", "system_max_len", "pressure", "mode_input"],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "system_max_len": {"type": "integer", "minimum": 1},
                    "pressure": {"type": "string", "enum": ["normal", "cautious", "critical"]},
                    "mode_input": {"type": "object"}
                },
                "required": ["query", "system_max_len"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::Replay => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["chat_id", "limit"],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "chat_id": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1}
                },
                "required": ["chat_id"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::LongTermList => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["query", "cursor", "limit", "view"],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "object"},
                    "cursor": {"type": ["string", "null"]},
                    "limit": {"type": "integer", "minimum": 1},
                    "view": {"type": "string", "enum": ["host_ui", "operator", "raw_owner"]}
                },
                "required": [],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::LongTermDetail => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["target", "view"],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "target": {"type": "object"},
                    "view": {"type": "string", "enum": ["host_ui", "operator", "raw_owner"]}
                },
                "required": ["target"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::LongTermMutate => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["operation", "reason", "dry_run", "mode_input"],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "operation": {"type": "object"},
                    "reason": {"type": "string"},
                    "dry_run": {"type": "boolean"},
                    "mode_input": {"type": "object"}
                },
                "required": ["operation", "reason"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::TranscriptAttrWrite => Some(GovernedAdapterJsonCommandSchema {
            field_names: &[
                "memory_space_id",
                "channel_id",
                "conversation_id",
                "attrs",
                "idempotency_key",
                "dry_run",
            ],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "memory_space_id": {"type": "string", "minLength": 1},
                    "channel_id": {"type": "string", "minLength": 1},
                    "conversation_id": {"type": "string", "minLength": 1},
                    "attrs": {"type": "array", "items": {"type": "object"}},
                    "idempotency_key": {"type": ["string", "null"]},
                    "dry_run": {"type": "boolean"}
                },
                "required": ["memory_space_id", "channel_id", "conversation_id"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::LongTermPolicyList => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["cursor", "limit"],
            input_schema: json!({"type":"object", "properties": {
                "cursor":{"type":["string","null"]}, "limit":{"type":"integer","minimum":1}}, "required":["limit"], "additionalProperties":false}),
        }),
        AdapterOperation::LongTermPolicyDetail => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["policy_id"],
            input_schema: json!({"type":"object", "properties": {
                "policy_id":{"type":"string"}}, "required":["policy_id"], "additionalProperties":false}),
        }),
        AdapterOperation::LongTermPolicy => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["operation", "reason", "dry_run", "mode_input"],
            input_schema: json!({"type":"object", "properties": {
                "operation":{"type":"object"}, "reason":{"type":"string"}, "dry_run":{"type":"boolean"}, "mode_input":{"type":"object"}},
                "required":["operation","reason"], "additionalProperties":false}),
        }),
        AdapterOperation::EvidenceDocumentList => Some(GovernedAdapterJsonCommandSchema {
            field_names: &[
                "memory_space_id",
                "scope",
                "collection_id",
                "logical_document_id",
                "include_expired",
                "cursor",
                "limit",
            ],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "memory_space_id": {"type": "string", "minLength": 1},
                    "scope": {"type": ["string", "null"], "enum": ["subject_private", "space_shared", null]},
                    "collection_id": {"type": ["string", "null"]},
                    "logical_document_id": {"type": ["string", "null"]},
                    "include_expired": {"type": "boolean"},
                    "cursor": {"type": ["string", "null"]},
                    "limit": {"type": "integer", "minimum": 1}
                },
                "required": ["memory_space_id", "limit"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::EvidenceDocumentReplaceLogical => {
            Some(GovernedAdapterJsonCommandSchema {
                field_names: &[
                    "memory_space_id",
                    "scope",
                    "collection_id",
                    "logical_document_id",
                    "parts",
                ],
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "memory_space_id": {"type": "string", "minLength": 1},
                        "scope": {"type": "string", "enum": ["subject_private", "space_shared"]},
                        "collection_id": {"type": ["string", "null"]},
                        "logical_document_id": {"type": "string", "minLength": 1},
                        "parts": {"type": "array", "items": {"type": "object"}}
                    },
                    "required": ["memory_space_id", "scope", "logical_document_id", "parts"],
                    "additionalProperties": false
                }),
            })
        }
        AdapterOperation::Write => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["kind", "candidates", "extraction", "mutations"],
            input_schema: json!({
                "oneOf": [
                    {
                        "type": "object",
                        "properties": {
                            "kind": {"const": "candidates"},
                            "candidates": {"type": "array", "items": {"type": "object"}}
                        },
                        "required": ["kind", "candidates"],
                        "additionalProperties": false
                    },
                    {
                        "type": "object",
                        "properties": {
                            "kind": {"const": "long_term_extraction"},
                            "extraction": {"type": "object"}
                        },
                        "required": ["kind", "extraction"],
                        "additionalProperties": false
                    },
                    {
                        "type": "object",
                        "properties": {
                            "kind": {"const": "governed_evidence_documents"},
                            "mutations": {"type": "array", "items": {"type": "object"}}
                        },
                        "required": ["kind", "mutations"],
                        "additionalProperties": false
                    }
                ]
            }),
        }),
        AdapterOperation::Recall => Some(GovernedAdapterJsonCommandSchema {
            field_names: &[
                "temporal_operation",
                "query",
                "limit",
                "structured_query_facets",
                "tool_registry_refs",
            ],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "temporal_operation": temporal_operation,
                    "query": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1},
                    "structured_query_facets": {
                        "type": "array",
                        "items": {"type": "object"}
                    },
                    "tool_registry_refs": {
                        "type": "array",
                        "items": {"type": "object"}
                    }
                },
                "required": ["temporal_operation", "query"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::Project => Some(GovernedAdapterJsonCommandSchema {
            field_names: &[
                "binding",
                "temporal_operation",
                "user_query",
                "system_max_len",
                "recent_messages_limit",
                "pressure",
                "mode_input",
                "structured_query_facets",
                "tool_registry_refs",
                "external_grounded_snippets",
            ],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "binding": {
                        "oneOf": [
                            {
                                "type": "object",
                                "properties": {"kind": {"const": "preview"}},
                                "required": ["kind"],
                                "additionalProperties": false
                            },
                            {
                                "type": "object",
                                "properties": {
                                    "kind": {"const": "turn"},
                                    "turn_id": {"type": "string", "minLength": 1}
                                },
                                "required": ["kind", "turn_id"],
                                "additionalProperties": false
                            }
                        ]
                    },
                    "temporal_operation": temporal_operation,
                    "user_query": {"type": "string"},
                    "system_max_len": {"type": "integer", "minimum": 1},
                    "recent_messages_limit": {"type": "integer", "minimum": 1},
                    "pressure": {"type": "string"},
                    "mode_input": {"type": "object"},
                    "structured_query_facets": {
                        "type": "array",
                        "items": {"type": "object"}
                    },
                    "tool_registry_refs": {
                        "type": "array",
                        "items": {"type": "object"}
                    },
                    "external_grounded_snippets": {
                        "type": "array",
                        "maxItems": bm_sdk::MAX_EXTERNAL_GROUNDED_SNIPPETS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "snippet_id": {"type": "string", "minLength": 1},
                                "source_system": {"type": "string", "minLength": 1},
                                "collection_id": {"type": "string"},
                                "title": {"type": "string"},
                                "locator": {"type": "string"},
                                "content": {"type": "string", "minLength": 1},
                                "relevance_score_bps": {"type": "integer", "minimum": 0, "maximum": 10000},
                                "observed_at": {"type": "integer", "minimum": 0}
                            },
                            "required": ["snippet_id", "source_system", "content"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["binding", "temporal_operation", "user_query", "system_max_len"],
                "additionalProperties": false
            }),
        }),
        AdapterOperation::FinalizeTurn => Some(GovernedAdapterJsonCommandSchema {
            field_names: &["turn", "learning", "pressure", "mode_input"],
            input_schema: json!({
                "type": "object",
                "properties": {
                    "turn": {"type": "object"},
                    "learning": {"type": "object"},
                    "pressure": {"type": "string"},
                    "mode_input": {"type": "object"}
                },
                "required": ["turn", "learning"],
                "additionalProperties": false
            }),
        }),
        _ => crate::transcript::schema(operation),
    }
}

pub fn decode_json_adapter_command(
    operation: AdapterOperation,
    body: &str,
) -> Result<AdapterCommand> {
    match operation {
        AdapterOperation::Capabilities => {
            if !body.trim().is_empty() {
                let _empty: EmptyPayload = parse_json(body)?;
            }
            Ok(AdapterCommand::Capabilities)
        }
        AdapterOperation::ListConversations => {
            parse_json(body).map(AdapterCommand::ListConversations)
        }
        AdapterOperation::QueryTranscriptTimeline => {
            parse_json(body).map(AdapterCommand::QueryTranscriptTimeline)
        }
        AdapterOperation::SearchTranscripts => {
            parse_json(body).map(AdapterCommand::SearchTranscripts)
        }
        AdapterOperation::CompactConversation => {
            parse_json(body).map(AdapterCommand::CompactConversation)
        }
        AdapterOperation::CreateConversation => {
            parse_json(body).map(AdapterCommand::CreateConversation)
        }
        AdapterOperation::UpdateConversationMeta => {
            parse_json(body).map(AdapterCommand::UpdateConversationMeta)
        }
        AdapterOperation::BeginTurn => {
            parse_json(body).map(|args| AdapterCommand::BeginTurn(Box::new(args)))
        }
        AdapterOperation::AppendTurnItems => {
            parse_json(body).map(|args| AdapterCommand::AppendTurnItems(Box::new(args)))
        }
        AdapterOperation::FinishTurn => {
            parse_json(body).map(|args| AdapterCommand::FinishTurn(Box::new(args)))
        }
        AdapterOperation::RecordWorkMilestone => {
            parse_json(body).map(AdapterCommand::RecordWorkMilestone)
        }
        AdapterOperation::ReadTurnItemsPage => {
            parse_json(body).map(AdapterCommand::ReadTurnItemsPage)
        }
        AdapterOperation::ReadTranscriptBlob => {
            parse_json(body).map(AdapterCommand::ReadTranscriptBlob)
        }
        AdapterOperation::ExportTranscript => {
            parse_json(body).map(AdapterCommand::ExportTranscript)
        }

        AdapterOperation::Write => parse_json(body).map(AdapterCommand::Write),
        AdapterOperation::FinalizeTurn => {
            let payload: FinalizeTurnPayload = parse_json(body)?;
            Ok(AdapterCommand::FinalizeTurn(Box::new(
                MemoryTurnFinalizeRequest {
                    turn: payload.turn,
                    learning: payload.learning,
                    pressure: payload.pressure,
                    mode_input: payload.mode_input,
                },
            )))
        }
        AdapterOperation::Recall => {
            let payload: RecallPayload = parse_json(body)?;
            Ok(AdapterCommand::Recall(MemoryRecallRequest {
                temporal_operation: payload.temporal_operation,
                query: payload.query,
                limit: payload.limit.unwrap_or(8),
                structured_query_facets: payload.structured_query_facets,
                tool_registry_refs: payload.tool_registry_refs,
            }))
        }
        AdapterOperation::Project => {
            let payload: ProjectPayload = parse_json(body)?;
            let request = MemoryProjectionRequest {
                binding: payload.binding,
                temporal_operation: payload.temporal_operation,
                user_query: payload.user_query,
                system_max_len: payload.system_max_len,
                recent_messages_limit: payload.recent_messages_limit.unwrap_or(8),
                pressure: payload.pressure,
                mode_input: payload.mode_input,
                structured_query_facets: payload.structured_query_facets,
                tool_registry_refs: payload.tool_registry_refs,
            };
            if payload.external_grounded_snippets.is_empty() {
                Ok(AdapterCommand::Project(request))
            } else {
                Ok(AdapterCommand::ProjectWithExternalSnippets {
                    request,
                    external_grounded_snippets: payload.external_grounded_snippets,
                })
            }
        }
        AdapterOperation::Maintain => {
            let payload: MaintainPayload = parse_json(body)?;
            Ok(AdapterCommand::Maintain(MemoryMaintenanceRequest {
                ingress: payload.ingress,
                user_content: payload.user_content,
                reply_content: payload.reply_content,
                tool_calls: payload.tool_calls.unwrap_or(0),
                external_content_used: payload.external_content_used.unwrap_or(false),
                pressure: payload.pressure,
                mode_input: payload.mode_input,
            }))
        }
        AdapterOperation::Inspect => {
            let payload: InspectPayload = parse_json(body)?;
            Ok(AdapterCommand::Inspect(MemoryInspectionRequest {
                query: payload.query,
                system_max_len: payload.system_max_len,
                pressure: payload.pressure,
                mode_input: payload.mode_input,
            }))
        }
        AdapterOperation::Recover => {
            let payload: RecoverPayload = parse_json(body)?;
            Ok(AdapterCommand::Recover(MemoryRecoverRequest {
                trigger: payload.trigger,
                mode_input: payload.mode_input,
            }))
        }
        AdapterOperation::Replay => {
            let payload: ReplayPayload = parse_json(body)?;
            Ok(AdapterCommand::Replay(MemoryReplayRequest {
                chat_id: payload.chat_id,
                limit: payload.limit.unwrap_or(8),
            }))
        }
        AdapterOperation::LongTermList => {
            let payload: LongTermListPayload = parse_json(body)?;
            Ok(AdapterCommand::LongTermList(MemoryLongTermListRequest {
                query: payload.query,
                cursor: payload.cursor,
                limit: payload.limit.unwrap_or(20),
                view: payload.view,
            }))
        }
        AdapterOperation::LongTermDetail => {
            let payload: LongTermDetailPayload = parse_json(body)?;
            Ok(AdapterCommand::LongTermDetail(
                MemoryLongTermDetailRequest {
                    target: payload.target,
                    view: payload.view,
                },
            ))
        }
        AdapterOperation::LongTermMutate => {
            let payload: LongTermMutationPayload = parse_json(body)?;
            Ok(AdapterCommand::LongTermMutate(Box::new(
                MemoryLongTermMutationRequest {
                    operation: payload.operation,
                    reason: payload.reason,
                    dry_run: payload.dry_run.unwrap_or(false),
                    mode_input: payload.mode_input,
                },
            )))
        }
        AdapterOperation::LongTermPolicyList => {
            Ok(AdapterCommand::LongTermPolicyList(parse_json(body)?))
        }
        AdapterOperation::LongTermPolicyDetail => {
            Ok(AdapterCommand::LongTermPolicyDetail(parse_json(body)?))
        }
        AdapterOperation::EvidenceDocumentList => {
            Ok(AdapterCommand::EvidenceDocumentList(parse_json(body)?))
        }
        AdapterOperation::EvidenceDocumentReplaceLogical => Ok(
            AdapterCommand::EvidenceDocumentReplaceLogical(Box::new(parse_json(body)?)),
        ),
        AdapterOperation::LongTermPolicy => {
            let payload: LongTermPolicyPayload = parse_json(body)?;
            Ok(AdapterCommand::LongTermPolicy(
                MemoryLongTermPolicyRequest {
                    operation: payload.operation,
                    reason: payload.reason,
                    dry_run: payload.dry_run.unwrap_or(false),
                    mode_input: payload.mode_input,
                },
            ))
        }
        AdapterOperation::TranscriptAttrWrite => {
            let payload: TranscriptAttrWritePayload = parse_json(body)?;
            Ok(AdapterCommand::TranscriptAttrWrite(
                MemoryTranscriptAttrWriteRequest {
                    memory_space_id: payload.memory_space_id,
                    channel_id: payload.channel_id,
                    conversation_id: payload.conversation_id,
                    attrs: payload.attrs,
                    idempotency_key: payload.idempotency_key,
                    dry_run: payload.dry_run.unwrap_or(false),
                },
            ))
        }
        AdapterOperation::Close => {
            let payload: ClosePayload = parse_json(body)?;
            Ok(AdapterCommand::Close(MemoryCloseRequest {
                reason: payload.reason,
            }))
        }
        AdapterOperation::Subscribe => Err(bm_sdk::Error::config(
            "adapter_json_command",
            "subscribe is a transport stream operation, not an SDK memory command",
        )),
    }
}

fn parse_json<T: for<'de> Deserialize<'de>>(body: &str) -> Result<T> {
    serde_json::from_str(body)
        .map_err(|err| bm_sdk::Error::config("adapter_json_command", err.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallPayload {
    temporal_operation: MemoryRecallTemporalOperation,
    query: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    structured_query_facets: Vec<QueryFacetInput>,
    #[serde(default)]
    tool_registry_refs: Vec<AgentToolRegistryRef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectPayload {
    binding: ProceduralProjectionBindingV1,
    temporal_operation: MemoryRecallTemporalOperation,
    user_query: String,
    system_max_len: usize,
    #[serde(default)]
    recent_messages_limit: Option<usize>,
    #[serde(default)]
    pressure: PressureLevel,
    #[serde(default)]
    mode_input: RuntimeLifecycleModeInput,
    #[serde(default)]
    structured_query_facets: Vec<QueryFacetInput>,
    #[serde(default)]
    tool_registry_refs: Vec<AgentToolRegistryRef>,
    #[serde(default)]
    external_grounded_snippets: Vec<bm_sdk::ExternalGroundedSnippetV1>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinalizeTurnPayload {
    turn: CanonicalTurnDelta,
    learning: PostTurnLearningInputV3,
    #[serde(default)]
    pressure: PressureLevel,
    #[serde(default)]
    mode_input: RuntimeLifecycleModeInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyPayload {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaintainPayload {
    #[serde(default)]
    ingress: IngressKind,
    #[serde(default)]
    user_content: String,
    #[serde(default)]
    reply_content: String,
    #[serde(default)]
    tool_calls: Option<u32>,
    #[serde(default)]
    external_content_used: Option<bool>,
    #[serde(default)]
    pressure: PressureLevel,
    #[serde(default)]
    mode_input: RuntimeLifecycleModeInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectPayload {
    query: String,
    system_max_len: usize,
    #[serde(default)]
    pressure: PressureLevel,
    #[serde(default)]
    mode_input: RuntimeLifecycleModeInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoverPayload {
    #[serde(default = "default_recover_trigger")]
    trigger: RuntimeLifecycleTrigger,
    #[serde(default)]
    mode_input: RuntimeLifecycleModeInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayPayload {
    chat_id: String,
    #[serde(default)]
    limit: Option<usize>,
}

fn default_long_term_control_view() -> MemoryLongTermControlView {
    MemoryLongTermControlView::HostUi
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongTermListPayload {
    #[serde(default)]
    query: LongTermMemoryQuery,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default = "default_long_term_control_view")]
    view: MemoryLongTermControlView,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongTermDetailPayload {
    target: MemoryLongTermTarget,
    #[serde(default = "default_long_term_control_view")]
    view: MemoryLongTermControlView,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongTermMutationPayload {
    operation: MemoryLongTermMutation,
    reason: String,
    #[serde(default)]
    dry_run: Option<bool>,
    #[serde(default)]
    mode_input: RuntimeLifecycleModeInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongTermPolicyPayload {
    operation: MemoryGovernancePolicyMutation,
    reason: String,
    #[serde(default)]
    dry_run: Option<bool>,
    #[serde(default)]
    mode_input: RuntimeLifecycleModeInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TranscriptAttrWritePayload {
    memory_space_id: String,
    channel_id: String,
    conversation_id: String,
    #[serde(default)]
    attrs: Vec<TranscriptAttrEnvelope>,
    #[serde(default)]
    idempotency_key: Option<String>,
    #[serde(default)]
    dry_run: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClosePayload {
    #[serde(default)]
    reason: String,
}

const fn default_recover_trigger() -> RuntimeLifecycleTrigger {
    RuntimeLifecycleTrigger::OperatorRequested
}
