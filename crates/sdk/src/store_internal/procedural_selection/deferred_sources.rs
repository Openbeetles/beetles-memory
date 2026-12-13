//! V1 wire format: version || random nonce || encrypted source set || tag.
//! The caller supplies the exact operation binding as associated data.
use super::ProceduralSelectionAuthority;
use bm_core::{Error, Result};
use ring::{aead, hkdf};

const VERSION: u8 = 1;
const HEADER: usize = 1 + aead::NONCE_LEN;
const MAX_PLAINTEXT: usize = 256 * 1024;
pub(crate) const MAX_SEALED_DEFERRED_SOURCES_BYTES: usize =
    HEADER + MAX_PLAINTEXT + aead::MAX_TAG_LEN;

fn invalid() -> Error {
    Error::config("deferred_source_proof", "invalid deferred source proof")
}

impl ProceduralSelectionAuthority {
    fn deferred_key(&self) -> Result<aead::LessSafeKey> {
        let salt = hkdf::Salt::new(
            hkdf::HKDF_SHA256,
            b"beetle.deferred-source-proof.chacha20-poly1305\0",
        );
        let key = salt.extract(&self.secret()?);
        // The validated store incarnation is a fixed-width SHA-256 identifier.
        let info: &[&[u8]] = &[
            &[VERSION],
            self.incarnation.as_bytes(),
            self.memory_space_id.as_bytes(),
        ];
        let subkey = key
            .expand(info, &aead::CHACHA20_POLY1305)
            .map_err(|_| invalid())?;
        Ok(aead::LessSafeKey::new(subkey.into()))
    }

    pub(in crate::store_internal) fn seal_deferred_sources(
        &self,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>> {
        if plaintext.is_empty() || plaintext.len() > MAX_PLAINTEXT || aad.is_empty() {
            return Err(invalid());
        }
        let key = self.deferred_key()?;
        let mut nonce = [0; aead::NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| invalid())?;
        let mut sealed =
            Vec::with_capacity(HEADER + plaintext.len() + aead::CHACHA20_POLY1305.tag_len());
        sealed.push(VERSION);
        sealed.extend_from_slice(&nonce);
        sealed.extend_from_slice(plaintext);
        let tag = key
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad),
                &mut sealed[HEADER..],
            )
            .map_err(|_| invalid())?;
        sealed.extend_from_slice(tag.as_ref());
        Ok(sealed)
    }

    pub(in crate::store_internal) fn open_deferred_sources(
        &self,
        sealed: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>> {
        if sealed.len() <= HEADER + aead::CHACHA20_POLY1305.tag_len()
            || sealed.len() > MAX_SEALED_DEFERRED_SOURCES_BYTES
            || sealed[0] != VERSION
            || aad.is_empty()
        {
            return Err(invalid());
        }
        let nonce =
            aead::Nonce::try_assume_unique_for_key(&sealed[1..HEADER]).map_err(|_| invalid())?;
        let mut body = sealed[HEADER..].to_vec();
        let len = self
            .deferred_key()?
            .open_in_place(nonce, aead::Aad::from(aad), &mut body)
            .map_err(|_| invalid())?
            .len();
        body.truncate(len);
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store_internal::{StoreBackendConfig, StorePlatform};

    const SPACE: &str = "space:deferred-test";
    const SOURCE: &[u8] = b"synthetic-private-source-locator";
    const ACTION: &[u8] = b"synthetic-operation-binding";

    #[test]
    fn missing_authority_is_not_created_and_another_store_cannot_open() {
        let config = StoreBackendConfig::in_memory(crate::runtime::test_host_profile()).unwrap();
        let store = StorePlatform::open(config.clone()).unwrap();
        let peer = StorePlatform::open(config).unwrap();
        let now = bm_core::util::current_unix_secs();
        store
            .prepare_procedural_selection_authority(SPACE, now, &store.current_runtime_budget(now))
            .unwrap();
        let proof = store.seal_deferred_sources(SPACE, SOURCE, ACTION).unwrap();
        assert_eq!(
            store.open_deferred_sources(SPACE, &proof, ACTION).unwrap(),
            SOURCE
        );
        assert!(peer.seal_deferred_sources(SPACE, SOURCE, ACTION).is_err());
        assert!(peer.open_deferred_sources(SPACE, &proof, ACTION).is_err());
        assert!(peer.procedural_store_incarnation(SPACE).is_err());
        peer.prepare_procedural_selection_authority(SPACE, now, &peer.current_runtime_budget(now))
            .unwrap();
        assert!(peer.open_deferred_sources(SPACE, &proof, ACTION).is_err());
    }

    #[test]
    fn space_context_operation_and_every_wire_byte_are_bound() {
        let authority = ProceduralSelectionAuthority::fresh(SPACE, 1).unwrap();
        let proof = authority.seal_deferred_sources(SOURCE, ACTION).unwrap();
        let second = authority.seal_deferred_sources(SOURCE, ACTION).unwrap();
        assert_ne!(proof[1..HEADER], second[1..HEADER]);
        for marker in [SOURCE, ACTION] {
            assert!(!proof.windows(marker.len()).any(|part| part == marker));
        }
        // Keep the exact same secret to isolate the space component of HKDF.
        let mut other_space = authority.clone();
        other_space.memory_space_id = "space:other".into();
        assert!(other_space.open_deferred_sources(&proof, ACTION).is_err());
        assert!(authority
            .open_deferred_sources(&proof, b"different")
            .is_err());
        assert!(authority.open_deferred_sources(&proof, b"").is_err());
        for index in 0..proof.len() {
            let mut changed = proof.clone();
            changed[index] ^= 1;
            let error = authority
                .open_deferred_sources(&changed, ACTION)
                .unwrap_err();
            assert_eq!(format!("{error:?}"), format!("{:?}", invalid()));
            assert!(authority
                .open_deferred_sources(&proof[..index], ACTION)
                .is_err());
        }
    }

    #[test]
    fn size_limits_apply_before_decryption_and_at_sealing() {
        let authority = ProceduralSelectionAuthority::fresh(SPACE, 1).unwrap();
        assert!(authority.seal_deferred_sources(b"", ACTION).is_err());
        assert!(authority.seal_deferred_sources(SOURCE, b"").is_err());
        let mut source = vec![42; MAX_PLAINTEXT];
        let mut proof = authority.seal_deferred_sources(&source, ACTION).unwrap();
        assert_eq!(proof.len(), MAX_SEALED_DEFERRED_SOURCES_BYTES);
        assert_eq!(
            authority.open_deferred_sources(&proof, ACTION).unwrap(),
            source
        );
        source.push(42);
        proof.push(42);
        assert!(authority.seal_deferred_sources(&source, ACTION).is_err());
        assert!(authority.open_deferred_sources(&proof, ACTION).is_err());
    }
}
