//! Canonical scope manifests and owner-scope bindings for `recall_store`.
//!
//! Preserves exact schema versions, physical key prefixes, and SHA-256 domain framing.

pub(crate) use super::evidence_manifest::{
    governed_evidence_source_claim_manifest_key, GovernedEvidenceOwnerClaimBinding,
    GovernedEvidenceSourceClaimManifest, GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE,
    GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE, GOVERNED_EVIDENCE_SOURCE_REF_NAMESPACE,
};

use bm_core::compact_runtime::CompactSortExt;
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const CONTROL_PLANE_SCOPE_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub(crate) const CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE: &str = "control_plane_scope_manifests";

pub(crate) const RECALL_OWNER_SCOPE_BINDING_SCHEMA_VERSION: u32 = 1;
pub(crate) const RECALL_OWNER_SCOPE_BINDING_NAMESPACE: &str = "recall_owner_scope_bindings";

const CONTROL_PLANE_SCOPE_MANIFEST_KEY_DOMAIN: &[u8] = b"control_plane_scope_manifest_key_v1";
const CONTROL_PLANE_SCOPE_MANIFEST_DIGEST_DOMAIN: &[u8] = b"control_plane_scope_manifest_digest_v1";
const RECALL_OWNER_SCOPE_BINDING_KEY_DOMAIN: &[u8] = b"recall_owner_scope_binding_key_v1";
const RECALL_OWNER_SCOPE_BINDING_DIGEST_DOMAIN: &[u8] = b"recall_owner_scope_binding_digest_v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(crate) struct ControlPlaneScopeEntry {
    pub namespace: String,
    pub key: String,
    pub content_sha256: String,
}

impl ControlPlaneScopeEntry {
    pub(crate) fn from_json(namespace: &str, key: &str, value: &serde_json::Value) -> Result<Self> {
        require_scope_component(namespace, "control_plane_scope_manifest", "namespace")?;
        require_scope_component(key, "control_plane_scope_manifest", "key")?;
        Ok(Self {
            namespace: namespace.to_string(),
            key: key.to_string(),
            content_sha256: json_sha256(value, "control_plane_scope_manifest")?,
        })
    }

    pub(crate) fn validate_value(&self, value: &serde_json::Value) -> Result<()> {
        let expected = Self::from_json(&self.namespace, &self.key, value)?;
        if self == &expected {
            Ok(())
        } else {
            Err(Error::config(
                "control_plane_scope_manifest",
                "control-plane entry content digest mismatch",
            ))
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ControlPlaneScopeManifest {
    pub schema_version: u32,
    pub physical_key: String,
    pub revision: u64,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub entry_count: usize,
    pub entries: Vec<ControlPlaneScopeEntry>,
    pub entries_digest: String,
}

impl ControlPlaneScopeManifest {
    pub(crate) fn build(
        revision: u64,
        memory_space_id: &str,
        mounted_subject_id: &str,
        entries: impl IntoIterator<Item = ControlPlaneScopeEntry>,
        max_entries: usize,
    ) -> Result<Self> {
        let memory_space_id = require_scope_component(
            memory_space_id,
            "control_plane_scope_manifest",
            "memory_space_id",
        )?;
        let mounted_subject_id = require_scope_component(
            mounted_subject_id,
            "control_plane_scope_manifest",
            "mounted_subject_id",
        )?;
        if revision == 0 || max_entries == 0 {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "revision and max_entries must be greater than zero",
            ));
        }
        let mut entries = entries.into_iter().collect::<Vec<_>>();
        entries.compact_sort();
        if entries.len() > max_entries
            || entries
                .windows(2)
                .any(|pair| pair[0].namespace == pair[1].namespace && pair[0].key == pair[1].key)
        {
            return Err(Error::config(
                "control_plane_scope_manifest",
                "control-plane entries are duplicate or exceed the pinned limit",
            ));
        }
        let physical_key = control_plane_scope_manifest_key(memory_space_id, mounted_subject_id)?;
        let entries_digest = control_plane_scope_manifest_digest(
            revision,
            memory_space_id,
            mounted_subject_id,
            &entries,
        )?;
        Ok(Self {
            schema_version: CONTROL_PLANE_SCOPE_MANIFEST_SCHEMA_VERSION,
            physical_key,
            revision,
            memory_space_id: memory_space_id.to_string(),
            mounted_subject_id: mounted_subject_id.to_string(),
            entry_count: entries.len(),
            entries,
            entries_digest,
        })
    }

    pub(crate) fn validate(&self, max_entries: usize) -> Result<()> {
        let expected = Self::build(
            self.revision,
            &self.memory_space_id,
            &self.mounted_subject_id,
            self.entries.clone(),
            max_entries,
        )?;
        if self == &expected && self.schema_version == CONTROL_PLANE_SCOPE_MANIFEST_SCHEMA_VERSION {
            Ok(())
        } else {
            Err(Error::config(
                "control_plane_scope_manifest",
                "control-plane scope manifest is not canonical",
            ))
        }
    }
}

pub(crate) fn control_plane_scope_manifest_key(
    memory_space_id: &str,
    mounted_subject_id: &str,
) -> Result<String> {
    let memory_space_id = require_scope_component(
        memory_space_id,
        "control_plane_scope_manifest",
        "memory_space_id",
    )?;
    let mounted_subject_id = require_scope_component(
        mounted_subject_id,
        "control_plane_scope_manifest",
        "mounted_subject_id",
    )?;
    Ok(format!(
        "cpsm1:{}",
        digest_fields(
            CONTROL_PLANE_SCOPE_MANIFEST_KEY_DOMAIN,
            &[memory_space_id.as_bytes(), mounted_subject_id.as_bytes()],
        )
    ))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecallOwnerScopeBinding {
    pub schema_version: u32,
    pub physical_key: String,
    pub memory_space_id: String,
    pub mounted_subject_id: String,
    pub owner_kind: String,
    pub owner_namespace: String,
    pub owner_key: String,
    pub owner_content_sha256: String,
    pub binding_digest: String,
}

impl RecallOwnerScopeBinding {
    pub(crate) fn build(
        memory_space_id: &str,
        mounted_subject_id: &str,
        owner_kind: &str,
        owner_namespace: &str,
        owner_key: &str,
        owner_content_sha256: &str,
    ) -> Result<Self> {
        let memory_space_id = require_scope_component(
            memory_space_id,
            "recall_owner_scope_binding",
            "memory_space_id",
        )?;
        let mounted_subject_id = require_scope_component(
            mounted_subject_id,
            "recall_owner_scope_binding",
            "mounted_subject_id",
        )?;
        let owner_kind =
            require_scope_component(owner_kind, "recall_owner_scope_binding", "owner_kind")?;
        let owner_namespace = require_scope_component(
            owner_namespace,
            "recall_owner_scope_binding",
            "owner_namespace",
        )?;
        let owner_key =
            require_scope_component(owner_key, "recall_owner_scope_binding", "owner_key")?;
        if !is_sha256_digest(owner_content_sha256) {
            return Err(Error::config(
                "recall_owner_scope_binding",
                "owner content digest is not canonical sha256",
            ));
        }
        let physical_key = recall_owner_scope_binding_key(owner_kind, owner_namespace, owner_key)?;
        let binding_digest = format!(
            "sha256:{}",
            digest_fields(
                RECALL_OWNER_SCOPE_BINDING_DIGEST_DOMAIN,
                &[
                    memory_space_id.as_bytes(),
                    mounted_subject_id.as_bytes(),
                    owner_kind.as_bytes(),
                    owner_namespace.as_bytes(),
                    owner_key.as_bytes(),
                    owner_content_sha256.as_bytes(),
                ],
            )
        );
        Ok(Self {
            schema_version: RECALL_OWNER_SCOPE_BINDING_SCHEMA_VERSION,
            physical_key,
            memory_space_id: memory_space_id.to_string(),
            mounted_subject_id: mounted_subject_id.to_string(),
            owner_kind: owner_kind.to_string(),
            owner_namespace: owner_namespace.to_string(),
            owner_key: owner_key.to_string(),
            owner_content_sha256: owner_content_sha256.to_string(),
            binding_digest,
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let expected = Self::build(
            &self.memory_space_id,
            &self.mounted_subject_id,
            &self.owner_kind,
            &self.owner_namespace,
            &self.owner_key,
            &self.owner_content_sha256,
        )?;
        if self == &expected && self.schema_version == RECALL_OWNER_SCOPE_BINDING_SCHEMA_VERSION {
            Ok(())
        } else {
            Err(Error::config(
                "recall_owner_scope_binding",
                "recall owner scope binding is not canonical",
            ))
        }
    }
}

pub(crate) fn recall_owner_scope_binding_key(
    owner_kind: &str,
    owner_namespace: &str,
    owner_key: &str,
) -> Result<String> {
    for (field, value) in [
        ("owner_kind", owner_kind),
        ("owner_namespace", owner_namespace),
        ("owner_key", owner_key),
    ] {
        require_scope_component(value, "recall_owner_scope_binding", field)?;
    }
    Ok(format!(
        "rosb1:{}",
        digest_fields(
            RECALL_OWNER_SCOPE_BINDING_KEY_DOMAIN,
            &[
                owner_kind.as_bytes(),
                owner_namespace.as_bytes(),
                owner_key.as_bytes(),
            ],
        )
    ))
}

fn control_plane_scope_manifest_digest(
    revision: u64,
    memory_space_id: &str,
    mounted_subject_id: &str,
    entries: &[ControlPlaneScopeEntry],
) -> Result<String> {
    let encoded = bm_core::compact_runtime::json::to_vec(entries)
        .map_err(|error| Error::config("control_plane_scope_manifest", error.to_string()))?;
    Ok(format!(
        "sha256:{}",
        digest_fields(
            CONTROL_PLANE_SCOPE_MANIFEST_DIGEST_DOMAIN,
            &[
                &revision.to_be_bytes(),
                memory_space_id.as_bytes(),
                mounted_subject_id.as_bytes(),
                &encoded,
            ],
        )
    ))
}

pub(crate) fn json_sha256(value: &serde_json::Value, stage: &'static str) -> Result<String> {
    let encoded = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    Ok(format!("sha256:{:x}", Sha256::digest(encoded)))
}

fn is_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn digest_fields(domain: &[u8], fields: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, domain);
    for field in fields {
        hash_field(&mut hasher, field);
    }
    format!("{:x}", hasher.finalize())
}

pub(super) fn require_scope_component<'a>(
    value: &'a str,
    stage: &'static str,
    field: &str,
) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::config(stage, format!("{field} must not be empty")));
    }
    Ok(value)
}

fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}
