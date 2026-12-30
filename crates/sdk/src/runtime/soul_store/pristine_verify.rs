//! O(log N) owner-prefixed pristine-absence and orphan-detection probes for Subject Soul
//! (26 namespaces) and Relationship Source (3 namespaces).

use bm_core::memory::{
    relationship_source_owner_prefix, relationship_source_space_prefix, subject_soul_owner_prefix,
    subject_soul_subject_prefix, validate_relationship_source_post_image,
    RelationshipSourceConstitutionV1, RelationshipSourceScopeManifestV1,
    SubjectSoulLifecycleErrorKey, SubjectSoulLifecycleHeadV1, SubjectSoulScopeManifestV1,
};

use crate::runtime::soul_store::keys::{
    relationship_source_revision_key, relationship_source_scope_key,
    subject_global_soul_namespaces, subject_soul_scope_key,
    RelationshipSourceDurableOperationResultV1, SubjectSoulDurableOperationResultV1,
    RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
    RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE, SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
    SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE,
    SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE, SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
    SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
};
use crate::runtime::soul_store::read::decode_value;
use crate::runtime::soul_store::SubjectSoulStoreFailure;
use crate::storage::backend::StorageSnapshot;

/// Verifies that an unseeded Subject Soul owner has zero orphaned documents across all 26
/// Subject Soul namespaces using O(log N) owner-prefix probes and subject-scoped op-result scan.
/// Sibling subjects and sibling souls are never read or deserialized.
pub(crate) fn verify_unseeded_soul_has_no_orphans_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    // Validate non-empty components via canonical key helper.
    let _ = subject_soul_scope_key(memory_space_id, subject_id, soul_id)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let owner_prefix =
        subject_soul_owner_prefix(memory_space_id.trim(), subject_id.trim(), soul_id.trim());
    let subject_prefix = subject_soul_subject_prefix(memory_space_id.trim(), subject_id.trim());

    let core_owner_namespaces = [
        SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE,
        SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE,
        SUBJECT_SOUL_REVISION_MATERIAL_NAMESPACE,
        SUBJECT_SOUL_GENERATION_TOMBSTONE_NAMESPACE,
        SUBJECT_SOUL_RELATIONSHIP_PROJECTION_NAMESPACE,
    ];
    for ns in core_owner_namespaces
        .into_iter()
        .chain(subject_global_soul_namespaces())
    {
        let hit = snap
            .list_json_keys_prefix_window(ns, &owner_prefix, None, 1)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        if !hit.is_empty() {
            return Err(SubjectSoulStoreFailure::repair(format!(
                "orphan subject soul document detected in {ns} for unseeded owner"
            )));
        }
    }

    let op_rows = snap
        .list_json_prefix(SUBJECT_SOUL_OPERATION_RESULT_NAMESPACE, &subject_prefix)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    for (_, raw) in op_rows {
        let doc: SubjectSoulDurableOperationResultV1 = decode_value(&raw).map_err(|err| {
            SubjectSoulStoreFailure::repair(format!(
                "corrupt subject soul operation result under subject scope: {err}"
            ))
        })?;
        if doc.identity.memory_space_id() != memory_space_id.trim()
            || doc.identity.mounted_subject_id() != subject_id.trim()
        {
            return Err(SubjectSoulStoreFailure::repair(
                "misplaced subject soul operation result under subject prefix",
            ));
        }
        if doc.soul_id == soul_id.trim() {
            return Err(SubjectSoulStoreFailure::repair(
                "orphan subject soul operation result detected for unseeded owner",
            ));
        }
    }
    Ok(())
}

/// Verifies in a single snapshot that a Subject Soul owner is cleanly absent across all 26
/// namespaces. Returns `ExpectedState(AlreadyInitialized)` for a valid initialized Soul and
/// `RepairRequired` for half-roots, corrupt roots, or any orphaned Soul document.
pub(crate) fn verify_pristine_absent_soul_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    subject_id: &str,
    soul_id: &str,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    let scope_key = subject_soul_scope_key(memory_space_id, subject_id, soul_id)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let head_val = snap
        .get_json(SUBJECT_SOUL_LIFECYCLE_HEAD_NAMESPACE, &scope_key)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let manifest_val = snap
        .get_json(SUBJECT_SOUL_SCOPE_MANIFEST_NAMESPACE, &scope_key)
        .map_err(SubjectSoulStoreFailure::from_store)?;

    match (head_val, manifest_val) {
        (None, None) => verify_unseeded_soul_has_no_orphans_in_snapshot(
            snap,
            memory_space_id,
            subject_id,
            soul_id,
        ),
        (Some(_), None) | (None, Some(_)) => Err(SubjectSoulStoreFailure::repair(
            "Subject Soul head/manifest pair is incomplete",
        )),
        (Some(head_raw), Some(manifest_raw)) => {
            let head: SubjectSoulLifecycleHeadV1 = decode_value(&head_raw).map_err(|err| {
                SubjectSoulStoreFailure::repair(format!("corrupt Subject Soul head: {err}"))
            })?;
            let manifest: SubjectSoulScopeManifestV1 =
                decode_value(&manifest_raw).map_err(|err| {
                    SubjectSoulStoreFailure::repair(format!("corrupt Subject Soul manifest: {err}"))
                })?;
            head.validate_contract()
                .map_err(|err| SubjectSoulStoreFailure::repair(err.reason))?;
            manifest
                .validate_contract()
                .map_err(|err| SubjectSoulStoreFailure::repair(err.reason))?;
            if head.memory_space_id != memory_space_id.trim()
                || head.subject_id != subject_id.trim()
                || head.soul_id != soul_id.trim()
                || manifest.memory_space_id != memory_space_id.trim()
                || manifest.subject_id != subject_id.trim()
                || manifest.soul_id != soul_id.trim()
                || head.scope_manifest_digest != manifest.closure_digest
            {
                return Err(SubjectSoulStoreFailure::repair(
                    "existing Subject Soul head/manifest owner or digest mismatch",
                ));
            }
            Err(SubjectSoulStoreFailure::expected_state(
                SubjectSoulLifecycleErrorKey::AlreadyInitialized,
                format!("existing subject soul state found for {soul_id}"),
            ))
        }
    }
}

/// Verifies in a single snapshot that a Relationship Source owner is cleanly absent across all 3
/// relationship namespaces. Returns `ExpectedState(GenerationConflict)` (mapped to
/// `RevisionConflict`) for a valid initialized relationship source and `RepairRequired` for
/// corrupt roots or orphaned constitution/operation-result documents.
pub(crate) fn verify_pristine_absent_relationship_in_snapshot(
    snap: &dyn StorageSnapshot,
    memory_space_id: &str,
    relationship_id: &str,
) -> std::result::Result<(), SubjectSoulStoreFailure> {
    let scope_key = relationship_source_scope_key(memory_space_id, relationship_id)
        .map_err(SubjectSoulStoreFailure::from_store)?;
    let space = memory_space_id.trim();
    let rel = relationship_id.trim();
    let owner_prefix = relationship_source_owner_prefix(space, rel);
    let space_prefix = relationship_source_space_prefix(space);

    if let Some(manifest_raw) = snap
        .get_json(RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE, &scope_key)
        .map_err(SubjectSoulStoreFailure::from_store)?
    {
        let manifest: RelationshipSourceScopeManifestV1 =
            decode_value(&manifest_raw).map_err(|err| {
                SubjectSoulStoreFailure::repair(format!(
                    "corrupt relationship source manifest: {err}"
                ))
            })?;
        manifest
            .validate_contract()
            .map_err(|err| SubjectSoulStoreFailure::repair(err.reason))?;
        if manifest.memory_space_id != space || manifest.relationship_id != rel {
            return Err(SubjectSoulStoreFailure::repair(
                "relationship source manifest owner mismatch",
            ));
        }
        let cur_key = relationship_source_revision_key(space, rel, manifest.current_revision)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        let cur_raw = snap
            .get_json(RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE, &cur_key)
            .map_err(SubjectSoulStoreFailure::from_store)?
            .ok_or_else(|| {
                SubjectSoulStoreFailure::repair(
                    "relationship source manifest references missing current revision",
                )
            })?;
        let cur_src: RelationshipSourceConstitutionV1 = decode_value(&cur_raw).map_err(|err| {
            SubjectSoulStoreFailure::repair(format!(
                "corrupt relationship source constitution: {err}"
            ))
        })?;
        validate_relationship_source_post_image(&cur_src, &manifest)
            .map_err(|err| SubjectSoulStoreFailure::repair(err.reason))?;
        return Err(SubjectSoulStoreFailure::expected_state(
            SubjectSoulLifecycleErrorKey::GenerationConflict,
            format!("existing relationship source manifest found for {rel}"),
        ));
    }

    for ns in [
        RELATIONSHIP_SOURCE_SCOPE_MANIFEST_NAMESPACE,
        RELATIONSHIP_SOURCE_CONSTITUTION_NAMESPACE,
    ] {
        let hit = snap
            .list_json_keys_prefix_window(ns, &owner_prefix, None, 1)
            .map_err(SubjectSoulStoreFailure::from_store)?;
        if !hit.is_empty() {
            return Err(SubjectSoulStoreFailure::repair(format!(
                "orphan relationship source document detected in {ns} for {rel}"
            )));
        }
    }

    let op_rows = snap
        .list_json_prefix(
            RELATIONSHIP_SOURCE_OPERATION_RESULT_NAMESPACE,
            &space_prefix,
        )
        .map_err(SubjectSoulStoreFailure::from_store)?;
    for (_, raw) in op_rows {
        let doc: RelationshipSourceDurableOperationResultV1 =
            decode_value(&raw).map_err(|err| {
                SubjectSoulStoreFailure::repair(format!(
                    "corrupt relationship source operation result under space scope: {err}"
                ))
            })?;
        if doc.identity.memory_space_id() != space {
            return Err(SubjectSoulStoreFailure::repair(
                "misplaced relationship source operation result under space prefix",
            ));
        }
        if doc.relationship_id == rel {
            return Err(SubjectSoulStoreFailure::repair(
                "orphan relationship source operation result detected for unseeded relationship",
            ));
        }
    }

    Ok(())
}
