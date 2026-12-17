//! Model-facing transcript commands. Authority, mounted subject and replay view are assigned by the SDK boundary.
use crate::{AdapterOperation, GovernedAdapterJsonCommandSchema, TransportKind};
use bm_sdk::{
    ConversationIdResolution, ConversationKey, Error, MemoryConversationCompactionRequest,
    MemoryConversationListRequest, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryRuntime, MemoryTranscriptSearchRequest, MemoryTranscriptSearchScope,
    MemoryTranscriptTimelineRequest, Result, TranscriptCatalogLifecycle, TranscriptQueryCursor,
    TranscriptReplayView, TranscriptSearchLifecycle, TranscriptSearchSort,
    TranscriptTimelineAnchor, TranscriptTimelinePage, TranscriptUtcRange,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub(crate) fn resolve_replay_view(
    requested: Option<TranscriptReplayView>,
    transport: TransportKind,
    authenticated: bool,
) -> Result<TranscriptReplayView> {
    if matches!(transport, TransportKind::Mcp | TransportKind::A2a) {
        if requested.is_some_and(|view| view != TranscriptReplayView::ModelContext) {
            return Err(Error::config_code(
                "transcript_view_policy",
                "model_transport_requires_model_context_view",
            ));
        }
        return Ok(TranscriptReplayView::ModelContext);
    }
    let view = requested.unwrap_or(TranscriptReplayView::ModelContext);
    if matches!(
        view,
        TranscriptReplayView::Export | TranscriptReplayView::RawOwnerOnly
    ) {
        return Err(Error::config_code(
            "transcript_view_policy",
            "replay_view_not_permitted_on_query",
        ));
    }
    if view != TranscriptReplayView::ModelContext
        && transport != TransportKind::Sdk
        && !authenticated
    {
        return Err(Error::config_code(
            "transcript_view_policy",
            "privileged_replay_view_requires_authentication",
        ));
    }
    Ok(view)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListConversationsArguments {
    pub channel_id: Option<String>,
    pub range: Option<TranscriptUtcRange>,
    pub lifecycle: Option<TranscriptCatalogLifecycle>,
    pub limit: Option<usize>,
    pub cursor: Option<TranscriptQueryCursor>,
    #[serde(default)]
    pub view: Option<TranscriptReplayView>,
}
impl ListConversationsArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        transport: TransportKind,
        authenticated: bool,
    ) -> Result<bm_sdk::ConversationCatalogPage> {
        let view = resolve_replay_view(self.view, transport, authenticated)?;
        let request = MemoryConversationListRequest {
            channel_id: self.channel_id,
            lifecycle: self
                .lifecycle
                .unwrap_or(TranscriptCatalogLifecycle::ActiveAndArchived),
            view,
            limit: self.limit.unwrap_or(16),
            cursor: self.cursor,
        };
        let report = match self.range {
            Some(range) => runtime.list_conversations_in_range(request, range)?,
            None => runtime.list_conversations(request)?,
        };
        Ok(report.page)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryTranscriptTimelineArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub anchor: Option<TranscriptTimelineAnchor>,
    pub limit: Option<usize>,
    pub cursor: Option<TranscriptQueryCursor>,
    #[serde(default)]
    pub view: Option<TranscriptReplayView>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TranscriptLookupResult<T> {
    Found { page: T },
    NotFound,
    Ambiguous { channel_ids: Vec<String> },
}
impl QueryTranscriptTimelineArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        transport: TransportKind,
        authenticated: bool,
    ) -> Result<TranscriptLookupResult<TranscriptTimelinePage>> {
        let view = resolve_replay_view(self.view, transport, authenticated)?;
        let channel = match self.channel_id {
            Some(id) => id,
            None => match runtime.resolve_conversation_id(&self.conversation_id, view)? {
                ConversationIdResolution::Unique { key } => key.channel_id,
                ConversationIdResolution::NotFound => return Ok(TranscriptLookupResult::NotFound),
                ConversationIdResolution::Ambiguous { channel_ids } => {
                    return Ok(TranscriptLookupResult::Ambiguous { channel_ids })
                }
            },
        };
        let result = runtime.query_transcript_timeline(MemoryTranscriptTimelineRequest {
            channel_id: channel,
            conversation_id: self.conversation_id,
            view,
            anchor: self.anchor.unwrap_or(TranscriptTimelineAnchor::Latest),
            limit: self.limit.unwrap_or(16),
            cursor: self.cursor,
        });
        match result {
            Ok(report) => Ok(TranscriptLookupResult::Found { page: report.page }),
            Err(bm_sdk::Error::NotFound {
                stage: "conversation_transcript_timeline",
                ..
            }) => Ok(TranscriptLookupResult::NotFound),
            Err(error) => Err(error),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchTranscriptsArguments {
    pub channel_id: Option<String>,
    pub conversation_id: Option<String>,
    pub query_text: String,
    pub range: Option<TranscriptUtcRange>,
    pub lifecycle: Option<TranscriptSearchLifecycle>,
    pub sort: Option<TranscriptSearchSort>,
    pub limit: Option<usize>,
    pub cursor: Option<TranscriptQueryCursor>,
    #[serde(default)]
    pub view: Option<TranscriptReplayView>,
}
impl SearchTranscriptsArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        transport: TransportKind,
        authenticated: bool,
    ) -> Result<TranscriptLookupResult<bm_sdk::TranscriptSearchPage>> {
        let view = resolve_replay_view(self.view, transport, authenticated)?;
        let scope = match self.conversation_id {
            None => MemoryTranscriptSearchScope::MountedSubject {
                channel_id: self.channel_id,
            },
            Some(conversation_id) => {
                let channel_id = match self.channel_id {
                    Some(channel) => channel,
                    None => match runtime.resolve_search_conversation_id(&conversation_id, view)? {
                        ConversationIdResolution::Unique { key } => key.channel_id,
                        ConversationIdResolution::NotFound => {
                            return Ok(TranscriptLookupResult::NotFound)
                        }
                        ConversationIdResolution::Ambiguous { channel_ids } => {
                            return Ok(TranscriptLookupResult::Ambiguous { channel_ids })
                        }
                    },
                };
                MemoryTranscriptSearchScope::ExactConversation {
                    channel_id,
                    conversation_id,
                }
            }
        };
        let page = runtime
            .search_transcripts(MemoryTranscriptSearchRequest {
                scope,
                range: self.range,
                query_text: self.query_text,
                lifecycle: self
                    .lifecycle
                    .unwrap_or(TranscriptSearchLifecycle::ActiveAndArchived),
                sort: self
                    .sort
                    .unwrap_or(TranscriptSearchSort::RelevanceThenObservedAt),
                limit: self.limit.unwrap_or(16),
                cursor: self.cursor,
                view,
            })?
            .page;
        Ok(TranscriptLookupResult::Found { page })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactConversationArguments {
    pub channel_id: String,
    pub conversation_id: String,
    pub through_sequence: u64,
    #[serde(default)]
    pub request_governance: bool,
}
impl CompactConversationArguments {
    pub(crate) fn into_request(
        self,
        runtime: &MemoryRuntime,
        operation_id: &str,
    ) -> Result<MemoryConversationCompactionRequest> {
        Ok(MemoryConversationCompactionRequest {
            key: ConversationKey::new(
                runtime.memory_space_id(),
                self.channel_id,
                self.conversation_id,
            )?,
            through_sequence: self.through_sequence,
            request_governance: self.request_governance,
            operation: MemoryMutationOperationIdentity::new(
                operation_id,
                runtime.memory_space_id(),
                runtime.subject_id(),
                &runtime.scoped_runtime().actor_subject_id,
                MemoryMutationOperationKind::ConversationCompaction,
            )?,
        })
    }
}

fn utc_range_schema() -> serde_json::Value {
    json!({"type":"object","properties":{
        "start_inclusive":{"type":"integer","minimum":0},
        "end_exclusive":{"type":"integer","minimum":1}
    },"required":["start_inclusive","end_exclusive"],"additionalProperties":false})
}

fn timeline_anchor_schema() -> serde_json::Value {
    let id = json!({"type":"string","minLength":1});
    let positive = json!({"type":"integer","minimum":1});
    let key = json!({"type":"object","properties":{
        "memory_space_id":id,"channel_id":id,"conversation_id":id
    },"required":["memory_space_id","channel_id","conversation_id"],"additionalProperties":false});
    let locator = json!({"type":"object","properties":{
        "key":key,"mounted_subject_id":id,"turn_id":id,"message_id":{"type":["string","null"]},
        "turn_sequence":positive,"observed_at":{"type":"integer","minimum":0}
    },"required":["key","mounted_subject_id","turn_id","turn_sequence","observed_at"],"additionalProperties":false});
    let anchor = json!({"type":"object","properties":{"locator":locator,"head_revision":positive,"head_digest":id},
        "required":["locator","head_revision","head_digest"],"additionalProperties":false});
    let mut forms = vec![json!({"const":"latest"})];
    for (name, body) in [
        ("before", &anchor),
        ("after", &anchor),
        ("around", &anchor),
        ("around_sequence", &positive),
        ("first_visible_in_range", &utc_range_schema()),
    ] {
        forms.push(json!({"type":"object","properties":{(name):body},"required":[name],"additionalProperties":false}));
    }
    json!({"oneOf":forms})
}

pub(crate) fn schema(operation: AdapterOperation) -> Option<GovernedAdapterJsonCommandSchema> {
    let (fields, required): (&'static [&'static str], &[&str]) = match operation {
        AdapterOperation::ListConversations => (
            &[
                "channel_id",
                "range",
                "lifecycle",
                "limit",
                "cursor",
                "view",
            ],
            &[],
        ),
        AdapterOperation::QueryTranscriptTimeline => (
            &[
                "channel_id",
                "conversation_id",
                "anchor",
                "limit",
                "cursor",
                "view",
            ],
            &["conversation_id"],
        ),
        AdapterOperation::SearchTranscripts => (
            &[
                "channel_id",
                "conversation_id",
                "query_text",
                "range",
                "lifecycle",
                "sort",
                "limit",
                "cursor",
                "view",
            ],
            &["query_text"],
        ),
        AdapterOperation::CompactConversation => (
            &[
                "channel_id",
                "conversation_id",
                "through_sequence",
                "request_governance",
            ],
            &["channel_id", "conversation_id", "through_sequence"],
        ),
        _ => return crate::unified_transcript::schema(operation),
    };
    let properties: serde_json::Map<_, _> = fields
        .iter()
        .map(|&field| {
            (
                field.to_string(),
                match field {
                    "range" => utc_range_schema(),
                    "anchor" => timeline_anchor_schema(),
                    "lifecycle" => json!({"enum":["active_only","active_and_archived"]}),
                    "sort" => {
                        json!({"enum":["relevance_then_observed_at","observed_at_descending"]})
                    }
                    "view" => json!({"enum":["model_context","host_ui","operator_audit"]}),
                    "limit" | "through_sequence" => json!({"type":"integer","minimum":1}),
                    "request_governance" => json!({"type":"boolean"}),
                    _ => json!({"type":"string","minLength":1}),
                },
            )
        })
        .collect();
    Some(GovernedAdapterJsonCommandSchema {
        field_names: fields,
        input_schema: json!({
            "type":"object","properties":properties,"required":required,"additionalProperties":false,
        }),
    })
}
