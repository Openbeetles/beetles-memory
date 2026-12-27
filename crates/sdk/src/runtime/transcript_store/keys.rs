//! Canonical keys, record envelopes, CAS fences, and archive blob helpers for `transcript_store`.

use bm_core::memory::{ConversationKey, DerivedMemoryRef, SubjectId, TranscriptAttrEnvelope};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) use crate::storage::transcript_index::{catalog_head_key, search_message_manifest_key};

pub(super) const KEY_STAGE: &str = "unified_transcript_store";

pub(crate) fn stable_hash_bytes_hex32(bytes: &[u8]) -> String {
    bm_core::compact_runtime::digest::sha256_bytes_hex32(bytes)
}

fn hash_parts(domain: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in std::iter::once(domain).chain(parts.iter().copied()) {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(crate) fn digest<T: Serialize>(value: &T) -> Result<String> {
    let bytes = serde_json::to_vec(value)
        .map_err(|e| Error::config("conversation_transcript_query_cursor", e.to_string()))?;
    Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
}

pub(crate) fn hash_serializable<T: Serialize>(domain: &str, value: &T) -> Result<String> {
    let bytes = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|e| Error::config("unified_transcript_store_ops", e.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(&bytes);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

pub(crate) fn catalog_state_key(space: &str, subject: &str, channel: Option<&str>) -> String {
    match channel {
        Some(channel) => hash_parts("channel_catalog", &[space, subject, channel]),
        None => hash_parts("subject_catalog", &[space, subject]),
    }
}

pub(crate) fn keyring_key(memory_space_id: &str) -> String {
    hash_parts(
        "conversation_transcript_query_keyring_v1",
        &[memory_space_id],
    )
}

/// 32-char lowercase hex truncated SHA-256 (16 raw bytes / 128-bit collision resistance).
pub(crate) fn term_digest(term: &str) -> String {
    let mut hasher = Sha256::new();
    for part in ["conversation_transcript_search_term_v2", term] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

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
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{byte:02X}");
            }
        }
        out
    };
    format!("{label}{}:{encoded}", encoded.len())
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

pub(crate) fn transcript_owner_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}__subject__{}__",
        key.storage_key(),
        stable_hash_bytes_hex32(mounted_subject_id.as_bytes())
    )
}

pub(crate) fn transcript_attr_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}attr__",
        transcript_owner_storage_key_prefix(key, mounted_subject_id)
    )
}

pub(crate) fn transcript_attr_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    attr: &TranscriptAttrEnvelope,
) -> String {
    format!(
        "{}{}",
        transcript_attr_storage_key_prefix(key, mounted_subject_id),
        stable_hash_bytes_hex32(attr.attr_id.as_bytes())
    )
}

pub(crate) fn transcript_derived_ref_storage_key_prefix(
    key: &ConversationKey,
    mounted_subject_id: &str,
) -> String {
    format!(
        "{}derived_ref__",
        transcript_owner_storage_key_prefix(key, mounted_subject_id)
    )
}

pub(crate) fn transcript_derived_ref_storage_key(
    key: &ConversationKey,
    mounted_subject_id: &str,
    derived: &DerivedMemoryRef,
) -> Result<String> {
    let payload = bm_core::compact_runtime::json::to_string(derived)
        .map_err(|error| Error::config("conversation_transcript_derived_ref", error.to_string()))?;
    Ok(format!(
        "{}{}",
        transcript_derived_ref_storage_key_prefix(key, mounted_subject_id),
        stable_hash_bytes_hex32(payload.as_bytes())
    ))
}

pub(crate) fn validate_derived_ref_matches_key(
    key: &ConversationKey,
    derived: &DerivedMemoryRef,
) -> Result<()> {
    if derived.source.memory_space_id != key.memory_space_id
        || derived.source.channel_id != key.channel_id
        || derived.source.conversation_id != key.conversation_id
    {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref source does not match conversation key",
        ));
    }
    if derived.source.turn_id.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref turn_id must not be empty",
        ));
    }
    if derived.store_key.trim().is_empty() {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref store_key must not be empty",
        ));
    }
    Ok(())
}

pub(crate) fn exact_derived_owner_subject(derived: &DerivedMemoryRef) -> Result<&str> {
    let subject_id = derived
        .subject_id
        .as_deref()
        .or(derived.source.subject_id.as_deref())
        .ok_or_else(|| {
            Error::config(
                "conversation_transcript_derived_ref",
                "derived memory ref requires an exact subject owner",
            )
        })?;
    if derived
        .subject_id
        .as_deref()
        .zip(derived.source.subject_id.as_deref())
        .is_some_and(|(owner, source_owner)| owner != source_owner)
    {
        return Err(Error::config(
            "conversation_transcript_derived_ref",
            "derived memory ref owner and source subject differ",
        ));
    }
    Ok(subject_id)
}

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
                    KEY_STAGE,
                    format!("{name} must be a canonical non-empty identifier"),
                ));
            }
        }
        if self.created_at == 0 {
            return Err(Error::config_code(KEY_STAGE, "created_at_must_be_positive"));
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

/// Parses and validates a 7-segment exclusive per-item transcript blob key.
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

pub(crate) fn is_valid_transcript_blob_key(key: &str) -> bool {
    parse_transcript_blob_key(key).is_some()
}

pub(crate) use super::catalog_state::{
    message_locators, CatalogAccumulator, TranscriptCatalogState,
};
