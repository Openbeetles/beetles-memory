//! Pure-storage archive namespace and receipt policy predicates shared across backends.

use bm_core::memory::MemoryMutationReceipt;
#[cfg(feature = "sqlite-store")]
use bm_core::memory::{
    GovernedEvidenceDocument, LongTermMemoryTombstone, LongTermMemoryVersionMaterial,
    MemoryFacetIndexDoc, LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE, MEMORY_FACET_INDEX_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

#[cfg(any(test, feature = "sqlite-store"))]
use crate::storage::schema::{
    lookup_blob_namespace, lookup_json_namespace, BlobNamespaceSpec, JsonNamespaceSpec,
};

pub(crate) const STORAGE_ARCHIVE_STAGE: &str = "storage_archive";

/// Validates that `ns` is registered, archive-eligible, and permitted by `include_private`.
/// `PerDocumentPrivacyClass` namespaces are validated row-by-row via
/// [`per_document_json_included_in_archive`].
#[cfg(any(test, feature = "sqlite-store"))]
pub(crate) fn validate_archive_json_namespace(
    ns: &str,
    include_private: bool,
) -> Result<&'static JsonNamespaceSpec> {
    let spec = lookup_json_namespace(ns).ok_or_else(|| {
        Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("unregistered archive json namespace {ns}"),
        )
    })?;
    if !spec.archive_policy.is_archive_eligible() {
        return Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("protected local namespace {ns} cannot be imported via scoped archive"),
        ));
    }
    if !include_private && spec.archive_policy.is_private_only_namespace() {
        return Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("private archive namespace {ns} requires include_private=true"),
        ));
    }
    Ok(spec)
}

/// Validates that blob namespace `ns` is registered, archive-eligible, and permitted
/// by `include_private`. All archive blobs are treated as private-only when excluded.
#[cfg(any(test, feature = "sqlite-store"))]
pub(crate) fn validate_archive_blob_namespace(
    ns: &str,
    include_private: bool,
) -> Result<&'static BlobNamespaceSpec> {
    let spec = lookup_blob_namespace(ns).ok_or_else(|| {
        Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("unregistered archive blob namespace {ns}"),
        )
    })?;
    if !spec.archive_policy.is_archive_eligible() {
        return Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("protected blob namespace {ns} cannot be imported via scoped archive"),
        ));
    }
    if !include_private
        && (spec.archive_policy.is_private_only_namespace()
            || spec.archive_policy.is_per_document_privacy())
    {
        return Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("private blob namespace {ns} requires include_private=true"),
        ));
    }
    Ok(spec)
}

/// Fail-closed classifier for `ArchiveDocumentPolicy::PerDocumentPrivacyClass` JSON rows.
#[cfg(feature = "sqlite-store")]
pub(crate) fn per_document_json_included_in_archive(
    namespace: &str,
    value: &Value,
    include_private: bool,
) -> Result<bool> {
    if include_private {
        return Ok(true);
    }
    let bad = |e: serde_json::Error| {
        Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("corrupt {namespace} document in archive filter: {e}"),
        )
    };
    match namespace {
        "long_term_version_materials" => {
            let doc: LongTermMemoryVersionMaterial =
                serde_json::from_value(value.clone()).map_err(bad)?;
            Ok(doc.privacy_class.projection_content_allowed()
                && doc.governed_content.perception_sources.is_empty())
        }
        "governed_evidence_documents" => {
            let doc: GovernedEvidenceDocument =
                serde_json::from_value(value.clone()).map_err(bad)?;
            Ok(doc.privacy.projection_content_allowed())
        }
        MEMORY_FACET_INDEX_NAMESPACE => {
            let doc: MemoryFacetIndexDoc = serde_json::from_value(value.clone()).map_err(bad)?;
            Ok(doc.privacy.projection_content_allowed())
        }
        LONG_TERM_CONTROL_TOMBSTONE_NAMESPACE => {
            let doc: LongTermMemoryTombstone =
                serde_json::from_value(value.clone()).map_err(bad)?;
            Ok(doc.privacy_class.projection_content_allowed() && !doc.has_perception_sources)
        }
        _ => Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("unhandled per-document privacy namespace {namespace}"),
        )),
    }
}

/// Fail-closed classifier for `ArchiveDocumentPolicy::ByMutationOperationKind` documents.
///
/// Returns `Ok(false)` for protected-owner receipts unconditionally and for private-only
/// receipts when `include_private == false`. Fails closed on unparseable or invalid receipts.
pub(crate) fn mutation_receipt_included_in_archive(
    value: &Value,
    include_private: bool,
) -> Result<bool> {
    let receipt: MemoryMutationReceipt = serde_json::from_value(value.clone()).map_err(|e| {
        Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("corrupt mutation receipt in archive filter: {e}"),
        )
    })?;
    receipt.validate_contract()?;
    let kind = receipt.identity.operation_kind();
    if kind.is_protected_owner() {
        return Ok(false);
    }
    if !include_private && kind.is_private_archive_only() {
        return Ok(false);
    }
    Ok(true)
}
