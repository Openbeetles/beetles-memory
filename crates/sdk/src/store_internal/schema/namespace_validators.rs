#![allow(unused_imports)]
use super::*;

#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub(super) fn validate_evidence_claim_manifest_structure(
    manifest: &GovernedEvidenceSourceClaimManifest,
    key: &str,
) -> Result<()> {
    let expected_key = governed_evidence_source_claim_manifest_key(
        &manifest.memory_space_id,
        &manifest.mounted_subject_id,
    )?;
    let mut bindings = manifest.owner_claim_bindings.clone();
    for binding in &bindings {
        binding.validate_for_scope(&manifest.memory_space_id, &manifest.mounted_subject_id)?;
    }
    bindings.compact_sort_by(|left, right| {
        left.owner_physical_key
            .cmp(&right.owner_physical_key)
            .then_with(|| left.claim_physical_key.cmp(&right.claim_physical_key))
    });
    let owner_keys = bindings
        .iter()
        .map(|binding| binding.owner_physical_key.clone())
        .collect::<Vec<_>>();
    let mut claim_keys = bindings
        .iter()
        .map(|binding| binding.claim_physical_key.clone())
        .collect::<Vec<_>>();
    claim_keys.compact_sort();
    if manifest.schema_version != GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_SCHEMA_VERSION
        || manifest.physical_key != key
        || expected_key != key
        || bindings != manifest.owner_claim_bindings
        || bindings.windows(2).any(|pair| {
            pair[0].owner_physical_key == pair[1].owner_physical_key
                || pair[0].claim_physical_key == pair[1].claim_physical_key
        })
        || manifest.owner_count != owner_keys.len()
        || manifest.claim_count != claim_keys.len()
        || manifest.owner_keys != owner_keys
        || manifest.claim_keys != claim_keys
        || manifest.owner_keys_digest
            != governed_evidence_source_claim_keys_digest(&manifest.owner_keys)
        || manifest.claim_keys_digest
            != governed_evidence_source_claim_keys_digest(&manifest.claim_keys)
        || manifest.closure_digest
            != governed_evidence_source_claim_closure_digest(
                &manifest.memory_space_id,
                &manifest.mounted_subject_id,
                &manifest.owner_claim_bindings,
                &manifest.owner_keys_digest,
                &manifest.claim_keys_digest,
            )
    {
        return Err(Error::config(
            "governed_evidence_source_claim_manifest",
            "evidence claim manifest structure or physical key mismatch",
        ));
    }
    Ok(())
}

pub(super) fn validate_runtime_skill_manifest_structure(
    manifest: &RuntimeSkillScopeManifest,
    key: &str,
) -> Result<()> {
    let expected_key =
        runtime_skill_scope_manifest_key(&manifest.memory_space_id, &manifest.owning_scope)?;
    let canonical_bindings = manifest
        .owner_bindings
        .windows(2)
        .all(|pair| pair[0].owner_ref < pair[1].owner_ref)
        && manifest.owner_bindings.iter().all(|binding| {
            binding.owner_ref.is_valid()
                && binding.owner_revision > 0
                && is_sha256_digest(&binding.content_digest)
                && canonical_runtime_skill_owner_key(
                    &manifest.memory_space_id,
                    &manifest.owning_scope,
                    &binding.owner_ref.owner_id,
                )
                .is_ok_and(|expected| expected == binding.owner_physical_key)
        });
    if manifest.schema_version != RUNTIME_SKILL_SCOPE_MANIFEST_SCHEMA_VERSION
        || manifest.revision == 0
        || manifest.physical_key != key
        || expected_key != key
        || manifest.owner_count != manifest.owner_bindings.len()
        || !canonical_bindings
        || manifest.bindings_digest != runtime_skill_manifest_bindings_digest(manifest)?
    {
        return Err(Error::config(
            "runtime_skill_scope_manifest",
            "runtime skill manifest structure or physical key mismatch",
        ));
    }
    Ok(())
}

pub(super) fn runtime_skill_manifest_bindings_digest(
    manifest: &RuntimeSkillScopeManifest,
) -> Result<String> {
    let encoded = bm_core::compact_runtime::json::to_vec(&manifest.owner_bindings)
        .map_err(|error| Error::config("runtime_skill_scope_manifest", error.to_string()))?;
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, b"runtime_skill_scope_bindings_digest_v1");
    hash_field(&mut hasher, &manifest.revision.to_be_bytes());
    hash_field(&mut hasher, manifest.memory_space_id.as_bytes());
    match &manifest.owning_scope {
        RuntimeSkillOwningScope::Subject { mounted_subject_id } => {
            hash_field(&mut hasher, b"subject");
            hash_field(&mut hasher, mounted_subject_id.as_bytes());
        }
        RuntimeSkillOwningScope::SharedProgram => hash_field(&mut hasher, b"shared_program"),
    }
    hash_field(&mut hasher, &encoded);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

pub(super) fn decode_recall<T: TypedRecallIndex>(
    key: &str,
    value: &serde_json::Value,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    decode_typed_recall_index::<T>(key, value.clone())
        .map(|_| ())
        .map_err(|error| invalid(error.to_string()))
}

pub(crate) fn classify_store_blob_address(
    namespace: &str,
    key: &str,
    value: Option<&[u8]>,
) -> Result<StoreAddressAdmission<StoreBlobDecoderKind>> {
    require_store_address(namespace, key)?;
    let Some(contract) = STORE_BLOB_NAMESPACE_REGISTRY
        .iter()
        .find(|contract| contract.namespace == namespace)
    else {
        return Ok(StoreAddressAdmission::Unknown);
    };
    if namespace == GENERIC_SKILL_BLOB_NAMESPACE {
        if key.starts_with(LEGACY_AGENT_TOOL_EXPERIENCE_KEY_PREFIX) {
            return Ok(StoreAddressAdmission::ForbiddenLegacy(
                StoreLegacyAddressKind::AgentToolExperienceBlobKeyPrefix,
            ));
        }
        if key.starts_with(LEGACY_RUNTIME_SKILL_KEY_PREFIX) {
            return Ok(StoreAddressAdmission::ForbiddenLegacy(
                StoreLegacyAddressKind::RuntimeSkillBlobKeyPrefix,
            ));
        }
        if value.is_some_and(legacy_runtime_skill_marker_matches) {
            return Ok(StoreAddressAdmission::ForbiddenLegacy(
                StoreLegacyAddressKind::RuntimeSkillBlobMarker,
            ));
        }
    }
    if namespace == PERCEPTION_MEDIA_NAMESPACE {
        if key.len() != "media:episode:sha256:".len() + 64
            || !key.starts_with("media:episode:sha256:")
            || !key["media:episode:sha256:".len()..]
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Ok(StoreAddressAdmission::Unknown);
        }
        if value.is_some_and(|bytes| bytes.is_empty() || bytes.len() > 8 * 1024 * 1024) {
            return Err(Error::config(
                "perception_media_admission",
                "durable media exceeds the bounded evidence budget",
            ));
        }
    }
    if namespace == super::super::unified_transcript::CONVERSATION_TRANSCRIPT_BLOB_NAMESPACE
        && !super::super::unified_transcript::is_valid_transcript_blob_key(key)
    {
        return Err(Error::config(
            "store_schema_validation",
            "invalid conversation_transcript_blob key",
        ));
    }
    Ok(StoreAddressAdmission::Active(contract.decoder_kind))
}

pub(super) fn require_store_address(namespace: &str, key: &str) -> Result<()> {
    if namespace.is_empty()
        || namespace != namespace.trim()
        || key.trim().is_empty()
        || namespace.contains('\0')
        || key.contains('\0')
    {
        return Err(Error::config(
            "store_schema_address",
            "namespace and key must be non-empty canonical address components",
        ));
    }
    Ok(())
}

pub(super) fn legacy_runtime_skill_marker_matches(value: &[u8]) -> bool {
    std::str::from_utf8(value).ok().is_some_and(|content| {
        content
            .trim_start()
            .starts_with(LEGACY_RUNTIME_SKILL_CONTENT_MARKER)
    })
}

pub const GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_SCHEMA_VERSION: u32 = 4;

pub const GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE: &str =
    "governed_evidence_source_claim_manifests";

pub const CONTROL_PLANE_SCOPE_MANIFEST_SCHEMA_VERSION: u32 = 1;

pub const CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE: &str = "control_plane_scope_manifests";

pub const RECALL_OWNER_SCOPE_BINDING_SCHEMA_VERSION: u32 = 1;

pub const RECALL_OWNER_SCOPE_BINDING_NAMESPACE: &str = "recall_owner_scope_bindings";

pub(super) const GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_KEY_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_manifest_key_v1";

pub(super) const GOVERNED_EVIDENCE_SOURCE_CLAIM_KEYS_DIGEST_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_keys_digest_v2";

pub(super) const GOVERNED_EVIDENCE_SOURCE_CLAIM_BINDING_DIGEST_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_binding_digest_v3";

pub(super) const GOVERNED_EVIDENCE_SOURCE_CLAIM_CLOSURE_DIGEST_DOMAIN: &[u8] =
    b"governed_evidence_source_claim_closure_digest_v3";

pub(super) const CONTROL_PLANE_SCOPE_MANIFEST_KEY_DOMAIN: &[u8] =
    b"control_plane_scope_manifest_key_v1";

pub(super) const CONTROL_PLANE_SCOPE_MANIFEST_DIGEST_DOMAIN: &[u8] =
    b"control_plane_scope_manifest_digest_v1";

pub(super) const RECALL_OWNER_SCOPE_BINDING_KEY_DOMAIN: &[u8] =
    b"recall_owner_scope_binding_key_v1";

pub(super) const RECALL_OWNER_SCOPE_BINDING_DIGEST_DOMAIN: &[u8] =
    b"recall_owner_scope_binding_digest_v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct ControlPlaneScopeEntry {
    pub namespace: String,
    pub key: String,
    pub content_sha256: String,
}

impl ControlPlaneScopeEntry {
    pub fn from_json(namespace: &str, key: &str, value: &serde_json::Value) -> Result<Self> {
        require_scope_component(namespace, "control_plane_scope_manifest", "namespace")?;
        require_scope_component(key, "control_plane_scope_manifest", "key")?;
        Ok(Self {
            namespace: namespace.to_string(),
            key: key.to_string(),
            content_sha256: json_sha256(value, "control_plane_scope_manifest")?,
        })
    }

    pub fn validate_value(&self, value: &serde_json::Value) -> Result<()> {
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
pub struct ControlPlaneScopeManifest {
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
    pub fn build(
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

    pub fn validate(&self, max_entries: usize) -> Result<()> {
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

pub fn control_plane_scope_manifest_key(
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
pub struct RecallOwnerScopeBinding {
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
    pub fn build(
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

    pub fn validate(&self) -> Result<()> {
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

pub fn recall_owner_scope_binding_key(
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

pub(super) fn control_plane_scope_manifest_digest(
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

pub(super) fn json_sha256(value: &serde_json::Value, stage: &'static str) -> Result<String> {
    let encoded = bm_core::compact_runtime::json::to_vec(value)
        .map_err(|error| Error::config(stage, error.to_string()))?;
    Ok(format!("sha256:{:x}", Sha256::digest(encoded)))
}

pub(super) fn is_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

pub(super) fn digest_fields(domain: &[u8], fields: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, domain);
    for field in fields {
        hash_field(&mut hasher, field);
    }
    format!("{:x}", hasher.finalize())
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "target-esp", allow(dead_code))]
pub struct GovernedEvidenceOwnerClaimMetadata {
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
pub struct GovernedEvidenceOwnerClaimBinding {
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
        if bm_core::memory::scoped_governed_evidence_document_key(space, &self.document_id)?
            != self.owner_physical_key
        {
            return Err(Error::config_code(
                "governed_evidence_source_claim_manifest",
                "evidence_address_mismatch",
            ));
        }
        Ok(())
    }

    pub fn from_document_claim(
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

    pub fn new(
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

    pub fn validate(&self) -> Result<()> {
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
pub struct GovernedEvidenceSourceClaimManifest {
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
    // Each manifest belongs to a bound owner. A new incarnation has a
    // different root even if every logical document name is reused.
    pub owner_claim_bindings: Vec<GovernedEvidenceOwnerClaimBinding>,
    pub closure_digest: String,
}

impl GovernedEvidenceSourceClaimManifest {
    pub fn build(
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
            owner_keys: owner_keys.clone(),
            claim_keys: claim_keys.clone(),
            owner_keys_digest,
            claim_keys_digest,
            owner_claim_bindings,
            closure_digest,
        })
    }

    pub fn validate_exact(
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

    #[cfg_attr(feature = "target-esp", allow(dead_code))]
    pub fn binding_for_owner(
        &self,
        owner_physical_key: &str,
    ) -> Option<&GovernedEvidenceOwnerClaimBinding> {
        self.owner_claim_bindings
            .binary_search_by(|binding| binding.owner_physical_key.as_str().cmp(owner_physical_key))
            .ok()
            .map(|index| &self.owner_claim_bindings[index])
    }
}

pub fn governed_evidence_source_claim_manifest_key(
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

pub fn validate_governed_evidence_source_claim_scope_closure(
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

pub(super) fn governed_evidence_source_claim_keys_digest(keys: &[String]) -> String {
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

pub(super) fn governed_evidence_source_claim_binding_digest(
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

pub(super) fn governed_evidence_source_claim_closure_digest(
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

pub(super) fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}
