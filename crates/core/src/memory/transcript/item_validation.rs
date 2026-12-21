use super::model::{
    transcript_attachment_blob_storage_key, transcript_blob_storage_key, PayloadRef, TextBodyRef,
    ToolResultOutcome, TranscriptAttachmentRef, TranscriptAttachmentStorage, TranscriptBlobSlot,
    TranscriptItemPayload, TranscriptItemRecord,
};
use super::*;

const ITEM_VALIDATION_STAGE: &str = "conversation_transcript_item";

pub(super) fn validate_spill_hint(hint: Option<&str>) -> Result<()> {
    if hint.is_some_and(|s| {
        s.is_empty() || s.len() > 256 || s.trim() != s || s.chars().any(char::is_control)
    }) {
        return Err(Error::invalid_input_code(
            ITEM_VALIDATION_STAGE,
            "invalid_external_spill_hint",
        ));
    }
    Ok(())
}

impl PayloadRef {
    fn validate_tool_content(&self, deleted: bool) -> Result<()> {
        if deleted && !matches!(self,Self::Inline{text} if text.is_empty()) {
            return Err(Error::config_code(
                ITEM_VALIDATION_STAGE,
                "raw_deleted_item_retains_tool_content",
            ));
        }
        if let Self::SummaryOnly {
            external_spill_hint,
            ..
        } = self
        {
            validate_spill_hint(external_spill_hint.as_deref())?;
        }
        Ok(())
    }

    fn project_tool_content(&mut self, view: TranscriptReplayView, summary: &str) {
        match view {
            TranscriptReplayView::HostUi | TranscriptReplayView::RawOwnerOnly => {}
            TranscriptReplayView::ModelContext => {
                let (preview, len) = match self {
                    Self::Inline { .. } => return,
                    Self::BlobBacked {
                        head_tail_preview,
                        byte_len,
                        ..
                    } => (head_tail_preview, *byte_len),
                    Self::SummaryOnly {
                        summary,
                        original_byte_len,
                        ..
                    } => (summary, *original_byte_len),
                };
                *self = Self::SummaryOnly {
                    summary: if summary.is_empty() {
                        super::admission::head_tail_utf8_truncate(
                            preview,
                            super::model::MAX_TEXT_PREVIEW_BYTES,
                        )
                    } else {
                        summary.into()
                    },
                    original_byte_len: len,
                    external_spill_hint: None,
                };
            }
            TranscriptReplayView::OperatorAudit | TranscriptReplayView::Export => {
                if let Self::SummaryOnly {
                    external_spill_hint,
                    ..
                } = self
                {
                    *external_spill_hint = None;
                }
            }
        }
    }
}

impl TranscriptItemRecord {
    /// Apply disclosure after caller and turn authorization, before serializing any item page.
    pub fn project_for_transcript_view(
        &mut self,
        view: TranscriptReplayView,
        turn_redaction: TranscriptRedactionState,
    ) {
        let hidden = turn_redaction != TranscriptRedactionState::RawAvailable
            || self.redaction_state != TranscriptRedactionState::RawAvailable;
        if hidden && view != TranscriptReplayView::RawOwnerOnly {
            let lifecycle = self.lifecycle_state;
            let redaction = self.redaction_state;
            self.redact_raw_tombstone();
            self.lifecycle_state = lifecycle;
            self.redaction_state = redaction;
            return;
        }
        match &mut self.payload {
            TranscriptItemPayload::ToolCall(body) => {
                if hidden {
                    body.arguments_json = PayloadRef::inline("");
                    body.risk_level = None;
                } else {
                    body.arguments_json.project_tool_content(view, "");
                }
            }
            TranscriptItemPayload::ToolResult(body) => {
                if hidden {
                    body.output = PayloadRef::inline("");
                    body.summary.clear();
                    body.content_sha256.clear();
                    body.duration_ms = None;
                } else {
                    body.output.project_tool_content(view, &body.summary);
                }
            }
            _ => {}
        }
    }
}

impl TranscriptAttachmentRef {
    pub fn validate_for_item(
        &self,
        key: &ConversationKey,
        mounted_subject_id: &str,
        turn_id: &str,
        item_id: &str,
    ) -> Result<()> {
        require_canonical_transcript_query_component(&self.attachment_id, "attachment_id")?;
        if self.mime_type.is_empty()
            || self.mime_type.len() > 128
            || self.mime_type.trim() != self.mime_type
            || self.mime_type.chars().any(char::is_control)
        {
            return Err(Error::config_code(
                ITEM_VALIDATION_STAGE,
                "invalid_attachment_mime_type",
            ));
        }
        if !is_lowercase_hex64(&self.sha256) {
            return Err(Error::config_code(
                ITEM_VALIDATION_STAGE,
                "invalid_attachment_sha256",
            ));
        }
        match &self.storage {
            TranscriptAttachmentStorage::TranscriptBlob { blob_key } => {
                let expected = transcript_attachment_blob_storage_key(
                    key,
                    mounted_subject_id,
                    turn_id,
                    item_id,
                    &self.attachment_id,
                );
                if blob_key != &expected {
                    return Err(Error::config_code(
                        ITEM_VALIDATION_STAGE,
                        "attachment_blob_key_scope_mismatch",
                    ));
                }
            }
            TranscriptAttachmentStorage::PerceptionEpisode { source } => {
                source.validate_contract()?;
                if source.memory_space_id != key.memory_space_id
                    || source.subject_id != mounted_subject_id
                {
                    return Err(Error::config_code(
                        ITEM_VALIDATION_STAGE,
                        "attachment_perception_scope_mismatch",
                    ));
                }
            }
            TranscriptAttachmentStorage::ExternalHostOpaque { ref_id } => {
                require_canonical_transcript_query_component(
                    ref_id,
                    "external_host_opaque_ref_id",
                )?;
            }
        }
        Ok(())
    }
}

impl TranscriptItemRecord {
    pub fn validate_item(&self) -> Result<()> {
        self.key.validate()?;
        require_canonical_transcript_query_component(
            &self.mounted_subject_id,
            "mounted_subject_id",
        )?;
        require_canonical_transcript_query_component(&self.item_id, "item_id")?;
        require_canonical_transcript_query_component(&self.turn_id, "turn_id")?;
        if self.item_seq == 0 || self.turn_seq == 0 {
            return Err(Error::config_code(
                ITEM_VALIDATION_STAGE,
                "item_seq_must_be_positive",
            ));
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
                ITEM_VALIDATION_STAGE,
                "invalid_item_lifecycle_redaction_pair",
            ));
        }
        if let Some(reply_to) = self.reply_to_item_id.as_deref() {
            require_canonical_transcript_query_component(reply_to, "reply_to_item_id")?;
        }
        if self.lifecycle_state == TranscriptLifecycleState::RawDeleted
            && !self.owned_blob_keys().is_empty()
        {
            return Err(Error::config_code(
                ITEM_VALIDATION_STAGE,
                "raw_deleted_item_retains_blob_refs",
            ));
        }
        let validate_slot_blob =
            |blob_key: &str, sha256: &str, slot: TranscriptBlobSlot| -> Result<()> {
                let expected = transcript_blob_storage_key(
                    &self.key,
                    &self.mounted_subject_id,
                    &self.turn_id,
                    &self.item_id,
                    slot,
                );
                if blob_key != expected {
                    return Err(Error::config_code(
                        ITEM_VALIDATION_STAGE,
                        "item_blob_key_scope_mismatch",
                    ));
                }
                if !is_lowercase_hex64(sha256) {
                    return Err(Error::config_code(
                        ITEM_VALIDATION_STAGE,
                        "invalid_blob_sha256",
                    ));
                }
                Ok(())
            };
        match &self.payload {
            TranscriptItemPayload::UserMessage(body) => {
                if let Some(role) = body.original_role.as_deref() {
                    if role.is_empty()
                        || role.len() > 64
                        || role.trim() != role
                        || role.chars().any(char::is_control)
                        || role.eq_ignore_ascii_case("assistant")
                    {
                        return Err(Error::config_code(
                            ITEM_VALIDATION_STAGE,
                            "invalid_user_original_role",
                        ));
                    }
                }
                if let TextBodyRef::BlobBacked {
                    blob_key, sha256, ..
                } = &body.text
                {
                    validate_slot_blob(blob_key, sha256, TranscriptBlobSlot::TextBody)?;
                }
                let mut seen_attachment_ids = BTreeSet::new();
                for att in &body.attachments {
                    att.validate_for_item(
                        &self.key,
                        &self.mounted_subject_id,
                        &self.turn_id,
                        &self.item_id,
                    )?;
                    if !seen_attachment_ids.insert(att.attachment_id.as_str()) {
                        return Err(Error::config_code(
                            ITEM_VALIDATION_STAGE,
                            "duplicate_attachment_id_in_item",
                        ));
                    }
                }
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                if let TextBodyRef::BlobBacked {
                    blob_key, sha256, ..
                } = &body.text
                {
                    validate_slot_blob(blob_key, sha256, TranscriptBlobSlot::TextBody)?;
                }
                let mut seen_attachment_ids = BTreeSet::new();
                for att in &body.attachments {
                    att.validate_for_item(
                        &self.key,
                        &self.mounted_subject_id,
                        &self.turn_id,
                        &self.item_id,
                    )?;
                    if !seen_attachment_ids.insert(att.attachment_id.as_str()) {
                        return Err(Error::config_code(
                            ITEM_VALIDATION_STAGE,
                            "duplicate_attachment_id_in_item",
                        ));
                    }
                }
            }
            TranscriptItemPayload::ToolCall(body) => {
                body.arguments_json.validate_tool_content(
                    self.lifecycle_state == TranscriptLifecycleState::RawDeleted,
                )?;
                if self.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                    require_canonical_transcript_query_component(&body.call_id, "call_id")?;
                    require_canonical_transcript_query_component(&body.tool_name, "tool_name")?;
                }
                if let PayloadRef::BlobBacked {
                    blob_key, sha256, ..
                } = &body.arguments_json
                {
                    validate_slot_blob(blob_key, sha256, TranscriptBlobSlot::ToolArguments)?;
                }
            }
            TranscriptItemPayload::ToolResult(body) => {
                body.output.validate_tool_content(
                    self.lifecycle_state == TranscriptLifecycleState::RawDeleted,
                )?;
                if self.lifecycle_state == TranscriptLifecycleState::RawDeleted
                    && (!body.summary.is_empty() || !body.content_sha256.is_empty())
                {
                    return Err(Error::config_code(
                        ITEM_VALIDATION_STAGE,
                        "raw_deleted_item_retains_tool_summary",
                    ));
                }
                if self.lifecycle_state == TranscriptLifecycleState::RawDeleted
                    && body.duration_ms.is_some()
                {
                    return Err(Error::config_code(
                        ITEM_VALIDATION_STAGE,
                        "raw_deleted_item_retains_tool_duration",
                    ));
                }
                if self.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                    require_canonical_transcript_query_component(&body.call_id, "call_id")?;
                    require_canonical_transcript_query_component(&body.tool_name, "tool_name")?;
                }
                if let PayloadRef::BlobBacked {
                    blob_key, sha256, ..
                } = &body.output
                {
                    validate_slot_blob(blob_key, sha256, TranscriptBlobSlot::ToolOutput)?;
                }
            }
            TranscriptItemPayload::SystemEvent(body) => {
                if self.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                    require_canonical_transcript_query_component(&body.event_kind, "event_kind")?;
                }
            }
            TranscriptItemPayload::WorkMilestone(body) => {
                if self.lifecycle_state != TranscriptLifecycleState::RawDeleted {
                    require_canonical_transcript_query_component(&body.run_id, "run_id")?;
                    for art in &body.artifact_ids {
                        require_canonical_transcript_query_component(art, "artifact_id")?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Returns `(slot, expected_byte_len, expected_sha256)` if `blob_key` is strictly owned by
    /// this item under its exclusive `(space, subject, channel, conversation, turn_id, item_id)` scope.
    pub fn blob_metadata_for_key(&self, blob_key: &str) -> Option<(TranscriptBlobSlot, u64, &str)> {
        match &self.payload {
            TranscriptItemPayload::UserMessage(body) => {
                if let TextBodyRef::BlobBacked {
                    blob_key: key,
                    byte_len,
                    sha256,
                    ..
                } = &body.text
                {
                    let expected = transcript_blob_storage_key(
                        &self.key,
                        &self.mounted_subject_id,
                        &self.turn_id,
                        &self.item_id,
                        TranscriptBlobSlot::TextBody,
                    );
                    if key == blob_key && key == &expected {
                        return Some((TranscriptBlobSlot::TextBody, *byte_len, sha256.as_str()));
                    }
                }
                for att in &body.attachments {
                    if let TranscriptAttachmentStorage::TranscriptBlob { blob_key: key } =
                        &att.storage
                    {
                        let expected = transcript_attachment_blob_storage_key(
                            &self.key,
                            &self.mounted_subject_id,
                            &self.turn_id,
                            &self.item_id,
                            &att.attachment_id,
                        );
                        if key == blob_key && key == &expected {
                            return Some((
                                TranscriptBlobSlot::Attachment,
                                att.byte_len,
                                att.sha256.as_str(),
                            ));
                        }
                    }
                }
                None
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                if let TextBodyRef::BlobBacked {
                    blob_key: key,
                    byte_len,
                    sha256,
                    ..
                } = &body.text
                {
                    let expected = transcript_blob_storage_key(
                        &self.key,
                        &self.mounted_subject_id,
                        &self.turn_id,
                        &self.item_id,
                        TranscriptBlobSlot::TextBody,
                    );
                    if key == blob_key && key == &expected {
                        return Some((TranscriptBlobSlot::TextBody, *byte_len, sha256.as_str()));
                    }
                }
                for att in &body.attachments {
                    if let TranscriptAttachmentStorage::TranscriptBlob { blob_key: key } =
                        &att.storage
                    {
                        let expected = transcript_attachment_blob_storage_key(
                            &self.key,
                            &self.mounted_subject_id,
                            &self.turn_id,
                            &self.item_id,
                            &att.attachment_id,
                        );
                        if key == blob_key && key == &expected {
                            return Some((
                                TranscriptBlobSlot::Attachment,
                                att.byte_len,
                                att.sha256.as_str(),
                            ));
                        }
                    }
                }
                None
            }
            TranscriptItemPayload::ToolCall(body) => match &body.arguments_json {
                PayloadRef::BlobBacked {
                    blob_key: key,
                    byte_len,
                    sha256,
                    ..
                } => {
                    let expected = transcript_blob_storage_key(
                        &self.key,
                        &self.mounted_subject_id,
                        &self.turn_id,
                        &self.item_id,
                        TranscriptBlobSlot::ToolArguments,
                    );
                    if key == blob_key && key == &expected {
                        Some((
                            TranscriptBlobSlot::ToolArguments,
                            *byte_len,
                            sha256.as_str(),
                        ))
                    } else {
                        None
                    }
                }
                _ => None,
            },
            TranscriptItemPayload::ToolResult(body) => match &body.output {
                PayloadRef::BlobBacked {
                    blob_key: key,
                    byte_len,
                    sha256,
                    ..
                } => {
                    let expected = transcript_blob_storage_key(
                        &self.key,
                        &self.mounted_subject_id,
                        &self.turn_id,
                        &self.item_id,
                        TranscriptBlobSlot::ToolOutput,
                    );
                    if key == blob_key && key == &expected {
                        Some((TranscriptBlobSlot::ToolOutput, *byte_len, sha256.as_str()))
                    } else {
                        None
                    }
                }
                _ => None,
            },
            TranscriptItemPayload::SystemEvent(_) | TranscriptItemPayload::WorkMilestone(_) => None,
        }
    }

    pub fn owned_blob_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        match &self.payload {
            TranscriptItemPayload::UserMessage(body) => {
                if let Some(key) = body.text.blob_key() {
                    keys.push(key.to_string());
                }
                for attachment in &body.attachments {
                    if let TranscriptAttachmentStorage::TranscriptBlob { blob_key } =
                        &attachment.storage
                    {
                        keys.push(blob_key.clone());
                    }
                }
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                if let Some(key) = body.text.blob_key() {
                    keys.push(key.to_string());
                }
                for attachment in &body.attachments {
                    if let TranscriptAttachmentStorage::TranscriptBlob { blob_key } =
                        &attachment.storage
                    {
                        keys.push(blob_key.clone());
                    }
                }
            }
            TranscriptItemPayload::ToolCall(body) => {
                if let Some(key) = body.arguments_json.blob_key() {
                    keys.push(key.to_string());
                }
            }
            TranscriptItemPayload::ToolResult(body) => {
                if let Some(key) = body.output.blob_key() {
                    keys.push(key.to_string());
                }
            }
            TranscriptItemPayload::SystemEvent(_) | TranscriptItemPayload::WorkMilestone(_) => {}
        }
        keys
    }

    /// Converts this item into a minimal `RawDeleted` tombstone while preserving sequence
    /// continuity (`item_seq`, `item_id`, `reply_to_item_id`). Returns the exclusive blob keys
    /// that the caller must physically erase in the same storage transaction.
    pub fn redact_raw_tombstone(&mut self) -> Vec<String> {
        let blobs = self.owned_blob_keys();
        self.lifecycle_state = TranscriptLifecycleState::RawDeleted;
        self.redaction_state = TranscriptRedactionState::RawDeleted;
        match &mut self.payload {
            TranscriptItemPayload::UserMessage(body) => {
                body.text = TextBodyRef::inline(String::new());
                body.attachments.clear();
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                body.text = TextBodyRef::inline(String::new());
                body.attachments.clear();
            }
            TranscriptItemPayload::ToolCall(body) => {
                body.arguments_json = PayloadRef::inline(String::new());
                body.risk_level = None;
            }
            TranscriptItemPayload::ToolResult(body) => {
                body.summary.clear();
                body.output = PayloadRef::inline(String::new());
                body.content_sha256.clear();
                body.duration_ms = None;
            }
            TranscriptItemPayload::SystemEvent(body) => {
                body.summary.clear();
            }
            TranscriptItemPayload::WorkMilestone(body) => {
                body.title.clear();
                body.summary.clear();
                body.artifact_ids.clear();
            }
        }
        blobs
    }

    pub fn permits_post_turn_learning(&self) -> bool {
        if self.synthetic
            || self.external_content
            || self.redaction_state != TranscriptRedactionState::RawAvailable
            || !matches!(
                self.lifecycle_state,
                TranscriptLifecycleState::Active | TranscriptLifecycleState::Archived
            )
        {
            return false;
        }
        match &self.payload {
            TranscriptItemPayload::UserMessage(_) => true,
            TranscriptItemPayload::AssistantMessage(body) => {
                body.settlement == AssistantMessageSettlement::Complete
            }
            TranscriptItemPayload::ToolResult(body) => {
                !body.external_content && body.outcome != ToolResultOutcome::InterruptedOrOrphaned
            }
            TranscriptItemPayload::ToolCall(_) | TranscriptItemPayload::WorkMilestone(_) => true,
            TranscriptItemPayload::SystemEvent(_) => false,
        }
    }
}

fn is_lowercase_hex64(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
