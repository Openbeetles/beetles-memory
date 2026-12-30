#[allow(unused_imports)]
use crate::compact_runtime::CompactBTreeExt;
#[allow(unused_imports)]
use crate::compact_runtime::CompactSortExt;
use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use crate::budget::{
    MAX_TRANSCRIPT_ACTIVITY_BUCKETS, MAX_TRANSCRIPT_QUERY_CURSOR_BYTES,
    MAX_TRANSCRIPT_SEARCH_EXCERPT_CHARS, MAX_TRANSCRIPT_SEARCH_QUERY_BYTES,
    MAX_TRANSCRIPT_SEARCH_QUERY_CHARS, MAX_TRANSCRIPT_SEARCH_TERMS,
};
use crate::error::{Error, Result};

use super::{
    synthesize_session_message_id, AssistantMessageSettlement, CanonicalTurnDelta,
    CommittedSessionMessage, MemoryEvidenceAuthority, MemoryTurnDeliveryStatus, MemoryTurnSource,
    PostTurnLearningEvidenceV3, SessionTurnCommitReport, SubjectId, ToolObservationDigest,
    TranscriptInputMessage, MAX_TRANSCRIPT_PROTOCOL_BODY_BYTES,
};
use crate::util::{collect_retrieval_terms, is_cjk, normalize_retrieval_text};

/// Hard ceiling across all profiles (matches DevFull `transcript_index_max_terms = 2048`).
/// Each runtime profile enforces its own tighter cap via `TranscriptGovernanceBudget`.
pub const MAX_TRANSCRIPT_INDEX_TERMS_HARD_CEILING: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationKey {
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
}

impl ConversationKey {
    pub fn new(
        memory_space_id: impl Into<String>,
        channel_id: impl Into<String>,
        conversation_id: impl Into<String>,
    ) -> Result<Self> {
        let key = Self {
            memory_space_id: memory_space_id.into().trim().to_string(),
            channel_id: channel_id.into().trim().to_string(),
            conversation_id: conversation_id.into().trim().to_string(),
        };
        key.validate()?;
        Ok(key)
    }

    pub fn from_delta(
        memory_space_id: impl Into<String>,
        delta: &CanonicalTurnDelta,
    ) -> Result<Self> {
        let conversation_id = delta
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(delta.conversation.chat_id.as_str());
        Self::new(
            memory_space_id,
            &delta.conversation.channel,
            conversation_id,
        )
    }

    pub fn storage_key(&self) -> String {
        format!(
            "{}__{}__{}",
            encode_labeled_key_component("ms", &self.memory_space_id),
            encode_labeled_key_component("ch", &self.channel_id),
            encode_labeled_key_component("cv", &self.conversation_id)
        )
    }

    pub fn turn_storage_key(&self, turn_id: &str) -> String {
        format!(
            "{}__{}",
            self.storage_key(),
            encode_labeled_key_component("turn", turn_id)
        )
    }

    pub fn turn_storage_key_prefix(&self) -> String {
        format!("{}__turn", self.storage_key())
    }

    pub fn validate(&self) -> Result<()> {
        if self.memory_space_id.is_empty() {
            return Err(Error::config(
                "conversation_key",
                "memory_space_id must not be empty",
            ));
        }
        if self.channel_id.is_empty() {
            return Err(Error::config(
                "conversation_key",
                "channel_id must not be empty",
            ));
        }
        if self.conversation_id.is_empty() {
            return Err(Error::config(
                "conversation_key",
                "conversation_id must not be empty",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptConversationAlias {
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub channel_id: String,
    pub chat_id: String,
    pub conversation_id: String,
    pub updated_at: u64,
}

impl TranscriptConversationAlias {
    pub fn new(
        memory_space_id: impl Into<String>,
        mounted_subject_id: impl Into<String>,
        channel_id: impl Into<String>,
        chat_id: impl Into<String>,
        conversation_id: impl Into<String>,
        updated_at: u64,
    ) -> Result<Self> {
        let alias = Self {
            memory_space_id: memory_space_id.into().trim().to_string(),
            mounted_subject_id: mounted_subject_id.into().trim().to_string(),
            channel_id: channel_id.into().trim().to_string(),
            chat_id: chat_id.into().trim().to_string(),
            conversation_id: conversation_id.into().trim().to_string(),
            updated_at,
        };
        alias.validate()?;
        Ok(alias)
    }

    pub fn storage_key(&self) -> String {
        Self::storage_key_for(
            &self.memory_space_id,
            &self.mounted_subject_id,
            &self.channel_id,
            &self.chat_id,
        )
    }

    pub fn storage_key_for(
        memory_space_id: &str,
        mounted_subject_id: &str,
        channel_id: &str,
        chat_id: &str,
    ) -> String {
        format!(
            "{}__{}__{}__{}",
            encode_labeled_key_component("ms", memory_space_id),
            encode_labeled_key_component("subject", mounted_subject_id),
            encode_labeled_key_component("ch", channel_id),
            encode_labeled_key_component("chat", chat_id)
        )
    }

    fn validate(&self) -> Result<()> {
        ConversationKey::new(
            self.memory_space_id.clone(),
            self.channel_id.clone(),
            self.conversation_id.clone(),
        )?;
        if self.mounted_subject_id.trim().is_empty() {
            return Err(Error::config(
                "conversation_transcript_alias",
                "mounted_subject_id must not be empty",
            ));
        }
        if self.chat_id.trim().is_empty() {
            return Err(Error::config(
                "conversation_transcript_alias",
                "chat_id must not be empty",
            ));
        }
        Ok(())
    }

    pub fn validate_for_transcript_owner(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
    ) -> Result<()> {
        self.validate()?;
        key.validate()?;
        require_canonical_transcript_query_component(mounted_subject_id, "mounted_subject_id")?;
        if self.memory_space_id != key.memory_space_id
            || self.mounted_subject_id != mounted_subject_id
            || self.channel_id != key.channel_id
            || self.conversation_id != key.conversation_id
        {
            return Err(Error::config(
                "conversation_transcript_append",
                "conversation_alias_must_match_transcript_owner",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorAttribution {
    pub speaker_id: String,
    pub speaker_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_subject_id: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_subject_id: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggered_by: Option<String>,
}

impl ActorAttribution {
    pub fn for_subject(subject_id: impl Into<String>) -> Self {
        let subject_id = subject_id.into();
        Self {
            speaker_id: subject_id.clone(),
            speaker_kind: "subject".to_string(),
            subject_id: Some(subject_id.clone()),
            actor_subject_id: Some(subject_id.clone()),
            mounted_subject_id: Some(subject_id),
            agent_id: None,
            triggered_by: None,
        }
    }

    pub fn normalized_for_subject(mut self, subject_id: &str) -> Self {
        if self.speaker_id.trim().is_empty() {
            self.speaker_id = subject_id.to_string();
        }
        if self.speaker_kind.trim().is_empty() {
            self.speaker_kind = "subject".to_string();
        }
        if self.subject_id.is_none() {
            self.subject_id = Some(subject_id.to_string());
        }
        if self.actor_subject_id.is_none() {
            self.actor_subject_id = Some(subject_id.to_string());
        }
        if self.mounted_subject_id.is_none() {
            self.mounted_subject_id = Some(subject_id.to_string());
        }
        self
    }

    pub fn from_message(message: &TranscriptInputMessage, subject_id: &str) -> Self {
        Self::from_message_with_turn_actor(message, subject_id, None)
    }

    pub fn from_message_with_turn_actor(
        message: &TranscriptInputMessage,
        subject_id: &str,
        turn_actor: Option<&ActorAttribution>,
    ) -> Self {
        let inherited = turn_actor
            .cloned()
            .unwrap_or_else(|| Self::for_subject(subject_id))
            .normalized_for_subject(subject_id);
        Self {
            speaker_id: message.speaker_id.clone(),
            speaker_kind: message.speaker_kind.clone(),
            subject_id: inherited.subject_id,
            actor_subject_id: inherited.actor_subject_id,
            mounted_subject_id: inherited.mounted_subject_id,
            agent_id: inherited.agent_id,
            triggered_by: inherited.triggered_by,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostRefRelation {
    Origin,
    EvidenceFor,
    Trigger,
    Related,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostRefVisibility {
    Internal,
    HostUi,
    ModelContext,
    OperatorAudit,
    Export,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostOpaqueRef {
    pub host_kind: String,
    pub business_ref_type: String,
    pub business_ref_id: String,
    pub relation: HostRefRelation,
    pub visibility: HostRefVisibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptLifecycleState {
    Active,
    Archived,
    Superseded,
    Masked,
    RawDeleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptRedactionState {
    RawAvailable,
    Masked,
    RawDeleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptReplayView {
    RawOwnerOnly,
    ModelContext,
    HostUi,
    OperatorAudit,
    Export,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptLifecycleTransition {
    Archive,
    Restore,
    Mask,
    DeleteRaw,
}

impl TranscriptLifecycleTransition {
    /// The same lifecycle decision is used for a stored turn and bounded
    /// aggregate counts when a whole conversation is withdrawn.
    pub fn states_after(
        self,
        lifecycle: TranscriptLifecycleState,
        redaction: TranscriptRedactionState,
    ) -> (TranscriptLifecycleState, TranscriptRedactionState) {
        use TranscriptLifecycleState as State;
        use TranscriptRedactionState as Raw;
        if lifecycle == State::RawDeleted {
            return (lifecycle, redaction);
        }
        if lifecycle == State::Superseded {
            return match self {
                Self::Archive | Self::Restore => (State::Superseded, redaction),
                Self::Mask => (State::Masked, Raw::Masked),
                Self::DeleteRaw => (State::RawDeleted, Raw::RawDeleted),
            };
        }
        match self {
            Self::Archive => (State::Archived, redaction),
            Self::Restore if redaction == Raw::RawAvailable => (State::Active, redaction),
            Self::Restore => (lifecycle, redaction),
            Self::Mask => (State::Masked, Raw::Masked),
            Self::DeleteRaw => (State::RawDeleted, Raw::RawDeleted),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptRedactionReason {
    LifecycleMasked,
    RawDeleted,
    PrivateAuthority,
    HostRefVisibility,
    HostRefLabel,
    AttrVisibility,
    AttrValueBudget,
    AttrLifecyclePolicy,
    ProfileBudget,
    OperatorOnly,
    ModelContextPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptAttrScope {
    Turn,
    Message,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptAttrValueKind {
    JsonObject,
    JsonArray,
    String,
    Number,
    Boolean,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptAttrSourceKind {
    HostReported,
    ProviderReported,
    GatewayCounted,
    HostEstimated,
    MemoryComputed,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptAttrRedactionPolicy {
    FollowTranscript,
    MetadataSurvivesMask,
    OperatorAuditOnlyAfterMask,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptAttrTarget {
    pub key: ConversationKey,
    pub scope: TranscriptAttrScope,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptAttrSource {
    pub writer: String,
    pub source_kind: TranscriptAttrSourceKind,
    pub written_at: u64,
    pub audit_reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptAttrGovernance {
    pub max_value_bytes: u32,
    pub redaction_policy: TranscriptAttrRedactionPolicy,
    pub export_allowed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptAttrLink {
    pub relation: String,
    pub ref_kind: String,
    pub ref_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TranscriptAttrEnvelope {
    pub attr_id: String,
    pub target: TranscriptAttrTarget,
    pub key: String,
    pub value_kind: TranscriptAttrValueKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_ref: Option<String>,
    pub value: Value,
    pub visibility: HostRefVisibility,
    pub source: TranscriptAttrSource,
    pub governance: TranscriptAttrGovernance,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<TranscriptAttrLink>,
    pub created_at: u64,
    pub updated_at: u64,
}

impl Eq for TranscriptAttrEnvelope {}

impl TranscriptAttrEnvelope {
    pub fn validate(&self) -> Result<()> {
        if self.attr_id.trim().is_empty() {
            return Err(Error::config(
                "transcript_attr",
                "attr_id must not be empty",
            ));
        }
        validate_transcript_attr_key(&self.key)?;
        if self.target.turn_id.trim().is_empty() {
            return Err(Error::config(
                "transcript_attr",
                "target turn_id must not be empty",
            ));
        }
        match self.target.scope {
            TranscriptAttrScope::Turn => {
                if self.target.message_id.is_some() {
                    return Err(Error::config(
                        "transcript_attr",
                        "turn scoped attr must not include message_id",
                    ));
                }
            }
            TranscriptAttrScope::Message => {
                if self
                    .target
                    .message_id
                    .as_deref()
                    .is_none_or(|message_id| message_id.trim().is_empty())
                {
                    return Err(Error::config(
                        "transcript_attr",
                        "message scoped attr requires message_id",
                    ));
                }
            }
        }
        validate_transcript_attr_value_kind(self.value_kind, &self.value)?;
        if self.source.writer.trim().is_empty() {
            return Err(Error::config(
                "transcript_attr",
                "source writer must not be empty",
            ));
        }
        if self.source.audit_reason.trim().is_empty() {
            return Err(Error::config(
                "transcript_attr",
                "source audit_reason must not be empty",
            ));
        }
        if self.governance.max_value_bytes == 0 {
            return Err(Error::config(
                "transcript_attr",
                "max_value_bytes must be greater than zero",
            ));
        }
        let value_bytes = crate::compact_runtime::json::to_vec(&self.value)
            .map_err(|err| Error::config("transcript_attr", err.to_string()))?
            .len();
        if value_bytes > self.governance.max_value_bytes as usize {
            return Err(Error::config(
                "transcript_attr",
                "value exceeds max_value_bytes",
            ));
        }
        if self.updated_at < self.created_at {
            return Err(Error::config(
                "transcript_attr",
                "updated_at must be greater than or equal to created_at",
            ));
        }
        for link in &self.links {
            if link.relation.trim().is_empty()
                || link.ref_kind.trim().is_empty()
                || link.ref_id.trim().is_empty()
            {
                return Err(Error::config(
                    "transcript_attr",
                    "attr links must include relation, ref_kind, and ref_id",
                ));
            }
        }
        Ok(())
    }

    pub fn validate_for_record(&self, record: &TranscriptTurnRecord) -> Result<()> {
        self.validate()?;
        if record.lifecycle_state == TranscriptLifecycleState::RawDeleted {
            return Err(Error::config(
                "transcript_attr",
                "raw-deleted transcript cannot receive attrs",
            ));
        }
        if self.target.key != record.key {
            return Err(Error::config(
                "transcript_attr",
                "attr target key does not match transcript turn key",
            ));
        }
        if self.target.turn_id != record.turn_id {
            return Err(Error::config(
                "transcript_attr",
                "attr target turn_id does not match transcript turn",
            ));
        }
        if let TranscriptAttrScope::Message = self.target.scope {
            let message_id = self.target.message_id.as_deref().unwrap_or_default();
            if !record_has_message(record, message_id) {
                return Err(Error::config(
                    "transcript_attr",
                    "attr target message_id does not exist in transcript turn",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptAttrWriteRejection {
    pub attr_id: String,
    pub attr_key: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptAttrWriteReport {
    pub key: ConversationKey,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted_attrs: Vec<TranscriptAttrEnvelope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected_attrs: Vec<TranscriptAttrWriteRejection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptMessageRecord {
    pub message_id: String,
    pub turn_id: String,
    pub sequence: u64,
    pub role: String,
    pub content: String,
    pub authority: MemoryEvidenceAuthority,
    pub observed_at: u64,
    pub created_at: u64,
    pub actor: ActorAttribution,
}

/// Returns whether a transcript message may contribute to host-presentable
/// search and activity indexes.
///
/// Query indexes are derived presentation material, not an authority boundary.
/// They therefore admit only dialogue roles and must never contain private
/// garden, Soul-governance, or operator-diagnostic content. Runtime disclosure
/// is still applied again after candidate hydration.
pub fn transcript_message_is_query_index_eligible(message: &TranscriptMessageRecord) -> bool {
    (message.role.eq_ignore_ascii_case("user") || message.role.eq_ignore_ascii_case("assistant"))
        && !matches!(
            message.authority,
            MemoryEvidenceAuthority::PrivateGardenInternal
                | MemoryEvidenceAuthority::SoulGovernance
                | MemoryEvidenceAuthority::OperatorDiagnostic
        )
}

struct TranscriptMessageInput<'a> {
    key: &'a ConversationKey,
    turn_id: &'a str,
    sequence: u64,
    message: &'a TranscriptInputMessage,
    fallback_observed_at: u64,
    created_at: u64,
    subject_id: &'a str,
    turn_actor: Option<&'a ActorAttribution>,
}

impl TranscriptMessageRecord {
    fn from_input(input: TranscriptMessageInput<'_>) -> Self {
        let occurrence = u32::try_from(input.sequence).unwrap_or(u32::MAX);
        let observed_at = if input.message.observed_at == 0 {
            input.fallback_observed_at
        } else {
            input.message.observed_at
        };
        Self {
            message_id: synthesize_session_message_id(
                &input.key.storage_key(),
                &input.message.role,
                &input.message.content,
                occurrence,
            ),
            turn_id: input.turn_id.to_string(),
            sequence: input.sequence,
            role: input.message.role.clone(),
            content: input.message.content.clone(),
            authority: input.message.authority,
            observed_at,
            created_at: input.created_at.max(observed_at),
            actor: ActorAttribution::from_message_with_turn_actor(
                input.message,
                input.subject_id,
                input.turn_actor,
            ),
        }
    }

    pub fn from_committed_input(
        turn_id: &str,
        sequence: u64,
        message: &TranscriptInputMessage,
        committed: &CommittedSessionMessage,
        subject_id: &str,
        turn_actor: Option<&ActorAttribution>,
    ) -> Self {
        let inherited = turn_actor
            .cloned()
            .unwrap_or_else(|| ActorAttribution::for_subject(subject_id))
            .normalized_for_subject(subject_id);
        Self {
            message_id: committed.message_id.clone(),
            turn_id: turn_id.to_string(),
            sequence,
            role: committed.role.clone(),
            content: message.content.clone(),
            authority: committed.authority,
            observed_at: committed.observed_at,
            created_at: committed.created_at,
            actor: ActorAttribution {
                speaker_id: committed.speaker_id.clone(),
                speaker_kind: committed.speaker_kind.clone(),
                subject_id: inherited.subject_id,
                actor_subject_id: inherited.actor_subject_id,
                mounted_subject_id: inherited.mounted_subject_id,
                agent_id: inherited.agent_id,
                triggered_by: inherited.triggered_by,
            },
        }
    }

    fn redact_raw(&mut self) {
        self.content.clear();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptTurnRecord {
    /// Captured by Store at first intake, never refreshed by a job retry.
    pub factual_admission_revision: u64,
    pub key: ConversationKey,
    pub turn_id: String,
    pub session_chat_id: String,
    /// Digest of the full original canonical intake, before Session deduplication.
    /// It survives raw deletion and is not inferred from retained message text.
    pub canonical_turn_digest: String,
    pub sequence: u64,
    pub delivery_status: MemoryTurnDeliveryStatus,
    pub source: MemoryTurnSource,
    pub subject: SubjectId,
    /// The mounted relationship at this turn's intake. Store uses this exact
    /// scope to prevent visual evidence from crossing relationship boundaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_relationship_id: Option<String>,
    /// Trusted SDK intake, distinct from speaker attribution in the supplied delta.
    /// Raw Core records without a registry cannot authorize derived learning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_scope: Option<Box<super::PrivateFactScope>>,
    /// Maximum learning effects admitted at intake, committed by the governance digest.
    pub learning_ceiling: super::authorization::LearningControls,
    pub actor: ActorAttribution,
    pub input_messages: Vec<TranscriptMessageRecord>,
    pub assistant_messages: Vec<TranscriptAssistantMessageRecord>,
    /// A source remains attached to every assistant message from this sequence
    /// onward. The whole suffix is marked when exact text spans are unknown.
    pub perception_source_uses: Vec<TranscriptPerceptionSourceUseV1>,
    /// Host-attested inventory of every external item in the model requests
    /// for this turn. Beetle verifies known sources, but cannot independently
    /// inspect unknown host-added request content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_observations: Vec<ToolObservationDigest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_refs: Vec<HostOpaqueRef>,
    pub learning_evidence: Option<PostTurnLearningEvidenceV3>,
    pub external_content_used: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_ids: Vec<String>,
    pub lifecycle_state: TranscriptLifecycleState,
    pub redaction_state: TranscriptRedactionState,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptAssistantMessageRecord {
    pub message: TranscriptMessageRecord,
    pub settlement: AssistantMessageSettlement,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PerceptionReplyEvidenceV1 {
    HostAttested { receipt_digest: String },
    BeetleObservation { observation_digest: String },
    ReplayedOwner { owner: PerceptionReplayOwnerV1 },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PerceptionReplayOwnerV1 {
    TranscriptMessage {
        reference: TranscriptEvidenceRef,
    },
    LongTermMemory {
        owner_id: String,
        owner_revision: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptPerceptionSourceUseV1 {
    pub source: super::PerceptionEpisodeSourceRef,
    pub first_affected_assistant_sequence: u64,
    pub delivery: PerceptionReplyEvidenceV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalContentCompletenessV1 {
    HostAttestedComplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalContentCategoryV1 {
    ToolObservation,
    RetrievedContent,
    UserAttachment,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranscriptExternalContentUseV1 {
    Visual {
        source: super::PerceptionEpisodeSourceRef,
        input_id: String,
        packet_id: String,
        request_sha256: String,
        receipt_digest: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_observation_id: Option<String>,
    },
    ReplayedVisual {
        source: super::PerceptionEpisodeSourceRef,
        owner: PerceptionReplayOwnerV1,
        request_sha256: String,
    },
    Other {
        category: ExternalContentCategoryV1,
        content_digest: String,
        request_sha256: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_observation_id: Option<String>,
    },
}

/// `HostAttestedComplete` records the host's claim about the full ordered
/// requests. It does not upgrade that claim to SDK-verified completeness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptExternalContentManifestV1 {
    pub completeness: ExternalContentCompletenessV1,
    pub request_sha256: Vec<String>,
    pub uses: Vec<TranscriptExternalContentUseV1>,
}

impl TranscriptExternalContentManifestV1 {
    pub fn validate_against(&self, turn: &TranscriptTurnRecord) -> Result<()> {
        let valid_id = |value: &str| {
            !value.is_empty()
                && value.len() <= 256
                && value.trim() == value
                && !value.chars().any(char::is_control)
        };
        if self.request_sha256.is_empty()
            || self.request_sha256.len() > 64
            || self.uses.len() > 128
            || self
                .request_sha256
                .iter()
                .any(|digest| !canonical_sha256_digest(digest))
            || self
                .request_sha256
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || self.uses.windows(2).any(|pair| pair[0] >= pair[1])
            || (turn.external_content_used == self.uses.is_empty())
        {
            return Err(Error::config(
                "transcript_external_content",
                "host inventory is not canonical or complete",
            ));
        }
        let requests = self.request_sha256.iter().collect_btree_set();
        let mut covered_tool_observations = BTreeSet::new();
        for usage in &self.uses {
            let (request_sha256, tool_observation_id) = match usage {
                TranscriptExternalContentUseV1::Visual {
                    source,
                    input_id,
                    packet_id,
                    request_sha256,
                    receipt_digest,
                    tool_observation_id,
                } => {
                    source.validate_contract()?;
                    if source.memory_space_id != turn.key.memory_space_id
                        || source.subject_id != turn.subject
                        || !valid_id(input_id)
                        || !valid_id(packet_id)
                        || !canonical_sha256_digest(receipt_digest)
                        || !turn.perception_source_uses.iter().any(|source_use| {
                            source_use.source == *source
                                && matches!(
                                    &source_use.delivery,
                                    PerceptionReplyEvidenceV1::HostAttested { receipt_digest: proof }
                                        if proof == receipt_digest
                                )
                        })
                    {
                        return Err(Error::config("transcript_external_content", "visual inventory lacks its exact admitted source and receipt"));
                    }
                    (request_sha256, tool_observation_id.as_deref())
                }
                TranscriptExternalContentUseV1::ReplayedVisual {
                    source,
                    owner,
                    request_sha256,
                } => {
                    source.validate_contract()?;
                    if source.memory_space_id != turn.key.memory_space_id
                        || source.subject_id != turn.subject
                        || !turn.perception_source_uses.iter().any(|source_use| {
                            source_use.source == *source
                                && matches!(
                                    &source_use.delivery,
                                    PerceptionReplyEvidenceV1::ReplayedOwner { owner: proof }
                                        if proof == owner
                                )
                        })
                    {
                        return Err(Error::config(
                            "transcript_external_content",
                            "replayed visual inventory lacks its exact admitted owner",
                        ));
                    }
                    (request_sha256, None)
                }
                TranscriptExternalContentUseV1::Other {
                    content_digest,
                    request_sha256,
                    tool_observation_id,
                    ..
                } => {
                    if !canonical_sha256_digest(content_digest) {
                        return Err(Error::config(
                            "transcript_external_content",
                            "other external content digest is invalid",
                        ));
                    }
                    (request_sha256, tool_observation_id.as_deref())
                }
            };
            if !requests.contains(request_sha256)
                || tool_observation_id.is_some_and(|id| !valid_id(id))
            {
                return Err(Error::config(
                    "transcript_external_content",
                    "external item is outside the attested request set",
                ));
            }
            if let Some(id) = tool_observation_id {
                if !covered_tool_observations.insert(id) {
                    return Err(Error::config(
                        "transcript_external_content",
                        "tool observation is counted more than once",
                    ));
                }
            }
        }
        let actual_tools = turn
            .tool_observations
            .iter()
            .map(|observation| observation.observation_id.as_str())
            .collect_btree_set();
        if covered_tool_observations != actual_tools {
            return Err(Error::config(
                "transcript_external_content",
                "tool observations are not exactly covered by the external inventory",
            ));
        }
        Ok(())
    }

    pub fn visual_only_for(&self, turn: &TranscriptTurnRecord) -> bool {
        self.validate_against(turn).is_ok()
            && !self.uses.is_empty()
            && self.uses.iter().all(|usage| {
                matches!(
                    usage,
                    TranscriptExternalContentUseV1::Visual { .. }
                        | TranscriptExternalContentUseV1::ReplayedVisual { .. }
                )
            })
            && turn.perception_source_uses.len() == self.uses.len()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptTurnRecordAttachments {
    pub host_refs: Vec<HostOpaqueRef>,
    pub learning_evidence: Option<PostTurnLearningEvidenceV3>,
}

impl TranscriptTurnRecord {
    pub fn with_external_content_manifest(
        mut self,
        manifest: Option<TranscriptExternalContentManifestV1>,
    ) -> Result<Self> {
        self.external_content_manifest = manifest;
        if let Some(manifest) = &self.external_content_manifest {
            manifest.validate_against(&self)?;
        }
        Ok(self)
    }

    pub fn with_perception_source_uses(
        mut self,
        uses: Vec<TranscriptPerceptionSourceUseV1>,
    ) -> Result<Self> {
        self.perception_source_uses = uses;
        self.validate_perception_source_uses()?;
        Ok(self)
    }

    pub fn with_mounted_relationship_id(mut self, relationship_id: Option<String>) -> Result<Self> {
        if relationship_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(Error::config(
                "transcript_relationship_scope",
                "mounted relationship id cannot be empty",
            ));
        }
        self.mounted_relationship_id = relationship_id;
        Ok(self)
    }

    fn validate_perception_source_uses(&self) -> Result<()> {
        let first_assistant = self
            .assistant_messages
            .first()
            .map(|item| item.message.sequence);
        let last_assistant = self
            .assistant_messages
            .last()
            .map(|item| item.message.sequence);
        let mut seen = BTreeSet::new();
        let mut previous = None;
        for usage in &self.perception_source_uses {
            usage.source.validate_contract().map_err(|error| {
                Error::config("transcript_perception_source", error.to_string())
            })?;
            let valid_delivery = match &usage.delivery {
                PerceptionReplyEvidenceV1::HostAttested { receipt_digest } => {
                    canonical_sha256_digest(receipt_digest)
                }
                PerceptionReplyEvidenceV1::BeetleObservation { observation_digest } => {
                    canonical_sha256_digest(observation_digest)
                }
                PerceptionReplyEvidenceV1::ReplayedOwner { owner } => match owner {
                    PerceptionReplayOwnerV1::TranscriptMessage { reference } => {
                        reference.memory_space_id == usage.source.memory_space_id
                            && reference.subject_id.as_deref()
                                == Some(usage.source.subject_id.as_str())
                            && reference
                                .message_id
                                .as_ref()
                                .is_some_and(|id| !id.is_empty())
                            && reference.authority.is_some()
                            && !reference.channel_id.is_empty()
                            && !reference.conversation_id.is_empty()
                            && !reference.turn_id.is_empty()
                    }
                    PerceptionReplayOwnerV1::LongTermMemory {
                        owner_id,
                        owner_revision,
                    } => !owner_id.is_empty() && *owner_revision > 0,
                },
            };
            if usage.source.memory_space_id != self.key.memory_space_id
                || usage.source.subject_id != self.subject
                || !valid_delivery
                || first_assistant
                    .is_none_or(|first| usage.first_affected_assistant_sequence < first)
                || last_assistant.is_none_or(|last| usage.first_affected_assistant_sequence > last)
                || !seen.insert(&usage.source)
                || previous.is_some_and(|prior| prior >= usage)
            {
                return Err(Error::config(
                    "transcript_perception_source",
                    "source, delivery proof or affected assistant suffix is invalid",
                ));
            }
            previous = Some(usage);
        }
        Ok(())
    }

    pub fn from_delta(
        key: &ConversationKey,
        sequence: u64,
        delta: &CanonicalTurnDelta,
        host_refs: Vec<HostOpaqueRef>,
        now_secs: u64,
    ) -> Result<Self> {
        Self::from_delta_with_learning_evidence(key, sequence, delta, host_refs, None, now_secs)
    }

    #[inline(never)]
    pub fn from_delta_with_learning_evidence(
        key: &ConversationKey,
        sequence: u64,
        delta: &CanonicalTurnDelta,
        host_refs: Vec<HostOpaqueRef>,
        learning_evidence: Option<PostTurnLearningEvidenceV3>,
        now_secs: u64,
    ) -> Result<Self> {
        let (actor, input_messages, assistant_messages, canonical_turn_digest) =
            Self::prepare_delta_turn_parts(key, delta, now_secs)?;
        Ok(Self {
            key: key.clone(),
            turn_id: delta.turn_id.clone(),
            session_chat_id: delta.conversation.chat_id.clone(),
            canonical_turn_digest,
            factual_admission_revision: 0,
            sequence,
            delivery_status: delta.delivery_status,
            source: delta.source.clone(),
            subject: delta.subject.clone(),
            mounted_relationship_id: None,
            source_scope: None,
            learning_ceiling: super::authorization::LearningControls::DISABLED,
            actor,
            input_messages,
            assistant_messages,
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            tool_observations: delta.tool_observations.clone(),
            host_refs,
            learning_evidence,
            external_content_used: delta.external_content_used,
            candidate_ids: delta.candidate_ids.clone(),
            lifecycle_state: TranscriptLifecycleState::Active,
            redaction_state: TranscriptRedactionState::RawAvailable,
            created_at: now_secs,
            updated_at: now_secs,
            settled_at: Some(now_secs),
        })
    }

    /// Immutable settlement timestamp anchor used for learning intake and
    /// downstream evidence validation; falls back to `created_at` for legacy
    /// in-memory records without an explicit `settled_at`.
    pub fn effective_settled_at(&self) -> u64 {
        self.settled_at.unwrap_or(self.created_at)
    }

    #[inline(never)]
    pub fn prepare_delta_turn_parts(
        key: &ConversationKey,
        delta: &CanonicalTurnDelta,
        now_secs: u64,
    ) -> Result<(
        ActorAttribution,
        Vec<TranscriptMessageRecord>,
        Vec<TranscriptAssistantMessageRecord>,
        String,
    )> {
        validate_key_matches_delta(key, delta)?;
        super::turn_commit::validate_assistant_messages(delta)?;
        let actor = delta
            .actor
            .clone()
            .unwrap_or_else(|| ActorAttribution::for_subject(&delta.subject))
            .normalized_for_subject(&delta.subject);
        let input_messages = delta
            .input_messages
            .iter()
            .enumerate()
            .map(|(index, message)| {
                TranscriptMessageRecord::from_input(TranscriptMessageInput {
                    key,
                    turn_id: &delta.turn_id,
                    sequence: u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1),
                    message,
                    fallback_observed_at: now_secs,
                    created_at: now_secs,
                    subject_id: &delta.subject,
                    turn_actor: Some(&actor),
                })
            })
            .collect::<Vec<_>>();
        let assistant_messages = delta
            .assistant_messages
            .iter()
            .enumerate()
            .map(|(index, item)| TranscriptAssistantMessageRecord {
                message: TranscriptMessageRecord::from_input(TranscriptMessageInput {
                    key,
                    turn_id: &delta.turn_id,
                    sequence: u64::try_from(input_messages.len())
                        .unwrap_or(u64::MAX)
                        .saturating_add(u64::try_from(index).unwrap_or(u64::MAX))
                        .saturating_add(1),
                    message: &item.message,
                    fallback_observed_at: now_secs,
                    created_at: now_secs,
                    subject_id: &delta.subject,
                    turn_actor: Some(&actor),
                }),
                settlement: item.settlement,
            })
            .collect();
        let canonical_turn_digest = super::canonical_turn_learning_digest(delta)?;
        Ok((
            actor,
            input_messages,
            assistant_messages,
            canonical_turn_digest,
        ))
    }

    pub fn from_committed_messages(
        key: &ConversationKey,
        sequence: u64,
        delta: &CanonicalTurnDelta,
        committed_inputs: &[TranscriptInputMessage],
        committed_messages: &[CommittedSessionMessage],
        attachments: TranscriptTurnRecordAttachments,
        now_secs: u64,
    ) -> Result<Self> {
        validate_key_matches_delta(key, delta)?;
        super::turn_commit::validate_assistant_messages(delta)?;
        if committed_inputs.len() != committed_messages.len() {
            return Err(Error::config(
                "conversation_transcript_intake",
                "session/transcript message count mismatch",
            ));
        }
        let actor = delta
            .actor
            .clone()
            .unwrap_or_else(|| ActorAttribution::for_subject(&delta.subject))
            .normalized_for_subject(&delta.subject);
        let mut input_messages = Vec::new();
        let mut assistant_messages = Vec::new();
        let mut assistant_started = false;
        for (index, (message, committed)) in committed_inputs
            .iter()
            .zip(committed_messages.iter())
            .enumerate()
        {
            let record = TranscriptMessageRecord::from_committed_input(
                &delta.turn_id,
                u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1),
                message,
                committed,
                &delta.subject,
                Some(&actor),
            );
            if record.role.eq_ignore_ascii_case("assistant") {
                assistant_started = true;
                let settlement = delta
                    .assistant_messages
                    .get(assistant_messages.len())
                    .ok_or_else(|| {
                        Error::config(
                            "conversation_transcript_intake",
                            "assistant settlement missing",
                        )
                    })?
                    .settlement;
                assistant_messages.push(TranscriptAssistantMessageRecord {
                    message: record,
                    settlement,
                });
            } else {
                if assistant_started {
                    return Err(Error::config(
                        "conversation_transcript_intake",
                        "input follows assistant settlement",
                    ));
                }
                input_messages.push(record);
            }
        }
        if assistant_messages.len() != delta.assistant_messages.len() {
            return Err(Error::config(
                "conversation_transcript_intake",
                "assistant settlement count mismatch",
            ));
        }
        Ok(Self {
            key: key.clone(),
            turn_id: delta.turn_id.clone(),
            session_chat_id: delta.conversation.chat_id.clone(),
            canonical_turn_digest: super::canonical_turn_learning_digest(delta)?,
            factual_admission_revision: 0,
            sequence,
            delivery_status: delta.delivery_status,
            source: delta.source.clone(),
            subject: delta.subject.clone(),
            mounted_relationship_id: None,
            source_scope: None,
            learning_ceiling: super::authorization::LearningControls::DISABLED,
            actor,
            input_messages,
            assistant_messages,
            perception_source_uses: Vec::new(),
            external_content_manifest: None,
            tool_observations: delta.tool_observations.clone(),
            host_refs: attachments.host_refs,
            learning_evidence: attachments.learning_evidence,
            external_content_used: delta.external_content_used,
            candidate_ids: delta.candidate_ids.clone(),
            lifecycle_state: TranscriptLifecycleState::Active,
            redaction_state: TranscriptRedactionState::RawAvailable,
            created_at: now_secs,
            updated_at: now_secs,
            settled_at: Some(now_secs),
        })
    }

    pub fn require_source_scope(&self) -> Result<&super::PrivateFactScope> {
        self.source_scope
            .as_deref()
            .ok_or_else(|| Error::config_code("transcript_source_scope", "missing_trusted_source"))
    }

    pub fn validate_canonical_intake(&self) -> Result<()> {
        if let Some(scope) = self.source_scope.as_deref() {
            scope.validate()?;
            if scope.mounted().space_id != self.key.memory_space_id
                || scope.mounted().subject_id != self.subject
                || scope
                    .relationship()
                    .map(|edge| edge.relationship_id.as_str())
                    != self.mounted_relationship_id.as_deref()
            {
                return Err(Error::config_code(
                    "transcript_source_scope",
                    "owner_mismatch",
                ));
            }
        }
        if self
            .mounted_relationship_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(Error::config(
                "transcript_relationship_scope",
                "mounted relationship id cannot be empty",
            ));
        }
        self.validate_perception_source_uses()?;
        if let Some(manifest) = &self.external_content_manifest {
            manifest.validate_against(self)?;
        }
        super::validate_tool_observation_identities(&self.tool_observations)?;
        require_canonical_transcript_query_component(&self.session_chat_id, "session_chat_id")?;
        let lifecycle_valid = matches!(
            (self.lifecycle_state, self.redaction_state),
            (
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived,
                TranscriptRedactionState::RawAvailable
            ) | (
                TranscriptLifecycleState::Archived,
                TranscriptRedactionState::Masked
            ) | (
                TranscriptLifecycleState::Superseded,
                TranscriptRedactionState::RawAvailable | TranscriptRedactionState::Masked
            ) | (
                TranscriptLifecycleState::Masked,
                TranscriptRedactionState::Masked
            ) | (
                TranscriptLifecycleState::RawDeleted,
                TranscriptRedactionState::RawDeleted
            )
        );
        if !lifecycle_valid
            || (self.lifecycle_state == TranscriptLifecycleState::RawDeleted
                && (!self.tool_observations.is_empty()
                    || !self.perception_source_uses.is_empty()
                    || self.external_content_manifest.is_some()
                    || self.learning_evidence.is_some()
                    || self
                        .host_refs
                        .iter()
                        .any(|reference| reference.label.is_some())
                    || self
                        .input_messages
                        .iter()
                        .chain(self.assistant_messages.iter().map(|item| &item.message))
                        .any(|message| !message.content.is_empty())))
        {
            return Err(Error::config(
                "conversation_transcript_intake",
                "transcript lifecycle and redaction payload differ",
            ));
        }
        let settlements = self
            .assistant_messages
            .iter()
            .map(|item| item.settlement)
            .collect::<Vec<_>>();
        if !super::turn_commit::assistant_settlements_valid_with_tools(
            self.delivery_status,
            &settlements,
            !self.tool_observations.is_empty()
                || self.redaction_state == TranscriptRedactionState::RawDeleted,
        ) || self.actor.subject_id.as_deref() != Some(self.subject.as_str())
            || self.assistant_messages.iter().any(|item| {
                !item.message.role.eq_ignore_ascii_case("assistant")
                    || (self.redaction_state == TranscriptRedactionState::RawAvailable
                        && item.message.content.trim().is_empty())
                    || item.message.content.len() > MAX_TRANSCRIPT_PROTOCOL_BODY_BYTES
                    || item.message.actor.subject_id.as_deref() != Some(self.subject.as_str())
                    || !super::turn_commit::assistant_attribution_valid(
                        item.message.authority,
                        &item.message.actor.speaker_kind,
                        &item.message.actor.speaker_id,
                    )
            })
        {
            return Err(Error::config(
                "conversation_transcript_intake",
                "assistant settlement shape is invalid",
            ));
        }
        let mut message_ids = HashSet::new();
        for (index, message) in self
            .input_messages
            .iter()
            .chain(self.assistant_messages.iter().map(|item| &item.message))
            .enumerate()
        {
            if message.message_id.is_empty()
                || !message_ids.insert(&message.message_id)
                || message.turn_id != self.turn_id
                || message.content.len() > MAX_TRANSCRIPT_PROTOCOL_BODY_BYTES
                || message.sequence != u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1)
            {
                return Err(Error::config(
                    "conversation_transcript_intake",
                    "message identities or order are invalid",
                ));
            }
        }
        if !canonical_sha256_digest(&self.canonical_turn_digest)
            || self.learning_evidence.as_ref().is_some_and(|evidence| {
                evidence.canonical_turn_digest != self.canonical_turn_digest
            })
        {
            return Err(Error::config(
                "conversation_transcript_intake",
                "canonical intake digest is missing, invalid, or differs from learning evidence",
            ));
        }
        Ok(())
    }

    pub fn apply_lifecycle_transition(
        &mut self,
        transition: TranscriptLifecycleTransition,
        updated_at: u64,
    ) {
        let before = (self.lifecycle_state, self.redaction_state);
        let after = transition.states_after(before.0, before.1);
        if before == after {
            return;
        }
        (self.lifecycle_state, self.redaction_state) = after;
        if transition == TranscriptLifecycleTransition::DeleteRaw {
            self.learning_evidence = None;
            self.perception_source_uses.clear();
            self.external_content_manifest = None;
            self.tool_observations.clear();
            for message in &mut self.input_messages {
                message.redact_raw();
            }
            for assistant in &mut self.assistant_messages {
                assistant.message.redact_raw();
            }
            for host_ref in &mut self.host_refs {
                host_ref.label = None;
            }
        }
        self.updated_at = updated_at;
    }

    /// The same disclosure decision used when producing replay text and excerpts.
    pub fn visible_message_content<'a>(
        &self,
        message: &'a TranscriptMessageRecord,
        view: TranscriptReplayView,
    ) -> Option<&'a str> {
        query_and_repair::message_redaction_reason(self, message, view)
            .is_none()
            .then_some(message.content.as_str())
    }

    pub fn is_searchable_for_presentation(&self) -> bool {
        matches!(
            self.lifecycle_state,
            TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
        ) && self.redaction_state == TranscriptRedactionState::RawAvailable
    }

    pub fn permits_post_turn_learning(&self) -> bool {
        self.delivery_status == MemoryTurnDeliveryStatus::Delivered
            && matches!(
                self.lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            )
            && self.redaction_state == TranscriptRedactionState::RawAvailable
    }

    pub fn contributes_to_presentation_activity(&self) -> bool {
        self.is_searchable_for_presentation()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptCommitReport {
    pub key: ConversationKey,
    pub turn_id: String,
    pub sequence: u64,
    pub committed: bool,
    pub before_count: usize,
    pub after_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalTurnTranscriptCommitReport {
    pub session_commit: SessionTurnCommitReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_commit: Option<TranscriptCommitReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptLifecycleRequest {
    pub key: ConversationKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub transition: TranscriptLifecycleTransition,
    pub reason: String,
    pub requested_by: String,
    pub requested_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TranscriptEvidenceRef {
    /// A display locator alone cannot attest to a specific intake. Private
    /// factual sources pin the exact canonical turn when admitted by the SDK.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_turn_digest: Option<String>,
    pub memory_space_id: String,
    pub channel_id: String,
    pub conversation_id: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<SubjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<MemoryEvidenceAuthority>,
}

impl TranscriptEvidenceRef {
    pub fn from_turn(turn: &TranscriptTurnRecord) -> Self {
        Self {
            canonical_turn_digest: Some(turn.canonical_turn_digest.clone()),
            memory_space_id: turn.key.memory_space_id.clone(),
            channel_id: turn.key.channel_id.clone(),
            conversation_id: turn.key.conversation_id.clone(),
            turn_id: turn.turn_id.clone(),
            message_id: None,
            subject_id: Some(turn.subject.clone()),
            authority: None,
        }
    }

    pub fn is_available_for_fact(
        &self,
        record: &TranscriptTurnRecord,
        scope: Option<&super::PrivateFactScope>,
    ) -> bool {
        scope.is_none_or(|scope| self.canonical_turn_digest.is_some() && scope.permits_turn(record))
            && self.is_available_in(record)
    }

    pub fn is_available_in(&self, record: &TranscriptTurnRecord) -> bool {
        self.canonical_turn_digest.as_ref().is_none_or(|digest| {
            canonical_sha256_digest(digest) && digest == &record.canonical_turn_digest
        }) && self.memory_space_id == record.key.memory_space_id
            && self.channel_id == record.key.channel_id
            && self.conversation_id == record.key.conversation_id
            && self.turn_id == record.turn_id
            && self.subject_id.as_deref() == Some(record.subject.as_str())
            && record.redaction_state == TranscriptRedactionState::RawAvailable
            && matches!(
                record.lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            )
            && match self.message_id.as_deref() {
                Some(id) => record
                    .input_messages
                    .iter()
                    .chain(record.assistant_messages.iter().map(|item| &item.message))
                    .any(|message| {
                        message.message_id == id && self.authority == Some(message.authority)
                    }),
                None => self.authority.is_none(),
            }
    }

    pub fn from_message(
        key: &ConversationKey,
        record: &TranscriptTurnRecord,
        message: &TranscriptMessageRecord,
    ) -> Self {
        Self {
            canonical_turn_digest: None,
            memory_space_id: key.memory_space_id.clone(),
            channel_id: key.channel_id.clone(),
            conversation_id: key.conversation_id.clone(),
            turn_id: record.turn_id.clone(),
            message_id: Some(message.message_id.clone()),
            subject_id: Some(record.subject.clone()),
            authority: Some(message.authority),
        }
    }

    pub fn display_citation(&self) -> String {
        match self.message_id.as_deref() {
            Some(message_id) => format!(
                "transcript:{}/{}/{}#turn={}#message={}",
                self.memory_space_id,
                self.channel_id,
                self.conversation_id,
                self.turn_id,
                message_id
            ),
            None => format!(
                "transcript:{}/{}/{}#turn={}",
                self.memory_space_id, self.channel_id, self.conversation_id, self.turn_id
            ),
        }
    }

    pub fn parse_display_citation(value: &str) -> Option<Self> {
        let value = value.trim();
        let rest = value.strip_prefix("transcript:")?;
        let (path, turn_part) = rest.split_once("#turn=")?;
        let mut path_parts = path.splitn(3, '/');
        let memory_space_id = path_parts.next()?.trim();
        let channel_id = path_parts.next()?.trim();
        let conversation_id = path_parts.next()?.trim();
        let (turn_id, message_id) = turn_part
            .split_once("#message=")
            .map(|(turn_id, message_id)| (turn_id.trim(), Some(message_id.trim())))
            .unwrap_or((turn_part.trim(), None));
        if memory_space_id.is_empty()
            || channel_id.is_empty()
            || conversation_id.is_empty()
            || turn_id.is_empty()
        {
            return None;
        }
        Some(Self {
            canonical_turn_digest: None,
            memory_space_id: memory_space_id.to_string(),
            channel_id: channel_id.to_string(),
            conversation_id: conversation_id.to_string(),
            turn_id: turn_id.to_string(),
            message_id: message_id
                .filter(|message_id| !message_id.is_empty())
                .map(str::to_string),
            subject_id: None,
            authority: None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivedMemoryPlane {
    LongTerm,
    SharedFact,
    ProceduralSkill,
    TaskLearning,
    ArchiveEvidence,
    PrivateGarden,
    SoulCandidateHandoff,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedMemoryRef {
    pub plane: DerivedMemoryPlane,
    pub store_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<SubjectId>,
    pub source: TranscriptEvidenceRef,
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptLifecycleReport {
    pub key: ConversationKey,
    pub transition: TranscriptLifecycleTransition,
    pub affected_turns: usize,
    /// Canonical turn bodies still awaiting the physical rewrite of a committed
    /// raw withdrawal. Zero means no pending turn rewrite. Filesystem garbage
    /// collection and hardware secure erasure have their own evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_raw_reclamation_turns: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_turn_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_message_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_host_refs: Vec<HostOpaqueRef>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub redacted_host_refs: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_ref_redactions: Vec<TranscriptRedactionReportItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_memory_refs: Vec<DerivedMemoryRef>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub profile_budget_applied: bool,
    pub reason: String,
    pub requested_by: String,
    pub requested_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptRedactionReportItem {
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_ref_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attr_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attr_key: Option<String>,
    pub reason: TranscriptRedactionReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_authority: Option<MemoryEvidenceAuthority>,
    pub view: TranscriptReplayView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedTranscriptMessage {
    pub message_id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<TranscriptAttrEnvelope>,
    pub authority: MemoryEvidenceAuthority,
    pub actor: ActorAttribution,
    pub observed_at: u64,
    pub redacted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub perception_sources: Vec<super::PerceptionEpisodeSourceRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedTranscriptAssistantMessage {
    pub message: RedactedTranscriptMessage,
    pub settlement: AssistantMessageSettlement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedTranscriptTurn {
    pub turn_id: String,
    pub sequence: u64,
    pub subject: SubjectId,
    pub actor: ActorAttribution,
    pub delivery_status: MemoryTurnDeliveryStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<TranscriptAttrEnvelope>,
    pub input_messages: Vec<RedactedTranscriptMessage>,
    pub assistant_messages: Vec<RedactedTranscriptAssistantMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_refs: Vec<HostOpaqueRef>,
    pub lifecycle_state: TranscriptLifecycleState,
    pub redaction_state: TranscriptRedactionState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptReplayAudit {
    pub view: TranscriptReplayView,
    pub source_turns: usize,
    pub returned_turns: usize,
    pub redacted_messages: usize,
    pub redacted_host_refs: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redaction_reasons: Vec<TranscriptRedactionReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedTranscriptSlice {
    pub key: ConversationKey,
    pub view: TranscriptReplayView,
    pub turns: Vec<RedactedTranscriptTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redactions: Vec<TranscriptRedactionReportItem>,
    pub audit: TranscriptReplayAudit,
}

/// Session-only locators travel with the redacted records so archive consumers
/// do not need another raw turn lookup. Never serialize these into replay output.
#[derive(Debug)]
pub struct TranscriptSessionSlice {
    pub redacted: RedactedTranscriptSlice,
    chats_by_turn: std::collections::BTreeMap<String, String>,
}

impl TranscriptSessionSlice {
    pub fn from_records(
        key: ConversationKey,
        view: TranscriptReplayView,
        records: &[TranscriptTurnRecord],
    ) -> Self {
        Self {
            redacted: RedactedTranscriptSlice::from_records(key, view, records),
            chats_by_turn: records
                .iter()
                .map(|record| (record.turn_id.clone(), record.session_chat_id.clone()))
                .collect(),
        }
    }

    pub fn source_chat_id(&self, turn_id: &str) -> Result<&str> {
        self.chats_by_turn
            .get(turn_id)
            .map(String::as_str)
            .ok_or_else(|| {
                Error::config_code(
                    "conversation_transcript_archive_source",
                    "missing_source_chat",
                )
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptTurnPage {
    pub key: ConversationKey,
    pub turns: Vec<TranscriptTurnRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

const TRANSCRIPT_QUERY_STAGE: &str = "conversation_transcript_query";
const TRANSCRIPT_QUERY_CURSOR_PREFIX: &str = "btq1:";

/// Opaque continuation value. Runtime/Store owns claims, authentication and issuance.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TranscriptQueryCursor(String);

impl std::fmt::Debug for TranscriptQueryCursor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TranscriptQueryCursor([REDACTED])")
    }
}

pub const TRANSCRIPT_CURSOR_DISCLOSURE_POLICY_SCHEMA_V1: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptCursorOperationKind {
    Catalog,
    Timeline,
    Search,
    Replay,
    Export,
}

impl TranscriptCursorOperationKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Timeline => "timeline",
            Self::Search => "search",
            Self::Replay => "replay",
            Self::Export => "export",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptCursorDisclosurePolicyV1 {
    pub schema_version: u32,
    pub capability_context_digest: String,
}

impl TranscriptCursorDisclosurePolicyV1 {
    pub fn new(schema_version: u32, capability_context_digest: impl Into<String>) -> Result<Self> {
        let policy = Self {
            schema_version,
            capability_context_digest: capability_context_digest.into(),
        };
        policy.validate()?;
        Ok(policy)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != TRANSCRIPT_CURSOR_DISCLOSURE_POLICY_SCHEMA_V1
            || !canonical_sha256_digest(&self.capability_context_digest)
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "cursor_disclosure_policy_invalid",
            ));
        }
        Ok(())
    }
}

pub fn transcript_cursor_governance_context_digest(
    operation: TranscriptCursorOperationKind,
    view: TranscriptReplayView,
    policy: &TranscriptCursorDisclosurePolicyV1,
) -> Result<String> {
    policy.validate()?;
    let view = match view {
        TranscriptReplayView::RawOwnerOnly => "raw_owner_only",
        TranscriptReplayView::ModelContext => "model_context",
        TranscriptReplayView::HostUi => "host_ui",
        TranscriptReplayView::OperatorAudit => "operator_audit",
        TranscriptReplayView::Export => "export",
    };
    let mut hasher = Sha256::new();
    for component in [
        "beetle.transcript.cursor.governance-context.v1",
        operation.label(),
        view,
        &policy.schema_version.to_string(),
        &policy.capability_context_digest,
    ] {
        hasher.update(component.len().to_be_bytes());
        hasher.update(component.as_bytes());
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

impl Serialize for TranscriptQueryCursor {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TranscriptQueryCursor {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::try_from_encoded(value).map_err(serde::de::Error::custom)
    }
}

impl TranscriptQueryCursor {
    pub fn try_from_encoded(encoded: impl Into<String>) -> Result<Self> {
        let encoded = encoded.into();
        if encoded.len() > MAX_TRANSCRIPT_QUERY_CURSOR_BYTES
            || encoded.len() <= TRANSCRIPT_QUERY_CURSOR_PREFIX.len()
            || !encoded.starts_with(TRANSCRIPT_QUERY_CURSOR_PREFIX)
            || !encoded.is_ascii()
            || encoded
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "cursor_shape_invalid",
            ));
        }
        Ok(Self(encoded))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_encoded(self) -> String {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptUtcRange {
    pub start_inclusive: u64,
    pub end_exclusive: u64,
}

impl TranscriptUtcRange {
    pub fn new(start_inclusive: u64, end_exclusive: u64) -> Result<Self> {
        let range = Self {
            start_inclusive,
            end_exclusive,
        };
        range.validate()?;
        Ok(range)
    }

    pub fn validate(&self) -> Result<()> {
        if self.start_inclusive >= self.end_exclusive {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "utc_range_must_be_nonempty_and_half_open",
            ));
        }
        Ok(())
    }

    pub fn contains(&self, timestamp: u64) -> bool {
        timestamp >= self.start_inclusive && timestamp < self.end_exclusive
    }

    pub fn validate_sorted_non_overlapping(ranges: &[Self]) -> Result<()> {
        if ranges.len() > MAX_TRANSCRIPT_ACTIVITY_BUCKETS {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "activity_bucket_limit_exceeded",
            ));
        }
        let mut previous_end = None;
        for range in ranges {
            range.validate()?;
            if previous_end.is_some_and(|end| range.start_inclusive < end) {
                return Err(Error::config(
                    TRANSCRIPT_QUERY_STAGE,
                    "utc_ranges_must_be_sorted_and_non_overlapping",
                ));
            }
            previous_end = Some(range.end_exclusive);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptLocator {
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub turn_sequence: u64,
    pub observed_at: u64,
}

impl TranscriptLocator {
    pub fn new(
        key: ConversationKey,
        mounted_subject_id: impl Into<String>,
        turn_id: impl Into<String>,
        message_id: Option<String>,
        turn_sequence: u64,
        observed_at: u64,
    ) -> Result<Self> {
        let locator = Self {
            key,
            mounted_subject_id: mounted_subject_id.into(),
            turn_id: turn_id.into(),
            message_id,
            turn_sequence,
            observed_at,
        };
        locator.validate()?;
        Ok(locator)
    }

    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_transcript_query_component(
            &self.mounted_subject_id,
            "mounted_subject_id",
        )?;
        require_canonical_transcript_query_component(&self.turn_id, "turn_id")?;
        if let Some(message_id) = self.message_id.as_deref() {
            require_canonical_transcript_query_component(message_id, "message_id")?;
        }
        if self.turn_sequence == 0 || self.observed_at == 0 {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "locator_sequence_and_observed_at_must_be_positive",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptAnchor {
    pub locator: TranscriptLocator,
    pub head_revision: u64,
    pub head_digest: String,
}

impl TranscriptAnchor {
    pub fn new(
        locator: TranscriptLocator,
        head_revision: u64,
        head_digest: impl Into<String>,
    ) -> Result<Self> {
        let anchor = Self {
            locator,
            head_revision,
            head_digest: head_digest.into(),
        };
        anchor.validate()?;
        Ok(anchor)
    }

    pub fn validate(&self) -> Result<()> {
        self.locator.validate()?;
        if self.head_revision == 0 || !canonical_digest(&self.head_digest) {
            return Err(Error::config(
                TRANSCRIPT_QUERY_STAGE,
                "anchor_head_identity_invalid",
            ));
        }
        Ok(())
    }
}

mod admission;
mod catalog;
mod commitment;
pub(super) mod compaction;
mod item_validation;
mod model;
mod operations;
mod projection;
mod reasoning_and_digest;
mod turn_header;
pub use self::admission::{
    admit_text_body, admit_tool_payload, admit_turn_items_batch,
    build_interrupted_orphan_tool_results, build_interrupted_orphan_tool_results_with_items,
    compute_canonical_turn_digest_v3, head_tail_utf8_truncate, settle_turn_header,
    strip_assistant_reasoning_tags, utf8_preview_prefix, AdmittedBatchResult, AdmittedItemBundle,
    PreparedBlobWrite,
};
pub use self::commitment::{CanonicalTurnCommitmentV1, CanonicalTurnMessageCommitmentV1};
pub use self::model::{
    synthesize_transcript_item_id, transcript_blob_storage_key, AssistantItemBody,
    ConversationLifecycleState, ConversationMeta, PayloadRef, StaleOpenTurnPolicy,
    SystemEventItemBody, TextBodyRef, ToolCallItemBody, ToolResultItemBody, ToolResultOutcome,
    TranscriptAttachmentKind, TranscriptAttachmentRef, TranscriptAttachmentStorage,
    TranscriptBlobSlot, TranscriptItemCursor, TranscriptItemPage, TranscriptItemPayload,
    TranscriptItemRecord, TranscriptItemRef, TranscriptPerceptionItemUse, TranscriptTurnHeader,
    TranscriptTurnView, TurnExecutionObservation, TurnPhase, TurnTerminalStatus, UserItemBody,
    WorkMilestoneItemBody, WorkMilestonePhase, MAX_CONVERSATION_TITLE_BYTES,
    MAX_TEXT_PREVIEW_BYTES,
};
pub use self::operations::{
    AppendTurnItemsIntent, BeginTurnIntent, CreateConversationIntent, FinishTurnIntent,
    ReadTranscriptBlobQuery, TranscriptBlobContent, TranscriptItemInput,
    TranscriptLifecycleGranularity, TurnExecutionObservationQuery, TurnExecutionObservationView,
    UpdateConversationMetaIntent,
};
pub use self::projection::{
    build_settled_summary_from_items, canonical_turn_to_v33_records,
    map_header_perception_uses_to_canonical, project_settled_turn_record,
};
pub use self::turn_header::{
    TranscriptTurnMessageRefV1, TranscriptTurnSettledSummaryV1, EMPTY_TEXT_SHA256_HEX,
    RAW_DELETED_ASSISTANT_PLACEHOLDER,
};
pub use catalog::{
    ConversationCatalogHead, TranscriptCatalogDisclosure, TranscriptLifecycleAggregate,
    TranscriptLifecycleStats,
};

#[cfg(test)]
mod perception_replay_tests {
    use super::*;

    #[test]
    fn assistant_suffix_carries_only_sources_which_already_affected_it() {
        let source = super::super::PerceptionEpisodeSourceRef {
            memory_space_id: "space".into(),
            subject_id: "soul".into(),
            relationship_id: None,
            source: super::super::PerceptionSourceKey {
                subject_incarnation: 1,
                host_id: "host".into(),
                device_id: Some("device".into()),
                source_id: "eye".into(),
                source_generation: 1,
            },
            revoke_epoch: 0,
            episode_id: "episode".into(),
            content_digest: format!("sha256:{}", "a".repeat(64)),
        };
        let uses = vec![TranscriptPerceptionSourceUseV1 {
            source: source.clone(),
            first_affected_assistant_sequence: 3,
            delivery: PerceptionReplyEvidenceV1::HostAttested {
                receipt_digest: format!("sha256:{}", "b".repeat(64)),
            },
        }];
        assert!(perception_sources_for_assistant_sequence(&uses, 2).is_empty());
        assert_eq!(
            perception_sources_for_assistant_sequence(&uses, 3),
            vec![source]
        );
    }
}

mod header_adapters;
mod query_and_repair;
#[allow(unused_imports)]
use self::query_and_repair::canonical_digest;
#[allow(unused_imports)]
use self::query_and_repair::canonical_sha256_digest;
#[allow(unused_imports)]
use self::query_and_repair::collect_redaction_reasons;
#[allow(unused_imports)]
use self::query_and_repair::decode_hex;
#[allow(unused_imports)]
use self::query_and_repair::encode_hex;
#[allow(unused_imports)]
use self::query_and_repair::encode_key_component;
#[allow(unused_imports)]
use self::query_and_repair::encode_labeled_key_component;
#[allow(unused_imports)]
use self::query_and_repair::filter_attrs_for_target;
#[allow(unused_imports)]
pub use self::query_and_repair::filter_host_refs_for_transcript_view;
#[allow(unused_imports)]
use self::query_and_repair::filter_host_refs_for_view;
#[allow(unused_imports)]
use self::query_and_repair::host_ref_label_visible_in_view;
#[allow(unused_imports)]
use self::query_and_repair::host_ref_visible_in_view;
#[allow(unused_imports)]
use self::query_and_repair::is_false;
#[allow(unused_imports)]
use self::query_and_repair::is_zero_usize;
#[allow(unused_imports)]
use self::query_and_repair::message_redaction_reason;
#[allow(unused_imports)]
use self::query_and_repair::normalize_transcript_text_with_char_map;
#[allow(unused_imports)]
use self::query_and_repair::perception_sources_for_assistant_sequence;
#[allow(unused_imports)]
use self::query_and_repair::record_has_message;
#[allow(unused_imports)]
use self::query_and_repair::redact_message_for_view;
#[allow(unused_imports)]
use self::query_and_repair::require_canonical_governance_context_digest;
#[allow(unused_imports)]
use self::query_and_repair::require_canonical_transcript_query_component;
#[allow(unused_imports)]
use self::query_and_repair::sanitize_host_ref_for_view;
#[allow(unused_imports)]
use self::query_and_repair::transcript_attr_for_lifecycle;
#[allow(unused_imports)]
use self::query_and_repair::transcript_attr_redaction_reason;
#[allow(unused_imports)]
use self::query_and_repair::transcript_attr_validation_issue_kind;
#[allow(unused_imports)]
use self::query_and_repair::transcript_attr_visible_in_view;
#[allow(unused_imports)]
use self::query_and_repair::transcript_cursor_scope_digest;
#[allow(unused_imports)]
use self::query_and_repair::transcript_turn_cursor;
#[allow(unused_imports)]
use self::query_and_repair::validate_key_matches_delta;
#[allow(unused_imports)]
use self::query_and_repair::validate_transcript_attr_key;
#[allow(unused_imports)]
use self::query_and_repair::validate_transcript_attr_value_kind;
#[allow(unused_imports)]
use self::query_and_repair::validate_transcript_query_limit;
#[allow(unused_imports)]
pub use self::query_and_repair::CanonicalTurnAppendIntent;
#[allow(unused_imports)]
pub use self::query_and_repair::ConversationCatalogCandidatePage;
#[allow(unused_imports)]
pub use self::query_and_repair::ConversationCatalogEntry;
#[allow(unused_imports)]
pub use self::query_and_repair::ConversationCatalogPage;
pub use self::query_and_repair::ConversationCatalogPreview;
#[allow(unused_imports)]
pub use self::query_and_repair::ConversationTranscriptStore;
#[allow(unused_imports)]
pub use self::query_and_repair::NormalizedTranscriptSearchQueryV1;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptActivityBucket;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptActivityCandidate;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptActivityCandidateBucket;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptActivityCandidateReport;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptActivityQuery;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptActivityReport;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptAppendIntent;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptCatalogLifecycle;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptCatalogQuery;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptRepairInspection;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptRepairIssue;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptRepairIssueKind;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptRepairReport;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchCandidate;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchCandidatePage;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchExcerpt;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchHit;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchLifecycle;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchNormalizerV1;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchPage;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchQuery;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchScope;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptSearchSort;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptTextHighlight;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptTimelineAnchor;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptTimelineCandidatePage;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptTimelinePage;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptTimelineQuery;
#[allow(unused_imports)]
pub use self::query_and_repair::TranscriptTurnCursor;
