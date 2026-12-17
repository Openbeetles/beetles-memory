use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bus::IngressKind;
use crate::error::Result;

use super::transcript::TranscriptTurnRecordAttachments;
use super::{
    default_session_speaker_for_role, ActorAttribution, CanonicalTurnAppendIntent,
    CanonicalTurnTranscriptCommitReport, ConversationKey, ConversationTranscriptStore,
    HostOpaqueRef, PostTurnLearningEvidenceV3, SubjectId, TranscriptAppendIntent,
    TranscriptCommitReport, TranscriptConversationAlias, TranscriptTurnRecord, MAX_SESSION_ENTRIES,
};

const CANONICAL_TURN_LEARNING_DIGEST_DOMAIN: &str = "canonical_turn_learning_digest_v2";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTurnDeliveryStatus {
    Delivered,
    UserOnly,
    UpstreamFailed,
    Cancelled,
    IncompleteStream,
    RejectedByPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTurnProtocol {
    OpenAiChat,
    OpenAiResponses,
    OllamaChat,
    OllamaGenerate,
    Native,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryEvidenceAuthority {
    UserAsserted,
    ModelInferred,
    AssistantUtterance,
    AssistantSelfClaim,
    RuntimeObservation,
    WorldObservation,
    ProgramMemoryCanonical,
    ArchiveEvidence,
    SubjectProjection,
    SoulGovernance,
    PrivateGardenInternal,
    OperatorDiagnostic,
    ExternalContent,
    LegacyTranscript,
}

impl MemoryEvidenceAuthority {
    pub fn for_role(role: &str) -> Self {
        if role.eq_ignore_ascii_case("user") {
            Self::UserAsserted
        } else if role.eq_ignore_ascii_case("assistant") {
            Self::AssistantUtterance
        } else {
            Self::LegacyTranscript
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::UserAsserted => "user_asserted",
            Self::ModelInferred => "model_inferred",
            Self::AssistantUtterance => "assistant_utterance",
            Self::AssistantSelfClaim => "assistant_self_claim",
            Self::RuntimeObservation => "runtime_observation",
            Self::WorldObservation => "world_observation",
            Self::ProgramMemoryCanonical => "program_memory_canonical",
            Self::ArchiveEvidence => "archive_evidence",
            Self::SubjectProjection => "subject_projection",
            Self::SoulGovernance => "soul_governance",
            Self::PrivateGardenInternal => "private_garden_internal",
            Self::OperatorDiagnostic => "operator_diagnostic",
            Self::ExternalContent => "external_content",
            Self::LegacyTranscript => "legacy_transcript",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptInputMessage {
    pub role: String,
    pub content: String,
    pub authority: MemoryEvidenceAuthority,
    pub observed_at: u64,
    pub speaker_id: String,
    pub speaker_kind: String,
}

impl TranscriptInputMessage {
    pub fn new(
        role: impl Into<String>,
        content: impl Into<String>,
        authority: MemoryEvidenceAuthority,
    ) -> Self {
        let role = role.into();
        let (speaker_id, speaker_kind) = default_session_speaker_for_role(&role);
        Self {
            role,
            content: content.into(),
            authority,
            observed_at: 0,
            speaker_id,
            speaker_kind,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::new("user", content, MemoryEvidenceAuthority::UserAsserted)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(
            "assistant",
            content,
            MemoryEvidenceAuthority::AssistantUtterance,
        )
    }

    fn is_role(&self, role: &str) -> bool {
        self.role.eq_ignore_ascii_case(role)
    }

    pub fn with_observed_at(mut self, observed_at: u64) -> Self {
        self.observed_at = observed_at;
        self
    }

    pub fn with_speaker(
        mut self,
        speaker_id: impl Into<String>,
        speaker_kind: impl Into<String>,
    ) -> Self {
        self.speaker_id = speaker_id.into();
        self.speaker_kind = speaker_kind.into();
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantMessageSettlement {
    /// The host settled a complete assistant message before this turn ended.
    Complete,
    /// The host settled the prefix already delivered before interruption.
    /// Transient stream fragments without settlement are not transcript input.
    InterruptedDeliveredPrefix,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptAssistantMessage {
    pub message: TranscriptInputMessage,
    pub settlement: AssistantMessageSettlement,
}

impl TranscriptAssistantMessage {
    pub fn complete(message: TranscriptInputMessage) -> Self {
        Self {
            message,
            settlement: AssistantMessageSettlement::Complete,
        }
    }

    pub fn interrupted_delivered_prefix(message: TranscriptInputMessage) -> Self {
        Self {
            message,
            settlement: AssistantMessageSettlement::InterruptedDeliveredPrefix,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryTurnSource {
    pub ingress: IngressKind,
    pub channel: String,
    pub provider: Option<String>,
    pub protocol: MemoryTurnProtocol,
    pub endpoint: Option<String>,
    pub model_alias: Option<String>,
    pub model_resolved: Option<String>,
    pub request_id: Option<String>,
    pub client_conversation_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationScope {
    pub channel: String,
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolObservationDigest {
    pub observation_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub summary: String,
    #[serde(default)]
    pub external_content: bool,
}

/// Canonical execution references are unique within a turn. Both intake and
/// persisted-image admission use this check, before interpreting any feedback.
pub fn validate_tool_observation_identities(observations: &[ToolObservationDigest]) -> Result<()> {
    let mut observation_ids = std::collections::BTreeSet::new();
    let mut call_ids = std::collections::BTreeSet::new();
    let canonical_id = |value: &str| {
        !value.is_empty()
            && value.len() <= 256
            && value.trim() == value
            && !value.chars().any(char::is_control)
    };
    if observations.len() > super::MAX_PROCEDURAL_EVIDENCE_ITEMS
        || observations.iter().any(|observation| {
            !canonical_id(&observation.observation_id)
                || !canonical_id(&observation.call_id)
                || !canonical_id(&observation.tool_name)
                || !observation_ids.insert(&observation.observation_id)
                || !call_ids.insert(&observation.call_id)
        })
    {
        return Err(crate::error::Error::config(
            "canonical_tool_observations",
            "tool observation identities must be canonical, bounded and unique",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalTurnDelta {
    pub turn_id: String,
    pub conversation: ConversationScope,
    pub subject: SubjectId,
    pub delivery_status: MemoryTurnDeliveryStatus,
    pub source: MemoryTurnSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<ActorAttribution>,
    /// Inputs belonging to this turn only, never a full conversation history.
    /// Normalize protocol history with `protocol_window_user_delta` before intake.
    #[serde(default)]
    pub input_messages: Vec<TranscriptInputMessage>,
    pub assistant_messages: Vec<TranscriptAssistantMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_observations: Vec<ToolObservationDigest>,
    #[serde(default)]
    pub external_content_used: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_ids: Vec<String>,
}

impl CanonicalTurnDelta {
    /// Returns the exact Session message ID planned for one original user
    /// input. This uses the same filtering and ordering as turn commit, so a
    /// user-shared attachment can bind its real message before visual intake.
    pub fn planned_input_message_id(
        &self,
        key: &ConversationKey,
        input_index: usize,
    ) -> Result<String> {
        if ConversationKey::from_delta(&key.memory_space_id, self)? != *key {
            return Err(crate::error::Error::config(
                "canonical_turn_message_id",
                "conversation key differs from canonical turn",
            ));
        }
        let input = self.input_messages.get(input_index).ok_or_else(|| {
            crate::error::Error::config(
                "canonical_turn_message_id",
                "input message index is outside the canonical turn",
            )
        })?;
        if !input.is_role("user") || input.content.trim().is_empty() {
            return Err(crate::error::Error::config(
                "canonical_turn_message_id",
                "input is not a committed user message",
            ));
        }
        let prepared = prepare_canonical_turn_delta(0, self);
        if prepared.messages.is_empty() {
            return Err(crate::error::Error::config(
                "canonical_turn_message_id",
                "canonical turn does not commit this input",
            ));
        }
        let prepared_index = self.input_messages[..input_index]
            .iter()
            .filter(|message| message.is_role("user") && !message.content.trim().is_empty())
            .count();
        Ok(canonical_turn_message_id(key, self, prepared_index))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreparedCanonicalTurnCommit {
    before_count: usize,
    messages: Vec<TranscriptInputMessage>,
    skipped_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTurnCommitReport {
    pub attempted: bool,
    pub committed: bool,
    pub chat_id: String,
    pub before_count: usize,
    pub after_count: usize,
    pub committed_messages: Vec<CommittedSessionMessage>,
    pub skipped_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommittedSessionMessage {
    pub message_id: String,
    pub role: String,
    pub authority: MemoryEvidenceAuthority,
    pub content_chars: usize,
    pub content_bytes: usize,
    pub observed_at: u64,
    pub created_at: u64,
    pub speaker_id: String,
    pub speaker_kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalTurnTranscriptCommitOptions {
    pub host_refs: Vec<HostOpaqueRef>,
    pub learning_evidence: Option<PostTurnLearningEvidenceV3>,
    pub conversation_alias: Option<TranscriptConversationAlias>,
    pub perception_retention: Option<super::PerceptionRetentionCeiling>,
    pub perception_source_uses: Vec<super::TranscriptPerceptionSourceUseV1>,
    pub external_content_manifest: Option<super::TranscriptExternalContentManifestV1>,
    pub mounted_relationship_id: Option<String>,
    pub source_scope: Option<Box<super::authorization::SubjectLearningScope>>,
    pub now_secs: u64,
}

pub fn canonical_turn_learning_digest(delta: &CanonicalTurnDelta) -> Result<String> {
    validate_tool_observation_identities(&delta.tool_observations)?;
    validate_assistant_messages(delta)?;
    let encoded = crate::compact_runtime::json::to_vec(delta).map_err(|error| {
        crate::error::Error::config("canonical_turn_learning_digest", error.to_string())
    })?;
    let mut hasher = Sha256::new();
    hasher.update((CANONICAL_TURN_LEARNING_DIGEST_DOMAIN.len() as u64).to_be_bytes());
    hasher.update(CANONICAL_TURN_LEARNING_DIGEST_DOMAIN.as_bytes());
    hasher.update((encoded.len() as u64).to_be_bytes());
    hasher.update(encoded);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

pub(crate) fn validate_assistant_messages(delta: &CanonicalTurnDelta) -> Result<()> {
    let messages = &delta.assistant_messages;
    let settlements = messages
        .iter()
        .map(|item| item.settlement)
        .collect::<Vec<_>>();
    if !assistant_settlements_valid_with_tools(
        delta.delivery_status,
        &settlements,
        !delta.tool_observations.is_empty(),
    ) || delta
        .actor
        .as_ref()
        .and_then(|actor| actor.subject_id.as_deref())
        .is_some_and(|subject| subject != delta.subject)
        || messages.iter().any(|item| {
            !item.message.is_role("assistant")
                || item.message.content.trim().is_empty()
                || item.message.content.len() > super::MAX_TRANSCRIPT_PROTOCOL_BODY_BYTES
                || !assistant_attribution_valid(
                    item.message.authority,
                    &item.message.speaker_kind,
                    &item.message.speaker_id,
                )
        })
    {
        return Err(crate::error::Error::config(
            "canonical_turn_assistant_messages",
            "assistant messages must be bounded, ordered, settled, and match turn delivery status",
        ));
    }
    Ok(())
}

pub(crate) fn assistant_attribution_valid(
    authority: MemoryEvidenceAuthority,
    speaker_kind: &str,
    speaker_id: &str,
) -> bool {
    matches!(
        authority,
        MemoryEvidenceAuthority::AssistantUtterance | MemoryEvidenceAuthority::AssistantSelfClaim
    ) && speaker_kind == "llm_agent"
        && !speaker_id.is_empty()
        && speaker_id.len() <= 256
        && speaker_id.trim() == speaker_id
        && !speaker_id.chars().any(char::is_control)
}

pub(crate) fn assistant_settlements_valid(
    status: MemoryTurnDeliveryStatus,
    settlements: &[AssistantMessageSettlement],
) -> bool {
    assistant_settlements_valid_with_tools(status, settlements, false)
}

pub(crate) fn assistant_settlements_valid_with_tools(
    status: MemoryTurnDeliveryStatus,
    settlements: &[AssistantMessageSettlement],
    has_tool_observations: bool,
) -> bool {
    match status {
        MemoryTurnDeliveryStatus::Delivered => {
            (!settlements.is_empty() || has_tool_observations)
                && settlements
                    .iter()
                    .all(|item| *item == AssistantMessageSettlement::Complete)
        }
        MemoryTurnDeliveryStatus::Cancelled
        | MemoryTurnDeliveryStatus::UpstreamFailed
        | MemoryTurnDeliveryStatus::IncompleteStream => settlements
            .iter()
            .enumerate()
            .filter(|(_, item)| **item == AssistantMessageSettlement::InterruptedDeliveredPrefix)
            .all(|(index, _)| index + 1 == settlements.len()),
        MemoryTurnDeliveryStatus::UserOnly | MemoryTurnDeliveryStatus::RejectedByPolicy => {
            settlements.is_empty()
        }
    }
}

pub fn commit_canonical_turn_delta_with_transcript(
    transcript_store: &dyn ConversationTranscriptStore,
    memory_space_id: &str,
    delta: &CanonicalTurnDelta,
    options: CanonicalTurnTranscriptCommitOptions,
) -> Result<CanonicalTurnTranscriptCommitReport> {
    plan_canonical_turn_delta_with_transcript(transcript_store, memory_space_id, delta, options)?
        .commit_with(|intent| transcript_store.append_canonical_turn_intent(intent))
}

/// One canonical Transcript plan. The append seam carries local
/// backend authority without putting that authority into serialized evidence.
pub struct CanonicalTurnTranscriptCommitPlan<'store> {
    store: &'store dyn ConversationTranscriptStore,
    append: Option<CanonicalTurnAppendIntent>,
    report: CanonicalTurnTranscriptCommitReport,
}

impl CanonicalTurnTranscriptCommitPlan<'_> {
    pub fn commit_with(
        self,
        append: impl FnOnce(&CanonicalTurnAppendIntent) -> Result<TranscriptCommitReport>,
    ) -> Result<CanonicalTurnTranscriptCommitReport> {
        let mut report = self.report;
        if let Some(intent) = self.append {
            let transcript_commit = append(&intent)?;
            if !transcript_commit.committed {
                let (_, messages) = self.store.canonical_conversation_counts(
                    &intent.transcript.record.key,
                    &intent.transcript.record.subject,
                )?;
                let window = messages.min(MAX_SESSION_ENTRIES);
                report.session_commit.committed = false;
                report.session_commit.before_count = window;
                report.session_commit.after_count = window;
                report.session_commit.committed_messages.clear();
                report.session_commit.skipped_reason = transcript_commit.skipped_reason.clone();
            }
            report.transcript_commit = Some(transcript_commit);
        }
        Ok(report)
    }
}

pub fn plan_canonical_turn_delta_with_transcript<'store>(
    transcript_store: &'store dyn ConversationTranscriptStore,
    memory_space_id: &str,
    delta: &CanonicalTurnDelta,
    options: CanonicalTurnTranscriptCommitOptions,
) -> Result<CanonicalTurnTranscriptCommitPlan<'store>> {
    validate_assistant_messages(delta)?;
    let CanonicalTurnTranscriptCommitOptions {
        host_refs,
        learning_evidence,
        conversation_alias,
        perception_retention,
        perception_source_uses,
        external_content_manifest,
        mounted_relationship_id,
        source_scope,
        now_secs,
    } = options;
    let (source_scope, learning_ceiling) = match source_scope {
        Some(admitted) => (Some(Box::new(admitted.source)), admitted.controls),
        None => (None, super::authorization::LearningControls::DISABLED),
    };
    if perception_retention.is_none() && !perception_source_uses.is_empty() {
        return Err(crate::error::Error::config(
            "turn_transcript_commit",
            "perception source uses require an explicit retention ceiling",
        ));
    }
    let key = ConversationKey::from_delta(memory_space_id, delta)?;
    if let Some(evidence) = learning_evidence.as_ref() {
        let conversation_id = delta
            .conversation
            .conversation_id
            .as_deref()
            .unwrap_or(delta.conversation.chat_id.as_str());
        if !evidence.validate_contract()
            || evidence.memory_space_id != memory_space_id
            || evidence.mounted_subject_id != delta.subject
            || evidence.conversation_id != conversation_id
            || evidence.turn_id != delta.turn_id
            || evidence.canonical_turn_digest != canonical_turn_learning_digest(delta)?
        {
            return Err(crate::error::Error::config(
                "post_turn_learning_evidence",
                "learning evidence must bind the exact canonical turn owner and digest",
            ));
        }
    }
    if let Some(alias) = conversation_alias.as_ref() {
        alias.validate_for_transcript_owner(&key, &delta.subject)?;
        if alias.chat_id != delta.conversation.chat_id {
            return Err(crate::error::Error::config(
                "turn_transcript_commit",
                "conversation_alias_chat_id_must_match_turn_delta",
            ));
        }
    }
    let existing = transcript_store.get_turn(&key, &delta.subject, &delta.turn_id)?;
    let (observed_turn_count, message_count) =
        transcript_store.canonical_conversation_counts(&key, &delta.subject)?;
    let before_count = message_count.min(MAX_SESSION_ENTRIES);
    if let Some(existing) = existing {
        existing.validate_canonical_intake()?;
        if existing.canonical_turn_digest != canonical_turn_learning_digest(delta)?
            || existing.mounted_relationship_id != mounted_relationship_id
            || existing.source_scope != source_scope
            || existing.host_refs != host_refs
            || existing.learning_evidence != learning_evidence
            || existing.perception_source_uses != perception_source_uses
            || existing.external_content_manifest != external_content_manifest
            || perception_retention.is_some_and(|ceiling| !ceiling.permits_durable_semantic())
        {
            return Err(crate::error::Error::conflict(
                "canonical_turn_intake_conflict",
                "same turn cannot be committed with different canonical input, host references, or learning evidence",
            ));
        }
        let session_commit = SessionTurnCommitReport {
            attempted: true,
            committed: false,
            chat_id: delta.conversation.chat_id.clone(),
            before_count,
            after_count: before_count,
            committed_messages: Vec::new(),
            skipped_reason: Some("conversation_transcript_turn_already_committed".to_string()),
        };
        return Ok(CanonicalTurnTranscriptCommitPlan {
            store: transcript_store,
            append: None,
            report: CanonicalTurnTranscriptCommitReport {
                session_commit,
                transcript_commit: Some(TranscriptCommitReport {
                    key,
                    turn_id: delta.turn_id.clone(),
                    sequence: existing.sequence,
                    committed: false,
                    before_count: observed_turn_count,
                    after_count: observed_turn_count,
                    skipped_reason: Some(
                        "conversation_transcript_turn_already_committed".to_string(),
                    ),
                }),
            },
        });
    }
    if perception_retention.is_some_and(|ceiling| !ceiling.permits_durable_semantic()) {
        return Ok(CanonicalTurnTranscriptCommitPlan {
            store: transcript_store,
            append: None,
            report: CanonicalTurnTranscriptCommitReport {
                session_commit: SessionTurnCommitReport {
                    attempted: true,
                    committed: false,
                    chat_id: delta.conversation.chat_id.clone(),
                    before_count,
                    after_count: before_count,
                    committed_messages: Vec::new(),
                    skipped_reason: Some("perception_retention_is_ephemeral".to_string()),
                },
                transcript_commit: None,
            },
        });
    }
    if perception_retention.is_some()
        && !delta.assistant_messages.is_empty()
        && perception_source_uses.is_empty()
    {
        return Err(crate::error::Error::config(
            "turn_transcript_commit",
            "durable visual reply requires a governed perception source use",
        ));
    }
    let prepared = prepare_canonical_turn_delta(before_count, delta);
    let session_commit = plan_prepared_session_messages(&key, delta, &prepared, now_secs);
    if !session_commit.committed {
        return Ok(CanonicalTurnTranscriptCommitPlan {
            store: transcript_store,
            append: None,
            report: CanonicalTurnTranscriptCommitReport {
                session_commit,
                transcript_commit: None,
            },
        });
    }
    if prepared.messages.len() != session_commit.committed_messages.len() {
        return Err(crate::error::Error::config(
            "turn_transcript_commit",
            "session commit and transcript commit message count diverged",
        ));
    }
    let mut record = TranscriptTurnRecord::from_committed_messages(
        &key,
        0,
        delta,
        &prepared.messages,
        &session_commit.committed_messages,
        TranscriptTurnRecordAttachments {
            host_refs,
            learning_evidence,
        },
        now_secs,
    )?
    .with_mounted_relationship_id(mounted_relationship_id)?
    .with_perception_source_uses(perception_source_uses)?
    .with_external_content_manifest(external_content_manifest)?;
    record.source_scope = source_scope;
    record.learning_ceiling = learning_ceiling;
    let intent = TranscriptAppendIntent {
        record,
        conversation_alias,
    };
    intent.validate()?;
    let atomic = CanonicalTurnAppendIntent {
        observed_turn_count,
        transcript: intent,
    };
    atomic.validate()?;
    Ok(CanonicalTurnTranscriptCommitPlan {
        store: transcript_store,
        append: Some(atomic),
        report: CanonicalTurnTranscriptCommitReport {
            session_commit,
            transcript_commit: None,
        },
    })
}

pub fn prepare_canonical_turn_session_commit(
    before_count: usize,
    key: &ConversationKey,
    delta: &CanonicalTurnDelta,
    now_secs: u64,
) -> (Vec<TranscriptInputMessage>, SessionTurnCommitReport) {
    let prepared = prepare_canonical_turn_delta(before_count, delta);
    let session_commit = plan_prepared_session_messages(key, delta, &prepared, now_secs);
    (prepared.messages, session_commit)
}

fn prepare_canonical_turn_delta(
    before_count: usize,
    delta: &CanonicalTurnDelta,
) -> PreparedCanonicalTurnCommit {
    let user_delta = delta
        .input_messages
        .iter()
        .filter(|message| message.is_role("user") && !message.content.trim().is_empty())
        .cloned();
    let assistant_messages = delta
        .assistant_messages
        .iter()
        .map(|item| item.message.clone());
    let mut messages = Vec::new();
    match delta.delivery_status {
        MemoryTurnDeliveryStatus::Delivered => {
            messages.extend(user_delta);
            messages.extend(assistant_messages);
        }
        MemoryTurnDeliveryStatus::UserOnly
        | MemoryTurnDeliveryStatus::UpstreamFailed
        | MemoryTurnDeliveryStatus::Cancelled => {
            messages.extend(user_delta);
            messages.extend(assistant_messages);
        }
        MemoryTurnDeliveryStatus::IncompleteStream => {
            if !delta.assistant_messages.is_empty() {
                messages.extend(user_delta);
                messages.extend(assistant_messages);
            }
        }
        MemoryTurnDeliveryStatus::RejectedByPolicy => {}
    }
    let skipped_reason = if messages.is_empty() {
        Some(skipped_reason(delta.delivery_status).to_string())
    } else {
        None
    };
    PreparedCanonicalTurnCommit {
        before_count,
        messages,
        skipped_reason,
    }
}

fn plan_prepared_session_messages(
    key: &ConversationKey,
    delta: &CanonicalTurnDelta,
    prepared: &PreparedCanonicalTurnCommit,
    now: u64,
) -> SessionTurnCommitReport {
    let chat_id = delta.conversation.chat_id.as_str();
    if prepared.messages.is_empty() {
        return SessionTurnCommitReport {
            attempted: true,
            committed: false,
            chat_id: chat_id.to_string(),
            before_count: prepared.before_count,
            after_count: prepared.before_count,
            committed_messages: Vec::new(),
            skipped_reason: prepared.skipped_reason.clone(),
        };
    }

    let committed_messages = prepared
        .messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let observed_at = if message.observed_at == 0 {
                now
            } else {
                message.observed_at
            };
            CommittedSessionMessage {
                message_id: canonical_turn_message_id(key, delta, index),
                role: message.role.clone(),
                authority: message.authority,
                content_chars: message.content.chars().count(),
                content_bytes: message.content.len(),
                observed_at,
                created_at: now.max(observed_at),
                speaker_id: message.speaker_id.clone(),
                speaker_kind: message.speaker_kind.clone(),
            }
        })
        .collect::<Vec<_>>();
    let after_count = prepared
        .before_count
        .saturating_add(committed_messages.len())
        .min(MAX_SESSION_ENTRIES);
    SessionTurnCommitReport {
        attempted: true,
        committed: true,
        chat_id: chat_id.to_string(),
        before_count: prepared.before_count,
        after_count,
        committed_messages,
        skipped_reason: None,
    }
}

fn canonical_turn_message_id(
    key: &ConversationKey,
    delta: &CanonicalTurnDelta,
    index: usize,
) -> String {
    let mut hasher = Sha256::new();
    for field in [
        "bm.canonical-turn.message.v1",
        key.memory_space_id.as_str(),
        key.channel_id.as_str(),
        key.conversation_id.as_str(),
        delta.subject.as_str(),
        delta.turn_id.as_str(),
    ] {
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.update((index as u64).to_be_bytes());
    format!("msg_{:x}", hasher.finalize())
}

/// Resolve the unanswered user-message group of a protocol history window.
///
/// Assistant entries (including empty tool-call entries) delimit answered history.
/// With no assistant boundary, every user entry belongs to the current group.
/// This is stateless normalization, not retry detection; canonical turn identity
/// and the immutable Transcript exclusively own idempotency.
pub fn protocol_window_user_delta(
    input_messages: &[TranscriptInputMessage],
) -> Vec<TranscriptInputMessage> {
    let start = input_messages
        .iter()
        .rposition(|message| message.is_role("assistant"))
        .map_or(0, |index| index + 1);
    input_messages[start..]
        .iter()
        .filter(|message| message.is_role("user") && !message.content.trim().is_empty())
        .cloned()
        .collect()
}

fn skipped_reason(status: MemoryTurnDeliveryStatus) -> &'static str {
    match status {
        MemoryTurnDeliveryStatus::Delivered => "empty_delivered_turn",
        MemoryTurnDeliveryStatus::UserOnly => "empty_user_turn",
        MemoryTurnDeliveryStatus::UpstreamFailed => "empty_failed_turn",
        MemoryTurnDeliveryStatus::Cancelled => "empty_cancelled_turn",
        MemoryTurnDeliveryStatus::IncompleteStream => "incomplete_stream",
        MemoryTurnDeliveryStatus::RejectedByPolicy => "rejected_by_policy",
    }
}
