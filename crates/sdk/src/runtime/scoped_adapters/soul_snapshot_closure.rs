//! Typed 29-namespace Subject Soul & Relationship Source admission, full-snapshot closure
//! verification (`SnapshotRefView`), and backend-agnostic `verify_domain_closure` (`F-07`).

use bm_core::memory::{
    RelationshipSourceConstitutionV1, RelationshipSourceScopeManifestV1,
    SubjectSoulGenerationTombstoneV1, SubjectSoulLifecycleHeadV1, SubjectSoulOwnedDocumentV1,
    SubjectSoulRelationshipProjectionV1, SubjectSoulRevisionMaterialV1, SubjectSoulScopeManifestV1,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::runtime::archive_engine::snapshot_verify::SnapshotRefView;
use crate::runtime::soul_store::keys::{
    relationship_source_operation_result_key, relationship_source_revision_key,
    relationship_source_scope_key, subject_soul_generation_tombstone_key,
    subject_soul_operation_result_key, subject_soul_relationship_projection_key,
    subject_soul_revision_material_key, subject_soul_scope_key, validate_soul_layer_doc,
    RelationshipSourceDurableOperationResultV1, SubjectSoulDurableOperationResultV1,
    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
    RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE, SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
    SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::storage::backend::DomainMaintenanceHook;
use crate::storage::error::SqliteVerificationFinding;
use crate::storage::schema::is_subject_global_soul_namespace;
use crate::storage::types::StoreSnapshot;

use super::maintenance_hook::verify_subject_soul_domain_in_snapshot;
use super::ScopedStoragePlatform;

fn map_err(stage: &'static str, msg: impl std::fmt::Display) -> Error {
    Error::config(stage, msg.to_string())
}

/// Strongly-typed admission for all 29 protected Subject Soul & Relationship Source namespaces.
/// Returns `Ok(true)` if `namespace` is one of the 29 protected namespaces and passed validation,
/// `Ok(false)` if `namespace` is outside the 29 namespaces, or `Err` on contract/key violation.
pub(crate) fn admit_protected_soul_or_relationship_json(
    namespace: &str,
    key: &str,
    value: &Value,
    stage: &'static str,
) -> Result<bool> {
    match namespace {
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE => {
            let head: SubjectSoulLifecycleHeadV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| map_err(stage, format!("invalid subject soul head: {e}")))?;
            head.validate_contract().map_err(|e| map_err(stage, e))?;
            let expected =
                subject_soul_scope_key(&head.memory_space_id, &head.subject_id, &head.soul_id)
                    .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(stage, "subject soul head key mismatch"));
            }
            Ok(true)
        }
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE => {
            let manifest: SubjectSoulScopeManifestV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| map_err(stage, format!("invalid subject soul manifest: {e}")))?;
            manifest
                .validate_contract()
                .map_err(|e| map_err(stage, e))?;
            let expected = subject_soul_scope_key(
                &manifest.memory_space_id,
                &manifest.subject_id,
                &manifest.soul_id,
            )
            .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(stage, "subject soul manifest key mismatch"));
            }
            Ok(true)
        }
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE => {
            let mat: SubjectSoulRevisionMaterialV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| map_err(stage, format!("invalid subject soul material: {e}")))?;
            mat.validate_contract().map_err(|e| map_err(stage, e))?;
            let expected = subject_soul_revision_material_key(
                &mat.memory_space_id,
                &mat.subject_id,
                &mat.soul_id,
                mat.generation,
                mat.revision,
            )
            .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(
                    stage,
                    "subject soul revision material key mismatch",
                ));
            }
            Ok(true)
        }
        SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE => {
            let tomb: SubjectSoulGenerationTombstoneV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| map_err(stage, format!("invalid subject soul tombstone: {e}")))?;
            tomb.validate_contract().map_err(|e| map_err(stage, e))?;
            let expected = subject_soul_generation_tombstone_key(
                &tomb.memory_space_id,
                &tomb.subject_id,
                &tomb.soul_id,
                tomb.generation,
            )
            .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(stage, "subject soul tombstone key mismatch"));
            }
            Ok(true)
        }
        SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE => {
            let proj: SubjectSoulRelationshipProjectionV1 =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    map_err(
                        stage,
                        format!("invalid subject soul relationship projection: {e}"),
                    )
                })?;
            proj.validate_self_contained_contract()
                .map_err(|e| map_err(stage, e))?;
            let expected = subject_soul_relationship_projection_key(
                &proj.memory_space_id,
                &proj.subject_id,
                &proj.soul_id,
                &proj.relationship_id,
                proj.generation,
            )
            .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(
                    stage,
                    "subject soul relationship projection key mismatch",
                ));
            }
            Ok(true)
        }
        SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE => {
            let doc: SubjectSoulDurableOperationResultV1 =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    map_err(stage, format!("invalid subject soul operation result: {e}"))
                })?;
            doc.validate_contract().map_err(|e| map_err(stage, e))?;
            let expected =
                subject_soul_operation_result_key(&doc.identity).map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(stage, "subject soul operation result key mismatch"));
            }
            Ok(true)
        }
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE => {
            let doc: RelationshipSourceConstitutionV1 =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    map_err(stage, format!("invalid relationship constitution: {e}"))
                })?;
            doc.validate_contract().map_err(|e| map_err(stage, e))?;
            let expected = relationship_source_revision_key(
                &doc.memory_space_id,
                &doc.relationship_id,
                doc.revision,
            )
            .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(stage, "relationship constitution key mismatch"));
            }
            Ok(true)
        }
        RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE => {
            let doc: RelationshipSourceScopeManifestV1 =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| map_err(stage, format!("invalid relationship manifest: {e}")))?;
            doc.validate_contract().map_err(|e| map_err(stage, e))?;
            let expected =
                relationship_source_scope_key(&doc.memory_space_id, &doc.relationship_id)
                    .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(stage, "relationship manifest key mismatch"));
            }
            Ok(true)
        }
        RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE => {
            let doc: RelationshipSourceDurableOperationResultV1 =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    map_err(stage, format!("invalid relationship operation result: {e}"))
                })?;
            doc.validate_contract().map_err(|e| map_err(stage, e))?;
            let expected = relationship_source_operation_result_key(&doc.identity)
                .map_err(|e| map_err(stage, e))?;
            if expected != key {
                return Err(map_err(stage, "relationship operation result key mismatch"));
            }
            Ok(true)
        }
        ns if is_subject_global_soul_namespace(ns) => {
            let doc: SubjectSoulOwnedDocumentV1 =
                bm_core::compact_runtime::json::from_value_ref(value).map_err(|e| {
                    map_err(
                        stage,
                        format!("invalid subject soul layer doc in {ns}: {e}"),
                    )
                })?;
            doc.validate_contract().map_err(|e| map_err(stage, e))?;
            if doc.namespace != ns || doc.physical_key != key {
                return Err(map_err(stage, "subject soul layer document key mismatch"));
            }
            validate_soul_layer_doc(&doc).map_err(|e| map_err(stage, e))?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Validates complete 29-namespace Subject Soul & Relationship Source closure (including
/// operation-result <-> `memory_mutation_receipts` parity) against a `StoreSnapshot`.
pub(crate) fn validate_subject_soul_snapshot_closure(
    snapshot: &StoreSnapshot,
    stage: &'static str,
) -> Result<()> {
    let view = SnapshotRefView::new(snapshot);
    let findings = verify_subject_soul_domain_in_snapshot(&view)?;
    if let Some(first) = findings.first() {
        return Err(Error::config(
            stage,
            format!(
                "subject soul snapshot closure violation: {} ({:?})",
                first.stage, first.namespace
            ),
        ));
    }
    Ok(())
}

impl ScopedStoragePlatform {
    /// Runs the full 6-domain `SdkDomainMaintenanceHook` closure verifier on ANY backend
    /// (`InMemory`, `Embedded`, or `Sqlite`), closing the non-SQLite verification gap (`F-07`).
    pub fn verify_domain_closure(&self) -> Result<Vec<SqliteVerificationFinding>> {
        let hook = self.domain_maintenance_hook();
        self.storage()
            .with_snapshot(|snap| hook.verify_domain(snap))
    }
}
