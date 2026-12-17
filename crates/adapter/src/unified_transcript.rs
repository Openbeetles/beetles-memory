//! Unified v32 transcript adapter command arguments and durable execution bridges.

use bm_sdk::{
    ActorAttribution, AppendTurnItemsIntent, BeginTurnIntent, ConversationKey,
    ConversationLifecycleState, CreateConversationIntent, FinishTurnIntent, HostOpaqueRef,
    MemoryMutationOperationIdentity, MemoryMutationOperationKind, MemoryRuntime,
    MemoryTranscriptExportReport, MemoryTranscriptExportRequest, MemoryTurnSource,
    PostTurnLearningEvidenceV3, ReadTranscriptBlobQuery, Result, StaleOpenTurnPolicy,
    TranscriptBlobContent, TranscriptBlobSlot, TranscriptExternalContentManifestV1,
    TranscriptItemCursor, TranscriptItemInput, TranscriptPerceptionItemUse, TranscriptReplayView,
    TranscriptTurnView, TurnExecutionObservation, TurnTerminalStatus, UpdateConversationMetaIntent,
    V32AppendTurnItemsReport, V32BeginTurnReport, V32DurableMutationExecution, V32FinishTurnReport,
    WorkMilestonePhase,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::transcript::resolve_replay_view;
use crate::{AdapterOperation, GovernedAdapterJsonCommandSchema, TransportKind};

fn default_conversation_key(
    runtime: &MemoryRuntime,
    channel_id: Option<String>,
    conversation_id: String,
) -> Result<ConversationKey> {
    let channel = channel_id.unwrap_or_else(|| runtime.scope().channel.clone());
    ConversationKey::new(runtime.memory_space_id(), channel, conversation_id)
}

fn build_v32_op_identity(
    runtime: &MemoryRuntime,
    operation_id: &str,
    kind: MemoryMutationOperationKind,
) -> Result<MemoryMutationOperationIdentity> {
    MemoryMutationOperationIdentity::new(
        operation_id,
        runtime.memory_space_id(),
        runtime.subject_id(),
        &runtime.scoped_runtime().actor_subject_id,
        kind,
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateConversationArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub title: Option<String>,
    pub external_thread_id: Option<String>,
    #[serde(default)]
    pub now_secs: u64,
}

impl CreateConversationArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        operation_id: &str,
    ) -> Result<V32DurableMutationExecution<bm_sdk::ConversationMeta>> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let op = build_v32_op_identity(
            runtime,
            operation_id,
            MemoryMutationOperationKind::CreateConversation,
        )?;
        runtime.create_conversation_durable(
            CreateConversationIntent {
                key,
                title: self.title,
                external_thread_id: self.external_thread_id,
                now_secs: self.now_secs,
            },
            op,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateConversationMetaArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    #[serde(default)]
    pub title: Option<Option<String>>,
    #[serde(default)]
    pub lifecycle: Option<ConversationLifecycleState>,
    #[serde(default)]
    pub external_thread_id: Option<Option<String>>,
    #[serde(default)]
    pub now_secs: u64,
}

impl UpdateConversationMetaArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        operation_id: &str,
    ) -> Result<V32DurableMutationExecution<bm_sdk::ConversationMeta>> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let op = build_v32_op_identity(
            runtime,
            operation_id,
            MemoryMutationOperationKind::UpdateConversationMeta,
        )?;
        runtime.update_conversation_meta_durable(
            UpdateConversationMetaIntent {
                key,
                title: self.title,
                lifecycle: self.lifecycle,
                external_thread_id: self.external_thread_id,
                now_secs: self.now_secs,
            },
            op,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginTurnArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub turn_id: String,
    #[serde(default)]
    pub parent_turn_id: Option<String>,
    #[serde(default)]
    pub supersedes_turn_id: Option<String>,
    #[serde(default)]
    pub stale_open_turn_policy: StaleOpenTurnPolicy,
    #[serde(default)]
    pub initial_items: Vec<TranscriptItemInput>,
    pub source: MemoryTurnSource,
    #[serde(default)]
    pub actor: Option<ActorAttribution>,
    #[serde(default)]
    pub mounted_relationship_id: Option<String>,
    #[serde(default)]
    pub host_refs: Vec<HostOpaqueRef>,
    #[serde(default)]
    pub now_secs: u64,
}

impl BeginTurnArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        operation_id: &str,
    ) -> Result<V32DurableMutationExecution<V32BeginTurnReport>> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let op = build_v32_op_identity(
            runtime,
            operation_id,
            MemoryMutationOperationKind::BeginTurn,
        )?;
        runtime.begin_turn_durable(
            BeginTurnIntent {
                key,
                turn_id: self.turn_id,
                parent_turn_id: self.parent_turn_id,
                supersedes_turn_id: self.supersedes_turn_id,
                stale_open_turn_policy: self.stale_open_turn_policy,
                initial_items: self.initial_items,
                source: self.source,
                actor: self.actor,
                mounted_relationship_id: self.mounted_relationship_id,
                host_refs: self.host_refs,
                now_secs: self.now_secs,
            },
            op,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppendTurnItemsArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub turn_id: String,
    pub append_op_id: Option<String>,
    pub items: Vec<TranscriptItemInput>,
    #[serde(default)]
    pub perception_source_uses: Vec<TranscriptPerceptionItemUse>,
    #[serde(default)]
    pub external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    #[serde(default)]
    pub now_secs: u64,
}

impl AppendTurnItemsArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        operation_id: &str,
    ) -> Result<V32DurableMutationExecution<V32AppendTurnItemsReport>> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let op = build_v32_op_identity(
            runtime,
            operation_id,
            MemoryMutationOperationKind::AppendTurnItems,
        )?;
        let append_op_id = self
            .append_op_id
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| operation_id.to_string());
        runtime.append_turn_items_durable(
            AppendTurnItemsIntent {
                key,
                turn_id: self.turn_id,
                append_op_id,
                items: self.items,
                perception_source_uses: self.perception_source_uses,
                external_content_manifest: self.external_content_manifest,
                now_secs: self.now_secs,
            },
            op,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishTurnArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub turn_id: String,
    pub terminal_status: TurnTerminalStatus,
    #[serde(default)]
    pub execution_observation: Option<Box<TurnExecutionObservation>>,
    #[serde(default)]
    pub learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
    #[serde(default)]
    pub selection_receipt_id: Option<String>,
    #[serde(default)]
    pub now_secs: u64,
}

impl FinishTurnArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        operation_id: &str,
    ) -> Result<V32DurableMutationExecution<V32FinishTurnReport>> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let op = build_v32_op_identity(
            runtime,
            operation_id,
            MemoryMutationOperationKind::FinishTurn,
        )?;
        runtime.finish_turn_durable(
            FinishTurnIntent {
                key,
                turn_id: self.turn_id,
                terminal_status: self.terminal_status,
                execution_observation: self.execution_observation,
                learning_evidence: self.learning_evidence,
                selection_receipt_id: self.selection_receipt_id,
                now_secs: self.now_secs,
            },
            op,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordWorkMilestoneArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub title: String,
    pub phase: WorkMilestonePhase,
    pub summary: String,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
    #[serde(default)]
    pub observed_at: u64,
}

impl RecordWorkMilestoneArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        operation_id: &str,
    ) -> Result<V32DurableMutationExecution<V32AppendTurnItemsReport>> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let op = build_v32_op_identity(
            runtime,
            operation_id,
            MemoryMutationOperationKind::RecordWorkMilestone,
        )?;
        runtime.record_work_milestone_durable(
            key,
            self.turn_id,
            self.run_id,
            self.title,
            self.phase,
            self.summary,
            self.artifact_ids,
            self.observed_at,
            op,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadTurnItemsPageArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub turn_id: String,
    #[serde(default)]
    pub cursor: Option<TranscriptItemCursor>,
    #[serde(default)]
    pub page_size: Option<usize>,
    #[serde(default)]
    pub view: Option<TranscriptReplayView>,
}

impl ReadTurnItemsPageArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        transport: TransportKind,
        authenticated: bool,
    ) -> Result<TranscriptTurnView> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let view = resolve_replay_view(self.view, transport, authenticated)?;
        runtime.read_turn_items_page(
            &key,
            &self.turn_id,
            self.cursor.as_ref(),
            self.page_size.unwrap_or(32),
            view,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadTranscriptBlobArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    pub turn_id: String,
    pub item_id: String,
    pub slot: TranscriptBlobSlot,
    pub blob_key: String,
    #[serde(default)]
    pub view: Option<TranscriptReplayView>,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

impl ReadTranscriptBlobArguments {
    pub(crate) fn execute(
        self,
        runtime: &MemoryRuntime,
        transport: TransportKind,
        authenticated: bool,
    ) -> Result<TranscriptBlobContent> {
        let key = default_conversation_key(runtime, self.channel_id, self.conversation_id)?;
        let view = resolve_replay_view(self.view, transport, authenticated)?;
        // Cap chunk size on network transports so JSON serialization of `bytes: Vec<u8>`
        // (up to ~4 bytes/element) never exceeds `adapter_budget.http_body_max_bytes`.
        let transport_chunk_cap = match transport {
            TransportKind::Http | TransportKind::Wss | TransportKind::Mcp | TransportKind::A2a => {
                let body_max = runtime.runtime_budget().adapter_budget.http_body_max_bytes;
                Some((body_max / 6).max(1024))
            }
            TransportKind::Sdk | TransportKind::Cli => None,
        };
        let effective_max_bytes = match (self.max_bytes, transport_chunk_cap) {
            (Some(req), Some(cap)) => Some(req.min(cap)),
            (Some(req), None) => Some(req),
            (None, Some(cap)) => Some(cap),
            (None, None) => None,
        };
        runtime.read_transcript_blob(&ReadTranscriptBlobQuery {
            key,
            turn_id: self.turn_id,
            item_id: self.item_id,
            slot: self.slot,
            blob_key: self.blob_key,
            view,
            offset: self.offset,
            max_bytes: effective_max_bytes,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportTranscriptArguments {
    pub channel_id: Option<String>,
    pub conversation_id: String,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub cursor: Option<String>,
}

impl ExportTranscriptArguments {
    pub(crate) fn execute(self, runtime: &MemoryRuntime) -> Result<MemoryTranscriptExportReport> {
        let channel_id = self
            .channel_id
            .unwrap_or_else(|| runtime.scope().channel.clone());
        runtime.export_transcript(MemoryTranscriptExportRequest {
            memory_space_id: runtime.memory_space_id().to_string(),
            channel_id,
            conversation_id: self.conversation_id,
            limit: self.limit.unwrap_or(32),
            cursor: self.cursor,
        })
    }
}

pub(crate) fn schema(operation: AdapterOperation) -> Option<GovernedAdapterJsonCommandSchema> {
    let (fields, required): (&'static [&'static str], &[&str]) = match operation {
        AdapterOperation::CreateConversation => (
            &[
                "channel_id",
                "conversation_id",
                "title",
                "external_thread_id",
                "now_secs",
            ],
            &["conversation_id"],
        ),
        AdapterOperation::UpdateConversationMeta => (
            &[
                "channel_id",
                "conversation_id",
                "title",
                "lifecycle",
                "external_thread_id",
                "now_secs",
            ],
            &["conversation_id"],
        ),
        AdapterOperation::BeginTurn => (
            &[
                "channel_id",
                "conversation_id",
                "turn_id",
                "parent_turn_id",
                "supersedes_turn_id",
                "stale_open_turn_policy",
                "initial_items",
                "source",
                "actor",
                "mounted_relationship_id",
                "host_refs",
                "now_secs",
            ],
            &["conversation_id", "turn_id", "source"],
        ),
        AdapterOperation::AppendTurnItems => (
            &[
                "channel_id",
                "conversation_id",
                "turn_id",
                "append_op_id",
                "items",
                "perception_source_uses",
                "external_content_manifest",
                "now_secs",
            ],
            &["conversation_id", "turn_id", "items"],
        ),
        AdapterOperation::FinishTurn => (
            &[
                "channel_id",
                "conversation_id",
                "turn_id",
                "terminal_status",
                "execution_observation",
                "learning_evidence",
                "selection_receipt_id",
                "now_secs",
            ],
            &["conversation_id", "turn_id", "terminal_status"],
        ),
        AdapterOperation::RecordWorkMilestone => (
            &[
                "channel_id",
                "conversation_id",
                "turn_id",
                "run_id",
                "title",
                "phase",
                "summary",
                "artifact_ids",
                "observed_at",
            ],
            &[
                "conversation_id",
                "turn_id",
                "run_id",
                "title",
                "phase",
                "summary",
            ],
        ),
        AdapterOperation::ReadTurnItemsPage => (
            &[
                "channel_id",
                "conversation_id",
                "turn_id",
                "cursor",
                "page_size",
                "view",
            ],
            &["conversation_id", "turn_id"],
        ),
        AdapterOperation::ReadTranscriptBlob => (
            &[
                "channel_id",
                "conversation_id",
                "turn_id",
                "item_id",
                "slot",
                "blob_key",
                "view",
                "offset",
                "max_bytes",
            ],
            &["conversation_id", "turn_id", "item_id", "slot", "blob_key"],
        ),
        AdapterOperation::ExportTranscript => (
            &["channel_id", "conversation_id", "limit", "cursor"],
            &["conversation_id"],
        ),
        _ => return None,
    };
    let properties: serde_json::Map<_, _> = fields
        .iter()
        .map(|&f| {
            let prop = match f {
                "now_secs" | "observed_at" | "offset" => json!({"type":"integer","minimum":0}),
                "page_size" | "max_bytes" | "limit" => json!({"type":"integer","minimum":1}),
                "initial_items"
                | "items"
                | "perception_source_uses"
                | "host_refs"
                | "artifact_ids" => json!({"type":"array"}),
                "source"
                | "actor"
                | "external_content_manifest"
                | "execution_observation"
                | "learning_evidence"
                | "cursor" => json!({"type":"object"}),
                "view" => json!({"enum":["model_context","host_ui","operator_audit"]}),
                _ => json!({"type":"string"}),
            };
            (f.to_string(), prop)
        })
        .collect();
    Some(GovernedAdapterJsonCommandSchema {
        field_names: fields,
        input_schema: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }),
    })
}
