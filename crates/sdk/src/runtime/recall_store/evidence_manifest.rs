//! Governed evidence source claim manifests and exact owner-claim binding digests.

use bm_core::compact_runtime::CompactSortExt;
use bm_core::memory::{
    governed_evidence_source_locator_digest, scoped_governed_evidence_document_key,
    EvidenceDocumentScope, GovernedEvidenceDocument, GovernedEvidenceDocumentSourceKind,
    GovernedEvidenceSourceRef, MemoryPrivacyClass,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifests::require_scope_component;

pub(crate) const GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_SCHEMA_VERSION: u32 = 4;
pub(crate) const GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE: &str =
    "governed_evidence_source_claim_manifests";
pub(crate) const GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE: &str = "governed_evidence_documents";
pub(crate) const GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE: &str = "governed_evidence_source_refs";

const GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_KEY_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_manifest_key_v1";
const GOVERNED_EVIDENCE_SOURCE_CLAIM_KEYS_DIGEST_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_keys_digest_v2";
const GOVERNED_EVIDENCE_SOURCE_CLAIM_BINDING_DIGEST_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_binding_digest_v3";
const GOVERNED_EVIDENCE_SOURCE_CLAIM_CLOSURE_DIGEST_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_closure_digest_v3";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GovernedEvidenceOwnerClaimMetadata {
    pub owner_incarnation: u64,
    pub document_id: String,
    pub scope: EvidenceDocumentScope,
    pub collection_id: Option<String>,
    pub logical_document_id: Option<String>,
    pub part_index: Option<u16>,
    pub part_count: Option<u16>,
    pub source_kind: GovernedEvidenceDocumentSourceKind,
    pub source_locator_digest: String,
    pub privacy: MemoryPrivacyClass,
    pub valid_from: Option<u64>,
    pub valid_until: Option<u64>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct GovernedEvidenceOwnerClaimBinding {
    pub owner_incarnation: u64,
    pub owner_physical_key: String,
    pub claim_physical_key: String,
    pub owner_revision: u64,
    pub source_revision: u64,
    pub content_digest: String,
    pub document_id: String,
    pub scope: EvidenceDocumentScope,
    pub collection_id: Option<String>,
    pub logical_document_id: Option<String>,
    pub part_index: Option<u16>,
    pub part_count: Option<u16>,
    pub source_kind: GovernedEvidenceDocumentSourceKind,
    pub source_locator_digest: String,
    pub privacy: MemoryPrivacyClass,
    pub valid_from: Option<u64>,
    pub valid_until: Option<u64>,
    pub updated_at: u64,
    pub binding_digest: String,
}

impl GovernedEvidenceOwnerClaimBinding {
    fn validate_for_scope(&self, space: &str, subject: &str) -> Result<()> {
        self.validate()?;
        self.scope
            .document_name(subject, self.owner_incarnation, &self.document_id)?;
        if scoped_governed_evidence_document_key(space, &self.document_id)?
            != self.owner_physical_key
        {
            return Err(Error::config_code(
                "governed_evidence_source_claim_manifest",
                "evidence_address_mismatch",
            ));
        }
        Ok(())
    }

    pub(crate) fn from_document_claim(
        document: &GovernedEvidenceDocument,
        claim: &GovernedEvidenceSourceRef,
    ) -> Result<Self> {
        if document.memory_space_id != claim.memory_space_id
            || document.mounted_subject_id != claim.mounted_subject_id
            || document.owner_incarnation != claim.owner_incarnation
            || document.owner_revision != claim.owner_revision
            || document.source_revision != claim.source_revision
            || document.content_digest != claim.content_digest
            || document.source_kind != claim.source_kind
            || governed_evidence_source_locator_digest(&document.source_locator)
                != claim.source_locator_digest
        {
            return Err(Error::config(
                "governed_evidence_source_claim_manifest",
                "evidence owner and claim cannot form an exact typed binding",
            ));
        }
        Self::new(
            document.physical_key.clone(),
            claim.physical_key.clone(),
            document.owner_revision,
            document.source_revision,
            document.content_digest.clone(),
            GovernedEvidenceOwnerClaimMetadata {
                owner_incarnation: document.owner_incarnation,
                document_id: document.document_id.clone(),
                scope: document.scope,
                collection_id: document.collection_id.clone(),
                logical_document_id: document.logical_document_id.clone(),
                part_index: document.part_index,
                part_count: document.part_count,
                source_kind: document.source_kind,
                source_locator_digest: claim.source_locator_digest.clone(),
                privacy: document.privacy,
                valid_from: document.valid_from,
                valid_until: document.valid_until,
                updated_at: document.updated_at,
            },
        )
    }

    pub(crate) fn new(
        owner_physical_key: impl Into<String>,
        claim_physical_key: impl Into<String>,
        owner_revision: u64,
        source_revision: u64,
        content_digest: impl Into<String>,
        metadata: GovernedEvidenceOwnerClaimMetadata,
    ) -> Result<Self> {
        let owner_physical_key = owner_physical_key.into();
        let claim_physical_key = claim_physical_key.into();
        let content_digest = content_digest.into();
        if owner_physical_key.trim().is_empty()
            || claim_physical_key.trim().is_empty()
            || content_digest.trim().is_empty()
            || metadata.owner_incarnation == 0
            || metadata.document_id.trim().is_empty()
            || metadata.source_locator_digest.trim().is_empty()
            || owner_physical_key != owner_physical_key.trim()
            || claim_physical_key != claim_physical_key.trim()
            || content_digest != content_digest.trim()
            || metadata.document_id != metadata.document_id.trim()
            || metadata.source_locator_digest != metadata.source_locator_digest.trim()
            || owner_revision == 0
            || source_revision == 0
            || metadata.updated_at == 0
        {
            return Err(Error::config(
                "governed_evidence_source_claim_manifest",
                "evidence owner-claim binding is not canonical",
            ));
        }
        let binding_digest = governed_evidence_source_claim_binding_digest(
            &owner_physical_key,
            &claim_physical_key,
            owner_revision,
            source_revision,
            &content_digest,
            &metadata,
        );
        Ok(Self {
            owner_physical_key,
            claim_physical_key,
            owner_revision,
            source_revision,
            content_digest,
            owner_incarnation: metadata.owner_incarnation,
            document_id: metadata.document_id,
            scope: metadata.scope,
            collection_id: metadata.collection_id,
            logical_document_id: metadata.logical_document_id,
            part_index: metadata.part_index,
            part_count: metadata.part_count,
            source_kind: metadata.source_kind,
            source_locator_digest: metadata.source_locator_digest,
            privacy: metadata.privacy,
            valid_from: metadata.valid_from,
            valid_until: metadata.valid_until,
            updated_at: metadata.updated_at,
            binding_digest,
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let expected = Self::new(
            self.owner_physical_key.clone(),
            self.claim_physical_key.clone(),
            self.owner_revision,
            self.source_revision,
            self.content_digest.clone(),
            GovernedEvidenceOwnerClaimMetadata {
                owner_incarnation: self.owner_incarnation,
                document_id: self.document_id.clone(),
                scope: self.scope,
                collection_id: self.collection_id.clone(),
                logical_document_id: self.logical_document_id.clone(),
                part_index: self.part_index,
                part_count: self.part_count,
                source_kind: self.source_kind,
                source_locator_digest: self.source_locator_digest.clone(),
                privacy: self.privacy,
                valid_from: self.valid_from,
                valid_until: self.valid_until,
                updated_at: self.updated_at,
            },
        )?;
        if self == &expected {
            Ok(())
        } else {
            Err(Error::config(
                "governed_evidence_source_claim_manifest",
                "evidence owner-claim binding digest mismatch",
            ))
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct GovernedEvidenceSourceClaimManifest {
    pub schema_version: u32,
    pub physical_key: String,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub owner_count: usize,
    pub claim_count: usize,
    pub owner_keys: Vec<String>,
    pub claim_keys: Vec<String>,
    pub owner_keys_digest: String,
    pub claim_keys_digest: String,
    pub owner_claim_bindings: Vec<GovernedEvidenceOwnerClaimBinding>,
    pub closure_digest: String,
}

impl GovernedEvidenceSourceClaimManifest {
    pub(crate) fn build(
        memory_space_id: &str,
        mounted_subject_id: &str,
        bindings: impl IntoIterator<Item = GovernedEvidenceOwnerClaimBinding>,
        max_scope_entries: usize,
    ) -> Result<Self> {
        let memory_space_id = require_scope_component(
            memory_space_id,
            "governed_evidence_source_claim_manifest",
            "memory_space_id",
        )?;
        let mounted_subject_id = require_scope_component(
            mounted_subject_id,
            "governed_evidence_source_claim_manifest",
            "mounted_subject_id",
        )?;
        let mut owner_claim_bindings = bindings.into_iter().collect::<Vec<_>>();
        for binding in &owner_claim_bindings {
            binding.validate_for_scope(memory_space_id, mounted_subject_id)?;
        }
        owner_claim_bindings.compact_sort_by(|left, right| {
            left.owner_physical_key
                .cmp(&right.owner_physical_key)
                .then_with(|| left.claim_physical_key.cmp(&right.claim_physical_key))
        });
        if owner_claim_bindings.windows(2).any(|pair| {
            pair[0].owner_physical_key == pair[1].owner_physical_key
                || pair[0].claim_physical_key == pair[1].claim_physical_key
        }) {
            return Err(Error::config(
                "governed_evidence_source_claim_manifest",
                "evidence owner-claim bindings contain duplicate owner or claim keys",
            ));
        }
        let owner_keys = owner_claim_bindings
            .iter()
            .map(|binding| binding.owner_physical_key.clone())
            .collect::<Vec<_>>();
        let mut claim_keys = owner_claim_bindings
            .iter()
            .map(|binding| binding.claim_physical_key.clone())
            .collect::<Vec<_>>();
        claim_keys.compact_sort();
        if claim_keys.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Error::config(
                "governed_evidence_source_claim_manifest",
                "duplicate claim physical key in evidence source claim manifest",
            ));
        }
        if max_scope_entries == 0
            || owner_keys.len() > max_scope_entries
            || claim_keys.len() > max_scope_entries
        {
            return Err(Error::config(
                "governed_evidence_source_claim_manifest",
                "evidence source claim scope exceeds the pinned profile entry limit",
            ));
        }
        let owner_keys_digest = governed_evidence_source_claim_keys_digest(&owner_keys);
        let claim_keys_digest = governed_evidence_source_claim_keys_digest(&claim_keys);
        let closure_digest = governed_evidence_source_claim_closure_digest(
            memory_space_id,
            mounted_subject_id,
            &owner_claim_bindings,
            &owner_keys_digest,
            &claim_keys_digest,
        );
        Ok(Self {
            schema_version: GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_SCHEMA_VERSION,
            physical_key: governed_evidence_source_claim_manifest_key(
                memory_space_id,
                mounted_subject_id,
            )?,
            memory_space_id: memory_space_id.to_string(),
            mounted_subject_id: mounted_subject_id.to_string(),
            owner_count: owner_keys.len(),
            claim_count: claim_keys.len(),
            owner_keys,
            claim_keys,
            owner_keys_digest,
            claim_keys_digest,
            owner_claim_bindings,
            closure_digest,
        })
    }

    pub(crate) fn validate_exact(
        &self,
        memory_space_id: &str,
        mounted_subject_id: &str,
        bindings: impl IntoIterator<Item = GovernedEvidenceOwnerClaimBinding>,
        max_scope_entries: usize,
    ) -> Result<()> {
        let expected = Self::build(
            memory_space_id,
            mounted_subject_id,
            bindings,
            max_scope_entries,
        )?;
        if self == &expected {
            Ok(())
        } else {
            Err(Error::config(
                "governed_evidence_source_claim_manifest",
                "evidence source claim manifest does not match exact scope closure",
            ))
        }
    }

    pub(crate) fn binding_for_owner(
        &self,
        owner_physical_key: &str,
    ) -> Option<&GovernedEvidenceOwnerClaimBinding> {
        self.owner_claim_bindings
            .binary_search_by(|binding| binding.owner_physical_key.as_str().cmp(owner_physical_key))
            .ok()
            .map(|index| &self.owner_claim_bindings[index])
    }
}

pub(crate) fn governed_evidence_source_claim_manifest_key(
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> Result<String> {
    let memory_space_id = require_scope_component(
        memory_space_id,
        "governed_evidence_source_claim_manifest_key",
        "memory_space_id",
    )?;
    let mounted_subject_id = require_scope_component(
        mounted_subject_id,
        "governed_evidence_source_claim_manifest_key",
        "mounted_subject_id",
    )?;
    let mut hasher = Sha256::new();
    hash_field(
        &mut hasher,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_KEY_DOMAIN,
    );
    hash_field(&mut hasher, memory_space_id.as_bytes());
    hash_field(&mut hasher, mounted_subject_id.as_bytes());
    Ok(format!(
        "{}:{:x}",
        GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE,
        hasher.finalize()
    ))
}

pub(crate) fn validate_governed_evidence_source_claim_scope_closure(
    manifest: Option<&GovernedEvidenceSourceClaimManifest>,
    memory_space_id: &str,
    mounted_subject_id: &str,
    bindings: impl IntoIterator<Item = GovernedEvidenceOwnerClaimBinding>,
    max_scope_entries: usize,
) -> Result<()> {
    let manifest = manifest.ok_or_else(|| {
        Error::config(
            "governed_evidence_source_claim_manifest",
            "evidence source claim scope manifest is missing",
        )
    })?;
    manifest.validate_exact(
        memory_space_id,
        mounted_subject_id,
        bindings,
        max_scope_entries,
    )
}

fn governed_evidence_source_claim_keys_digest(keys: &[String]) -> String {
    let mut hasher = Sha256::new();
    hash_field(
        &mut hasher,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_KEYS_DIGEST_DOMAIN,
    );
    for key in keys {
        hash_field(&mut hasher, key.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn governed_evidence_source_claim_binding_digest(
    owner_physical_key: &str,
    claim_physical_key: &str,
    owner_revision: u64,
    source_revision: u64,
    content_digest: &str,
    metadata: &GovernedEvidenceOwnerClaimMetadata,
) -> String {
    let mut hasher = Sha256::new();
    hash_field(
        &mut hasher,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_BINDING_DIGEST_DOMAIN,
    );
    hash_field(&mut hasher, owner_physical_key.as_bytes());
    hash_field(&mut hasher, claim_physical_key.as_bytes());
    hash_field(&mut hasher, &metadata.owner_incarnation.to_be_bytes());
    hash_field(&mut hasher, &owner_revision.to_be_bytes());
    hash_field(&mut hasher, &source_revision.to_be_bytes());
    hash_field(&mut hasher, content_digest.as_bytes());
    hash_field(&mut hasher, metadata.document_id.as_bytes());
    hash_field(&mut hasher, metadata.scope.as_str().as_bytes());
    hash_optional_str(&mut hasher, metadata.collection_id.as_deref());
    hash_optional_str(&mut hasher, metadata.logical_document_id.as_deref());
    hash_optional_u16(&mut hasher, metadata.part_index);
    hash_optional_u16(&mut hasher, metadata.part_count);
    hash_field(&mut hasher, metadata.source_kind.as_str().as_bytes());
    hash_field(&mut hasher, metadata.source_locator_digest.as_bytes());
    hash_field(&mut hasher, metadata.privacy.label().as_bytes());
    hash_optional_u64(&mut hasher, metadata.valid_from);
    hash_optional_u64(&mut hasher, metadata.valid_until);
    hash_field(&mut hasher, &metadata.updated_at.to_be_bytes());
    format!("{:x}", hasher.finalize())
}

fn governed_evidence_source_claim_closure_digest(
    memory_space_id: &str,
    mounted_subject_id: &str,
    bindings: &[GovernedEvidenceOwnerClaimBinding],
    owner_keys_digest: &str,
    claim_keys_digest: &str,
) -> String {
    let mut hasher = Sha256::new();
    hash_field(
        &mut hasher,
        GOVERNED_EVIDENCE_SOURCE_CLAIM_CLOSURE_DIGEST_DOMAIN,
    );
    hash_field(&mut hasher, memory_space_id.as_bytes());
    hash_field(&mut hasher, mounted_subject_id.as_bytes());
    hash_field(&mut hasher, owner_keys_digest.as_bytes());
    hash_field(&mut hasher, claim_keys_digest.as_bytes());
    for binding in bindings {
        hash_field(&mut hasher, binding.binding_digest.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn hash_optional_str(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        Some(value) => {
            hasher.update([1]);
            hash_field(hasher, value.as_bytes());
        }
        None => hasher.update([0]),
    }
}

fn hash_optional_u16(hasher: &mut Sha256, value: Option<u16>) {
    match value {
        Some(value) => {
            hasher.update([1]);
            hash_field(hasher, &value.to_be_bytes());
        }
        None => hasher.update([0]),
    }
}

fn hash_optional_u64(hasher: &mut Sha256, value: Option<u64>) {
    match value {
        Some(value) => {
            hasher.update([1]);
            hash_field(hasher, &value.to_be_bytes());
        }
        None => hasher.update([0]),
    }
}

fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}
