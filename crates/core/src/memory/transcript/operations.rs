use super::model::{
    ConversationLifecycleState, StaleOpenTurnPolicy, ToolResultOutcome, TranscriptAttachmentRef,
    TranscriptBlobSlot, TurnExecutionObservation, TurnTerminalStatus, WorkMilestonePhase,
    MAX_CONVERSATION_TITLE_BYTES,
};
use super::*;
use crate::memory::PostTurnLearningInputV3;

const OPS_STAGE: &str = "conversation_transcript_ops";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptItemInput {
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<TranscriptAttachmentRef>,
        #[serde(default)]
        steering: bool,
        #[serde(default)]
        observed_at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<ActorAttribution>,
        #[serde(default)]
        external_content: bool,
    },
    AssistantMessage {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<TranscriptAttachmentRef>,
        settlement: AssistantMessageSettlement,
        #[serde(default)]
        observed_at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<ActorAttribution>,
        #[serde(default)]
        external_content: bool,
    },
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments_json: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risk_level: Option<String>,
        #[serde(default)]
        observed_at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<ActorAttribution>,
    },
    ToolResult {
        call_id: String,
        tool_name: String,
        outcome: ToolResultOutcome,
        summary: String,
        output: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        #[serde(default)]
        external_content: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        external_spill_hint: Option<String>,
        #[serde(default)]
        observed_at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<ActorAttribution>,
    },
    SystemEvent {
        event_kind: String,
        summary: String,
        #[serde(default)]
        external_content: bool,
        #[serde(default)]
        observed_at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<ActorAttribution>,
    },
    WorkMilestone {
        run_id: String,
        phase: WorkMilestonePhase,
        title: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        artifact_ids: Vec<String>,
        #[serde(default)]
        observed_at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_item_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<ActorAttribution>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateConversationIntent {
    pub key: ConversationKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_thread_id: Option<String>,
    pub now_secs: u64,
}

impl CreateConversationIntent {
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        validate_optional_title(self.title.as_deref())?;
        if let Some(thread_id) = self.external_thread_id.as_deref() {
            require_canonical_transcript_query_component(thread_id, "external_thread_id")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateConversationMetaIntent {
    pub key: ConversationKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<ConversationLifecycleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_thread_id: Option<Option<String>>,
    pub now_secs: u64,
}

impl UpdateConversationMetaIntent {
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        if let Some(title) = &self.title {
            validate_optional_title(title.as_deref())?;
        }
        if let Some(Some(thread_id)) = &self.external_thread_id {
            require_canonical_transcript_query_component(thread_id, "external_thread_id")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeginTurnIntent {
    pub key: ConversationKey,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_turn_id: Option<String>,
    #[serde(default)]
    pub stale_open_turn_policy: StaleOpenTurnPolicy,
    pub initial_items: Vec<TranscriptItemInput>,
    pub source: MemoryTurnSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<ActorAttribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_relationship_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_refs: Vec<HostOpaqueRef>,
    pub now_secs: u64,
}

impl BeginTurnIntent {
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_transcript_query_component(&self.turn_id, "turn_id")?;
        if let Some(parent) = self.parent_turn_id.as_deref() {
            require_canonical_transcript_query_component(parent, "parent_turn_id")?;
        }
        if let Some(supersedes) = self.supersedes_turn_id.as_deref() {
            require_canonical_transcript_query_component(supersedes, "supersedes_turn_id")?;
            if supersedes == self.turn_id {
                return Err(Error::config_code(
                    OPS_STAGE,
                    "turn_cannot_supersede_itself",
                ));
            }
        }
        if self.initial_items.is_empty() {
            return Err(Error::config_code(
                OPS_STAGE,
                "begin_turn_requires_initial_item",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppendTurnItemsIntent {
    pub key: ConversationKey,
    pub turn_id: String,
    pub append_op_id: String,
    pub items: Vec<TranscriptItemInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub perception_source_uses: Vec<super::model::TranscriptPerceptionItemUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    pub now_secs: u64,
}

impl AppendTurnItemsIntent {
    /// An operation is scoped to one authenticated conversation. Retry time is not intent.
    pub fn append_commitment(
        &self,
        scope: Option<&crate::memory::PrivateFactScope>,
    ) -> Result<(String, String)> {
        let framed = crate::compact_runtime::json::to_vec(&(
            "bm.transcript.append.v34",
            scope,
            &self.key,
            &self.turn_id,
            &self.append_op_id,
        ))
        .map_err(|_| Error::invalid_input_code(OPS_STAGE, "invalid_append_identity"))?;
        let id = super::reasoning_and_digest::sha256_hex(&framed);
        let body = crate::compact_runtime::json::to_vec(&(
            &id,
            &self.items,
            &self.perception_source_uses,
            &self.external_content_manifest,
        ))
        .map_err(|_| Error::invalid_input_code(OPS_STAGE, "invalid_append_intent"))?;
        Ok((id, super::reasoning_and_digest::sha256_hex(&body)))
    }
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_transcript_query_component(&self.turn_id, "turn_id")?;
        require_canonical_transcript_query_component(&self.append_op_id, "append_op_id")?;
        if self.items.is_empty() {
            return Err(Error::config_code(
                OPS_STAGE,
                "append_turn_items_requires_non_empty_batch",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishTurnIntent {
    pub key: ConversationKey,
    pub turn_id: String,
    pub terminal_status: TurnTerminalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_observation: Option<Box<TurnExecutionObservation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learning_input: Option<Box<PostTurnLearningInputV3>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_receipt_id: Option<String>,
    pub now_secs: u64,
}

impl FinishTurnIntent {
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_transcript_query_component(&self.turn_id, "turn_id")?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "granularity", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptLifecycleGranularity {
    Conversation,
    Turn { turn_id: String },
    Item { turn_id: String, item_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadTranscriptBlobQuery {
    pub key: ConversationKey,
    pub turn_id: String,
    pub item_id: String,
    pub slot: TranscriptBlobSlot,
    pub blob_key: String,
    pub view: TranscriptReplayView,
    #[serde(default)]
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptBlobContent {
    pub blob_key: String,
    pub slot: TranscriptBlobSlot,
    pub sha256: String,
    pub byte_len: u64,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub has_more: bool,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "dimension", rename_all = "snake_case", deny_unknown_fields)]
pub enum TurnExecutionObservationQuery {
    ByConversation {
        key: ConversationKey,
        limit: usize,
    },
    ByRelationship {
        relationship_id: String,
        limit: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnExecutionObservationView {
    pub observations: Vec<TurnExecutionObservation>,
}

fn validate_optional_title(title: Option<&str>) -> Result<()> {
    if let Some(title) = title {
        if title.len() > MAX_CONVERSATION_TITLE_BYTES
            || title.trim().is_empty()
            || title.chars().any(char::is_control)
        {
            return Err(Error::config_code(OPS_STAGE, "invalid_conversation_title"));
        }
    }
    Ok(())
}
