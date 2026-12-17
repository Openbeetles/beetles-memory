use super::model::{
    transcript_attachment_blob_storage_key, transcript_blob_storage_key, PayloadRef, TextBodyRef,
    ToolResultOutcome, TranscriptAttachmentRef, TranscriptAttachmentStorage, TranscriptBlobSlot,
    TranscriptItemPayload, TranscriptItemRecord,
};
use super::*;

const ITEM_VALIDATION_STAGE: &str = "conversation_transcript_item";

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
