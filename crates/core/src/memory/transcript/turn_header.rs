use super::model::{
    TranscriptItemRecord, TranscriptPerceptionItemUse, TurnExecutionObservation, TurnPhase,
    TurnTerminalStatus,
};
use super::*;
use crate::memory::{
    authorization::LearningControls, ExternalContentCompletenessV1, PrivateFactScope,
};

const HEADER_STAGE: &str = "conversation_transcript_header";

pub const EMPTY_TEXT_SHA256_HEX: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
pub const RAW_DELETED_ASSISTANT_PLACEHOLDER: &str = "[raw_deleted]";

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_hex64(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTurnMessageRefV1 {
    pub message_id: String,
    pub item_seq: u64,
    pub role: String,
    pub authority: MemoryEvidenceAuthority,
    pub content_sha256: String,
    pub observed_at: u64,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<AssistantMessageSettlement>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub raw_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTurnSettledSummaryV1 {
    pub delivery_status: MemoryTurnDeliveryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_chat_id: Option<String>,
    pub visible_message_count: u64,
    pub first_observed_at: u64,
    pub last_observed_at: u64,
    pub host_ui_visible_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_ui_first_observed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_ui_last_observed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message_refs: Vec<TranscriptTurnMessageRefV1>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_observations: Vec<ToolObservationDigest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_ids: Vec<String>,
}

impl TranscriptTurnSettledSummaryV1 {
    pub fn refresh_host_ui_stats(
        &mut self,
        lifecycle_state: TranscriptLifecycleState,
        redaction_state: TranscriptRedactionState,
    ) {
        self.host_ui_visible_count = 0;
        self.host_ui_first_observed_at = None;
        self.host_ui_last_observed_at = None;
        if redaction_state != TranscriptRedactionState::RawAvailable
            || !matches!(
                lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            )
        {
            return;
        }
        for msg in &self.message_refs {
            if msg.raw_deleted
                || matches!(
                    msg.authority,
                    MemoryEvidenceAuthority::PrivateGardenInternal
                        | MemoryEvidenceAuthority::SoulGovernance
                        | MemoryEvidenceAuthority::OperatorDiagnostic
                )
            {
                continue;
            }
            self.host_ui_visible_count = self.host_ui_visible_count.saturating_add(1);
            self.host_ui_first_observed_at = Some(
                self.host_ui_first_observed_at
                    .map_or(msg.observed_at, |cur| cur.min(msg.observed_at)),
            );
            self.host_ui_last_observed_at = Some(
                self.host_ui_last_observed_at
                    .map_or(msg.observed_at, |cur| cur.max(msg.observed_at)),
            );
        }
    }

    pub fn validate_for_header(&self, header: &TranscriptTurnHeader) -> Result<()> {
        if self.visible_message_count != self.message_refs.len() as u64 {
            return Err(Error::config_code(
                HEADER_STAGE,
                "settled_summary_message_count_mismatch",
            ));
        }
        if self.tool_observations.len() > crate::memory::MAX_PROCEDURAL_EVIDENCE_ITEMS {
            return Err(Error::config_code(
                HEADER_STAGE,
                "settled_summary_tool_observations_exceed_cap",
            ));
        }
        let mut seen_ids = BTreeSet::new();
        for msg in &self.message_refs {
            if msg.message_id.is_empty()
                || msg.item_seq == 0
                || !is_hex64(&msg.content_sha256)
                || !seen_ids.insert(msg.message_id.as_str())
            {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "settled_summary_invalid_message_ref",
                ));
            }
            if header.lifecycle_state == TranscriptLifecycleState::RawDeleted
                && (!msg.raw_deleted || msg.content_sha256 != EMPTY_TEXT_SHA256_HEX)
            {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "raw_deleted_settled_summary_retains_message_digest",
                ));
            }
        }
        if header.lifecycle_state == TranscriptLifecycleState::RawDeleted
            && (!self.tool_observations.is_empty()
                || self.host_ui_visible_count != 0
                || self.host_ui_first_observed_at.is_some()
                || self.host_ui_last_observed_at.is_some())
        {
            return Err(Error::config_code(
                HEADER_STAGE,
                "raw_deleted_settled_summary_retains_sensitive_state",
            ));
        }
        Ok(())
    }
}

/// Lightweight turn header without an embedded item array, keeping multi-step appends O(1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTurnHeader {
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    pub turn_id: String,
    pub turn_seq: u64,
    pub first_item_seq: u64,
    pub last_item_seq: u64,
    pub item_count: u64,
    pub turn_phase: TurnPhase,
    pub lifecycle_state: TranscriptLifecycleState,
    pub redaction_state: TranscriptRedactionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_tool_call_ids: Vec<String>,
    /// Open-turn only cache of all `call_id`s emitted in this turn so multi-step appends stay O(1).
    /// Cleared automatically when `settle_turn_header` seals the turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_seen_tool_call_ids: Vec<String>,
    /// Open-turn only cache of `(call_id, content_sha256)` for deduplication/tamper checks in O(1).
    /// Cleared automatically when `settle_turn_header` seals the turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_tool_result_digests: Vec<(String, String)>,
    pub actor: ActorAttribution,
    pub source: MemoryTurnSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scope: Option<Box<PrivateFactScope>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounted_relationship_id: Option<String>,
    pub learning_ceiling: LearningControls,
    pub factual_admission_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_turn_digest: Option<String>,
    #[serde(default)]
    pub external_content_used: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_content_manifest: Option<TranscriptExternalContentManifestV1>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub perception_source_uses: Vec<TranscriptPerceptionItemUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_observation: Option<Box<TurnExecutionObservation>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_refs: Vec<HostOpaqueRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learning_evidence: Option<Box<PostTurnLearningEvidenceV3>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_receipt_id: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_summary: Option<TranscriptTurnSettledSummaryV1>,
}

impl TranscriptTurnHeader {
    pub fn storage_key(&self) -> String {
        Self::storage_key_for(&self.key, &self.mounted_subject_id, &self.turn_id)
    }

    pub fn storage_key_for(
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
    ) -> String {
        format!(
            "{}{}",
            Self::owner_prefix(mounted_subject_id),
            key.turn_storage_key(turn_id)
        )
    }

    pub(crate) fn owner_prefix(mounted_subject_id: &str) -> String {
        format!(
            "{}__",
            encode_labeled_key_component("subject", mounted_subject_id)
        )
    }

    /// True only when `external_content_manifest` is host-attested complete, canonical,
    /// contains exclusively visual/replayed-visual entries, and matches every admitted
    /// `perception_source_uses` entry for this space and subject.
    pub fn has_attested_visual_only_manifest(&self) -> bool {
        let Some(manifest) = self.external_content_manifest.as_ref() else {
            return false;
        };
        if manifest.completeness != ExternalContentCompletenessV1::HostAttestedComplete
            || manifest.request_sha256.is_empty()
            || manifest.request_sha256.len() > 64
            || manifest.uses.is_empty()
            || manifest.uses.len() > 128
            || manifest
                .request_sha256
                .iter()
                .any(|d| !canonical_sha256_digest(d))
            || manifest.request_sha256.windows(2).any(|p| p[0] >= p[1])
            || manifest.uses.windows(2).any(|p| p[0] >= p[1])
            || self.perception_source_uses.len() != manifest.uses.len()
        {
            return false;
        }
        let requests = manifest.request_sha256.iter().collect_btree_set();
        manifest.uses.iter().all(|usage| match usage {
            TranscriptExternalContentUseV1::Visual {
                source,
                input_id,
                packet_id,
                request_sha256,
                receipt_digest,
                ..
            } => {
                source.validate_contract().is_ok()
                    && source.memory_space_id == self.key.memory_space_id
                    && source.subject_id == self.mounted_subject_id
                    && require_canonical_transcript_query_component(input_id, "input_id").is_ok()
                    && require_canonical_transcript_query_component(packet_id, "packet_id").is_ok()
                    && canonical_sha256_digest(receipt_digest)
                    && requests.contains(request_sha256)
                    && self.perception_source_uses.iter().any(|source_use| {
                        source_use.source == *source
                            && matches!(
                                &source_use.delivery,
                                PerceptionReplyEvidenceV1::HostAttested {
                                    receipt_digest: proof
                                } if proof == receipt_digest
                            )
                    })
            }
            TranscriptExternalContentUseV1::ReplayedVisual {
                source,
                owner,
                request_sha256,
            } => {
                source.validate_contract().is_ok()
                    && source.memory_space_id == self.key.memory_space_id
                    && source.subject_id == self.mounted_subject_id
                    && requests.contains(request_sha256)
                    && self.perception_source_uses.iter().any(|source_use| {
                        source_use.source == *source
                            && matches!(
                                &source_use.delivery,
                                PerceptionReplyEvidenceV1::ReplayedOwner { owner: proof }
                                    if proof == owner
                            )
                    })
            }
            TranscriptExternalContentUseV1::Other { .. } => false,
        })
    }

    pub fn visual_only_for_self_turn(&self) -> bool {
        if self.external_content_used {
            self.has_attested_visual_only_manifest()
        } else {
            self.perception_source_uses.is_empty()
                && self
                    .external_content_manifest
                    .as_ref()
                    .is_none_or(|m| m.uses.is_empty())
        }
    }

    pub fn permits_post_turn_learning(&self) -> bool {
        self.turn_phase == TurnPhase::Settled(TurnTerminalStatus::Completed)
            && self
                .settled_summary
                .as_ref()
                .is_some_and(|s| s.delivery_status == MemoryTurnDeliveryStatus::Delivered)
            && matches!(
                self.lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            )
            && self.redaction_state == TranscriptRedactionState::RawAvailable
    }

    pub fn session_chat_id(&self) -> &str {
        self.settled_summary
            .as_ref()
            .and_then(|summary| summary.session_chat_id.as_deref())
            .filter(|chat| !chat.trim().is_empty())
            .unwrap_or(self.key.conversation_id.as_str())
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
            self.selection_receipt_id = None;
            self.execution_observation = None;
            self.perception_source_uses.clear();
            self.external_content_manifest = None;
            for host_ref in &mut self.host_refs {
                host_ref.label = None;
            }
            if let Some(summary) = self.settled_summary.as_mut() {
                summary.tool_observations.clear();
                for msg in &mut summary.message_refs {
                    msg.raw_deleted = true;
                    msg.content_sha256 = EMPTY_TEXT_SHA256_HEX.to_string();
                }
            }
        }
        if let Some(summary) = self.settled_summary.as_mut() {
            summary.refresh_host_ui_stats(self.lifecycle_state, self.redaction_state);
        }
        self.updated_at = self.updated_at.max(updated_at);
    }

    pub fn mark_single_item_raw_deleted(&mut self, item_id: &str, updated_at: u64) -> bool {
        let Some(summary) = self.settled_summary.as_mut() else {
            return false;
        };
        let count = summary.tool_observations.len();
        summary
            .tool_observations
            .retain(|obs| obs.observation_id != item_id);
        let mut touched = count != summary.tool_observations.len();
        for msg in &mut summary.message_refs {
            if msg.message_id == item_id {
                msg.raw_deleted = true;
                msg.content_sha256 = if msg.settlement.is_some() {
                    super::reasoning_and_digest::sha256_hex(
                        RAW_DELETED_ASSISTANT_PLACEHOLDER.as_bytes(),
                    )
                } else {
                    EMPTY_TEXT_SHA256_HEX.to_string()
                };
                touched = true;
            }
        }
        if touched {
            if summary.delivery_status == MemoryTurnDeliveryStatus::Delivered
                && summary.tool_observations.is_empty()
                && !summary.message_refs.iter().any(|m| m.settlement.is_some())
            {
                summary.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
            }
            summary.refresh_host_ui_stats(self.lifecycle_state, self.redaction_state);
            self.updated_at = self.updated_at.max(updated_at);
        }
        touched
    }

    pub fn is_searchable_for_presentation(&self) -> bool {
        matches!(
            self.turn_phase,
            TurnPhase::Settled(status) if status != TurnTerminalStatus::RejectedByPolicy
        ) && matches!(
            self.lifecycle_state,
            TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
        ) && self.redaction_state == TranscriptRedactionState::RawAvailable
    }

    pub fn validate_header(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_transcript_query_component(
            &self.mounted_subject_id,
            "mounted_subject_id",
        )?;
        require_canonical_transcript_query_component(&self.turn_id, "turn_id")?;
        if self.turn_seq == 0 {
            return Err(Error::config_code(
                HEADER_STAGE,
                "turn_seq_must_be_positive",
            ));
        }
        if let Some(parent) = self.parent_turn_id.as_deref() {
            require_canonical_transcript_query_component(parent, "parent_turn_id")?;
            if parent == self.turn_id {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "parent_turn_cannot_reference_self",
                ));
            }
        }
        if let Some(supersedes) = self.supersedes_turn_id.as_deref() {
            require_canonical_transcript_query_component(supersedes, "supersedes_turn_id")?;
            if supersedes == self.turn_id {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "supersedes_turn_cannot_reference_self",
                ));
            }
        }
        if let Some(receipt_id) = self.selection_receipt_id.as_deref() {
            require_canonical_transcript_query_component(receipt_id, "selection_receipt_id")?;
        }
        if self.updated_at < self.created_at {
            return Err(Error::config_code(
                HEADER_STAGE,
                "header_updated_at_before_created_at",
            ));
        }
        if self.item_count == 0 {
            if self.first_item_seq != 0 || self.last_item_seq != 0 {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "empty_turn_must_have_zero_item_seq_bounds",
                ));
            }
        } else {
            if self.first_item_seq == 0 || self.first_item_seq > self.last_item_seq {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "invalid_turn_item_seq_bounds",
                ));
            }
            let span = self
                .last_item_seq
                .saturating_sub(self.first_item_seq)
                .saturating_add(1);
            if self.item_count > span {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "turn_item_count_exceeds_sequence_span",
                ));
            }
        }
        match self.turn_phase {
            TurnPhase::Open => {
                if self.canonical_turn_digest.is_some() || self.settled_at.is_some() {
                    return Err(Error::config_code(
                        HEADER_STAGE,
                        "open_turn_must_not_be_settled",
                    ));
                }
                if self.settled_summary.is_some() {
                    return Err(Error::config_code(
                        HEADER_STAGE,
                        "open_turn_must_not_have_settled_summary",
                    ));
                }
                if !matches!(
                    self.lifecycle_state,
                    TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
                ) || self.redaction_state != TranscriptRedactionState::RawAvailable
                {
                    return Err(Error::config_code(
                        HEADER_STAGE,
                        "open_turn_has_invalid_lifecycle_state",
                    ));
                }
            }
            TurnPhase::Settled(_) => {
                if !self.open_tool_call_ids.is_empty() {
                    return Err(Error::config_code(
                        HEADER_STAGE,
                        "settled_turn_has_orphan_tool_calls",
                    ));
                }
                let Some(settled_at) = self.settled_at else {
                    return Err(Error::config_code(
                        HEADER_STAGE,
                        "settled_turn_requires_digest_and_settled_at",
                    ));
                };
                if settled_at < self.created_at
                    || !self
                        .canonical_turn_digest
                        .as_deref()
                        .is_some_and(canonical_sha256_digest)
                {
                    return Err(Error::config_code(
                        HEADER_STAGE,
                        "settled_turn_requires_digest_and_settled_at",
                    ));
                }
                let Some(summary) = self.settled_summary.as_ref() else {
                    return Err(Error::config_code(
                        HEADER_STAGE,
                        "settled_turn_requires_settled_summary",
                    ));
                };
                summary.validate_for_header(self)?;
            }
        }
        let lifecycle_valid = matches!(
            (self.lifecycle_state, self.redaction_state),
            (
                TranscriptLifecycleState::Active
                    | TranscriptLifecycleState::Archived
                    | TranscriptLifecycleState::Superseded,
                TranscriptRedactionState::RawAvailable
            ) | (
                TranscriptLifecycleState::Archived
                    | TranscriptLifecycleState::Superseded
                    | TranscriptLifecycleState::Masked,
                TranscriptRedactionState::Masked
            ) | (
                TranscriptLifecycleState::RawDeleted,
                TranscriptRedactionState::RawDeleted
            )
        );
        if !lifecycle_valid {
            return Err(Error::config_code(
                HEADER_STAGE,
                "invalid_header_lifecycle_redaction_pair",
            ));
        }
        for source_use in &self.perception_source_uses {
            source_use.source.validate_contract()?;
            if source_use.source.memory_space_id != self.key.memory_space_id
                || source_use.source.subject_id != self.mounted_subject_id
            {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "perception_source_use_crosses_subject_or_space",
                ));
            }
            if source_use.first_affected_item_seq == 0 {
                return Err(Error::config_code(
                    HEADER_STAGE,
                    "perception_source_first_affected_item_seq_must_be_positive",
                ));
            }
        }
        if self.lifecycle_state == TranscriptLifecycleState::RawDeleted
            && (self.execution_observation.is_some()
                || self.learning_evidence.is_some()
                || self.selection_receipt_id.is_some()
                || self.external_content_manifest.is_some()
                || !self.perception_source_uses.is_empty()
                || self.host_refs.iter().any(|r| r.label.is_some()))
        {
            return Err(Error::config_code(
                HEADER_STAGE,
                "raw_deleted_header_retains_sensitive_fields",
            ));
        }
        Ok(())
    }

    /// Returns the number of session messages visible under `view`, matching
    /// `TranscriptTurnRecord::visible_session_message_count` without hydrating items.
    pub fn visible_session_message_count(&self, view: super::TranscriptReplayView) -> usize {
        use super::{
            MemoryEvidenceAuthority, TranscriptLifecycleState, TranscriptRedactionState,
            TranscriptReplayView,
        };
        if !self.turn_phase.is_settled()
            || matches!(self.redaction_state, TranscriptRedactionState::RawDeleted)
            || matches!(self.lifecycle_state, TranscriptLifecycleState::RawDeleted)
            || matches!(self.redaction_state, TranscriptRedactionState::Masked)
            || matches!(self.lifecycle_state, TranscriptLifecycleState::Masked)
        {
            return 0;
        }
        if matches!(self.lifecycle_state, TranscriptLifecycleState::Superseded)
            && !matches!(
                view,
                TranscriptReplayView::RawOwnerOnly | TranscriptReplayView::OperatorAudit
            )
        {
            return 0;
        }
        let Some(summary) = self.settled_summary.as_ref() else {
            return 0;
        };
        if view == TranscriptReplayView::RawOwnerOnly {
            return summary.message_refs.len();
        }
        summary
            .message_refs
            .iter()
            .filter(|m| {
                !matches!(
                    m.authority,
                    MemoryEvidenceAuthority::PrivateGardenInternal
                        | MemoryEvidenceAuthority::SoulGovernance
                        | MemoryEvidenceAuthority::OperatorDiagnostic
                )
            })
            .count()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptItemCursor {
    pub turn_id: String,
    pub after_item_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptItemPage {
    pub items: Vec<TranscriptItemRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_item_cursor: Option<TranscriptItemCursor>,
    pub has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptTurnView {
    pub header: TranscriptTurnHeader,
    pub items_page: TranscriptItemPage,
}
