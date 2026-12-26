use bm_core::memory::{
    ConversationKey, ConversationMeta, SubjectId, TranscriptItemRecord, TranscriptTurnHeader,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::schema::StoreJsonDecoderKind;

pub(crate) const CONVERSATION_META_NAMESPACE: &str = "conversation_meta";
pub(crate) const CONVERSATION_TRANSCRIPT_TURN_NAMESPACE: &str = "conversation_transcript_turn";
pub(crate) const CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE: &str = "conversation_transcript_item";
pub(crate) const GATEWAY_RESPONSE_TURN_MAP_NAMESPACE: &str = "gateway_response_turn_map";
pub(crate) const CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE: &str = "conversation_transcript_blob";

const STAGE: &str = "unified_transcript_store";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GatewayResponseTurnMapRecord {
    pub response_id: String,
    pub key: ConversationKey,
    pub mounted_subject_id: SubjectId,
    pub turn_id: String,
    pub created_at: u64,
}

impl GatewayResponseTurnMapRecord {
    pub(crate) fn storage_key(&self) -> String {
        Self::storage_key_for(
            &self.key.memory_space_id,
            &self.mounted_subject_id,
            &self.response_id,
        )
    }

    pub(crate) fn scope_prefix(memory_space_id: &str, mounted_subject_id: &str) -> String {
        format!(
            "{}__{}__resp:",
            encode_labeled("subject", mounted_subject_id),
            encode_labeled("ms", memory_space_id),
        )
    }

    pub(crate) fn storage_key_for(
        memory_space_id: &str,
        mounted_subject_id: &str,
        response_id: &str,
    ) -> String {
        let mut hasher = Sha256::new();
        for part in [
            "gateway_response_turn_map_v1",
            memory_space_id,
            mounted_subject_id,
            response_id,
        ] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part.as_bytes());
        }
        format!(
            "{}{:x}",
            Self::scope_prefix(memory_space_id, mounted_subject_id),
            hasher.finalize()
        )
    }

    pub(crate) fn validate(&self) -> Result<()> {
        self.key.validate()?;
        for (name, value) in [
            ("response_id", self.response_id.as_str()),
            ("mounted_subject_id", self.mounted_subject_id.as_str()),
            ("turn_id", self.turn_id.as_str()),
        ] {
            if value.is_empty()
                || value.len() > 256
                || value.trim() != value
                || value.chars().any(char::is_control)
            {
                return Err(Error::config(
                    STAGE,
                    format!("{name} must be a canonical non-empty identifier"),
                ));
            }
        }
        if self.created_at == 0 {
            return Err(Error::config_code(STAGE, "created_at_must_be_positive"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedTranscriptBlobKey {
    pub subject_id: String,
    pub key: ConversationKey,
    pub turn_id: String,
    pub item_id: String,
    pub slot: String,
}

fn percent_decode_key_component(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            let b = bytes[i];
            if !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')) {
                return None;
            }
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn take_labeled_segment<'a>(cursor: &'a str, expected_label: &str) -> Option<(&'a str, &'a str)> {
    let rest = cursor.strip_prefix(expected_label)?;
    let (len_str, after_colon) = rest.split_once(':')?;
    let expected_len = len_str.parse::<usize>().ok()?;
    if expected_len == 0 || after_colon.len() < expected_len {
        return None;
    }
    let (payload, tail) = after_colon.split_at(expected_len);
    if !payload
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'%'))
    {
        return None;
    }
    Some((payload, tail))
}

/// Parses and validates a Store v32 exclusive per-item blob key produced by
/// `bm_core::memory::transcript_blob_storage_key` (7 segments).
pub(crate) fn parse_transcript_blob_key(key: &str) -> Option<ParsedTranscriptBlobKey> {
    if key.is_empty() || key.trim() != key || key.chars().any(char::is_control) {
        return None;
    }
    let (subject_enc, tail) = take_labeled_segment(key, "subject")?;
    let tail = tail.strip_prefix("__")?;
    let (ms_enc, tail) = take_labeled_segment(tail, "ms")?;
    let tail = tail.strip_prefix("__")?;
    let (ch_enc, tail) = take_labeled_segment(tail, "ch")?;
    let tail = tail.strip_prefix("__")?;
    let (cv_enc, tail) = take_labeled_segment(tail, "cv")?;
    let tail = tail.strip_prefix("__")?;
    let (turn_enc, tail) = take_labeled_segment(tail, "turn")?;
    let tail = tail.strip_prefix("__")?;
    let (item_enc, tail) = take_labeled_segment(tail, "item")?;
    let tail = tail.strip_prefix("__")?;
    let (slot_enc, tail) = take_labeled_segment(tail, "slot")?;

    let slot = percent_decode_key_component(slot_enc)?;
    if !tail.is_empty()
        || !matches!(
            slot.as_str(),
            "text_body" | "tool_arguments" | "tool_output"
        )
    {
        return None;
    }

    let subject_id = percent_decode_key_component(subject_enc)?;
    let ms = percent_decode_key_component(ms_enc)?;
    let ch = percent_decode_key_component(ch_enc)?;
    let cv = percent_decode_key_component(cv_enc)?;
    let turn_id = percent_decode_key_component(turn_enc)?;
    let item_id = percent_decode_key_component(item_enc)?;
    let conv_key = ConversationKey::new(ms, ch, cv).ok()?;
    Some(ParsedTranscriptBlobKey {
        subject_id,
        key: conv_key,
        turn_id,
        item_id,
        slot,
    })
}

/// Encodes one labeled key segment for unified transcript storage keys.
pub(crate) fn encode_labeled(label: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    let encoded = if trimmed.is_empty() {
        "_".to_string()
    } else {
        let mut out = String::with_capacity(trimmed.len());
        for byte in trimmed.bytes() {
            let ch = byte as char;
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                out.push(ch);
            } else {
                out.push('%');
                out.push_str(&format!("{byte:02X}"));
            }
        }
        out
    };
    format!("{label}{}:{encoded}", encoded.len())
}

pub(crate) fn is_valid_transcript_blob_key(key: &str) -> bool {
    parse_transcript_blob_key(key).is_some()
}

pub(crate) fn scoped_task_run_key(space_id: &str, subject_id: &str, run_id: &str) -> String {
    format!(
        "{}__{}__{}",
        encode_labeled("ms", space_id),
        encode_labeled("subject", subject_id),
        encode_labeled("run", run_id),
    )
}

pub(crate) fn scoped_task_artifact_prefix(
    space_id: &str,
    subject_id: &str,
    run_id: &str,
) -> String {
    format!(
        "{}__{}__{}__",
        encode_labeled("ms", space_id),
        encode_labeled("subject", subject_id),
        encode_labeled("run", run_id),
    )
}

pub(crate) fn scoped_task_artifact_key(
    space_id: &str,
    subject_id: &str,
    run_id: &str,
    artifact_id: &str,
) -> String {
    format!(
        "{}{}",
        scoped_task_artifact_prefix(space_id, subject_id, run_id),
        encode_labeled("art", artifact_id),
    )
}

pub(crate) fn scoped_task_learning_key(
    space_id: &str,
    subject_id: &str,
    learning_id: &str,
) -> String {
    format!(
        "{}__{}__{}",
        encode_labeled("ms", space_id),
        encode_labeled("subject", subject_id),
        encode_labeled("learning", learning_id),
    )
}

pub(crate) fn validate_conversation_meta(
    key: &str,
    meta: &ConversationMeta,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    meta.validate()
        .map_err(|error| invalid(error.to_string()))?;
    if meta.storage_key() != key {
        return Err(invalid(
            "conversation_meta physical key mismatch".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_transcript_turn_header(
    key: &str,
    header: &TranscriptTurnHeader,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    header
        .validate_header()
        .map_err(|error| invalid(error.to_string()))?;
    if header.storage_key() != key {
        return Err(invalid(
            "conversation_transcript_turn physical key mismatch".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_unified_transcript_json(
    decoder: StoreJsonDecoderKind,
    key: &str,
    value: &serde_json::Value,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    match decoder {
        StoreJsonDecoderKind::ConversationMeta => {
            let meta: ConversationMeta = bm_core::compact_runtime::json::from_value_ref(&value)
                .map_err(|error| invalid(error.to_string()))?;
            validate_conversation_meta(key, &meta, invalid)
        }
        StoreJsonDecoderKind::ConversationTranscriptTurnHeader => {
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(&value)
                    .map_err(|error| invalid(error.to_string()))?;
            validate_transcript_turn_header(key, &header, invalid)
        }
        StoreJsonDecoderKind::ConversationTranscriptItem => {
            let item: TranscriptItemRecord = bm_core::compact_runtime::json::from_value_ref(&value)
                .map_err(|error| invalid(error.to_string()))?;
            item.validate_item()
                .map_err(|error| invalid(error.to_string()))?;
            if item.storage_key() != key {
                return Err(invalid(
                    "conversation_transcript_item physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        StoreJsonDecoderKind::GatewayResponseTurnMap => {
            let record: GatewayResponseTurnMapRecord =
                bm_core::compact_runtime::json::from_value_ref(&value)
                    .map_err(|error| invalid(error.to_string()))?;
            record
                .validate()
                .map_err(|error| invalid(error.to_string()))?;
            if record.storage_key() != key {
                return Err(invalid(
                    "gateway_response_turn_map physical key mismatch".to_string(),
                ));
            }
            Ok(())
        }
        _ => Err(invalid(
            "unsupported unified transcript decoder".to_string(),
        )),
    }
}

pub(crate) struct ScopedTranscriptBlobPlan {
    pub deleted_keys: std::collections::BTreeSet<String>,
}

pub(crate) fn plan_scoped_transcript_blob_replace(
    before_docs: &[crate::StoreSnapshotJsonDoc],
    after_docs: &[crate::StoreSnapshotJsonDoc],
    incoming_transcript_blobs: &[crate::store_internal::snapshot::StoreSnapshotBlob],
) -> Result<ScopedTranscriptBlobPlan> {
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;
    let mut deleted_keys = BTreeSet::new();
    for doc in before_docs {
        if doc.namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
            let item: TranscriptItemRecord =
                bm_core::compact_runtime::json::from_value_ref(&doc.value)
                    .map_err(|e| Error::config(STAGE, e.to_string()))?;
            for blob_key in item.owned_blob_keys() {
                deleted_keys.insert(blob_key);
            }
        }
    }
    let expected_owners = scoped_transcript_blob_owners(after_docs)?;
    let mut provided = BTreeSet::new();
    for blob in incoming_transcript_blobs {
        if blob.namespace != CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE
            || !is_valid_transcript_blob_key(&blob.key)
            || !provided.insert(blob.key.clone())
        {
            return Err(Error::config(
                "store_scoped_transcript_blob",
                "incoming transcript blob is malformed, duplicate, or unreferenced",
            ));
        }
        let Some((expected_len, expected_sha)) = expected_owners.get(&blob.key) else {
            return Err(Error::config(
                "store_scoped_transcript_blob",
                "incoming transcript blob is malformed, duplicate, or unreferenced",
            ));
        };
        let len = usize::try_from(*expected_len).unwrap_or(usize::MAX);
        let actual_sha = format!("{:x}", Sha256::digest(&blob.value));
        if blob.value.len() != len || actual_sha != *expected_sha {
            return Err(Error::config(
                "store_scoped_transcript_blob",
                "incoming transcript blob bytes differ from their item digest",
            ));
        }
    }
    if provided.len() != expected_owners.len() {
        return Err(Error::config(
            "store_scoped_transcript_blob",
            "missing transcript blob referenced by restored item",
        ));
    }
    Ok(ScopedTranscriptBlobPlan { deleted_keys })
}

pub(crate) fn scoped_transcript_blob_owners(
    docs: &[crate::StoreSnapshotJsonDoc],
) -> Result<std::collections::BTreeMap<String, (u64, String)>> {
    use bm_core::memory::{
        PayloadRef, TextBodyRef, TranscriptItemPayload, TranscriptLifecycleState,
    };
    let mut owners = std::collections::BTreeMap::new();
    for doc in docs {
        if doc.namespace != CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
            continue;
        }
        let item: TranscriptItemRecord = bm_core::compact_runtime::json::from_value_ref(&doc.value)
            .map_err(|e| Error::config(STAGE, e.to_string()))?;
        if item.lifecycle_state == TranscriptLifecycleState::RawDeleted {
            continue;
        }
        let mut insert_owner = |blob_key: &str, byte_len: u64, sha256: &str| -> Result<()> {
            if !is_valid_transcript_blob_key(blob_key) {
                return Err(Error::config_code(
                    STAGE,
                    "invalid_conversation_transcript_blob_key",
                ));
            }
            if owners
                .insert(blob_key.to_string(), (byte_len, sha256.to_string()))
                .is_some()
            {
                return Err(Error::config_code(
                    STAGE,
                    "duplicate_conversation_transcript_blob_owner",
                ));
            }
            Ok(())
        };
        match &item.payload {
            TranscriptItemPayload::UserMessage(body) => {
                if let TextBodyRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.text
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::AssistantMessage(body) => {
                if let TextBodyRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.text
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::ToolCall(body) => {
                if let PayloadRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.arguments_json
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::ToolResult(body) => {
                if let PayloadRef::BlobBacked {
                    blob_key,
                    byte_len,
                    sha256,
                    ..
                } = &body.output
                {
                    insert_owner(blob_key, *byte_len, sha256)?;
                }
            }
            TranscriptItemPayload::SystemEvent(_) | TranscriptItemPayload::WorkMilestone(_) => {}
        }
    }
    Ok(owners)
}

pub(crate) fn collect_settled_v32_transcript_blobs_under_fence(
    docs: &[crate::StoreSnapshotJsonDoc],
    capacity: crate::StoreCapacityBudget,
    mut read_blob: impl FnMut(&str, usize) -> Result<Option<Vec<u8>>>,
) -> Result<Vec<crate::store_internal::snapshot::StoreSnapshotBlob>> {
    use sha2::{Digest, Sha256};
    let settled_turns: std::collections::BTreeSet<(String, String, String, String, String)> = docs
        .iter()
        .filter(|doc| doc.namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE)
        .filter_map(|doc| {
            bm_core::compact_runtime::json::from_value_ref::<TranscriptTurnHeader>(&doc.value).ok()
        })
        .filter(|header| !header.turn_phase.is_open())
        .map(|h| {
            (
                h.key.memory_space_id,
                h.mounted_subject_id,
                h.key.channel_id,
                h.key.conversation_id,
                h.turn_id,
            )
        })
        .collect();
    let settled_items: Vec<crate::StoreSnapshotJsonDoc> = docs
        .iter()
        .filter(|doc| doc.namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE)
        .filter(|doc| {
            bm_core::compact_runtime::json::from_value_ref::<TranscriptItemRecord>(&doc.value)
                .ok()
                .is_some_and(|item| {
                    settled_turns.contains(&(
                        item.key.memory_space_id,
                        item.mounted_subject_id,
                        item.key.channel_id,
                        item.key.conversation_id,
                        item.turn_id,
                    ))
                })
        })
        .cloned()
        .collect();
    let owners = scoped_transcript_blob_owners(&settled_items)?;
    let mut remaining = capacity.blob_max_bytes;
    let mut blobs = Vec::with_capacity(owners.len());
    for (key, (byte_len, expected_sha)) in &owners {
        let len = usize::try_from(*byte_len).unwrap_or(usize::MAX);
        if len > remaining {
            return Err(Error::config(
                "store_scoped_transcript_blob",
                "selected transcript blobs exceed pinned read budget",
            ));
        }
        let value = read_blob(key, remaining)?.ok_or_else(|| {
            Error::config(
                "store_scoped_transcript_blob",
                "settled transcript item is missing its exclusive blob",
            )
        })?;
        let actual_sha = format!("{:x}", Sha256::digest(&value));
        if value.len() != len || actual_sha != *expected_sha {
            return Err(Error::config(
                "store_scoped_transcript_blob",
                "transcript blob bytes differ from their item digest",
            ));
        }
        remaining = remaining.saturating_sub(value.len());
        blobs.push(crate::store_internal::snapshot::StoreSnapshotBlob {
            namespace: CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE.into(),
            key: key.clone(),
            value,
        });
    }
    Ok(blobs)
}

pub(crate) fn scrub_open_v32_turns_from_snapshot(
    snapshot: &mut crate::StoreSnapshot,
) -> Result<()> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut settled_turns = BTreeSet::new();
    let mut settled_max_item_seq: BTreeMap<(String, String, String, String), u64> = BTreeMap::new();
    let mut retained_docs = Vec::with_capacity(snapshot.json_docs.len());
    for doc in std::mem::take(&mut snapshot.json_docs) {
        if doc.namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
            let header: TranscriptTurnHeader =
                bm_core::compact_runtime::json::from_value_ref(&doc.value)
                    .map_err(|e| Error::config(STAGE, e.to_string()))?;
            if header.turn_phase.is_open() {
                continue;
            }
            let conv = (
                header.key.memory_space_id.clone(),
                header.mounted_subject_id.clone(),
                header.key.channel_id.clone(),
                header.key.conversation_id.clone(),
            );
            let entry = settled_max_item_seq.entry(conv.clone()).or_insert(0);
            *entry = (*entry).max(header.last_item_seq);
            settled_turns.insert((conv.0, conv.1, conv.2, conv.3, header.turn_id));
        }
        retained_docs.push(doc);
    }
    let mut final_docs = Vec::with_capacity(retained_docs.len());
    for mut doc in retained_docs {
        if doc.namespace == CONVERSATION_TRANSCRIPT_ITEM_NAMESPACE {
            let item: TranscriptItemRecord =
                bm_core::compact_runtime::json::from_value_ref(&doc.value)
                    .map_err(|e| Error::config(STAGE, e.to_string()))?;
            let id = (
                item.key.memory_space_id,
                item.mounted_subject_id,
                item.key.channel_id,
                item.key.conversation_id,
                item.turn_id,
            );
            if !settled_turns.contains(&id) {
                continue;
            }
        } else if doc.namespace == CONVERSATION_META_NAMESPACE {
            let mut meta: ConversationMeta =
                bm_core::compact_runtime::json::from_value_ref(&doc.value)
                    .map_err(|e| Error::config(STAGE, e.to_string()))?;
            if meta.active_turn_id.is_some() || meta.last_turn_seq > meta.last_settled_turn_seq {
                let conv = (
                    meta.key.memory_space_id.clone(),
                    meta.mounted_subject_id.clone(),
                    meta.key.channel_id.clone(),
                    meta.key.conversation_id.clone(),
                );
                meta.active_turn_id = None;
                meta.last_turn_seq = meta.last_settled_turn_seq;
                meta.last_item_seq = settled_max_item_seq.get(&conv).copied().unwrap_or(0);
                doc.value = bm_core::compact_runtime::json::to_value(&meta)
                    .map_err(|e| Error::config(STAGE, e.to_string()))?;
            }
        }
        final_docs.push(doc);
    }
    snapshot.json_docs = final_docs;
    let owners = scoped_transcript_blob_owners(&snapshot.json_docs)?;
    snapshot.blobs.retain(|blob| {
        blob.namespace != CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE || owners.contains_key(&blob.key)
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store_internal::message_index::MessageIndexRow;
    use crate::store_internal::schema::{
        admit_store_json_document, classify_store_blob_address, classify_store_json_address,
        StoreAddressAdmission, StoreBlobDecoderKind,
    };
    use bm_core::budget::{
        compile_runtime_budget, RuntimeBudgetInput, RuntimeStoreMedium, StaticPlatformManifest,
        TranscriptGovernanceBudget,
    };
    use bm_core::feature_gate::{ProfileId, TargetFeature};
    use bm_core::memory::authorization::LearningControls;
    use bm_core::memory::{
        admit_turn_items_batch, settle_turn_header, transcript_blob_storage_key, ActorAttribution,
        AssistantMessageSettlement, ConversationLifecycleState, IngressKind, MemoryTurnProtocol,
        MemoryTurnSource, ToolResultOutcome, TranscriptBlobSlot, TranscriptItemInput,
        TranscriptLifecycleState, TranscriptRedactionState, TurnPhase, TurnTerminalStatus,
        WorkMilestonePhase,
    };
    use bm_core::orchestrator::PressureLevel;
    use bm_core::resource::{
        RuntimeResourceProbeSource, RuntimeResourceSnapshot, RuntimeResourceUnavailableReason,
    };

    fn full_budget(profile: ProfileId) -> TranscriptGovernanceBudget {
        let medium = if profile.target() == TargetFeature::Esp {
            RuntimeStoreMedium::EmbeddedFlash
        } else {
            RuntimeStoreMedium::VolatileMemory
        };
        let manifest = StaticPlatformManifest::for_profile(profile, medium);
        let mut snapshot = RuntimeResourceSnapshot::unavailable(
            100,
            RuntimeResourceProbeSource::StaticManifest,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        );
        snapshot.unavailable_reason = None;
        snapshot.stale = false;
        snapshot.ttl_ms = 30_000;
        snapshot.available_parallelism = Some(16);
        snapshot.pressure = PressureLevel::Normal;
        snapshot.memory_total_bytes = Some(manifest.memory_floor_bytes.saturating_mul(4));
        snapshot.memory_available_bytes = Some(manifest.memory_floor_bytes.saturating_mul(3));
        snapshot.storage_total_bytes = Some(manifest.storage_floor_bytes.saturating_mul(4));
        snapshot.storage_available_bytes = Some(manifest.storage_floor_bytes.saturating_mul(3));
        compile_runtime_budget(RuntimeBudgetInput {
            profile,
            resource_snapshot: snapshot,
            static_platform_manifest: manifest,
            provider_model_context_limit: None,
        })
        .transcript_governance_budget
    }

    fn sample_header() -> TranscriptTurnHeader {
        TranscriptTurnHeader {
            key: ConversationKey::new("space-u2", "native.host", "conv-u2").unwrap(),
            mounted_subject_id: "subject-qingchuan".to_string(),
            turn_id: "turn-1".to_string(),
            turn_seq: 1,
            first_item_seq: 0,
            last_item_seq: 0,
            item_count: 0,
            turn_phase: TurnPhase::Open,
            lifecycle_state: TranscriptLifecycleState::Active,
            redaction_state: TranscriptRedactionState::RawAvailable,
            parent_turn_id: None,
            supersedes_turn_id: None,
            open_tool_call_ids: Vec::new(),
            open_seen_tool_call_ids: Vec::new(),
            open_tool_result_digests: Vec::new(),
            actor: ActorAttribution::for_subject("subject-qingchuan"),
            source: MemoryTurnSource {
                ingress: IngressKind::User,
                channel: "native.host".to_string(),
                provider: Some("native".to_string()),
                protocol: MemoryTurnProtocol::Native,
                endpoint: None,
                model_alias: None,
                model_resolved: None,
                request_id: None,
                client_conversation_hint: None,
            },
            source_scope: None,
            mounted_relationship_id: Some("rel-owner".to_string()),
            learning_ceiling: LearningControls::STANDARD,
            factual_admission_revision: 1,
            canonical_turn_digest: None,
            external_content_used: false,
            external_content_manifest: None,
            perception_source_uses: Vec::new(),
            execution_observation: None,
            host_refs: Vec::new(),
            learning_evidence: None,
            selection_receipt_id: None,
            created_at: 100,
            updated_at: 100,
            settled_at: None,
            settled_summary: None,
        }
    }

    #[test]
    fn v32_schema_admits_valid_records_and_rejects_mismatched_or_shared_blob_keys() {
        let key = ConversationKey::new("space-u2", "native.host", "conv-u2").unwrap();
        let meta = ConversationMeta {
            source_scope: None,
            key: key.clone(),
            mounted_subject_id: "subject-qingchuan".to_string(),
            title: Some("Architecture Review".to_string()),
            external_thread_id: Some("ext-1".to_string()),
            lifecycle: ConversationLifecycleState::Active,
            active_turn_id: None,
            last_execution_observation_turn_id: None,
            last_turn_seq: 0,
            last_settled_turn_seq: 0,
            last_item_seq: 0,
            revision: 1,
            created_at: 100,
            updated_at: 100,
        };
        assert_eq!(
            classify_store_json_address(CONVERSATION_META_NAMESPACE, &meta.storage_key()).unwrap(),
            StoreAddressAdmission::Active(StoreJsonDecoderKind::ConversationMeta)
        );
        let meta_val = serde_json::to_value(&meta).unwrap();
        admit_store_json_document(
            CONVERSATION_META_NAMESPACE,
            &meta.storage_key(),
            &meta_val,
            "test",
        )
        .unwrap();
        assert!(admit_store_json_document(
            CONVERSATION_META_NAMESPACE,
            "wrong-key",
            &meta_val,
            "test"
        )
        .is_err());

        let resp_map = GatewayResponseTurnMapRecord {
            response_id: "resp_123".to_string(),
            key: key.clone(),
            mounted_subject_id: "subject-qingchuan".to_string(),
            turn_id: "turn-1".to_string(),
            created_at: 100,
        };
        let resp_val = serde_json::to_value(&resp_map).unwrap();
        admit_store_json_document(
            GATEWAY_RESPONSE_TURN_MAP_NAMESPACE,
            &resp_map.storage_key(),
            &resp_val,
            "test",
        )
        .unwrap();

        let exclusive_blob = transcript_blob_storage_key(
            &key,
            "subject-qingchuan",
            "turn-1",
            "item-1",
            TranscriptBlobSlot::TextBody,
        );
        assert_eq!(
            classify_store_blob_address(
                CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
                &exclusive_blob,
                Some(b"hello")
            )
            .unwrap(),
            StoreAddressAdmission::Active(StoreBlobDecoderKind::ConversationTranscriptBlob)
        );
        // Reject content-addressed, retired attachment-slot, or malformed blob keys.
        assert!(classify_store_blob_address(
            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            Some(b"hello")
        )
        .is_err());
        let retired_7seg = exclusive_blob.replace(
            &encode_labeled("slot", "text_body"),
            &encode_labeled("slot", "attachment"),
        );
        assert_ne!(retired_7seg, exclusive_blob);
        let retired_8seg = format!("{retired_7seg}__{}", encode_labeled("att", "att-1"));
        assert!(parse_transcript_blob_key(&retired_7seg).is_none());
        assert!(parse_transcript_blob_key(&retired_8seg).is_none());
        assert!(!is_valid_transcript_blob_key(&retired_7seg));
        assert!(!is_valid_transcript_blob_key(&retired_8seg));
        assert!(classify_store_blob_address(
            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
            &retired_7seg,
            Some(b"hello")
        )
        .is_err());
        assert!(classify_store_blob_address(
            CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE,
            &retired_8seg,
            Some(b"hello")
        )
        .is_err());
    }

    #[test]
    fn profile_bounded_message_index_skips_tools_synthetic_and_esp() {
        let desktop = full_budget(ProfileId::DesktopMacosEmbeddedSdk);
        let esp = full_budget(ProfileId::EspEmbeddedSdk);
        let mut header = sample_header();
        let batch = admit_turn_items_batch(
            &mut header,
            &[
                TranscriptItemInput::UserMessage {
                    text: "search alpha keyword".to_string(),
                    attachments: Vec::new(),
                    steering: false,
                    observed_at: 101,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
                TranscriptItemInput::ToolCall {
                    call_id: "c1".to_string(),
                    tool_name: "grep".to_string(),
                    arguments_json: r#"{"q":"secret_tool_arg"}"#.to_string(),
                    risk_level: None,
                    observed_at: 102,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::ToolResult {
                    call_id: "c1".to_string(),
                    tool_name: "grep".to_string(),
                    outcome: ToolResultOutcome::Succeeded,
                    summary: "found".to_string(),
                    output: "secret_tool_output".to_string(),
                    exit_code: Some(0),
                    duration_ms: None,
                    external_content: false,
                    external_spill_hint: None,
                    observed_at: 103,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::WorkMilestone {
                    run_id: "run-1".to_string(),
                    phase: WorkMilestonePhase::Completed,
                    title: "done".to_string(),
                    summary: "milestone".to_string(),
                    artifact_ids: Vec::new(),
                    observed_at: 104,
                    reply_to_item_id: None,
                    actor: None,
                },
                TranscriptItemInput::AssistantMessage {
                    text: "assistant beta reply".to_string(),
                    attachments: Vec::new(),
                    settlement: AssistantMessageSettlement::Complete,
                    observed_at: 105,
                    reply_to_item_id: None,
                    actor: None,
                    external_content: false,
                },
            ],
            1,
            &[],
            &[],
            &desktop,
            105,
        )
        .unwrap();
        let actor = header.actor.clone();
        let orphans = settle_turn_header(
            &mut header,
            &batch.items,
            TurnTerminalStatus::Completed,
            106,
            &actor,
        )
        .unwrap();
        assert!(orphans.is_empty());

        let rows =
            MessageIndexRow::for_turn_header_and_items(&header, &batch.items, &desktop).unwrap();
        assert_eq!(rows.len(), 2);
        for row in &rows {
            row.validate(&row.key()).unwrap();
            assert!(!row.terms.is_empty());
            assert!(row.terms.iter().all(|t| t.len() == 32));
        }

        // ESP has transcript_index_max_bytes == 0 -> produces 0 rows.
        let esp_rows =
            MessageIndexRow::for_turn_header_and_items(&header, &batch.items, &esp).unwrap();
        assert!(esp_rows.is_empty());
    }

    #[cfg(feature = "sqlite-store")]
    #[test]
    fn sqlite_v32_installs_all_new_partial_indexes_and_16_byte_blob_terms() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        crate::store_internal::sqlite::install_schema_for_test(&db).unwrap();
        for expected_index in [
            "bm_v33_turn_scope_sequence",
            "bm_v33_turn_disclosure_learning",
            "bm_catalog_scope",
            "bm_messages_scope_time",
            "bm_procedural_feedback_jobs_scope",
        ] {
            let exists: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name=?1)",
                    [expected_index],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(exists, "missing SQLite v33 index: {expected_index}");
        }
        let legacy_exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name='bm_turn_scope_sequence')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            !legacy_exists,
            "legacy bm_turn_scope_sequence index must be retired in v33"
        );

        // Insert a v32 MessageIndexRow and confirm trigger materializes 16-byte BLOB terms.
        let desktop = full_budget(ProfileId::DesktopMacosEmbeddedSdk);
        let mut header = sample_header();
        let batch = admit_turn_items_batch(
            &mut header,
            &[TranscriptItemInput::UserMessage {
                text: "sqlite compact term blob check".to_string(),
                attachments: Vec::new(),
                steering: false,
                observed_at: 200,
                reply_to_item_id: None,
                actor: None,
                external_content: false,
            }],
            1,
            &[],
            &[],
            &desktop,
            200,
        )
        .unwrap();
        let actor = header.actor.clone();
        settle_turn_header(
            &mut header,
            &batch.items,
            TurnTerminalStatus::Completed,
            201,
            &actor,
        )
        .unwrap();
        let rows =
            MessageIndexRow::for_turn_header_and_items(&header, &batch.items, &desktop).unwrap();
        let row = &rows[0];
        let raw = serde_json::to_string(row).unwrap();
        db.execute(
            "INSERT INTO bm_kv_rows(namespace,key,value_json,born,removed) VALUES('conversation_message_index',?1,?2,1,9223372036854775807)",
            rusqlite::params![row.key(), raw],
        )
        .unwrap();
        let (count, blob_count): (i64, i64) = db
            .query_row(
                "SELECT COUNT(*), SUM(CASE WHEN typeof(term)='blob' AND length(term)=16 THEN 1 ELSE 0 END) FROM bm_transcript_terms",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(count as usize, row.terms.len());
        assert_eq!(blob_count, count);
    }
}
