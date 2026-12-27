//! Pure-storage archive namespace and receipt policy predicates shared across backends.

use bm_core::memory::MemoryMutationReceipt;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::schema::{
    lookup_blob_namespace, lookup_json_namespace, BlobNamespaceSpec, JsonNamespaceSpec,
    ScopedReplacePreservePolicy,
};

pub(crate) const STORAGE_ARCHIVE_STAGE: &str = "storage_archive";

/// Validates that `ns` is registered, archive-eligible, not `AlwaysPreserveLocal`,
/// and permitted by `include_private`.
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
    if !spec.archive_policy.is_archive_eligible()
        || spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal
    {
        return Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("protected local namespace {ns} cannot be imported via scoped archive"),
        ));
    }
    if !include_private && spec.archive_policy.requires_private_archive() {
        return Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("private archive namespace {ns} requires include_private=true"),
        ));
    }
    Ok(spec)
}

/// Validates that blob namespace `ns` is registered, archive-eligible, and permitted
/// by `include_private`.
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
    if !include_private && spec.archive_policy.requires_private_archive() {
        return Err(Error::config(
            STORAGE_ARCHIVE_STAGE,
            format!("private blob namespace {ns} requires include_private=true"),
        ));
    }
    Ok(spec)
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
