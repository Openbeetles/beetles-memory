//! Single-parse point-read admission (`AdmittedJsonDoc`) sharing validation primitives
//! with `schema::validate_store_json_value`.
//!
//! Excludes pre-F-18 `require_object_fields` types so raw-byte decoding can never bypass
//! exact-field admission.

use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::{
    long_term_version_head_key, long_term_version_material_key, ConversationCatalogHead,
    ConversationMeta, ExecutionState, LongTermMemoryExtractionState, LongTermMemoryHeadManifest,
    LongTermMemoryVersionMaterial, LongTermMemoryVersionScopeManifest, MemoryMutationAuditRecord,
    MemoryMutationReceipt, TranscriptTurnHeader, WorldSense,
};
use bm_core::reminder::ReminderItem;
use bm_core::task_execution::{TaskArtifactRecord, TaskLearningRecord, TaskRunRecord};
use bm_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{
    validate_store_json_value, StoreJsonDecoderKind, LEGACY_AGENT_TOOL_EXPERIENCE_KEY_PREFIX,
    LEGACY_RUNTIME_SKILL_CONTENT_MARKER, LEGACY_RUNTIME_SKILL_KEY_PREFIX,
};
use crate::store_internal::compaction::{self, StoredCheckpoint};
use crate::store_internal::message_index::MessageIndexRow;
use crate::store_internal::transcript_query::TranscriptCatalogState;
use crate::store_internal::unified_transcript::{
    validate_conversation_meta, validate_transcript_turn_header,
};

pub(super) fn validate_generic_skill_meta(
    key: &str,
    names: &[String],
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    if !matches!(key, "order" | "disabled") {
        return Err(invalid(
            "generic skill metadata only admits order or disabled".to_string(),
        ));
    }
    if names.iter().any(|name| {
        name.trim().is_empty()
            || name != name.trim()
            || name.starts_with(LEGACY_RUNTIME_SKILL_KEY_PREFIX)
            || name.starts_with(LEGACY_AGENT_TOOL_EXPERIENCE_KEY_PREFIX)
            || name.contains(LEGACY_RUNTIME_SKILL_CONTENT_MARKER)
    }) {
        return Err(invalid(
            "generic skill metadata must not contain runtime skill identity or markers".to_string(),
        ));
    }
    if names.iter().collect_btree_set().len() != names.len() {
        return Err(invalid(
            "generic skill metadata names must be unique".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn validate_long_term_version_material(
    key: &str,
    material: &LongTermMemoryVersionMaterial,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    if !material.validate_contract().accepted
        || long_term_version_material_key(
            &material.memory_space_id,
            &material.factual_owner_id,
            &material.owner_ref,
            material.owner_revision,
        )
        .ok()
        .as_deref()
            != Some(key)
    {
        return Err(invalid(
            "long-term material contract or physical key mismatch".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn validate_long_term_head_manifest(
    key: &str,
    head: &LongTermMemoryHeadManifest,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    if !head.validate_contract().accepted
        || long_term_version_head_key(
            &head.memory_space_id,
            &head.factual_owner_id,
            &head.owner_ref,
        )
        .ok()
        .as_deref()
            != Some(key)
    {
        return Err(invalid(
            "long-term head contract or physical key mismatch".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn validate_long_term_version_scope_manifest(
    key: &str,
    manifest: &LongTermMemoryVersionScopeManifest,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    if manifest.physical_key != key
        || bm_core::memory::validate_long_term_scope_manifest_root(
            manifest,
            &manifest.memory_space_id,
            &manifest.factual_owner_id,
        )
        .is_err()
    {
        return Err(invalid(
            "long-term scope manifest structure or physical key mismatch".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn validate_memory_mutation_receipt(
    key: &str,
    receipt: &MemoryMutationReceipt,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    receipt
        .validate_contract()
        .map_err(|error| invalid(error.to_string()))?;
    if receipt.identity.storage_key() != key {
        return Err(invalid(
            "mutation receipt identity does not match its physical key".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn validate_memory_mutation_audit(
    key: &str,
    audit: &MemoryMutationAuditRecord,
    invalid: impl Fn(String) -> Error,
) -> Result<()> {
    audit
        .validate_contract()
        .map_err(|error| invalid(error.to_string()))?;
    if audit.audit_record_id != key {
        return Err(invalid(
            "mutation audit identity does not match its physical key".to_string(),
        ));
    }
    Ok(())
}

pub(crate) trait AdmittedJsonDoc: Sized + DeserializeOwned {
    fn decode_and_admit_bytes(
        decoder: StoreJsonDecoderKind,
        namespace: &str,
        key: &str,
        bytes: &[u8],
        stage: &'static str,
    ) -> Result<Self>;

    fn decode_and_admit_value(
        decoder: StoreJsonDecoderKind,
        namespace: &str,
        key: &str,
        value: &Value,
        stage: &'static str,
    ) -> Result<Self>;
}

fn ensure_decoder(
    actual: StoreJsonDecoderKind,
    expected: StoreJsonDecoderKind,
    key: &str,
    stage: &'static str,
) -> Result<()> {
    if actual != expected {
        return Err(Error::config(
            stage,
            format!("{key}: decoder mismatch (expected {expected:?}, got {actual:?})"),
        ));
    }
    Ok(())
}

macro_rules! impl_typed_admitted_doc {
    ($ty:ty, $decoder:expr, $validator:path) => {
        impl AdmittedJsonDoc for $ty {
            fn decode_and_admit_bytes(
                decoder: StoreJsonDecoderKind,
                _namespace: &str,
                key: &str,
                bytes: &[u8],
                stage: &'static str,
            ) -> Result<Self> {
                ensure_decoder(decoder, $decoder, key, stage)?;
                let invalid = |detail: String| Error::config(stage, format!("{key}: {detail}"));
                let doc: Self = bm_core::compact_runtime::json::from_slice(bytes)
                    .map_err(|error| invalid(error.to_string()))?;
                $validator(key, &doc, invalid)?;
                Ok(doc)
            }

            fn decode_and_admit_value(
                decoder: StoreJsonDecoderKind,
                _namespace: &str,
                key: &str,
                value: &Value,
                stage: &'static str,
            ) -> Result<Self> {
                ensure_decoder(decoder, $decoder, key, stage)?;
                let invalid = |detail: String| Error::config(stage, format!("{key}: {detail}"));
                let doc: Self = bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|error| invalid(error.to_string()))?;
                $validator(key, &doc, invalid)?;
                Ok(doc)
            }
        }
    };
}

impl_typed_admitted_doc!(
    ConversationMeta,
    StoreJsonDecoderKind::ConversationMeta,
    validate_conversation_meta
);
impl_typed_admitted_doc!(
    TranscriptTurnHeader,
    StoreJsonDecoderKind::ConversationTranscriptTurnHeader,
    validate_transcript_turn_header
);
impl_typed_admitted_doc!(
    Vec<String>,
    StoreJsonDecoderKind::GenericSkillMeta,
    validate_generic_skill_meta
);
impl_typed_admitted_doc!(
    LongTermMemoryVersionMaterial,
    StoreJsonDecoderKind::LongTermVersionMaterial,
    validate_long_term_version_material
);
impl_typed_admitted_doc!(
    LongTermMemoryHeadManifest,
    StoreJsonDecoderKind::LongTermHeadManifest,
    validate_long_term_head_manifest
);
impl_typed_admitted_doc!(
    LongTermMemoryVersionScopeManifest,
    StoreJsonDecoderKind::LongTermVersionScopeManifest,
    validate_long_term_version_scope_manifest
);
impl_typed_admitted_doc!(
    MemoryMutationReceipt,
    StoreJsonDecoderKind::MemoryMutationReceipt,
    validate_memory_mutation_receipt
);
impl_typed_admitted_doc!(
    MemoryMutationAuditRecord,
    StoreJsonDecoderKind::MemoryMutationAudit,
    validate_memory_mutation_audit
);

impl AdmittedJsonDoc for StoredCheckpoint {
    fn decode_and_admit_bytes(
        decoder: StoreJsonDecoderKind,
        namespace: &str,
        key: &str,
        bytes: &[u8],
        stage: &'static str,
    ) -> Result<Self> {
        ensure_decoder(
            decoder,
            StoreJsonDecoderKind::ConversationCompaction,
            key,
            stage,
        )?;
        if namespace != compaction::CHECKPOINT {
            return Err(Error::config_code(
                compaction::STAGE,
                "unexpected_checkpoint_namespace",
            ));
        }
        let stored: Self = bm_core::compact_runtime::json::from_slice(bytes)
            .map_err(|error| Error::config(compaction::STAGE, error.to_string()))?;
        compaction::validate_stored_checkpoint(key, &stored)?;
        Ok(stored)
    }

    fn decode_and_admit_value(
        decoder: StoreJsonDecoderKind,
        namespace: &str,
        key: &str,
        value: &Value,
        stage: &'static str,
    ) -> Result<Self> {
        ensure_decoder(
            decoder,
            StoreJsonDecoderKind::ConversationCompaction,
            key,
            stage,
        )?;
        if namespace != compaction::CHECKPOINT {
            return Err(Error::config_code(
                compaction::STAGE,
                "unexpected_checkpoint_namespace",
            ));
        }
        let stored: Self = bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|error| Error::config(compaction::STAGE, error.to_string()))?;
        compaction::validate_stored_checkpoint(key, &stored)?;
        Ok(stored)
    }
}

impl AdmittedJsonDoc for Value {
    fn decode_and_admit_bytes(
        decoder: StoreJsonDecoderKind,
        namespace: &str,
        key: &str,
        bytes: &[u8],
        stage: &'static str,
    ) -> Result<Self> {
        let value: Value = bm_core::compact_runtime::json::from_slice(bytes)
            .map_err(|error| Error::config(stage, error.to_string()))?;
        validate_store_json_value(decoder, namespace, key, &value, stage)?;
        Ok(value)
    }

    fn decode_and_admit_value(
        decoder: StoreJsonDecoderKind,
        namespace: &str,
        key: &str,
        value: &Value,
        stage: &'static str,
    ) -> Result<Self> {
        validate_store_json_value(decoder, namespace, key, value, stage)?;
        Ok(value.clone())
    }
}

macro_rules! impl_opaque_admitted_doc {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl AdmittedJsonDoc for $ty {
                fn decode_and_admit_bytes(
                    decoder: StoreJsonDecoderKind,
                    _namespace: &str,
                    key: &str,
                    bytes: &[u8],
                    stage: &'static str,
                ) -> Result<Self> {
                    ensure_decoder(decoder, StoreJsonDecoderKind::OpaqueExisting, key, stage)?;
                    bm_core::compact_runtime::json::from_slice(bytes)
                        .map_err(|error| Error::config(stage, error.to_string()))
                }

                fn decode_and_admit_value(
                    decoder: StoreJsonDecoderKind,
                    _namespace: &str,
                    key: &str,
                    value: &Value,
                    stage: &'static str,
                ) -> Result<Self> {
                    ensure_decoder(decoder, StoreJsonDecoderKind::OpaqueExisting, key, stage)?;
                    bm_core::compact_runtime::json::from_value_ref(value)
                        .map_err(|error| Error::config(stage, error.to_string()))
                }
            }
        )+
    };
}

impl_opaque_admitted_doc!(
    ExecutionState,
    LongTermMemoryExtractionState,
    WorldSense,
    MessageIndexRow,
    TaskRunRecord,
    TaskArtifactRecord,
    TaskLearningRecord,
    ReminderItem,
    ConversationCatalogHead,
    TranscriptCatalogState,
);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stored_checkpoint_admitted_doc_enforces_namespace_and_compaction_stage() {
        let wrong_ns = StoredCheckpoint::decode_and_admit_bytes(
            StoreJsonDecoderKind::ConversationCompaction,
            compaction::GOVERNANCE,
            "k1",
            b"{}",
            "store_json_decode",
        )
        .unwrap_err();
        assert_eq!(wrong_ns.stage(), compaction::STAGE);
        assert!(
            wrong_ns
                .to_string()
                .contains("unexpected_checkpoint_namespace"),
            "unexpected error detail: {wrong_ns}"
        );

        let malformed = StoredCheckpoint::decode_and_admit_bytes(
            StoreJsonDecoderKind::ConversationCompaction,
            compaction::CHECKPOINT,
            "k1",
            b"{bad",
            "store_json_decode",
        )
        .unwrap_err();
        assert_eq!(malformed.stage(), compaction::STAGE);

        let malformed_val = StoredCheckpoint::decode_and_admit_value(
            StoreJsonDecoderKind::ConversationCompaction,
            compaction::CHECKPOINT,
            "k1",
            &json!({"unexpected": true}),
            "store_json_decode",
        )
        .unwrap_err();
        assert_eq!(malformed_val.stage(), compaction::STAGE);
    }

    #[test]
    fn opaque_admitted_doc_rejects_non_opaque_namespace_decoder() {
        let err = ExecutionState::decode_and_admit_bytes(
            StoreJsonDecoderKind::ConversationMeta,
            "conversation_meta",
            "k1",
            b"{}",
            "store_json_decode",
        )
        .unwrap_err();
        assert_eq!(err.stage(), "store_json_decode");
        assert!(err.to_string().contains("decoder mismatch"), "{err}");
    }
}
