//! Durable conversation summaries cover a checked prefix of canonical turns.
use super::model::{TranscriptItemPayload, TranscriptItemRecord, TranscriptTurnHeader, TurnPhase};
use super::{
    ConversationKey, TranscriptLifecycleState, TranscriptRedactionState, TranscriptReplayView,
    TranscriptTurnRecord,
};
use crate::constants::SESSION_SUMMARY_MAX_LEN;
use crate::memory::MemoryEvidenceAuthority;
use crate::memory::{MemoryMutationOperationIdentity, MemoryMutationOperationKind};
use crate::util::{scrub_credentials, truncate_content_to_max};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const STAGE: &str = "conversation_compaction";
const BATCH_BYTES: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryConversationCompactionRequest {
    pub key: ConversationKey,
    pub through_sequence: u64,
    pub operation: MemoryMutationOperationIdentity,
    pub request_governance: bool,
}

impl MemoryConversationCompactionRequest {
    pub fn validate_for(&self, space: &str, subject: &str, actor: &str) -> Result<()> {
        self.key.validate()?;
        self.operation.validate_contract()?;
        if self.through_sequence == 0
            || self.key.memory_space_id != space
            || self.operation.memory_space_id() != space
            || self.operation.mounted_subject_id() != subject
            || self.operation.actor_subject_id() != actor
            || self.operation.operation_kind()
                != MemoryMutationOperationKind::ConversationCompaction
        {
            return Err(Error::config_code(STAGE, "invalid_operation_scope"));
        }
        Ok(())
    }

    pub fn intent_digest(&self) -> Result<String> {
        let intent = crate::compact_runtime::json::to_vec(self)
            .map_err(|error| Error::config(STAGE, error.to_string()))?;
        Ok(format!("sha256:{:x}", Sha256::digest(intent)))
    }
}

/// A receipt contains no source text. Source and read permissions are checked on replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryConversationCompactionReport {
    pub through_sequence: u64,
    pub replayed: bool,
    pub governance_requested: bool,
    pub receipt: crate::memory::MemoryMutationReceipt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptCompactionCheckpoint {
    pub key: ConversationKey,
    pub mounted_subject_id: String,
    pub relationship_id: Option<String>,
    pub through_sequence: u64,
    #[serde(default)]
    pub through_item_seq: u64,
    pub source_revision: u64,
    pub source_digest: String,
    pub summary: String,
    pub summary_digest: String,
    pub created_at: u64,
    pub used_model: bool,
}

impl TranscriptCompactionCheckpoint {
    pub fn validate(&self) -> Result<()> {
        self.key.validate()?;
        if self.mounted_subject_id.trim().is_empty()
            || self.through_sequence == 0
            || self.source_digest.len() != 64
            || !self.source_digest.bytes().all(|b| b.is_ascii_hexdigit())
            || self.summary.chars().count() > SESSION_SUMMARY_MAX_LEN
            || self.summary_digest != format!("{:x}", Sha256::digest(self.summary.as_bytes()))
        {
            return Err(Error::config_code(STAGE, "invalid_compaction_checkpoint"));
        }
        Ok(())
    }
}

/// A synchronous host port. The SDK passes only admitted ModelContext evidence.
pub trait ConversationCompactionModel {
    fn summarize(&mut self, previous_summary: &str, dialogue: &str) -> Result<String>;
}

pub struct ConversationCompactionFold {
    scope: Option<(ConversationKey, String, Option<String>)>,
    through: u64,
    through_item_seq: u64,
    digest: String,
    summary: String,
    summary_chars: usize,
    dialogue: String,
    used_model: bool,
}

impl ConversationCompactionFold {
    /// Whether governed dialogue may contribute to durable derived text.
    pub fn permits_persistent_dialogue(turn: &TranscriptTurnRecord, accepts_visual: bool) -> bool {
        let plain = !turn.external_content_used
            && turn.perception_source_uses.is_empty()
            && turn.tool_observations.is_empty()
            && turn
                .external_content_manifest
                .as_ref()
                .is_none_or(|m| m.uses.is_empty());
        plain
            || (accepts_visual
                && turn
                    .external_content_manifest
                    .as_ref()
                    .is_some_and(|m| m.visual_only_for(turn)))
    }

    /// A governance job consumes a whole canonical turn, so every message it
    /// could read must be eligible. Partial disclosure suffices only for folding.
    pub fn source_accepts_durable_governance(
        turn: &TranscriptTurnRecord,
        accepts_visual: bool,
    ) -> bool {
        turn.permits_post_turn_learning()
            && Self::permits_persistent_dialogue(turn, accepts_visual)
            && !(turn.input_messages.is_empty() && turn.assistant_messages.is_empty())
            && turn
                .input_messages
                .iter()
                .chain(turn.assistant_messages.iter().map(|a| &a.message))
                .all(|m| {
                    super::transcript_message_is_query_index_eligible(m)
                        && turn
                            .visible_message_content(m, TranscriptReplayView::ModelContext)
                            .is_some()
                })
    }
    pub fn new(previous: Option<&TranscriptCompactionCheckpoint>) -> Self {
        Self {
            scope: previous.map(|p| {
                (
                    p.key.clone(),
                    p.mounted_subject_id.clone(),
                    p.relationship_id.clone(),
                )
            }),
            through: previous.map_or(0, |p| p.through_sequence),
            through_item_seq: previous.map_or(0, |p| p.through_item_seq),
            digest: previous.map_or_else(
                || "beetle.transcript.compaction.v1".into(),
                |p| p.source_digest.clone(),
            ),
            summary: previous.map_or_else(String::new, |p| p.summary.clone()),
            summary_chars: SESSION_SUMMARY_MAX_LEN,
            dialogue: String::new(),
            used_model: previous.is_some_and(|p| p.used_model),
        }
    }

    /// Apply the current profile's summary budget, including to a resumed fold.
    pub fn limit_summary_chars(&mut self, max: usize) {
        self.summary_chars = max.min(SESSION_SUMMARY_MAX_LEN);
        self.bound_summary();
    }

    fn bound_summary(&mut self) {
        let max = self.summary_chars;
        if self.summary.chars().count() <= max {
            return;
        }
        let left = max / 2;
        let tail = max.saturating_sub(left + 1);
        if tail == 0 {
            let end = self.summary.char_indices().nth(max).unwrap().0;
            self.summary.truncate(end);
            return;
        }
        let start = self.summary.char_indices().nth(left).unwrap().0;
        let end = self.summary.char_indices().rev().nth(tail - 1).unwrap().0;
        self.summary.replace_range(start..end, "…");
    }

    /// The Store proves each visual source's current ownership and persistent semantic grant.
    /// Unattested external content cannot enter a durable summary, including via reply text.
    pub fn observe(
        &mut self,
        turn: &TranscriptTurnRecord,
        accepts_visual: bool,
        model: &mut Option<&mut dyn ConversationCompactionModel>,
    ) -> Result<()> {
        if self.through.checked_add(1) != Some(turn.sequence) {
            return Err(Error::config_code(STAGE, "noncontiguous_compaction_prefix"));
        }
        let scope = self.scope.get_or_insert_with(|| {
            (
                turn.key.clone(),
                turn.subject.clone(),
                turn.mounted_relationship_id.clone(),
            )
        });
        if scope.0 != turn.key || scope.1 != turn.subject || scope.2 != turn.mounted_relationship_id
        {
            return Err(Error::config_code(STAGE, "mixed_source_disclosure_scope"));
        }
        let mut hash = Sha256::new();
        hash.update(self.digest.as_bytes());
        hash.update(turn.sequence.to_be_bytes());
        hash.update(turn.canonical_turn_digest.as_bytes());
        if Self::permits_persistent_dialogue(turn, accepts_visual) {
            for message in turn.visible_session_messages(TranscriptReplayView::ModelContext) {
                if !super::transcript_message_is_query_index_eligible(message) {
                    continue;
                }
                for part in [&message.message_id, &message.role, &message.content] {
                    hash.update((part.len() as u64).to_be_bytes());
                    hash.update(part.as_bytes());
                }
                let safe = scrub_credentials(&message.content);
                let text = truncate_content_to_max(&safe, 256);
                if !self.dialogue.is_empty()
                    && self.dialogue.len() + message.role.len() + text.len() + 3 > BATCH_BYTES
                {
                    self.flush(model)?;
                }
                self.dialogue.push_str(&message.role);
                self.dialogue.push_str(": ");
                self.dialogue.push_str(&text);
                self.dialogue.push('\n');
            }
        }
        self.digest = format!("{:x}", hash.finalize());
        self.through = turn.sequence;
        Ok(())
    }

    pub fn permits_persistent_dialogue_header(
        header: &TranscriptTurnHeader,
        accepts_visual: bool,
    ) -> bool {
        let plain = !header.external_content_used
            && header.perception_source_uses.is_empty()
            && header
                .external_content_manifest
                .as_ref()
                .is_none_or(|m| m.uses.is_empty());
        plain || (accepts_visual && header.has_attested_visual_only_manifest())
    }

    /// V32 header+items contiguous prefix fold. Rejects `Open` turns and skips
    /// `Superseded`, `Masked`, `RawDeleted`, `synthetic`, restricted authorities, and non-dialogue items.
    pub fn observe_turn_header_and_items(
        &mut self,
        header: &TranscriptTurnHeader,
        items: &[TranscriptItemRecord],
        accepts_visual: bool,
        model: &mut Option<&mut dyn ConversationCompactionModel>,
    ) -> Result<()> {
        let status = match header.turn_phase {
            TurnPhase::Open => {
                return Err(Error::config_code(STAGE, "open_turn_cannot_be_compacted"));
            }
            TurnPhase::Settled(status) => status,
        };
        if self.through.checked_add(1) != Some(header.turn_seq) {
            return Err(Error::config_code(STAGE, "noncontiguous_compaction_prefix"));
        }
        let scope = self.scope.get_or_insert_with(|| {
            (
                header.key.clone(),
                header.mounted_subject_id.clone(),
                header.mounted_relationship_id.clone(),
            )
        });
        if scope.0 != header.key
            || scope.1 != header.mounted_subject_id
            || scope.2 != header.mounted_relationship_id
        {
            return Err(Error::config_code(STAGE, "mixed_source_disclosure_scope"));
        }
        let mut prev_item_seq = 0u64;
        let mut has_unattested_external_item = false;
        for item in items {
            if item.turn_id != header.turn_id
                || item.key != header.key
                || item.mounted_subject_id != header.mounted_subject_id
                || item.item_seq <= prev_item_seq
            {
                return Err(Error::config_code(
                    STAGE,
                    "invalid_compaction_turn_item_order_or_scope",
                ));
            }
            prev_item_seq = item.item_seq;
            if item.external_content
                || matches!(
                    &item.payload,
                    TranscriptItemPayload::ToolResult(body) if body.external_content
                )
            {
                has_unattested_external_item = true;
            }
        }
        let mut hash = Sha256::new();
        hash.update(self.digest.as_bytes());
        hash.update(header.turn_seq.to_be_bytes());
        if let Some(digest) = header.canonical_turn_digest.as_deref() {
            hash.update(digest.as_bytes());
        }
        let foldable_status = !matches!(
            status,
            super::TurnTerminalStatus::RejectedByPolicy | super::TurnTerminalStatus::UpstreamFailed
        );
        let permits_dialogue = foldable_status
            && header.is_searchable_for_presentation()
            && Self::permits_persistent_dialogue_header(header, accepts_visual)
            && (!has_unattested_external_item || header.has_attested_visual_only_manifest());
        if permits_dialogue {
            for item in items {
                if item.synthetic
                    || item.external_content
                    || item.redaction_state != TranscriptRedactionState::RawAvailable
                    || !matches!(
                        item.lifecycle_state,
                        TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                    )
                    || matches!(
                        item.authority,
                        MemoryEvidenceAuthority::PrivateGardenInternal
                            | MemoryEvidenceAuthority::SoulGovernance
                            | MemoryEvidenceAuthority::OperatorDiagnostic
                            | MemoryEvidenceAuthority::ExternalContent
                    )
                {
                    continue;
                }
                let (role, preview) = match &item.payload {
                    TranscriptItemPayload::UserMessage(body) => ("user", body.text.preview_str()),
                    TranscriptItemPayload::AssistantMessage(body) => {
                        if body.settlement != super::AssistantMessageSettlement::Complete {
                            continue;
                        }
                        ("assistant", body.text.preview_str())
                    }
                    TranscriptItemPayload::ToolCall(_)
                    | TranscriptItemPayload::ToolResult(_)
                    | TranscriptItemPayload::SystemEvent(_)
                    | TranscriptItemPayload::WorkMilestone(_) => continue,
                };
                if preview.trim().is_empty() {
                    continue;
                }
                for part in [item.item_id.as_str(), role, preview] {
                    hash.update((part.len() as u64).to_be_bytes());
                    hash.update(part.as_bytes());
                }
                let safe = scrub_credentials(preview);
                let text = truncate_content_to_max(&safe, 256);
                if !self.dialogue.is_empty()
                    && self.dialogue.len() + role.len() + text.len() + 3 > BATCH_BYTES
                {
                    self.flush(model)?;
                }
                self.dialogue.push_str(role);
                self.dialogue.push_str(": ");
                self.dialogue.push_str(&text);
                self.dialogue.push('\n');
            }
        }
        self.digest = format!("{:x}", hash.finalize());
        self.through = header.turn_seq;
        self.through_item_seq = self.through_item_seq.max(header.last_item_seq);
        Ok(())
    }

    pub fn flush(
        &mut self,
        model: &mut Option<&mut dyn ConversationCompactionModel>,
    ) -> Result<()> {
        if self.dialogue.is_empty() {
            return Ok(());
        }
        if let Some(summary) = model
            .as_deref_mut()
            .and_then(|provider| provider.summarize(&self.summary, &self.dialogue).ok())
            .filter(|text| text.len() <= self.summary_chars * 4 && !text.trim().is_empty())
        {
            self.summary =
                truncate_content_to_max(&scrub_credentials(summary.trim()), self.summary_chars)
                    .into_owned();
            self.used_model = true;
        } else {
            // Keep the opening context and the most recent evidence within the same text budget.
            if !self.summary.is_empty() {
                self.summary.push('\n');
            }
            self.summary.push_str(self.dialogue.trim_end());
            self.bound_summary();
        }
        self.dialogue.clear();
        Ok(())
    }

    pub fn finish(
        mut self,
        key: ConversationKey,
        mounted_subject_id: String,
        relationship_id: Option<String>,
        source_revision: u64,
        created_at: u64,
    ) -> Result<TranscriptCompactionCheckpoint> {
        if !self.scope.as_ref().is_some_and(|scope| {
            scope.0 == key && scope.1 == mounted_subject_id && scope.2 == relationship_id
        }) {
            return Err(Error::config_code(STAGE, "invalid_compaction_source_scope"));
        }
        self.flush(&mut None)?;
        let checkpoint = TranscriptCompactionCheckpoint {
            key,
            mounted_subject_id,
            relationship_id,
            through_sequence: self.through,
            through_item_seq: self.through_item_seq,
            source_revision,
            source_digest: self.digest,
            summary_digest: format!("{:x}", Sha256::digest(self.summary.as_bytes())),
            summary: self.summary,
            created_at,
            used_model: self.used_model,
        };
        checkpoint.validate()?;
        Ok(checkpoint)
    }
}
