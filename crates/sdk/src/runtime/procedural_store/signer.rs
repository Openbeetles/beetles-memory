//! Store-incarnation authority and HMAC-SHA256 signer for delivered procedural selection receipts.
//!
//! Compiles on both `target-esp` and standard targets. Receipt TTL is an intake fence;
//! durable evidence authentication has no wall-clock expiry.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::MemoryTurnProjectionReceiptV2;
use bm_core::{Error, Result};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(crate) const NAMESPACE: &str = "procedural_selection_authorities_private";
const DOMAIN: &[u8] = b"beetle.turn-projection.authority.v2\0";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProceduralSelectionAuthority {
    schema_version: u32,
    memory_space_id: String,
    incarnation: String,
    signing_key_id: String,
    created_at: u64,
    secret_hex: String,
}

/// Prepared at runtime mount, never acquired by projection's read path.
/// Authenticates delivery only; store admission independently verifies it.
#[derive(Clone)]
pub(crate) struct ProceduralSelectionSigner(ProceduralSelectionAuthority);

impl std::fmt::Debug for ProceduralSelectionSigner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ProceduralSelectionSigner([redacted])")
    }
}

impl ProceduralSelectionSigner {
    pub(crate) fn from_authority(authority: ProceduralSelectionAuthority) -> Self {
        Self(authority)
    }

    pub(crate) fn sign(&self, receipt: &mut MemoryTurnProjectionReceiptV2) -> Result<()> {
        canonicalize_procedural_selections(receipt)?;
        self.0.sign(receipt)
    }
}

// Both projections sign exactly the wire byte order verified by Core. Rust enum
// ordering (notably Subject versus SharedProgram) differs from wire order.
fn canonicalize_procedural_selections(receipt: &mut MemoryTurnProjectionReceiptV2) -> Result<()> {
    fn sort<T: Serialize>(values: &mut Vec<T>) -> Result<()> {
        if values.len() < 2 {
            return Ok(());
        }
        let mut encoded = values
            .drain(..)
            .map(|value| {
                bm_core::compact_runtime::json::to_vec(&value)
                    .map(|bytes| (bytes, value))
                    .map_err(|error| {
                        Error::config("procedural_selection_canonical", error.to_string())
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        encoded.compact_sort_by(|left, right| left.0.cmp(&right.0));
        if encoded.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(Error::config(
                "procedural_selection_canonical",
                "duplicate delivered owner binding",
            ));
        }
        values.extend(encoded.into_iter().map(|(_, value)| value));
        Ok(())
    }
    sort(&mut receipt.standard_agent_skills)?;
    sort(&mut receipt.runtime_skills)?;
    sort(&mut receipt.task_learnings)?;
    sort(&mut receipt.agent_tool_experiences)
}

pub(super) fn invalid() -> Error {
    Error::config(
        "procedural_selection_authority",
        "procedural selection authority or authentication is invalid",
    )
}

fn digest(domain: &[u8], bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(bytes);
    format!("sha256:{:x}", hash.finalize())
}

pub(crate) fn authority_key(space: &str) -> String {
    digest(
        b"procedural-selection-authority-address-v1\0",
        space.as_bytes(),
    )
}

impl ProceduralSelectionAuthority {
    /// Private equality commitment for the original submission, including
    /// rejected material. Never expose raw-input hashes in reports or exports.
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn learning_input_commitment(
        &self,
        space: &str,
        turn: &bm_core::memory::CanonicalTurnDelta,
        input: &bm_core::memory::PostTurnLearningInputV3,
    ) -> Result<String> {
        self.validate(&authority_key(space))?;
        if self.memory_space_id != space {
            return Err(invalid());
        }
        let bytes =
            bm_core::compact_runtime::json::to_vec(&(space, turn, input)).map_err(|_| invalid())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret()?).map_err(|_| invalid())?;
        mac.update(b"beetle.post-turn-learning.submission.v3\0");
        mac.update(self.incarnation.as_bytes());
        mac.update(&bytes);
        Ok(format!("sha256:{:x}", mac.finalize().into_bytes()))
    }

    /// Private equality commitment for a v32+ unified-turn submission bound to
    /// the settled `canonical_turn_digest`, keyed by the store-private secret.
    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub(crate) fn learning_input_commitment_v32(
        &self,
        space: &str,
        canonical_turn_digest: &str,
        input: &bm_core::memory::PostTurnLearningInputV3,
    ) -> Result<String> {
        self.validate(&authority_key(space))?;
        if self.memory_space_id != space {
            return Err(invalid());
        }
        let bytes = bm_core::compact_runtime::json::to_vec(&(space, canonical_turn_digest, input))
            .map_err(|_| invalid())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret()?).map_err(|_| invalid())?;
        mac.update(b"beetle.post-turn-learning.v32-submission.v1\0");
        mac.update(self.incarnation.as_bytes());
        mac.update(&bytes);
        Ok(format!("sha256:{:x}", mac.finalize().into_bytes()))
    }

    #[cfg(not(feature = "target-esp"))]
    pub(crate) fn incarnation(&self) -> &str {
        &self.incarnation
    }

    #[cfg(all(feature = "deferred-source-proof", not(feature = "target-esp")))]
    pub(crate) fn memory_space_id(&self) -> &str {
        &self.memory_space_id
    }

    #[cfg(all(feature = "deferred-source-proof", not(feature = "target-esp")))]
    pub(crate) fn secret_bytes(&self) -> Result<[u8; 32]> {
        self.validate(&authority_key(&self.memory_space_id))?;
        self.secret()
    }

    pub(crate) fn fresh(space: &str, now: u64) -> Result<Self> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|_| invalid())?;
        Self::from_secret(space, now, secret)
    }

    #[cfg(all(test, not(feature = "target-esp")))]
    pub(crate) fn from_secret_for_test(space: &str, now: u64, secret: [u8; 32]) -> Result<Self> {
        Self::from_secret(space, now, secret)
    }

    fn from_secret(space: &str, now: u64, secret: [u8; 32]) -> Result<Self> {
        let secret_hex = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        let incarnation = digest(b"procedural-selection-incarnation-v1\0", &secret);
        let signing_key_id = digest(b"procedural-selection-key-id-v1\0", &secret);
        let value = Self {
            schema_version: 1,
            memory_space_id: space.to_owned(),
            incarnation,
            signing_key_id,
            created_at: now,
            secret_hex,
        };
        value.validate(&authority_key(space))?;
        Ok(value)
    }

    fn secret(&self) -> Result<[u8; 32]> {
        if self.secret_hex.len() != 64
            || !self
                .secret_hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid());
        }
        let mut result = [0; 32];
        for (index, byte) in result.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&self.secret_hex[index * 2..index * 2 + 2], 16)
                .map_err(|_| invalid())?;
        }
        Ok(result)
    }

    pub(crate) fn validate(&self, key: &str) -> Result<()> {
        let secret = self.secret()?;
        if self.schema_version != 1
            || self.created_at == 0
            || self.memory_space_id.is_empty()
            || self.memory_space_id.trim() != self.memory_space_id
            || key != authority_key(&self.memory_space_id)
            || self.incarnation != digest(b"procedural-selection-incarnation-v1\0", &secret)
            || self.signing_key_id != digest(b"procedural-selection-key-id-v1\0", &secret)
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn mac(&self, receipt: &MemoryTurnProjectionReceiptV2) -> Result<Hmac<Sha256>> {
        self.validate(&authority_key(&receipt.identity.memory_space_id))?;
        if receipt.identity.memory_space_id != self.memory_space_id
            || receipt.signing_key_id != self.signing_key_id
        {
            return Err(invalid());
        }
        let mut claims =
            bm_core::compact_runtime::json::to_value(receipt).map_err(|_| invalid())?;
        claims
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("authority_tag");
        let encoded = bm_core::compact_runtime::json::to_vec(&claims).map_err(|_| invalid())?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret()?).map_err(|_| invalid())?;
        mac.update(DOMAIN);
        mac.update(self.incarnation.as_bytes());
        mac.update(&encoded);
        Ok(mac)
    }

    pub(crate) fn sign(&self, receipt: &mut MemoryTurnProjectionReceiptV2) -> Result<()> {
        receipt.signing_key_id = self.signing_key_id.clone();
        receipt.selection_digest = receipt.canonical_selection_digest()?;
        receipt.receipt_ref = receipt.canonical_receipt_ref()?;
        receipt.authority_tag = format!("sha256:{:x}", self.mac(receipt)?.finalize().into_bytes());
        self.verify(receipt)
    }

    pub(crate) fn verify(&self, receipt: &MemoryTurnProjectionReceiptV2) -> Result<()> {
        if !receipt.validate_contract() {
            return Err(invalid());
        }
        let hex = receipt
            .authority_tag
            .strip_prefix("sha256:")
            .ok_or_else(invalid)?;
        if hex.len() != 64 || !hex.is_ascii() {
            return Err(invalid());
        }
        let mut tag = [0; 32];
        for (index, byte) in tag.iter_mut().enumerate() {
            *byte =
                u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).map_err(|_| invalid())?;
        }
        self.mac(receipt)?.verify_slice(&tag).map_err(|_| invalid())
    }
}
