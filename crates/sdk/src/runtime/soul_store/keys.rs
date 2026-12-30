//! Single-source key derivation, layer locator validation, intent digesting, and durable
//! operation result contracts for Subject Soul & Relationship Source governance on `MemoryStorage`.

use bm_core::memory::{
    canonical_relationship_source_revision_ref_v1, hash_soul_key_domain_hex32,
    normalize_private_garden_doc_path, relationship_source_owner_prefix,
    relationship_source_space_prefix, scoped_governed_evidence_document_key,
    subject_soul_owner_prefix, subject_soul_subject_prefix, ConversationKey,
    MemoryMutationBusinessResult, MemoryMutationOperationIdentity, MemoryMutationOperationKind,
    MemoryMutationReceipt, PerceptionSourceKey, SubjectSoulLifecycleStateV1,
    SubjectSoulMutationOutcomeV1, SubjectSoulMutationReportV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulOwnerV1, SubjectSoulSourceRefV1, TranscriptTurnHeader, SUBJECT_SOUL_SCHEMA_VERSION,
};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::storage::schema::CONVERSATION_TRANSCRIPT_TURN_NAMESPACE;
use crate::storage::types::{Mutation, Precondition};

pub(crate) const SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE: &str = "subject_soul_lifecycle_heads";
pub(crate) const SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE: &str = "subject_soul_revision_materials";
pub(crate) const SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE: &str = "subject_soul_scope_manifests";
pub(crate) const SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE: &str =
    "subject_soul_generation_tombstones";
pub(crate) const SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE: &str =
    "subject_soul_relationship_projections";
pub(crate) const SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE: &str = "subject_soul_operation_results";

pub(crate) fn subject_global_soul_namespaces() -> impl Iterator<Item = &'static str> {
    crate::storage::schema::JSON_NAMESPACES
        .iter()
        .map(|spec| spec.namespace)
        .filter(|ns| crate::storage::schema::is_subject_global_soul_namespace(ns))
}

pub(crate) const RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE: &str =
    "relationship_source_constitutions";
pub(crate) const RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE: &str =
    "relationship_source_scope_manifests";
pub(crate) const RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE: &str =
    "relationship_source_operation_results";

pub(crate) const GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE: &str = "governed_evidence_documents";
pub(crate) const PERCEPTION_EPISODE_NAMESPACE: &str = "perception_episodes";
pub(crate) const TURN_PERSONA_EVIDENCE_NAMESPACE: &str = "soul_turn_persona_evidence";

pub(crate) const MAX_EPISODE_ID_LEN: usize = 160;

pub(crate) fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

pub(crate) fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn require_nonempty_component<'a>(value: &'a str, stage: &'static str) -> Result<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid_input(
            stage,
            "scope key component must not be empty",
        ));
    }
    Ok(trimmed)
}

/// Bit-for-bit canonical scoped store key: `scope:sha256:<64-hex>`.
pub(crate) fn canonical_scoped_store_key(domain: &str, components: &[&str]) -> Result<String> {
    let domain = require_nonempty_component(domain, "canonical_scoped_store_key")?;
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, domain.as_bytes());
    for component in components {
        let component = require_nonempty_component(component, "canonical_scoped_store_key")?;
        hash_field(&mut hasher, component.as_bytes());
    }
    Ok(format!("scope:sha256:{:x}", hasher.finalize()))
}

fn soul_subkey(
    domain: &[u8],
    space: &str,
    subject: &str,
    soul: &str,
    kind: &str,
    extra: &[&[u8]],
    stage: &'static str,
) -> Result<String> {
    let (space, subject, soul) = (
        require_nonempty_component(space, stage)?,
        require_nonempty_component(subject, stage)?,
        require_nonempty_component(soul, stage)?,
    );
    let mut parts: Vec<&[u8]> = vec![space.as_bytes(), subject.as_bytes(), soul.as_bytes()];
    parts.extend_from_slice(extra);
    let prefix = subject_soul_owner_prefix(space, subject, soul);
    let tag = hash_soul_key_domain_hex32(domain, &parts);
    Ok(format!("{prefix}{kind}:{tag}"))
}

pub(crate) fn subject_soul_scope_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
) -> Result<String> {
    let space = require_nonempty_component(memory_space_id, "subject_soul_scope_key")?;
    let subject = require_nonempty_component(subject_id, "subject_soul_scope_key")?;
    let soul = require_nonempty_component(soul_id, "subject_soul_scope_key")?;
    Ok(format!(
        "{}root",
        subject_soul_owner_prefix(space, subject, soul)
    ))
}

pub(crate) fn subject_soul_revision_material_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    generation: u64,
    revision: u64,
) -> Result<String> {
    if generation == 0 || revision == 0 {
        return Err(Error::invalid_input(
            "subject_soul_revision_material_key",
            "generation and revision must be >= 1",
        ));
    }
    let (gen_text, rev_text) = (generation.to_string(), revision.to_string());
    soul_subkey(
        b"subject-soul-material",
        memory_space_id,
        subject_id,
        soul_id,
        "mat",
        &[gen_text.as_bytes(), rev_text.as_bytes()],
        "subject_soul_revision_material_key",
    )
}

pub(crate) fn subject_soul_generation_tombstone_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    generation: u64,
) -> Result<String> {
    if generation == 0 {
        return Err(Error::invalid_input(
            "subject_soul_generation_tombstone_key",
            "generation must be >= 1",
        ));
    }
    let gen_text = generation.to_string();
    soul_subkey(
        b"subject-soul-tombstone",
        memory_space_id,
        subject_id,
        soul_id,
        "tomb",
        &[gen_text.as_bytes()],
        "subject_soul_generation_tombstone_key",
    )
}

pub(crate) fn subject_soul_relationship_projection_key(
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
    relationship_id: &str,
    generation: u64,
) -> Result<String> {
    if generation == 0 {
        return Err(Error::invalid_input(
            "subject_soul_relationship_projection_key",
            "generation must be >= 1",
        ));
    }
    let rel =
        require_nonempty_component(relationship_id, "subject_soul_relationship_projection_key")?;
    let gen_text = generation.to_string();
    soul_subkey(
        b"subject-soul-relationship-projection",
        memory_space_id,
        subject_id,
        soul_id,
        "rel",
        &[rel.as_bytes(), gen_text.as_bytes()],
        "subject_soul_relationship_projection_key",
    )
}

pub(crate) fn subject_soul_operation_result_key(
    identity: &MemoryMutationOperationIdentity,
) -> Result<String> {
    let space = require_nonempty_component(
        identity.memory_space_id(),
        "subject_soul_operation_result_key",
    )?;
    let subject = require_nonempty_component(
        identity.mounted_subject_id(),
        "subject_soul_operation_result_key",
    )?;
    Ok(format!(
        "{}op:{}",
        subject_soul_subject_prefix(space, subject),
        identity.storage_key()
    ))
}

pub(crate) fn relationship_source_scope_key(
    memory_space_id: &str,
    relationship_id: &str,
) -> Result<String> {
    let space = require_nonempty_component(memory_space_id, "relationship_source_scope_key")?;
    let rel = require_nonempty_component(relationship_id, "relationship_source_scope_key")?;
    Ok(format!(
        "{}root",
        relationship_source_owner_prefix(space, rel)
    ))
}

pub(crate) fn relationship_source_operation_result_key(
    identity: &MemoryMutationOperationIdentity,
) -> Result<String> {
    let space = require_nonempty_component(
        identity.memory_space_id(),
        "relationship_source_operation_result_key",
    )?;
    Ok(format!(
        "{}op:{}",
        relationship_source_space_prefix(space),
        identity.storage_key()
    ))
}

pub(crate) fn relationship_source_revision_key(
    memory_space_id: &str,
    relationship_id: &str,
    revision: u64,
) -> Result<String> {
    canonical_relationship_source_revision_ref_v1(memory_space_id, relationship_id, revision)
        .map_err(|err| Error::invalid_input("relationship_source_revision_key", err.reason))
}

fn layer_address(
    space: &str,
    subject: &str,
    soul: &str,
    ns: &str,
    locator: &str,
) -> Result<String> {
    let space = require_nonempty_component(space, "subject_soul_layer_key")?;
    let subject = require_nonempty_component(subject, "subject_soul_layer_key")?;
    let soul = require_nonempty_component(soul, "subject_soul_layer_key")?;
    let ns = require_nonempty_component(ns, "subject_soul_layer_key")?;
    let locator = require_nonempty_component(locator, "subject_soul_layer_key")?;
    let owner_prefix = subject_soul_owner_prefix(space, subject, soul);
    let tag = hash_soul_key_domain_hex32(
        b"subject-soul-layer",
        &[
            space.as_bytes(),
            subject.as_bytes(),
            soul.as_bytes(),
            ns.as_bytes(),
            locator.as_bytes(),
        ],
    );
    Ok(format!("{owner_prefix}lay:{tag}:{locator}"))
}

/// Opaque hashed physical key for any non-Core/non-Ledger `SubjectGlobalSoul` layer document.
pub(crate) fn soul_layer_key(
    owner: &SubjectSoulOwnerV1,
    ns: &str,
    logical: &str,
) -> Result<String> {
    let opaque = canonical_scoped_store_key(
        "subject-soul-locator",
        &[
            &owner.memory_space_id,
            &owner.subject_id,
            &owner.soul_id,
            ns,
            logical,
        ],
    )?;
    let (_, locator) = opaque.rsplit_once(':').ok_or_else(|| {
        Error::config_code("subject_soul_layer", "owner_or_logical_address_mismatch")
    })?;
    layer_address(
        &owner.memory_space_id,
        &owner.subject_id,
        &owner.soul_id,
        ns,
        locator,
    )
}

/// Validates that a `SubjectSoulOwnedDocumentV1`'s physical key binds cleanly to its owner & locator.
pub(crate) fn validate_soul_layer_doc(doc: &SubjectSoulOwnedDocumentV1) -> Result<()> {
    let invalid = || Error::config_code("subject_soul_layer", "owner_or_logical_address_mismatch");
    let expected = match doc.namespace.as_str() {
        "self_authored_core" | "core_revision_ledger" => {
            subject_soul_scope_key(&doc.memory_space_id, &doc.subject_id, &doc.soul_id)?
        }
        "private_garden" | TURN_PERSONA_EVIDENCE_NAMESPACE => {
            let field = if doc.namespace == "private_garden" {
                "path"
            } else {
                "evidence_id"
            };
            let logical = doc
                .body
                .get(field)
                .and_then(|v| v.as_str())
                .ok_or_else(invalid)?;
            if doc.namespace == "private_garden"
                && normalize_private_garden_doc_path(logical)? != logical
            {
                return Err(invalid());
            }
            soul_layer_key(
                &SubjectSoulOwnerV1 {
                    memory_space_id: doc.memory_space_id.clone(),
                    subject_id: doc.subject_id.clone(),
                    soul_id: doc.soul_id.clone(),
                },
                &doc.namespace,
                logical,
            )?
        }
        _ => {
            let (_, locator) = doc.physical_key.rsplit_once(':').ok_or_else(invalid)?;
            if !is_lower_hex_64(locator) {
                return Err(invalid());
            }
            layer_address(
                &doc.memory_space_id,
                &doc.subject_id,
                &doc.soul_id,
                &doc.namespace,
                locator,
            )?
        }
    };
    if expected != doc.physical_key {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn perception_episode_storage_key(
    memory_space_id: &str,
    subject_id: &str,
    source: &PerceptionSourceKey,
    episode_id: &str,
) -> Result<String> {
    source.validate_contract()?;
    for value in [memory_space_id, subject_id, episode_id] {
        if value.is_empty() || value.len() > MAX_EPISODE_ID_LEN {
            return Err(Error::invalid_input(
                "perception_episode_key",
                "episode address contains an empty or overlong component",
            ));
        }
    }
    let bytes =
        bm_core::compact_runtime::json::to_vec(&(memory_space_id, subject_id, source, episode_id))
            .map_err(|error| Error::invalid_input("perception_episode_key", error.to_string()))?;
    Ok(format!("episode:sha256:{:x}", Sha256::digest(bytes)))
}

pub(crate) fn subject_soul_source_address(
    source: &SubjectSoulSourceRefV1,
) -> Result<(String, String)> {
    match source {
        SubjectSoulSourceRefV1::Transcript(src) => {
            let key =
                ConversationKey::new(&src.memory_space_id, &src.channel_id, &src.conversation_id)?;
            Ok((
                CONVERSATION_TRANSCRIPT_TURN_NAMESPACE.to_string(),
                TranscriptTurnHeader::storage_key_for(&key, &src.subject_id, &src.turn_id),
            ))
        }
        SubjectSoulSourceRefV1::Perception(src) => Ok((
            PERCEPTION_EPISODE_NAMESPACE.to_string(),
            perception_episode_storage_key(
                &src.memory_space_id,
                &src.subject_id,
                &src.source,
                &src.episode_id,
            )?,
        )),
        SubjectSoulSourceRefV1::Evidence(src) => Ok((
            GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE.to_string(),
            scoped_governed_evidence_document_key(&src.memory_space_id, &src.owner_ref.owner_id)?,
        )),
    }
}

pub(crate) fn canonical_mor_intent_digest_from_core_digest(hex64: &str) -> Result<String> {
    if !is_lower_hex_64(hex64) {
        return Err(Error::invalid_input(
            "mor_intent_digest",
            "core intent digest must be 64 lowercase hex characters",
        ));
    }
    Ok(format!("sha256:{hex64}"))
}

/// Computes a deterministic 64-hex intent digest binding a Soul core intent with any
/// additional non-Soul mutations and preconditions in a composite atomic transaction.
pub(crate) fn canonical_subject_soul_full_intent_digest(
    core_intent_digest: &str,
    additional_mutations: &[Mutation],
    additional_preconditions: &[Precondition],
) -> Result<String> {
    if !is_lower_hex_64(core_intent_digest) {
        return Err(Error::invalid_input(
            "subject_soul_full_intent_digest",
            "core intent digest must be canonical lowercase hex without prefix",
        ));
    }
    if additional_mutations.is_empty() && additional_preconditions.is_empty() {
        return Ok(core_intent_digest.to_string());
    }
    let mut mut_parts = additional_mutations
        .iter()
        .map(encode_mutation_digest_part)
        .collect::<Result<Vec<_>>>()?;
    mut_parts.sort();
    let mut pre_parts = additional_preconditions
        .iter()
        .map(encode_precondition_digest_part)
        .collect::<Result<Vec<_>>>()?;
    pre_parts.sort();

    let mut hasher = Sha256::new();
    hash_field(&mut hasher, b"beetle_memory_subject_soul_full_intent_v1");
    hash_field(&mut hasher, core_intent_digest.as_bytes());
    for group in [&mut_parts, &pre_parts] {
        hasher.update((group.len() as u64).to_be_bytes());
        for part in group {
            hash_field(&mut hasher, part);
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn encode_mutation_digest_part(mutation: &Mutation) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    match mutation {
        Mutation::PutJson {
            namespace,
            key,
            value,
        } => {
            buf.push(1);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
            buf.push(0);
            buf.extend_from_slice(
                &bm_core::compact_runtime::json::to_vec(value)
                    .map_err(|e| Error::config("subject_soul_full_intent_digest", e.to_string()))?,
            );
        }
        Mutation::DeleteJson { namespace, key } => {
            buf.push(2);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
        }
        Mutation::DeleteJsonIfPresent { namespace, key } => {
            buf.push(3);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
        }
        Mutation::PutBlob {
            namespace,
            key,
            bytes,
        } => {
            buf.push(4);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
            buf.push(0);
            buf.extend_from_slice(&Sha256::digest(bytes));
        }
        Mutation::DeleteBlob { namespace, key } => {
            buf.push(5);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
        }
        Mutation::DeleteBlobIfPresent { namespace, key } => {
            buf.push(6);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
        }
        Mutation::AppendEvent(ev) => {
            buf.push(7);
            buf.extend_from_slice(
                &bm_core::compact_runtime::json::to_vec(ev)
                    .map_err(|e| Error::config("subject_soul_full_intent_digest", e.to_string()))?,
            );
        }
        Mutation::DeleteEventIfPresent { event_id } => {
            buf.push(8);
            buf.extend_from_slice(event_id.as_bytes());
        }
    }
    Ok(buf)
}

fn encode_precondition_digest_part(pre: &Precondition) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    match pre {
        Precondition::JsonAbsent { namespace, key } => {
            buf.push(1);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
        }
        Precondition::JsonExact {
            namespace,
            key,
            expected,
        } => {
            buf.push(2);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
            buf.push(0);
            buf.extend_from_slice(
                &bm_core::compact_runtime::json::to_vec(expected)
                    .map_err(|e| Error::config("subject_soul_full_intent_digest", e.to_string()))?,
            );
        }
        Precondition::JsonPrefixCount {
            namespace,
            prefix,
            expected_count,
        } => {
            buf.push(3);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(prefix.as_bytes());
            buf.extend_from_slice(&(*expected_count as u64).to_be_bytes());
        }
        Precondition::BlobAbsent { namespace, key } => {
            buf.push(4);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
        }
        Precondition::BlobExactSha256 {
            namespace,
            key,
            expected_sha256,
        } => {
            buf.push(5);
            buf.extend_from_slice(namespace.as_bytes());
            buf.push(0);
            buf.extend_from_slice(key.as_bytes());
            buf.extend_from_slice(expected_sha256);
        }
    }
    Ok(buf)
}

/// Durable operation result persisted in `subject_soul_operation_results`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubjectSoulDurableOperationResultV1 {
    pub(crate) schema_version: u32,
    pub(crate) identity: MemoryMutationOperationIdentity,
    pub(crate) soul_id: String,
    pub(crate) committed_report: SubjectSoulMutationReportV1,
    pub(crate) content_digest: String,
}

impl SubjectSoulDurableOperationResultV1 {
    pub(crate) fn new(
        identity: MemoryMutationOperationIdentity,
        soul_id: impl Into<String>,
        committed_report: SubjectSoulMutationReportV1,
    ) -> Result<Self> {
        let mut result = Self {
            schema_version: SUBJECT_SOUL_SCHEMA_VERSION,
            identity,
            soul_id: soul_id.into(),
            committed_report,
            content_digest: String::new(),
        };
        result.content_digest = result.canonical_content_digest()?;
        result.validate_contract()?;
        Ok(result)
    }

    pub(crate) fn validate_contract(&self) -> Result<()> {
        self.identity.validate_contract()?;
        self.committed_report
            .validate_contract()
            .map_err(|error| Error::config("subject_soul_operation_result", error.to_string()))?;
        if self.schema_version != SUBJECT_SOUL_SCHEMA_VERSION
            || self.soul_id.trim().is_empty()
            || !matches!(
                self.identity.operation_kind(),
                MemoryMutationOperationKind::SoulEvidence
                    | MemoryMutationOperationKind::SoulProvision
                    | MemoryMutationOperationKind::SoulRevision
                    | MemoryMutationOperationKind::SoulArchive
                    | MemoryMutationOperationKind::SoulRestore
                    | MemoryMutationOperationKind::SoulReset
                    | MemoryMutationOperationKind::SoulReseed
                    | MemoryMutationOperationKind::SoulDelete
                    | MemoryMutationOperationKind::RetiredSubjectResidueErase
                    | MemoryMutationOperationKind::VisualMemoryWithdrawal
                    | MemoryMutationOperationKind::ProceduralLifecycle
            )
            || self.committed_report.outcome != SubjectSoulMutationOutcomeV1::Committed
            || self.committed_report.replayed
            || !is_lower_hex_64(&self.content_digest)
            || self.canonical_content_digest()? != self.content_digest
        {
            return Err(Error::config(
                "subject_soul_operation_result",
                "durable Subject Soul operation result is non-canonical",
            ));
        }
        Ok(())
    }

    pub(crate) fn canonical_content_digest(&self) -> Result<String> {
        let mut canonical = self.clone();
        canonical.content_digest.clear();
        let encoded = bm_core::compact_runtime::json::to_vec(&canonical)
            .map_err(|error| Error::config("subject_soul_operation_result", error.to_string()))?;
        let mut hasher = Sha256::new();
        hash_field(&mut hasher, b"subject_soul_durable_operation_result_v1");
        hash_field(&mut hasher, &encoded);
        Ok(format!("{:x}", hasher.finalize()))
    }
}

pub(crate) use crate::runtime::soul_store::relationship_write::RelationshipSourceDurableOperationResultV1;

/// Opaque visual withdrawal effect digest concealing private Soul addresses on replay.
pub(crate) fn visual_owner_effect_digest(
    transaction_id: &str,
    deleted: bool,
    redacted_turns: u64,
    result: Option<&SubjectSoulDurableOperationResultV1>,
) -> String {
    let mut hash = Sha256::new();
    hash.update(b"bm.visual-owner-effect.v1");
    hash.update(transaction_id.as_bytes());
    hash.update([u8::from(deleted)]);
    hash.update(redacted_turns.to_be_bytes());
    if let Some(result) = result {
        hash.update(result.content_digest.as_bytes());
    }
    format!("sha256:{:x}", hash.finalize())
}

/// Validates composite receipt business result binding for VisualWithdrawal & Retirement Erasure.
pub(crate) fn validate_composite_result(
    receipt: &MemoryMutationReceipt,
    result: Option<&SubjectSoulDurableOperationResultV1>,
) -> Result<()> {
    let invalid = || {
        Error::config_code(
            "memory_write_transaction_repair_required",
            "invalid_composite_owner_result",
        )
    };
    receipt.validate_contract().map_err(|_| invalid())?;
    receipt.business_result_digest().map_err(|_| invalid())?;
    if let Some(result) = result {
        result.validate_contract().map_err(|_| invalid())?;
        if result.identity != receipt.identity
            || result.committed_report.transaction_id.as_deref() != Some(&receipt.transaction_id)
            || result.committed_report.durable_receipt_ref.as_deref()
                != Some(receipt.audit_record_id.as_str())
        {
            return Err(invalid());
        }
    }
    match (
        receipt.business_result.as_ref(),
        receipt.identity.operation_kind(),
    ) {
        (
            Some(MemoryMutationBusinessResult::VisualWithdrawal {
                owner_effect_digest,
                deleted,
                redacted_turns,
            }),
            MemoryMutationOperationKind::VisualMemoryWithdrawal,
        ) if owner_effect_digest
            == &visual_owner_effect_digest(
                &receipt.transaction_id,
                *deleted,
                *redacted_turns,
                result,
            ) =>
        {
            Ok(())
        }
        (
            Some(MemoryMutationBusinessResult::Erasure {
                erased,
                soul_result_digest,
                ..
            }),
            MemoryMutationOperationKind::RetiredSubjectResidueErase,
        ) if (erased.souls == 0 && result.is_none() && soul_result_digest.is_none())
            || (erased.souls == 1
                && result.is_some_and(|r| {
                    r.committed_report.state_after == SubjectSoulLifecycleStateV1::Deleted
                        && soul_result_digest
                            .as_deref()
                            .and_then(|d| d.strip_prefix("sha256:"))
                            == Some(r.content_digest.as_str())
                })) =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}
