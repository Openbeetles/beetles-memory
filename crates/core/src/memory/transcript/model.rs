pub use super::turn_header::{
    TranscriptItemCursor, TranscriptItemPage, TranscriptTurnHeader, TranscriptTurnView,
};
use super::*;
use crate::memory::{PerceptionEpisodeSourceRef, TurnLedger};

pub const MAX_CONVERSATION_TITLE_BYTES: usize = 256;
pub const MAX_TEXT_PREVIEW_BYTES: usize = 512;

const MODEL_STAGE: &str = "conversation_transcript_model";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationLifecycleState {
    Active,
    Archived,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationMeta {
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    /// The creator also owns a blank conversation before a catalog head exists.
    pub source_scope: Option<Box<crate::memory::PrivateFactScope>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_thread_id: Option<String>,
    pub lifecycle: ConversationLifecycleState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_execution_observation_turn_id: Option<String>,
    pub last_turn_seq: u64,
    pub last_settled_turn_seq: u64,
    pub last_item_seq: u64,
    pub revision: u64,
    pub created_at: u64,
    pub updated_at: u64,
}

impl ConversationMeta {
    pub fn storage_key(&self) -> String {
        Self::storage_key_for(&self.key, &self.mounted_subject_id)
    }

    pub fn storage_key_for(key: &ConversationKey, mounted_subject_id: &str) -> String {
        format!(
            "{}__{}",
            encode_labeled_key_component("subject", mounted_subject_id),
            key.storage_key()
        )
    }

    pub fn permits_metadata(&self, scope: &crate::memory::PrivateFactScope) -> bool {
        self.source_scope.as_deref() == Some(scope)
            && self.mounted_subject_id == scope.mounted().subject_id
            && self.key.memory_space_id == scope.mounted().space_id
    }

    /// Turn operations may share an account across relationships. Only the
    /// creator can see conversation-level fields and other relationships' IDs
    /// must never be copied into their reports.
    pub fn for_turn_report(mut self, header: &TranscriptTurnHeader) -> Self {
        if self.source_scope != header.source_scope {
            self.title = None;
            self.external_thread_id = None;
            self.source_scope = None;
        }
        if self.active_turn_id.as_deref() != Some(header.turn_id.as_str()) {
            self.active_turn_id = None;
        }
        if self.last_execution_observation_turn_id.as_deref() != Some(header.turn_id.as_str()) {
            self.last_execution_observation_turn_id = None;
        }
        self
    }

    pub fn check_turn_owner(&self, caller: Option<&crate::memory::PrivateFactScope>) -> Result<()> {
        match (self.source_scope.as_deref(), caller) {
            (None, None) => Ok(()),
            (Some(owner), Some(scope))
                if owner == scope
                    || (self.last_settled_turn_seq > 0 && owner.same_account(scope)) =>
            {
                Ok(())
            }
            _ => Err(Error::not_found(MODEL_STAGE, "conversation not found")),
        }
    }

    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        if let Some(owner) = self.source_scope.as_deref() {
            owner.validate()?;
            if !self.permits_metadata(owner) {
                return Err(Error::config_code(
                    MODEL_STAGE,
                    "conversation_owner_mismatch",
                ));
            }
        }
        require_canonical_transcript_query_component(
            &self.mounted_subject_id,
            "mounted_subject_id",
        )?;
        if let Some(title) = self.title.as_deref() {
            if title.len() > MAX_CONVERSATION_TITLE_BYTES
                || title.trim().is_empty()
                || title.chars().any(char::is_control)
            {
                return Err(Error::config_code(
                    MODEL_STAGE,
                    "invalid_conversation_title",
                ));
            }
        }
        if let Some(thread_id) = self.external_thread_id.as_deref() {
            require_canonical_transcript_query_component(thread_id, "external_thread_id")?;
        }
        if let Some(active_turn_id) = self.active_turn_id.as_deref() {
            require_canonical_transcript_query_component(active_turn_id, "active_turn_id")?;
            if self.last_turn_seq <= self.last_settled_turn_seq {
                return Err(Error::config_code(
                    MODEL_STAGE,
                    "active_turn_requires_unsettled_turn_seq",
                ));
            }
        } else if self.last_settled_turn_seq > self.last_turn_seq {
            return Err(Error::config_code(
                MODEL_STAGE,
                "settled_turn_seq_exceeds_last_turn_seq",
            ));
        }
        if let Some(turn_id) = self.last_execution_observation_turn_id.as_deref() {
            require_canonical_transcript_query_component(
                turn_id,
                "last_execution_observation_turn_id",
            )?;
        }
        if self.revision == 0 || self.updated_at < self.created_at {
            return Err(Error::config_code(MODEL_STAGE, "invalid_conversation_meta"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", content = "terminal_status", rename_all = "snake_case")]
pub enum TurnPhase {
    Open,
    Settled(TurnTerminalStatus),
}

impl TurnPhase {
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }

    pub const fn is_settled(self) -> bool {
        matches!(self, Self::Settled(_))
    }

    pub const fn terminal_status(self) -> Option<TurnTerminalStatus> {
        match self {
            Self::Open => None,
            Self::Settled(status) => Some(status),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTerminalStatus {
    Completed,
    UserOnly,
    Cancelled,
    UpstreamFailed,
    IncompleteStream,
    InterruptedByCrash,
    RejectedByPolicy,
}

impl TurnTerminalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::UserOnly => "user_only",
            Self::Cancelled => "cancelled",
            Self::UpstreamFailed => "upstream_failed",
            Self::IncompleteStream => "incomplete_stream",
            Self::InterruptedByCrash => "interrupted_by_crash",
            Self::RejectedByPolicy => "rejected_by_policy",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StaleOpenTurnPolicy {
    #[default]
    Reject,
    AutoInterrupt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptBlobSlot {
    TextBody,
    ToolArguments,
    ToolOutput,
    Attachment,
}

impl TranscriptBlobSlot {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TextBody => "text_body",
            Self::ToolArguments => "tool_arguments",
            Self::ToolOutput => "tool_output",
            Self::Attachment => "attachment",
        }
    }
}

/// Exclusive per-item blob key bound to `(space, subject, channel, conversation, turn_id, item_id, slot)`.
/// Never deduplicated across items so single-item `DeleteRaw` can physically remove its own blob safely.
pub fn transcript_blob_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: &str,
    item_id: &str,
    slot: TranscriptBlobSlot,
) -> String {
    format!(
        "{}__{}__{}__{}__{}",
        encode_labeled_key_component("subject", mounted_subject_id),
        key.storage_key(),
        encode_labeled_key_component("turn", turn_id),
        encode_labeled_key_component("item", item_id),
        encode_labeled_key_component("slot", slot.as_str())
    )
}

/// Exclusive per-attachment blob key bound to `(space, subject, channel, conversation, turn_id, item_id, attachment_id)`.
/// Prevents collisions across multiple attachments on the same message and enforces per-item ownership.
pub fn transcript_attachment_blob_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: &str,
    item_id: &str,
    attachment_id: &str,
) -> String {
    format!(
        "{}__{}",
        transcript_blob_storage_key(
            key,
            mounted_subject_id,
            turn_id,
            item_id,
            TranscriptBlobSlot::Attachment,
        ),
        encode_labeled_key_component("att", attachment_id),
    )
}

pub fn synthesize_transcript_item_id(
    key: &ConversationKey,
    mounted_subject_id: &str,
    turn_id: &str,
    item_seq: u64,
) -> String {
    let mut hash = Sha256::new();
    hash.update(b"beetle.transcript.item_id.v1\0");
    for part in [
        key.memory_space_id.as_str(),
        mounted_subject_id,
        key.channel_id.as_str(),
        key.conversation_id.as_str(),
        turn_id,
    ] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    hash.update(item_seq.to_be_bytes());
    let digest = format!("{:x}", hash.finalize());
    format!("item_{}", &digest[..32])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "storage", rename_all = "snake_case", deny_unknown_fields)]
pub enum TextBodyRef {
    Inline {
        text: String,
    },
    BlobBacked {
        preview: String,
        blob_key: String,
        byte_len: u64,
        sha256: String,
    },
}

impl TextBodyRef {
    pub fn inline(text: impl Into<String>) -> Self {
        Self::Inline { text: text.into() }
    }

    pub fn preview_str(&self) -> &str {
        match self {
            Self::Inline { text } => text.as_str(),
            Self::BlobBacked { preview, .. } => preview.as_str(),
        }
    }

    pub fn inline_str(&self) -> Option<&str> {
        match self {
            Self::Inline { text } => Some(text.as_str()),
            Self::BlobBacked { .. } => None,
        }
    }

    pub fn blob_key(&self) -> Option<&str> {
        match self {
            Self::Inline { .. } => None,
            Self::BlobBacked { blob_key, .. } => Some(blob_key.as_str()),
        }
    }

    pub fn byte_len(&self) -> u64 {
        match self {
            Self::Inline { text } => text.len() as u64,
            Self::BlobBacked { byte_len, .. } => *byte_len,
        }
    }

    pub fn content_sha256(&self) -> String {
        match self {
            Self::Inline { text } => format!("{:x}", Sha256::digest(text.as_bytes())),
            Self::BlobBacked { sha256, .. } => sha256.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "storage", rename_all = "snake_case", deny_unknown_fields)]
pub enum PayloadRef {
    Inline {
        text: String,
    },
    BlobBacked {
        head_tail_preview: String,
        blob_key: String,
        byte_len: u64,
        sha256: String,
        truncated: bool,
    },
    SummaryOnly {
        summary: String,
        original_byte_len: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        external_spill_hint: Option<String>,
    },
}

impl PayloadRef {
    pub fn inline(text: impl Into<String>) -> Self {
        Self::Inline { text: text.into() }
    }

    pub fn blob_key(&self) -> Option<&str> {
        match self {
            Self::BlobBacked { blob_key, .. } => Some(blob_key.as_str()),
            Self::Inline { .. } | Self::SummaryOnly { .. } => None,
        }
    }

    pub fn summary_or_preview(&self) -> &str {
        match self {
            Self::Inline { text } => text.as_str(),
            Self::BlobBacked {
                head_tail_preview, ..
            } => head_tail_preview.as_str(),
            Self::SummaryOnly { summary, .. } => summary.as_str(),
        }
    }

    pub fn byte_len(&self) -> u64 {
        match self {
            Self::Inline { text } => text.len() as u64,
            Self::BlobBacked { byte_len, .. } => *byte_len,
            Self::SummaryOnly {
                original_byte_len, ..
            } => *original_byte_len,
        }
    }

    pub fn content_sha256(&self) -> String {
        match self {
            Self::Inline { text } => format!("{:x}", Sha256::digest(text.as_bytes())),
            Self::BlobBacked { sha256, .. } => sha256.clone(),
            Self::SummaryOnly {
                summary,
                original_byte_len,
                ..
            } => {
                let mut hash = Sha256::new();
                hash.update(b"summary_only\0");
                hash.update(original_byte_len.to_be_bytes());
                hash.update(summary.as_bytes());
                format!("{:x}", hash.finalize())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptAttachmentKind {
    Image,
    Document,
    Audio,
    BinaryFile,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptAttachmentStorage {
    TranscriptBlob { blob_key: String },
    PerceptionEpisode { source: PerceptionEpisodeSourceRef },
    ExternalHostOpaque { ref_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptAttachmentRef {
    pub attachment_id: String,
    pub kind: TranscriptAttachmentKind,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    pub byte_len: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_or_transcript_hint: Option<String>,
    pub storage: TranscriptAttachmentStorage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolResultOutcome {
    Succeeded,
    Failed,
    Denied,
    InterruptedOrOrphaned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkMilestonePhase {
    Started,
    Updated,
    Completed,
    Blocked,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserItemBody {
    pub text: TextBodyRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<TranscriptAttachmentRef>,
    #[serde(default)]
    pub steering: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_role: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantItemBody {
    pub text: TextBodyRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<TranscriptAttachmentRef>,
    pub settlement: AssistantMessageSettlement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallItemBody {
    pub call_id: String,
    pub tool_name: String,
    pub arguments_json: PayloadRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResultItemBody {
    pub call_id: String,
    pub tool_name: String,
    pub outcome: ToolResultOutcome,
    pub summary: String,
    pub output: PayloadRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub external_content: bool,
    pub content_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemEventItemBody {
    pub event_kind: String,
    pub summary: String,
    #[serde(default)]
    pub external_content: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkMilestoneItemBody {
    pub run_id: String,
    pub phase: WorkMilestonePhase,
    pub title: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<String>,
}

/// First-class item payloads. Every variant is `Box`-wrapped to keep the enum compact
/// for Xtensa ESP32-S3 stack budgets. Intentionally omits any model chain-of-thought variant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptItemPayload {
    UserMessage(Box<UserItemBody>),
    AssistantMessage(Box<AssistantItemBody>),
    ToolCall(Box<ToolCallItemBody>),
    ToolResult(Box<ToolResultItemBody>),
    SystemEvent(Box<SystemEventItemBody>),
    WorkMilestone(Box<WorkMilestoneItemBody>),
}

impl TranscriptItemPayload {
    pub const fn kind_label(&self) -> &'static str {
        match self {
            Self::UserMessage(_) => "user_message",
            Self::AssistantMessage(_) => "assistant_message",
            Self::ToolCall(_) => "tool_call",
            Self::ToolResult(_) => "tool_result",
            Self::SystemEvent(_) => "system_event",
            Self::WorkMilestone(_) => "work_milestone",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptItemRef {
    pub turn_id: String,
    pub item_id: String,
    pub item_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptPerceptionItemUse {
    pub source: PerceptionEpisodeSourceRef,
    pub first_affected_item_seq: u64,
    pub delivery: PerceptionReplyEvidenceV1,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnExecutionObservation {
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relationship_id: Option<String>,
    pub turn_id: String,
    pub turn_seq: u64,
    pub observed_at: u64,
    pub ledger: Box<TurnLedger>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptItemRecord {
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    pub item_id: String,
    pub item_seq: u64,
    pub turn_id: String,
    pub turn_seq: u64,
    pub item_ordinal_in_turn: u32,
    pub observed_at: u64,
    pub created_at: u64,
    pub authority: MemoryEvidenceAuthority,
    pub actor: ActorAttribution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_item_id: Option<String>,
    pub lifecycle_state: TranscriptLifecycleState,
    pub redaction_state: TranscriptRedactionState,
    #[serde(default)]
    pub synthetic: bool,
    #[serde(default)]
    pub external_content: bool,
    pub payload: TranscriptItemPayload,
}

impl TranscriptItemRecord {
    pub fn storage_key(&self) -> String {
        Self::storage_key_for(&self.key, &self.mounted_subject_id, self.item_seq)
    }

    pub fn storage_key_for(
        key: &ConversationKey,
        mounted_subject_id: &str,
        item_seq: u64,
    ) -> String {
        format!(
            "{}__{}__item__{item_seq:020}",
            encode_labeled_key_component("subject", mounted_subject_id),
            key.storage_key()
        )
    }

    pub fn conversation_prefix(key: &ConversationKey, mounted_subject_id: &str) -> String {
        format!(
            "{}__{}__item__",
            encode_labeled_key_component("subject", mounted_subject_id),
            key.storage_key()
        )
    }
}
