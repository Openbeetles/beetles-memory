//! Unified scoped archive export/import and bounded streaming primitives across backends.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::memory::{MemoryMutationOperationKind, MemoryMutationReceipt};
use bm_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::storage::backend::{StorageBackend, StorageSnapshot};
use crate::storage::config::{budget_error, StoreCapacityBudget};
use crate::storage::schema::{
    archive_blob_namespaces, archive_json_namespaces, lookup_blob_namespace, lookup_json_namespace,
    ArchiveDocumentPolicy, ScopedReplacePreservePolicy, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
};
use crate::storage::types::{MemoryStoreEvent, Mutation, WriteBatch, WritePrivilege};

pub(crate) const STORAGE_ARCHIVE_STAGE: &str = "storage_archive";
const ARCHIVE_STREAM_PAGE_SIZE: usize = 64;

/// Scope filter for exporting or replacing a subset of a store (e.g. one MemorySpace or subject).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopedArchiveFilter {
    pub memory_space_id: String,
    pub include_private: bool,
    pub key_prefix: Option<String>,
}

/// Portable scoped projection payload shared across all three backends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScopedArchivePayload {
    pub schema_id: String,
    pub schema_version: u32,
    pub memory_space_id: String,
    pub json: BTreeMap<String, BTreeMap<String, Value>>,
    pub blobs: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    pub events: Vec<MemoryStoreEvent>,
}

/// Progress/cancellation callback for bounded streaming archive export and import.
pub(crate) trait ArchiveStreamProgress {
    fn on_chunk(&mut self, processed_records: u64, processed_bytes: u64) -> Result<()>;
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

fn event_allowed_in_archive(
    ev: &MemoryStoreEvent,
    filter: &ScopedArchiveFilter,
    prefix: &str,
) -> bool {
    if ev.scope.memory_space_id != filter.memory_space_id {
        return false;
    }
    if !prefix.is_empty() && !ev.record_key.is_empty() && !ev.record_key.starts_with(prefix) {
        return false;
    }
    if ev.plane.is_empty() || ev.plane == "runtime_lifecycle" {
        return true;
    }
    if let Some(spec) = lookup_json_namespace(&ev.plane) {
        if !spec.archive_policy.is_archive_eligible() {
            return false;
        }
        if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind {
            let Some(kind) = ev
                .payload
                .get("mutation_operation_kind")
                .and_then(|raw| MemoryMutationOperationKind::from_canonical_key(raw))
            else {
                return false;
            };
            if kind.is_protected_owner() {
                return false;
            }
            if !filter.include_private && kind.is_private_archive_only() {
                return false;
            }
            return true;
        }
        if !filter.include_private
            && (spec.archive_policy.requires_private_archive() || spec.event_private_only)
        {
            return false;
        }
        return true;
    }
    if let Some(spec) = lookup_blob_namespace(&ev.plane) {
        if !spec.archive_policy.is_archive_eligible() {
            return false;
        }
        if !filter.include_private && spec.archive_policy.requires_private_archive() {
            return false;
        }
        return true;
    }
    // Fail closed on any unknown non-empty event plane.
    false
}

/// Export all archive-eligible documents, blobs, and events for a scope from a point-in-time snapshot.
pub(crate) fn export_scoped_archive(
    snapshot: &dyn StorageSnapshot,
    filter: &ScopedArchiveFilter,
    capacity: StoreCapacityBudget,
) -> Result<ScopedArchivePayload> {
    export_scoped_archive_streaming(snapshot, filter, capacity, None)
}

/// Paginated streaming export supporting chunk-level progress reporting and cooperative cancellation.
pub(crate) fn export_scoped_archive_streaming(
    snapshot: &dyn StorageSnapshot,
    filter: &ScopedArchiveFilter,
    capacity: StoreCapacityBudget,
    mut progress: Option<&mut dyn ArchiveStreamProgress>,
) -> Result<ScopedArchivePayload> {
    let mut payload = ScopedArchivePayload {
        schema_id: STORE_SCHEMA_ID.to_string(),
        schema_version: STORE_SCHEMA_VERSION,
        memory_space_id: filter.memory_space_id.clone(),
        json: BTreeMap::new(),
        blobs: BTreeMap::new(),
        events: Vec::new(),
    };
    let prefix = filter.key_prefix.as_deref().unwrap_or("");
    let mut total_bytes = 0usize;
    let mut total_records = 0u64;

    for ns in archive_json_namespaces() {
        let Some(spec) = lookup_json_namespace(ns) else {
            continue;
        };
        if !filter.include_private && spec.archive_policy.requires_private_archive() {
            continue;
        }
        let mut ns_map = BTreeMap::new();
        let mut cursor: Option<String> = None;
        loop {
            let keys = snapshot.list_json_keys_prefix_window(
                ns,
                prefix,
                cursor.as_deref(),
                ARCHIVE_STREAM_PAGE_SIZE,
            )?;
            if keys.is_empty() {
                break;
            }
            let last_key = keys.last().cloned();
            for k in keys {
                let Some(v) = snapshot.get_json(ns, &k)? else {
                    continue;
                };
                if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind
                    && !mutation_receipt_included_in_archive(&v, filter.include_private)?
                {
                    continue;
                }
                let encoded_len = serde_json::to_vec(&v)
                    .map_err(|e| Error::config(STORAGE_ARCHIVE_STAGE, e.to_string()))?
                    .len();
                total_bytes = total_bytes.saturating_add(ns.len() + k.len() + encoded_len);
                if total_bytes > capacity.export_max_bytes {
                    return Err(budget_error(format!(
                        "scoped archive export bytes {} exceed {}",
                        total_bytes, capacity.export_max_bytes
                    )));
                }
                total_records = total_records.saturating_add(1);
                ns_map.insert(k, v);
            }
            if let Some(cb) = progress.as_deref_mut() {
                cb.on_chunk(total_records, total_bytes as u64)?;
            }
            cursor = last_key;
        }
        if !ns_map.is_empty() {
            payload.json.insert(ns.to_string(), ns_map);
        }
    }

    for ns in archive_blob_namespaces() {
        if !filter.include_private
            && lookup_blob_namespace(ns)
                .is_some_and(|s| s.archive_policy.requires_private_archive())
        {
            continue;
        }
        let keys = snapshot.list_blob_keys_prefix(ns, prefix)?;
        let mut ns_map = BTreeMap::new();
        for k in keys {
            if let Some(bytes) = snapshot.get_blob(ns, &k)? {
                total_bytes = total_bytes.saturating_add(ns.len() + k.len() + bytes.len());
                if total_bytes > capacity.export_max_bytes {
                    return Err(budget_error(format!(
                        "scoped archive export bytes {} exceed {}",
                        total_bytes, capacity.export_max_bytes
                    )));
                }
                total_records = total_records.saturating_add(1);
                ns_map.insert(k, bytes);
            }
        }
        if !ns_map.is_empty() {
            if let Some(cb) = progress.as_deref_mut() {
                cb.on_chunk(total_records, total_bytes as u64)?;
            }
            payload.blobs.insert(ns.to_string(), ns_map);
        }
    }

    for ev in snapshot.read_events()? {
        if !event_allowed_in_archive(&ev, filter, prefix) {
            continue;
        }
        let ev_len = serde_json::to_vec(&ev)
            .map_err(|e| Error::config(STORAGE_ARCHIVE_STAGE, e.to_string()))?
            .len();
        total_bytes = total_bytes.saturating_add(ev_len);
        if total_bytes > capacity.export_max_bytes {
            return Err(budget_error(format!(
                "scoped archive export bytes {} exceed {}",
                total_bytes, capacity.export_max_bytes
            )));
        }
        total_records = total_records.saturating_add(1);
        payload.events.push(ev);
    }
    if !payload.events.is_empty() {
        if let Some(cb) = progress.as_deref_mut() {
            cb.on_chunk(total_records, total_bytes as u64)?;
        }
    }

    Ok(payload)
}

/// Plan and commit an atomic scoped replacement on any backend, preserving local-only namespaces
/// and `AlwaysPreserveLocal` / `PreserveWhenOmitted` policies from `schema.rs`.
pub(crate) fn replace_scoped_archive(
    backend: &dyn StorageBackend,
    filter: &ScopedArchiveFilter,
    incoming: ScopedArchivePayload,
    transaction_id: impl Into<String>,
) -> Result<usize> {
    replace_scoped_archive_streaming(backend, filter, incoming, transaction_id, None)
}

/// Streaming-aware atomic scoped replacement with generation TOCTOU protection, strict prefix
/// containment, private blob protection, and cooperative chunk cancellation.
pub(crate) fn replace_scoped_archive_streaming(
    backend: &dyn StorageBackend,
    filter: &ScopedArchiveFilter,
    incoming: ScopedArchivePayload,
    transaction_id: impl Into<String>,
    mut progress: Option<&mut dyn ArchiveStreamProgress>,
) -> Result<usize> {
    if incoming.schema_id != STORE_SCHEMA_ID || incoming.schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config_code(
            STORAGE_ARCHIVE_STAGE,
            "unsupported_archive_schema_version",
        ));
    }
    if incoming.memory_space_id != filter.memory_space_id {
        return Err(Error::invalid_input(
            STORAGE_ARCHIVE_STAGE,
            "archive memory_space_id mismatch",
        ));
    }

    let capacity = backend.capacity();
    let prefix = filter.key_prefix.as_deref().unwrap_or("");
    let mut expected_generation = 0u64;
    let mut existing_json_keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut preserved_receipt_keys: BTreeSet<String> = BTreeSet::new();
    let mut existing_blob_keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut existing_event_ids: BTreeSet<String> = BTreeSet::new();

    backend.with_snapshot(&mut |snap| {
        expected_generation = snap.generation()?;
        for ns in archive_json_namespaces() {
            let Some(spec) = lookup_json_namespace(ns) else {
                continue;
            };
            if spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal {
                continue;
            }
            if spec.preserve_policy == ScopedReplacePreservePolicy::PreserveWhenOmitted
                && !incoming.json.get(ns).is_some_and(|m| !m.is_empty())
            {
                continue;
            }
            if !filter.include_private && spec.archive_policy.requires_private_archive() {
                continue;
            }
            let mut keys = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let page = snap.list_json_keys_prefix_window(
                    ns,
                    prefix,
                    cursor.as_deref(),
                    ARCHIVE_STREAM_PAGE_SIZE,
                )?;
                if page.is_empty() {
                    break;
                }
                let last_key = page.last().cloned();
                if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind {
                    for k in page {
                        if let Some(v) = snap.get_json(ns, &k)? {
                            if mutation_receipt_included_in_archive(&v, filter.include_private)? {
                                keys.push(k);
                            } else {
                                preserved_receipt_keys.insert(k);
                            }
                        }
                    }
                } else {
                    keys.extend(page);
                }
                cursor = last_key;
            }
            if !keys.is_empty() {
                existing_json_keys.insert(ns.to_string(), keys);
            }
        }
        for ns in archive_blob_namespaces() {
            if !filter.include_private
                && lookup_blob_namespace(ns)
                    .is_some_and(|s| s.archive_policy.requires_private_archive())
            {
                continue;
            }
            let keys = snap.list_blob_keys_prefix(ns, prefix)?;
            if !keys.is_empty() {
                existing_blob_keys.insert(ns.to_string(), keys);
            }
        }
        for ev in snap.read_events()? {
            existing_event_ids.insert(ev.event_id);
        }
        Ok(())
    })?;

    let mut batch = WriteBatch::new(transaction_id)
        .with_privilege(WritePrivilege::Standard)
        .with_expected_generation(expected_generation);
    let mut import_bytes = 0usize;
    let mut processed_records = 0u64;

    for (ns, keys) in existing_json_keys {
        let incoming_ns = incoming.json.get(&ns);
        for key in keys {
            if incoming_ns.is_none_or(|m| !m.contains_key(&key)) {
                batch.mutations.push(Mutation::DeleteJsonIfPresent {
                    namespace: ns.clone(),
                    key,
                });
            }
        }
    }

    for (ns, docs) in incoming.json {
        let Some(spec) = lookup_json_namespace(&ns) else {
            return Err(Error::config(
                STORAGE_ARCHIVE_STAGE,
                format!("unregistered archive json namespace {ns}"),
            ));
        };
        if !spec.archive_policy.is_archive_eligible()
            || spec.preserve_policy == ScopedReplacePreservePolicy::AlwaysPreserveLocal
        {
            return Err(Error::config(
                STORAGE_ARCHIVE_STAGE,
                format!("protected local namespace {ns} cannot be imported via scoped archive"),
            ));
        }
        if !filter.include_private && spec.archive_policy.requires_private_archive() {
            return Err(Error::config(
                STORAGE_ARCHIVE_STAGE,
                format!("private archive namespace {ns} requires include_private=true"),
            ));
        }
        for (key, value) in docs {
            if !prefix.is_empty() && !key.starts_with(prefix) {
                return Err(Error::invalid_input(
                    STORAGE_ARCHIVE_STAGE,
                    format!("archive json key {key} outside scope prefix {prefix}"),
                ));
            }
            if spec.archive_policy == ArchiveDocumentPolicy::ByMutationOperationKind {
                if preserved_receipt_keys.contains(&key) {
                    return Err(Error::config(
                        STORAGE_ARCHIVE_STAGE,
                        format!("cannot overwrite preserved local mutation receipt {key}"),
                    ));
                }
                if !mutation_receipt_included_in_archive(&value, filter.include_private)? {
                    return Err(Error::config(
                        STORAGE_ARCHIVE_STAGE,
                        format!("protected or private mutation receipt {key} cannot be imported"),
                    ));
                }
            }
            let len = serde_json::to_vec(&value)
                .map_err(|e| Error::config(STORAGE_ARCHIVE_STAGE, e.to_string()))?
                .len();
            import_bytes = import_bytes.saturating_add(ns.len() + key.len() + len);
            if import_bytes > capacity.import_max_bytes {
                return Err(budget_error(format!(
                    "scoped archive import bytes {} exceed {}",
                    import_bytes, capacity.import_max_bytes
                )));
            }
            batch.mutations.push(Mutation::PutJson {
                namespace: ns.clone(),
                key,
                value,
            });
            processed_records = processed_records.saturating_add(1);
            if processed_records % ARCHIVE_STREAM_PAGE_SIZE as u64 == 0 {
                if let Some(cb) = progress.as_deref_mut() {
                    cb.on_chunk(processed_records, import_bytes as u64)?;
                }
            }
        }
    }

    for (ns, keys) in existing_blob_keys {
        let incoming_ns = incoming.blobs.get(&ns);
        for key in keys {
            if incoming_ns.is_none_or(|m| !m.contains_key(&key)) {
                batch.mutations.push(Mutation::DeleteBlobIfPresent {
                    namespace: ns.clone(),
                    key,
                });
            }
        }
    }

    for (ns, blobs) in incoming.blobs {
        let Some(spec) = lookup_blob_namespace(&ns) else {
            return Err(Error::config(
                STORAGE_ARCHIVE_STAGE,
                format!("unregistered archive blob namespace {ns}"),
            ));
        };
        if !spec.archive_policy.is_archive_eligible() {
            return Err(Error::config(
                STORAGE_ARCHIVE_STAGE,
                format!("protected blob namespace {ns} cannot be imported via scoped archive"),
            ));
        }
        if !filter.include_private && spec.archive_policy.requires_private_archive() {
            return Err(Error::config(
                STORAGE_ARCHIVE_STAGE,
                format!("private blob namespace {ns} requires include_private=true"),
            ));
        }
        for (key, bytes) in blobs {
            if !prefix.is_empty() && !key.starts_with(prefix) {
                return Err(Error::invalid_input(
                    STORAGE_ARCHIVE_STAGE,
                    format!("archive blob key {key} outside scope prefix {prefix}"),
                ));
            }
            import_bytes = import_bytes.saturating_add(ns.len() + key.len() + bytes.len());
            if import_bytes > capacity.import_max_bytes {
                return Err(budget_error(format!(
                    "scoped archive import bytes {} exceed {}",
                    import_bytes, capacity.import_max_bytes
                )));
            }
            batch.mutations.push(Mutation::PutBlob {
                namespace: ns.clone(),
                key,
                bytes,
            });
            processed_records = processed_records.saturating_add(1);
            if processed_records % ARCHIVE_STREAM_PAGE_SIZE as u64 == 0 {
                if let Some(cb) = progress.as_deref_mut() {
                    cb.on_chunk(processed_records, import_bytes as u64)?;
                }
            }
        }
    }

    for ev in incoming.events {
        if !event_allowed_in_archive(&ev, filter, prefix) {
            return Err(Error::invalid_input(
                STORAGE_ARCHIVE_STAGE,
                format!(
                    "archive event {} violates scope or disclosure filter",
                    ev.event_id
                ),
            ));
        }
        let len = serde_json::to_vec(&ev)
            .map_err(|e| Error::config(STORAGE_ARCHIVE_STAGE, e.to_string()))?
            .len();
        import_bytes = import_bytes.saturating_add(len);
        if import_bytes > capacity.import_max_bytes {
            return Err(budget_error(format!(
                "scoped archive import bytes {} exceed {}",
                import_bytes, capacity.import_max_bytes
            )));
        }
        if existing_event_ids.insert(ev.event_id.clone()) {
            batch.mutations.push(Mutation::AppendEvent(ev));
        }
        processed_records = processed_records.saturating_add(1);
    }

    if let Some(cb) = progress.as_deref_mut() {
        cb.on_chunk(processed_records, import_bytes as u64)?;
    }

    let report = backend.commit(batch)?;
    Ok(report.applied_mutations)
}
