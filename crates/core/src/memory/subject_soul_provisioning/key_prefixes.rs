//! Single-source deterministic owner-prefixed key helpers for Subject Soul and
//! Relationship Source storage namespaces.
//!
//! All 26 Subject Soul tables share `subject_soul_owner_prefix` (and subject-level
//! operation receipts share `subject_soul_subject_prefix`), while all 3 Relationship
//! Source tables share `relationship_source_owner_prefix` (and space-level operation
//! receipts share `relationship_source_space_prefix`). This enables O(log N)
//! prefix probes without full-table scans or sibling-manifest subtraction.

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use super::relationship_source::relationship_component;
use super::{
    RelationshipSourceControlContractErrorV1, RelationshipSourceControlErrorKeyV1,
    RelationshipSourceControlResultV1,
};

pub fn hash_soul_key_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

pub fn hash_soul_key_domain_hex32(domain: &[u8], parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hash_soul_key_field(&mut hasher, domain);
    for part in parts {
        hash_soul_key_field(&mut hasher, part);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub fn subject_soul_subject_prefix(memory_space_id: &str, subject_id: &str) -> String {
    let tag = hash_soul_key_domain_hex32(
        b"bm.soul.subject.v1",
        &[memory_space_id.as_bytes(), subject_id.as_bytes()],
    );
    format!("s:{tag}:")
}

pub fn subject_soul_owner_prefix(memory_space_id: &str, subject_id: &str, soul_id: &str) -> String {
    let subject_prefix = subject_soul_subject_prefix(memory_space_id, subject_id);
    let owner_tag = hash_soul_key_domain_hex32(
        b"bm.soul.owner.v1",
        &[
            memory_space_id.as_bytes(),
            subject_id.as_bytes(),
            soul_id.as_bytes(),
        ],
    );
    format!("{subject_prefix}{owner_tag}:")
}

pub fn relationship_source_space_prefix(memory_space_id: &str) -> String {
    let tag = hash_soul_key_domain_hex32(b"bm.rel.space.v1", &[memory_space_id.as_bytes()]);
    format!("r:{tag}:")
}

pub fn relationship_source_owner_prefix(memory_space_id: &str, relationship_id: &str) -> String {
    let space_prefix = relationship_source_space_prefix(memory_space_id);
    let owner_tag = hash_soul_key_domain_hex32(
        b"bm.rel.owner.v1",
        &[memory_space_id.as_bytes(), relationship_id.as_bytes()],
    );
    format!("{space_prefix}{owner_tag}:")
}

pub fn canonical_relationship_source_revision_ref_v1(
    memory_space_id: &str,
    relationship_id: &str,
    revision: u64,
) -> RelationshipSourceControlResultV1<String> {
    relationship_component(memory_space_id, "memory_space_id")?;
    relationship_component(relationship_id, "relationship_id")?;
    if revision == 0 {
        return Err(RelationshipSourceControlContractErrorV1::new(
            RelationshipSourceControlErrorKeyV1::RevisionConflict,
            "relationship source revision reference must be positive",
        ));
    }
    let rev_text = revision.to_string();
    let owner_prefix = relationship_source_owner_prefix(memory_space_id, relationship_id);
    let tag = hash_soul_key_domain_hex32(
        b"relationship-source-revision",
        &[
            memory_space_id.as_bytes(),
            relationship_id.as_bytes(),
            rev_text.as_bytes(),
        ],
    );
    Ok(format!("{owner_prefix}rev:{tag}"))
}
