//! Single-source archive disclosure, protected-owner classification, and public projection rules.
//! Backed solely by `storage::schema` (Store v37, 110+6 registry, zero audit mirror).

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{
    GovernedEvidenceDocument, LongTermMemoryVersionMaterial, MemoryFacetIndexDoc,
    MemoryMutationOperationKind, MemoryMutationReceipt, MemoryTurnDeliveryStatus,
    TranscriptTurnHeader, MEMORY_FACET_INDEX_NAMESPACE, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;

use crate::ops::{MemoryArchiveScope, MemorySpacePrivateMaterialPolicy};
use crate::runtime::recall_store::manifests::GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE;
use crate::runtime::recall_store::LONG_TERM_VERSION_MATERIAL_NAMESPACE;
use crate::storage::schema::{
    lookup_blob_namespace, lookup_json_namespace, ArchiveDocumentPolicy, NamespaceOwnerDomain,
    CONVERSATION_TRANSCRIPT_TURN_NAMESPACE,
};
use crate::storage::types::{MemoryStoreEvent, StorePhysicalOwningScope, StoreSnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveEventDisclosurePolicy {
    ProtectedLocalOnly,
    ByMutationOperationKind,
    PrivateArchiveOnly,
    PublicUnlessGovernedOwnerRemoved,
    PublicUnlessRemovedByAddress,
    PublicAlways,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ArchiveEventDisclosure {
    pub removed_governed_owners: bool,
    pub removed_addresses: BTreeMap<String, BTreeSet<String>>,
}

impl ArchiveEventDisclosure {
    pub(crate) fn permits(
        &self,
        event: &MemoryStoreEvent,
        policy: MemorySpacePrivateMaterialPolicy,
    ) -> bool {
        archive_event_is_disclosed(event, policy, self.removed_governed_owners)
            && (policy.includes_private()
                || !self
                    .removed_addresses
                    .get(&event.plane)
                    .is_some_and(|keys| keys.contains(&event.record_key)))
    }
}

fn domain_event_policy(
    domain: NamespaceOwnerDomain,
    archive_policy: ArchiveDocumentPolicy,
    event_private_only: bool,
) -> ArchiveEventDisclosurePolicy {
    match archive_policy {
        ArchiveDocumentPolicy::LocalProtected | ArchiveDocumentPolicy::LocalProtectedScopedRead => {
            ArchiveEventDisclosurePolicy::ProtectedLocalOnly
        }
        ArchiveDocumentPolicy::ByMutationOperationKind => {
            ArchiveEventDisclosurePolicy::ByMutationOperationKind
        }
        ArchiveDocumentPolicy::PrivateArchiveOnly => {
            ArchiveEventDisclosurePolicy::PrivateArchiveOnly
        }
        ArchiveDocumentPolicy::PerDocumentPrivacyClass | ArchiveDocumentPolicy::PublicClosure => {
            if event_private_only {
                ArchiveEventDisclosurePolicy::PrivateArchiveOnly
            } else if matches!(
                domain,
                NamespaceOwnerDomain::MemoryGraph | NamespaceOwnerDomain::MemoryFacet
            ) {
                ArchiveEventDisclosurePolicy::PublicUnlessGovernedOwnerRemoved
            } else if matches!(
                domain,
                NamespaceOwnerDomain::LongTermControl
                    | NamespaceOwnerDomain::LongTermControlManifest
                    | NamespaceOwnerDomain::LongTermVersion
            ) {
                ArchiveEventDisclosurePolicy::PublicUnlessRemovedByAddress
            } else {
                ArchiveEventDisclosurePolicy::PublicAlways
            }
        }
    }
}

/// Fail-closed 3-branch event disclosure classifier backed by `storage::schema`.
pub(crate) fn classify_event_disclosure(event: &MemoryStoreEvent) -> ArchiveEventDisclosurePolicy {
    let plane = event.plane.as_str();
    if plane.is_empty() || plane == "runtime_lifecycle" {
        return ArchiveEventDisclosurePolicy::PublicAlways;
    }
    let policy = if let Some(spec) = lookup_json_namespace(plane) {
        domain_event_policy(spec.domain, spec.archive_policy, spec.event_private_only)
    } else if let Some(spec) = lookup_blob_namespace(plane) {
        domain_event_policy(spec.domain, spec.archive_policy, false)
    } else {
        return ArchiveEventDisclosurePolicy::ProtectedLocalOnly;
    };
    if policy == ArchiveEventDisclosurePolicy::ByMutationOperationKind {
        let Some(kind) = event
            .payload
            .get("mutation_operation_kind")
            .and_then(|raw| MemoryMutationOperationKind::from_canonical_key(raw))
        else {
            return ArchiveEventDisclosurePolicy::ProtectedLocalOnly;
        };
        return if kind.is_protected_owner() {
            ArchiveEventDisclosurePolicy::ProtectedLocalOnly
        } else if kind.is_private_archive_only() {
            ArchiveEventDisclosurePolicy::PrivateArchiveOnly
        } else {
            ArchiveEventDisclosurePolicy::PublicUnlessGovernedOwnerRemoved
        };
    }
    policy
}

pub(crate) fn event_is_protected_owner(event: &MemoryStoreEvent) -> bool {
    classify_event_disclosure(event) == ArchiveEventDisclosurePolicy::ProtectedLocalOnly
}

pub(crate) fn archive_event_is_disclosed(
    event: &MemoryStoreEvent,
    policy: MemorySpacePrivateMaterialPolicy,
    removed_governed_owners: bool,
) -> bool {
    match classify_event_disclosure(event) {
        ArchiveEventDisclosurePolicy::ProtectedLocalOnly
        | ArchiveEventDisclosurePolicy::ByMutationOperationKind => false,
        ArchiveEventDisclosurePolicy::PrivateArchiveOnly => policy.includes_private(),
        ArchiveEventDisclosurePolicy::PublicUnlessGovernedOwnerRemoved => {
            policy.includes_private()
                || (!removed_governed_owners
                    && !snapshot_key_requires_private_export(&event.record_key))
        }
        ArchiveEventDisclosurePolicy::PublicUnlessRemovedByAddress
        | ArchiveEventDisclosurePolicy::PublicAlways => {
            policy.includes_private() || !snapshot_key_requires_private_export(&event.record_key)
        }
    }
}

pub(crate) fn event_matches_archive_scope(
    event: &MemoryStoreEvent,
    scope: &MemoryArchiveScope,
) -> bool {
    if event.scope.memory_space_id != scope.memory_space_id() {
        return false;
    }
    match scope {
        MemoryArchiveScope::Subject {
            mounted_subject_id, ..
        } => {
            event.scope.subject_id == *mounted_subject_id
                && matches!(
                    &event.scope.physical_owning_scope,
                    StorePhysicalOwningScope::Subject { mounted_subject_id: s } if s == mounted_subject_id
                )
        }
        MemoryArchiveScope::SharedProgram { .. } => {
            event.scope.physical_owning_scope == StorePhysicalOwningScope::SharedProgram
        }
    }
}

/// Returns `Ok(true)` iff `(namespace, value)` belongs to a protected local owner
/// that cannot leave the store in any archive (private or public).
pub(crate) fn json_document_is_protected_owner(namespace: &str, value: &Value) -> Result<bool> {
    let Some(spec) = lookup_json_namespace(namespace) else {
        return Ok(false);
    };
    match spec.archive_policy {
        ArchiveDocumentPolicy::LocalProtected | ArchiveDocumentPolicy::LocalProtectedScopedRead => {
            Ok(true)
        }
        ArchiveDocumentPolicy::ByMutationOperationKind => {
            if namespace != MEMORY_MUTATION_RECEIPT_NAMESPACE {
                return Ok(true);
            }
            let receipt: MemoryMutationReceipt =
                bm_core::compact_runtime::json::from_value_ref(value)
                    .map_err(|e| Error::config("store_scoped_projection", e.to_string()))?;
            receipt.validate_contract()?;
            Ok(receipt.identity.operation_kind().is_protected_owner())
        }
        ArchiveDocumentPolicy::PrivateArchiveOnly
        | ArchiveDocumentPolicy::PerDocumentPrivacyClass
        | ArchiveDocumentPolicy::PublicClosure => Ok(false),
    }
}

pub(crate) fn snapshot_namespace_requires_private_export(namespace: &str) -> bool {
    let policy = lookup_json_namespace(namespace)
        .map(|s| s.archive_policy)
        .or_else(|| lookup_blob_namespace(namespace).map(|s| s.archive_policy));
    !matches!(policy, Some(ArchiveDocumentPolicy::PublicClosure))
}

pub(crate) fn snapshot_key_requires_private_export(key: &str) -> bool {
    key.contains("private_garden")
        || key.contains("private_doc")
        || key.contains("mental_privacy")
        || key.contains("inner_life")
        || key.contains("self_model")
        || key.contains("self_continuity")
        || key.contains("conversation_transcript")
        || key.contains("conversation_transcript_derived_ref")
        || key.contains("conversation_transcript_query")
}

fn json_value_marks_private(value: &Value) -> bool {
    value
        .get("privacy")
        .and_then(Value::as_str)
        .is_some_and(|p| matches!(p, "private_garden" | "soul_private" | "operator_diagnostic"))
}

pub(crate) fn snapshot_doc_requires_private_export(namespace: &str, value: &Value) -> bool {
    match namespace {
        GOVERNED_EVIDENCE_DOCUMENT_NAMESPACE => {
            return bm_core::compact_runtime::json::from_value_ref::<GovernedEvidenceDocument>(
                value,
            )
            .map(|doc| !doc.privacy.projection_content_allowed())
            .unwrap_or(true);
        }
        MEMORY_FACET_INDEX_NAMESPACE => {
            return bm_core::compact_runtime::json::from_value_ref::<MemoryFacetIndexDoc>(value)
                .map(|facet| !facet.privacy.projection_content_allowed())
                .unwrap_or(true);
        }
        LONG_TERM_VERSION_MATERIAL_NAMESPACE => {
            return bm_core::compact_runtime::json::from_value_ref::<LongTermMemoryVersionMaterial>(
                value,
            )
            .map(|mat| {
                !mat.privacy_class.projection_content_allowed()
                    || !mat.governed_content.perception_sources.is_empty()
            })
            .unwrap_or(true);
        }
        _ => {}
    }
    match lookup_json_namespace(namespace).map(|s| s.archive_policy) {
        Some(ArchiveDocumentPolicy::PublicClosure) => json_value_marks_private(value),
        Some(ArchiveDocumentPolicy::ByMutationOperationKind) => {
            if namespace != MEMORY_MUTATION_RECEIPT_NAMESPACE {
                return true;
            }
            bm_core::compact_runtime::json::from_value_ref::<MemoryMutationReceipt>(value)
                .ok()
                .map(|r| r.identity.operation_kind())
                .is_none_or(|k| k.is_protected_owner() || k.is_private_archive_only())
        }
        Some(
            ArchiveDocumentPolicy::LocalProtected
            | ArchiveDocumentPolicy::LocalProtectedScopedRead
            | ArchiveDocumentPolicy::PrivateArchiveOnly
            | ArchiveDocumentPolicy::PerDocumentPrivacyClass,
        ) => true,
        None => {
            snapshot_namespace_requires_private_export(namespace) || json_value_marks_private(value)
        }
    }
}

pub(crate) fn public_procedural_turn_header_projection(
    header: &TranscriptTurnHeader,
) -> TranscriptTurnHeader {
    let mut projected = header.clone();
    projected.learning_evidence = None;
    projected.selection_receipt_id = None;
    if let Some(summary) = &mut projected.settled_summary {
        summary.tool_observations.clear();
        if summary.delivery_status == MemoryTurnDeliveryStatus::Delivered
            && summary.message_refs.iter().all(|m| m.settlement.is_none())
        {
            summary.delivery_status = MemoryTurnDeliveryStatus::UserOnly;
        }
    }
    projected
}

pub(crate) fn validate_public_procedural_archive_doc(namespace: &str, value: &Value) -> Result<()> {
    if namespace == "session" {
        return Err(Error::config(
            "memory_space_import",
            "unsupported session shadow in archive",
        ));
    }
    if json_document_is_protected_owner(namespace, value)? {
        return Err(Error::config(
            "memory_space_import",
            "public archive cannot import protected owner or worker state",
        ));
    }
    if namespace == CONVERSATION_TRANSCRIPT_TURN_NAMESPACE {
        let header: TranscriptTurnHeader = bm_core::compact_runtime::json::from_value_ref(value)
            .map_err(|_| {
                Error::config("memory_space_import", "invalid transcript archive record")
            })?;
        if header.learning_evidence.is_some()
            || header.selection_receipt_id.is_some()
            || header
                .settled_summary
                .as_ref()
                .is_some_and(|s| !s.tool_observations.is_empty())
        {
            return Err(Error::config(
                "memory_space_import",
                "public archive cannot restore raw procedural evidence",
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_public_procedural_archive_boundary(snapshot: &StoreSnapshot) -> Result<()> {
    for (ns, docs) in &snapshot.json {
        for value in docs.values() {
            validate_public_procedural_archive_doc(ns, value)?;
        }
    }
    Ok(())
}

pub(crate) fn ensure_archive_policy_boundary(
    snapshot: &StoreSnapshot,
    expected_policy: MemorySpacePrivateMaterialPolicy,
) -> Result<()> {
    if !expected_policy.includes_private() {
        for (ns, docs) in &snapshot.json {
            if docs
                .values()
                .any(|v| snapshot_doc_requires_private_export(ns, v))
            {
                return Err(Error::config_code(
                    "memory_space_import",
                    "public_archive_contains_private_document",
                ));
            }
        }
        if snapshot
            .blobs
            .keys()
            .any(|ns| snapshot_namespace_requires_private_export(ns))
        {
            return Err(Error::config_code(
                "memory_space_import",
                "public_archive_contains_private_blob",
            ));
        }
    }
    if snapshot
        .events
        .iter()
        .any(|ev| !archive_event_is_disclosed(ev, expected_policy, false))
    {
        return Err(Error::config_code(
            "memory_space_import",
            "event_outside_disclosure",
        ));
    }
    Ok(())
}
