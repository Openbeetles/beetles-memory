//! Authenticated transcript continuation cursors and mount-scoped signing keys.
//!
//! Compiled on BOTH `target-esp` and non-ESP targets: zero `serde_json::Value` or
//! `MemoryStorage` dependency, with `#[inline(never)]` heap-boxed decode for ESP stack budgets.

use bm_core::{Error, Result};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct CatalogSeekKey {
    pub updated_at: u64,
    pub conversation_id: String,
    pub channel_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranscriptQueryKeyringV1 {
    pub schema_version: u32,
    pub memory_space_id: String,
    pub incarnation: String,
    pub current: TranscriptQuerySigningKeyV1,
    pub previous: Option<TranscriptQuerySigningKeyV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranscriptQuerySigningKeyV1 {
    pub key_id: String,
    pub key_hex: String,
    pub created_at: u64,
    pub expires_at: u64,
}

impl TranscriptQueryKeyringV1 {
    pub(crate) fn validate_for_memory_space(&self, memory_space_id: &str) -> Result<()> {
        let valid_sha256 = |value: &str| {
            value.len() == 71
                && value.starts_with("sha256:")
                && value[7..]
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        let valid_key = |key: &TranscriptQuerySigningKeyV1| {
            valid_sha256(&key.key_id)
                && key.key_hex.len() == 64
                && key
                    .key_hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                && key.created_at > 0
                && key.expires_at > key.created_at
        };
        if self.schema_version != TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION
            || self.memory_space_id != memory_space_id
            || !valid_sha256(&self.incarnation)
            || !valid_key(&self.current)
            || self.previous.as_ref().is_some_and(|previous| {
                !valid_key(previous) || previous.key_id == self.current.key_id
            })
        {
            return Err(Error::config(
                "conversation_transcript_query_cursor",
                "query keyring is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranscriptSearchPosition {
    pub score: u32,
    pub observed_at: u64,
    pub turn_sequence: u64,
    pub message_sequence: u64,
    pub message_id: String,
    pub channel: String,
    pub conversation: String,
    pub turn_id: String,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranscriptQueryCursorClaimsV1 {
    pub schema_version: u32,
    pub key_id: String,
    pub kind: String,
    pub direction: String,
    pub query_digest: String,
    pub lifecycle: String,
    pub view_context: String,
    pub limit: usize,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub channel_id: String,
    pub conversation_id: String,
    pub head_revision: u64,
    pub head_digest: String,
    pub snapshot_upper_bound: u64,
    pub content_generation: u64,
    pub index_generation: u64,
    pub position: u64,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub item_position: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_after: Option<CatalogSeekKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_after: Option<TranscriptSearchPosition>,
    pub incarnation: String,
    pub issued_at: u64,
    pub expires_at: u64,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

fn hex_decode(encoded: &str) -> Result<Vec<u8>> {
    fn nibble(value: u8) -> Option<u8> {
        match value {
            b'0'..=b'9' => Some(value - b'0'),
            b'a'..=b'f' => Some(value - b'a' + 10),
            _ => None,
        }
    }
    let bytes = encoded.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(Error::config(
            "conversation_transcript_query_cursor",
            "cursor hex payload is invalid",
        ));
    }
    bytes
        .chunks_exact(2)
        .map(|pair| {
            let high = nibble(pair[0]).ok_or_else(|| {
                Error::config(
                    "conversation_transcript_query_cursor",
                    "cursor hex payload is invalid",
                )
            })?;
            let low = nibble(pair[1]).ok_or_else(|| {
                Error::config(
                    "conversation_transcript_query_cursor",
                    "cursor hex payload is invalid",
                )
            })?;
            Ok((high << 4) | low)
        })
        .collect()
}

fn cursor_mac(key_hex: &str, payload: &[u8]) -> Result<Hmac<Sha256>> {
    let key = hex_decode(key_hex)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(|_| {
        Error::config(
            "conversation_transcript_query_cursor",
            "cursor signing key is invalid",
        )
    })?;
    mac.update(b"beetle_memory_transcript_query_cursor_v1");
    mac.update(&(payload.len() as u64).to_be_bytes());
    mac.update(payload);
    Ok(mac)
}

pub(crate) fn encode_cursor(
    keyring: &TranscriptQueryKeyringV1,
    claims: &TranscriptQueryCursorClaimsV1,
) -> Result<bm_core::memory::TranscriptQueryCursor> {
    if claims.schema_version != TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION
        || claims.key_id != keyring.current.key_id
        || claims.incarnation != keyring.incarnation
        || claims.issued_at == 0
        || claims.expires_at <= claims.issued_at
        || claims.expires_at > keyring.current.expires_at
    {
        return Err(Error::config(
            "conversation_transcript_query_cursor",
            "cursor claims do not match the active signing authority",
        ));
    }
    let payload = bm_core::compact_runtime::json::to_vec(claims).map_err(|error| {
        Error::config("conversation_transcript_query_cursor", error.to_string())
    })?;
    bm_core::memory::TranscriptQueryCursor::try_from_encoded(format!(
        "btq1:{}.{}",
        hex_encode(&payload),
        hex_encode(
            &cursor_mac(&keyring.current.key_hex, &payload)?
                .finalize()
                .into_bytes()
        ),
    ))
}

#[cfg(not(feature = "target-esp"))]
pub(crate) fn decode_cursor(
    keyring: &TranscriptQueryKeyringV1,
    cursor: &bm_core::memory::TranscriptQueryCursor,
) -> Result<TranscriptQueryCursorClaimsV1> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    Ok(*decode_cursor_at(keyring, cursor, now)?)
}

#[inline(never)]
pub(crate) fn decode_cursor_at(
    keyring: &TranscriptQueryKeyringV1,
    cursor: &bm_core::memory::TranscriptQueryCursor,
    now: u64,
) -> Result<Box<TranscriptQueryCursorClaimsV1>> {
    let encoded = cursor.as_str().strip_prefix("btq1:").ok_or_else(|| {
        Error::config(
            "conversation_transcript_query_cursor",
            "cursor prefix is invalid",
        )
    })?;
    let (payload_hex, supplied_tag) = encoded.rsplit_once('.').ok_or_else(|| {
        Error::config(
            "conversation_transcript_query_cursor",
            "cursor authentication tag is missing",
        )
    })?;
    let payload = hex_decode(payload_hex)?;
    let claims =
        bm_core::compact_runtime::json::from_slice::<Box<TranscriptQueryCursorClaimsV1>>(&payload)
            .map_err(|error| {
                Error::config("conversation_transcript_query_cursor", error.to_string())
            })?;
    let key = if claims.key_id == keyring.current.key_id {
        &keyring.current
    } else {
        keyring
            .previous
            .as_ref()
            .filter(|key| key.key_id == claims.key_id)
            .ok_or_else(|| {
                Error::config(
                    "conversation_transcript_query_cursor",
                    "cursor signing key is stale",
                )
            })?
    };
    if claims.schema_version != TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION
        || claims.incarnation != keyring.incarnation
        || claims.issued_at == 0
        || claims.issued_at > now.saturating_add(300)
        || claims.expires_at < now
        || claims.expires_at > key.expires_at
    {
        return Err(Error::config(
            "conversation_transcript_query_cursor_stale",
            "cursor authority, incarnation, or expiry is stale",
        ));
    }
    let supplied_tag = hex_decode(supplied_tag)?;
    cursor_mac(&key.key_hex, &payload)?
        .verify_slice(&supplied_tag)
        .map_err(|_| {
            Error::config(
                "conversation_transcript_query_cursor",
                "cursor authentication failed",
            )
        })?;
    Ok(claims)
}

/// One volatile secret per capacity-limited mount. Space-specific keys share
/// the cursor machinery with persistent keys and consume no per-space cache.
pub(crate) struct MountCursorSeed([u8; 32]);

impl MountCursorSeed {
    pub(crate) fn new() -> Result<Self> {
        random_key().map(Self)
    }

    pub(crate) fn keyring(&self, space: &str, now: u64) -> TranscriptQueryKeyringV1 {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC accepts a 32-byte key");
        mac.update(space.as_bytes());
        query_keyring(space, now, &mac.finalize().into_bytes())
    }
}

fn random_key() -> Result<[u8; 32]> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|error| {
        Error::config(
            "conversation_transcript_query_cursor_entropy",
            error.to_string(),
        )
    })?;
    Ok(secret)
}

fn query_keyring(memory_space_id: &str, now: u64, secret: &[u8]) -> TranscriptQueryKeyringV1 {
    let digest = hex_encode(secret);
    TranscriptQueryKeyringV1 {
        schema_version: TRANSCRIPT_QUERY_INDEX_SCHEMA_VERSION,
        memory_space_id: memory_space_id.to_string(),
        incarnation: format!(
            "sha256:{:x}",
            Sha256::digest(format!("incarnation:{digest}").as_bytes())
        ),
        current: TranscriptQuerySigningKeyV1 {
            key_id: format!(
                "sha256:{:x}",
                Sha256::digest(format!("key-id:{digest}").as_bytes())
            ),
            key_hex: digest,
            created_at: now,
            expires_at: now.saturating_add(7_776_000),
        },
        previous: None,
    }
}

pub(crate) fn fresh_keyring(space: &str, now: u64) -> Result<TranscriptQueryKeyringV1> {
    Ok(query_keyring(space, now, &random_key()?))
}

#[cfg(not(feature = "target-esp"))]
impl MountCursorSeed {
    fn graph_mac(&self, domain: &[u8], payload: &[u8]) -> Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0)
            .map_err(|_| Error::config_code("memory_graph.list", "invalid_mount_key"))?;
        mac.update(b"bm.memory_graph.list.v1");
        mac.update(&(domain.len() as u64).to_be_bytes());
        mac.update(domain);
        mac.update(payload);
        Ok(mac)
    }

    pub(crate) fn graph_tag(&self, domain: &[u8], payload: &[u8]) -> Result<String> {
        Ok(hex_encode(
            &self.graph_mac(domain, payload)?.finalize().into_bytes(),
        ))
    }

    pub(crate) fn graph_cursor(&self, payload: &[u8]) -> Result<String> {
        Ok(format!(
            "{}.{}",
            hex_encode(payload),
            self.graph_tag(b"cursor", payload)?
        ))
    }

    pub(crate) fn open_graph_cursor(&self, cursor: &str) -> Result<Vec<u8>> {
        let invalid = || Error::invalid_input("memory_graph.list", "invalid cursor");
        if cursor.len() > 2048 {
            return Err(invalid());
        }
        let (payload, tag) = cursor.split_once('.').ok_or_else(invalid)?;
        let payload = hex_decode(payload).map_err(|_| invalid())?;
        self.graph_mac(b"cursor", &payload)?
            .verify_slice(&hex_decode(tag).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
        Ok(payload)
    }
}
