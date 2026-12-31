//! Backend abstraction (`StorageBackend` / `StorageSnapshot`) and single-source batch validation.

use std::collections::{BTreeMap, BTreeSet};

use bm_core::budget::MutationOperationReceiptCapacityExhaustion;
use bm_core::memory::{
    ConversationCatalogHead, MemoryMutationReceipt, MEMORY_MUTATION_RECEIPT_NAMESPACE,
};
use bm_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::storage::config::{
    budget_error, enforce_event_key_budget, enforce_logical_key_budget, StoreCapacityBudget,
};
use crate::storage::error::{
    SqliteCompactionReport, SqliteRepairOutcome, SqliteVerificationFinding,
    SqliteVerificationReport, StoreOpenReport,
};
use crate::storage::schema::{
    is_non_deletable_soul_or_relationship_root, is_relationship_protected_namespace,
    is_soul_projection_refresh_namespace, is_soul_protected_namespace,
    is_subject_authority_namespace, lookup_blob_namespace, lookup_json_namespace, STORE_SCHEMA_ID,
    STORE_SCHEMA_VERSION,
};
use crate::storage::transcript_index::{
    CatalogWindowQuery, MessageIndexWindowHit, MessageIndexWindowQuery,
};
use crate::storage::types::{
    IdempotencySpec, MemoryStoreEvent, MemoryStoreEventKind, Mutation, Precondition,
    StoreEventScope, StoreSnapshot, WriteBatch, WriteCommitReport, WritePrivilege,
};

pub(crate) const STORAGE_TX_STAGE: &str = "storage_transaction";

/// Read-only point-in-time snapshot view across a storage backend.
///
/// On SQLite WAL, holds a dedicated `SQLITE_OPEN_READ_ONLY` connection inside `BEGIN DEFERRED`,
/// allowing concurrent non-blocking reads alongside active writes.
pub(crate) trait StorageSnapshot {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>>;

    fn get_json_batch(&self, namespace: &str, keys: &[String]) -> Result<BTreeMap<String, Value>> {
        let mut out = BTreeMap::new();
        for key in keys {
            if let Some(val) = self.get_json(namespace, key)? {
                out.insert(key.clone(), val);
            }
        }
        Ok(out)
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>>;

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>>;

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>>;

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize>;

    fn query_catalog_window(
        &self,
        query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, ConversationCatalogHead)>>;

    fn query_message_index_window(
        &self,
        query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>>;

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>>;

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>>;

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>>;

    fn visit_events_paged(
        &self,
        page_size: usize,
        visit: &mut dyn FnMut(&MemoryStoreEvent) -> Result<()>,
    ) -> Result<()> {
        let _ = page_size;
        for event in self.read_events()? {
            visit(&event)?;
        }
        Ok(())
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot>;

    fn generation(&self) -> Result<u64>;
}

/// Optional domain-level verification hook injected by `runtime/` into `verify_sqlite`/`repair_sqlite`
/// so `storage/` maintains zero reverse dependency on domain modules.
pub(crate) trait DomainMaintenanceHook: Send + Sync {
    fn verify_domain(
        &self,
        snapshot: &dyn StorageSnapshot,
    ) -> Result<Vec<SqliteVerificationFinding>>;

    fn plan_domain_repairs(&self, snapshot: &dyn StorageSnapshot) -> Result<Option<WriteBatch>> {
        let _ = snapshot;
        Ok(None)
    }
}

/// Unified persistence backend implemented by `InMemoryBackend`, `EmbeddedBackend`, and `SqliteBackend`.
pub(crate) trait StorageBackend: Send + Sync {
    fn open_report(&self) -> &StoreOpenReport;

    fn is_read_only_capacity(&self) -> bool {
        self.open_report().mount_mode == crate::storage::error::StoreMountMode::ReadOnlyCapacity
    }

    fn capacity(&self) -> StoreCapacityBudget;

    fn with_snapshot(&self, f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>) -> Result<()>;

    fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport>;

    fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()>;

    fn verify_sqlite(
        &self,
        _domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteVerificationReport> {
        Err(Error::config_code(
            "storage_maintenance",
            "sqlite_maintenance_unsupported_on_backend",
        ))
    }

    fn repair_sqlite(
        &self,
        _domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteRepairOutcome> {
        Err(Error::config_code(
            "storage_maintenance",
            "sqlite_maintenance_unsupported_on_backend",
        ))
    }

    fn compact_sqlite(
        &self,
        _domain_hook: Option<&dyn DomainMaintenanceHook>,
    ) -> Result<SqliteCompactionReport> {
        Err(Error::config_code(
            "storage_maintenance",
            "sqlite_maintenance_unsupported_on_backend",
        ))
    }
}

/// Canonical SHA-256 of blob bytes used for `Precondition::BlobExactSha256` and `bm_blobs.sha256`.
pub(crate) fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Single-source structural, privilege, key-budget, and deduplication validation shared by all backends.
pub(crate) fn validate_write_batch(
    batch: &WriteBatch,
    capacity: StoreCapacityBudget,
) -> Result<()> {
    if batch.transaction_id.trim().is_empty() {
        return Err(Error::invalid_input(
            STORAGE_TX_STAGE,
            "transaction_id must not be empty",
        ));
    }

    for pre in &batch.preconditions {
        match pre {
            Precondition::JsonAbsent { namespace, key }
            | Precondition::JsonExact { namespace, key, .. } => {
                require_registered_json_namespace(namespace)?;
                enforce_logical_key_budget(capacity, namespace, key, "precondition_json")?;
            }
            Precondition::JsonPrefixCount {
                namespace, prefix, ..
            } => {
                require_registered_json_namespace(namespace)?;
                enforce_logical_key_budget(capacity, namespace, prefix, "precondition_prefix")?;
            }
            Precondition::BlobAbsent { namespace, key }
            | Precondition::BlobExactSha256 { namespace, key, .. } => {
                require_registered_blob_namespace(namespace)?;
                enforce_logical_key_budget(capacity, namespace, key, "precondition_blob")?;
            }
        }
    }

    let mut json_keys = BTreeSet::new();
    let mut blob_keys = BTreeSet::new();
    let mut event_ids = BTreeSet::new();
    let mut deleted_event_ids = BTreeSet::new();

    for mutation in &batch.mutations {
        match mutation {
            Mutation::PutJson {
                namespace,
                key,
                value,
            } => {
                if namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE
                    && !batch.privilege.bypasses_mor_contract_for_tamper_test()
                {
                    if !batch.privilege.allows_mor_replace_or_delete() {
                        let has_absent_fence = batch.preconditions.iter().any(|pre| {
                            matches!(
                                pre,
                                Precondition::JsonAbsent {
                                    namespace: ns,
                                    key: k
                                } if ns == MEMORY_MUTATION_RECEIPT_NAMESPACE && k == key
                            )
                        });
                        if !has_absent_fence {
                            return Err(Error::config_code(
                                STORAGE_TX_STAGE,
                                "raw_mutation_receipt_namespace_forbidden",
                            ));
                        }
                    }
                    let receipt: MemoryMutationReceipt = serde_json::from_value(value.clone())
                        .map_err(|_| {
                            Error::config_code(
                                STORAGE_TX_STAGE,
                                "invalid_mutation_receipt_contract",
                            )
                        })?;
                    receipt.validate_contract().map_err(|_| {
                        Error::config_code(STORAGE_TX_STAGE, "invalid_mutation_receipt_contract")
                    })?;
                    receipt.business_result_digest().map_err(|_| {
                        Error::config_code(STORAGE_TX_STAGE, "invalid_mutation_receipt_contract")
                    })?;
                }
                require_registered_json_namespace(namespace)?;
                enforce_logical_key_budget(capacity, namespace, key, "mutation_json")?;
                enforce_namespace_privilege(namespace, batch.privilege, false)?;
                if !json_keys.insert((namespace.as_str(), key.as_str())) {
                    return Err(Error::invalid_input(
                        STORAGE_TX_STAGE,
                        format!("duplicate json mutation address ({namespace}, {key})"),
                    ));
                }
            }
            Mutation::DeleteJson { namespace, key }
            | Mutation::DeleteJsonIfPresent { namespace, key } => {
                if namespace == MEMORY_MUTATION_RECEIPT_NAMESPACE
                    && !batch.privilege.allows_mor_replace_or_delete()
                {
                    return Err(Error::config_code(
                        STORAGE_TX_STAGE,
                        "raw_mutation_receipt_namespace_forbidden",
                    ));
                }
                require_registered_json_namespace(namespace)?;
                enforce_logical_key_budget(capacity, namespace, key, "mutation_json")?;
                enforce_namespace_privilege(namespace, batch.privilege, true)?;
                if !json_keys.insert((namespace.as_str(), key.as_str())) {
                    return Err(Error::invalid_input(
                        STORAGE_TX_STAGE,
                        format!("duplicate json mutation address ({namespace}, {key})"),
                    ));
                }
            }
            Mutation::PutBlob {
                namespace,
                key,
                bytes,
            } => {
                require_registered_blob_namespace(namespace)?;
                enforce_logical_key_budget(capacity, namespace, key, "mutation_blob")?;
                if bytes.len() > capacity.blob_max_bytes {
                    return Err(budget_error(format!(
                        "blob bytes {} exceed max {}",
                        bytes.len(),
                        capacity.blob_max_bytes
                    )));
                }
                if !blob_keys.insert((namespace.as_str(), key.as_str())) {
                    return Err(Error::invalid_input(
                        STORAGE_TX_STAGE,
                        format!("duplicate blob mutation address ({namespace}, {key})"),
                    ));
                }
            }
            Mutation::DeleteBlob { namespace, key }
            | Mutation::DeleteBlobIfPresent { namespace, key } => {
                require_registered_blob_namespace(namespace)?;
                enforce_logical_key_budget(capacity, namespace, key, "mutation_blob")?;
                if !blob_keys.insert((namespace.as_str(), key.as_str())) {
                    return Err(Error::invalid_input(
                        STORAGE_TX_STAGE,
                        format!("duplicate blob mutation address ({namespace}, {key})"),
                    ));
                }
            }
            Mutation::AppendEvent(event) => {
                event.validate_current_schema(STORAGE_TX_STAGE)?;
                enforce_event_key_budget(capacity, event, "mutation_event")?;
                if !event_ids.insert(event.event_id.as_str()) {
                    return Err(Error::invalid_input(
                        STORAGE_TX_STAGE,
                        format!("duplicate event_id {} in batch", event.event_id),
                    ));
                }
            }
            Mutation::DeleteEventIfPresent { event_id } => {
                if event_id.trim().is_empty() {
                    return Err(Error::invalid_input(
                        STORAGE_TX_STAGE,
                        "delete event_id must not be empty",
                    ));
                }
                if !deleted_event_ids.insert(event_id.as_str()) {
                    return Err(Error::invalid_input(
                        STORAGE_TX_STAGE,
                        format!("duplicate delete event_id {event_id} in batch"),
                    ));
                }
            }
        }
    }
    if capacity.event_log_max_items > 0 && event_ids.len() > capacity.event_log_max_items {
        return Err(budget_error(format!(
            "batch events {} exceed {}",
            event_ids.len(),
            capacity.event_log_max_items
        )));
    }

    if let Some(idem) = &batch.idempotency {
        if idem.receipt_storage_key.trim().is_empty() || idem.intent_digest.trim().is_empty() {
            return Err(Error::invalid_input(
                STORAGE_TX_STAGE,
                "idempotency receipt_storage_key and intent_digest must not be empty",
            ));
        }
        if idem.receipt.intent_digest != idem.intent_digest {
            return Err(Error::invalid_input(
                STORAGE_TX_STAGE,
                "idempotency receipt intent_digest must match spec intent_digest",
            ));
        }
        idem.receipt.validate_contract()?;
        idem.receipt.business_result_digest()?;
        enforce_logical_key_budget(
            capacity,
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            &idem.receipt_storage_key,
            "idempotency_receipt",
        )?;
        if json_keys.contains(&(
            MEMORY_MUTATION_RECEIPT_NAMESPACE,
            idem.receipt_storage_key.as_str(),
        )) {
            return Err(Error::invalid_input(
                STORAGE_TX_STAGE,
                "idempotency receipt key must not also appear in raw mutations",
            ));
        }
    }

    Ok(())
}

pub(crate) fn require_registered_json_namespace(namespace: &str) -> Result<()> {
    if lookup_json_namespace(namespace).is_none() {
        return Err(Error::config(
            STORAGE_TX_STAGE,
            format!("unregistered json namespace {namespace}"),
        ));
    }
    Ok(())
}

pub(crate) fn require_registered_blob_namespace(namespace: &str) -> Result<()> {
    if lookup_blob_namespace(namespace).is_none() {
        return Err(Error::config(
            STORAGE_TX_STAGE,
            format!("unregistered blob namespace {namespace}"),
        ));
    }
    Ok(())
}

pub(crate) fn enforce_namespace_privilege(
    namespace: &str,
    privilege: WritePrivilege,
    is_delete: bool,
) -> Result<()> {
    if is_delete && is_non_deletable_soul_or_relationship_root(namespace) {
        return Err(Error::capability_unavailable(
            STORAGE_TX_STAGE,
            "immutable_root_delete_forbidden",
            bm_core::CapabilityUnavailableReason::PermissionDenied,
        ));
    }
    if is_soul_protected_namespace(namespace) {
        let allowed = privilege.allows_soul_protected()
            || (is_soul_projection_refresh_namespace(namespace)
                && privilege.allows_soul_projection_refresh());
        if !allowed {
            return Err(Error::capability_unavailable(
                STORAGE_TX_STAGE,
                "soul_governance_write",
                bm_core::CapabilityUnavailableReason::PermissionDenied,
            ));
        }
    }
    if is_relationship_protected_namespace(namespace) && !privilege.allows_relationship_protected()
    {
        return Err(Error::capability_unavailable(
            STORAGE_TX_STAGE,
            "relationship_governance_write",
            bm_core::CapabilityUnavailableReason::PermissionDenied,
        ));
    }
    if is_subject_authority_namespace(namespace) && !privilege.allows_subject_authority() {
        return Err(Error::capability_unavailable(
            STORAGE_TX_STAGE,
            "subject_authority_write",
            bm_core::CapabilityUnavailableReason::PermissionDenied,
        ));
    }
    Ok(())
}

/// Evaluate idempotency state against an existing stored receipt JSON value.
/// Returns `Ok(Some(receipt))` on exact replay, `Ok(None)` if absent, `Error::Config` on corrupt
/// receipt contract, or `Error::Conflict` on identity/intent_digest conflict.
pub(crate) fn evaluate_existing_idempotency(
    existing_json: Option<&Value>,
    spec: &IdempotencySpec,
) -> Result<Option<MemoryMutationReceipt>> {
    let Some(val) = existing_json else {
        return Ok(None);
    };
    let existing: MemoryMutationReceipt = serde_json::from_value(val.clone()).map_err(|err| {
        Error::config(
            STORAGE_TX_STAGE,
            format!("corrupt stored idempotency receipt: {err}"),
        )
    })?;
    existing.validate_contract().map_err(|err| {
        Error::config(
            STORAGE_TX_STAGE,
            format!("corrupt stored idempotency receipt contract: {err}"),
        )
    })?;
    existing.business_result_digest().map_err(|err| {
        Error::config(
            STORAGE_TX_STAGE,
            format!("corrupt stored idempotency receipt business_result: {err}"),
        )
    })?;
    if existing.identity != spec.receipt.identity || existing.intent_digest != spec.intent_digest {
        return Err(Error::conflict_code(
            "memory_mutation_operation_conflict",
            "idempotency_intent_digest_conflict",
        ));
    }
    Ok(Some(existing))
}

/// Enforce optional receipt ceiling before inserting a new receipt row (fail-closed, never evicts).
pub(crate) fn enforce_receipt_quota(
    existing_receipt_count: usize,
    spec: &IdempotencySpec,
) -> Result<()> {
    if let Some(quota) = &spec.quota {
        if quota.automatic_eviction {
            return Err(Error::config_code(
                STORAGE_TX_STAGE,
                "receipt_automatic_eviction_forbidden",
            ));
        }
        if quota.durable_json_entries_per_operation == 0 {
            return Err(Error::config_code(
                STORAGE_TX_STAGE,
                "receipt_quota_zero_entries",
            ));
        }
        match quota.capacity_exhaustion {
            MutationOperationReceiptCapacityExhaustion::FailClosed => {}
        }
    }
    if let Some(max_receipts) = spec.max_receipts {
        let next_count = existing_receipt_count.saturating_add(1);
        if next_count > max_receipts {
            return Err(budget_error(format!(
                "mutation receipt count {} exceeds quota {}",
                next_count, max_receipts
            )));
        }
    }
    Ok(())
}

/// Returns `true` when `batch` appends only read-only observational `replay` lifecycle
/// audit events in system scope (zero KV/blob/delete mutations, preconditions, or receipts).
/// Observational replay events persist to the event log without advancing logical store
/// `generation`, so concurrent read-only `HostUi` replays do not conflict with mounted
/// archive imports or OCC transactions.
pub(crate) fn is_observational_replay_batch(batch: &WriteBatch) -> bool {
    if batch.idempotency.is_some() || !batch.preconditions.is_empty() || batch.mutations.is_empty()
    {
        return false;
    }
    let replay = bm_core::runtime::RuntimeLifecycleOperation::Replay.as_str();
    let system_scope = StoreEventScope::system(replay);
    batch.mutations.iter().all(|m| match m {
        Mutation::AppendEvent(ev) => {
            ev.kind == MemoryStoreEventKind::RuntimeLifecycle
                && ev.scope == system_scope
                && ev.plane == "runtime_lifecycle"
                && ev.record_key == replay
                && ev.payload.get("operation").map(String::as_str) == Some(replay)
                && ev.payload.get("runtime_operation").map(String::as_str) == Some(replay)
        }
        _ => false,
    })
}

/// Single-source OCC precondition verifier shared by in-memory and embedded backends.
pub(crate) fn verify_preconditions(
    preconditions: &[crate::storage::types::Precondition],
    mut has_json: impl FnMut(&str, &str) -> bool,
    mut get_json: impl FnMut(&str, &str) -> Result<Option<Value>>,
    mut count_json_prefix: impl FnMut(&str, &str) -> usize,
    mut has_blob: impl FnMut(&str, &str) -> bool,
    mut blob_sha256: impl FnMut(&str, &str) -> Result<Option<[u8; 32]>>,
) -> Result<()> {
    use crate::storage::types::Precondition;
    for pre in preconditions {
        match pre {
            Precondition::JsonAbsent { namespace, key } if has_json(namespace, key) => {
                return Err(Error::conflict_code(
                    STORAGE_TX_STAGE,
                    "precondition_json_not_absent",
                ));
            }
            Precondition::JsonExact {
                namespace,
                key,
                expected,
            } if get_json(namespace, key)?.as_ref() != Some(expected) => {
                return Err(Error::conflict_code(
                    STORAGE_TX_STAGE,
                    "precondition_json_mismatch",
                ));
            }
            Precondition::JsonPrefixCount {
                namespace,
                prefix,
                expected_count,
            } if count_json_prefix(namespace, prefix) != *expected_count => {
                return Err(Error::conflict_code(
                    STORAGE_TX_STAGE,
                    "precondition_prefix_count_mismatch",
                ));
            }
            Precondition::BlobAbsent { namespace, key } if has_blob(namespace, key) => {
                return Err(Error::conflict_code(
                    STORAGE_TX_STAGE,
                    "precondition_blob_not_absent",
                ));
            }
            Precondition::BlobExactSha256 {
                namespace,
                key,
                expected_sha256,
            } if blob_sha256(namespace, key)?.as_ref() != Some(expected_sha256) => {
                return Err(Error::conflict_code(
                    STORAGE_TX_STAGE,
                    "precondition_blob_digest_mismatch",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn enforce_commit_budgets(
    next_kv: isize,
    next_blob: isize,
    current_events: &[MemoryStoreEvent],
    deleted_events: &BTreeSet<String>,
    appended_events: usize,
    cap: StoreCapacityBudget,
    cap_event_history: bool,
) -> Result<()> {
    if next_kv > cap.kv_max_entries as isize {
        return Err(budget_error(format!(
            "kv entries {next_kv} exceed {}",
            cap.kv_max_entries
        )));
    }
    if next_blob > cap.blob_max_bytes as isize {
        return Err(budget_error(format!(
            "total blob bytes {next_blob} exceed {}",
            cap.blob_max_bytes
        )));
    }
    if cap_event_history && appended_events > 0 && cap.event_log_max_items > 0 {
        let removed = current_events
            .iter()
            .filter(|ev| deleted_events.contains(&ev.event_id))
            .count();
        let next = current_events
            .len()
            .saturating_sub(removed)
            .saturating_add(appended_events);
        if next > cap.event_log_max_items {
            return Err(budget_error(format!(
                "event log items {next} exceed {}",
                cap.event_log_max_items
            )));
        }
    }
    Ok(())
}

pub(crate) fn validate_snapshot_import_envelope(
    snapshot: &StoreSnapshot,
    cap: StoreCapacityBudget,
) -> Result<usize> {
    if snapshot.schema_id != STORE_SCHEMA_ID || snapshot.schema_version != STORE_SCHEMA_VERSION {
        return Err(Error::config_code(
            STORAGE_TX_STAGE,
            "unsupported_store_schema_version",
        ));
    }
    let kv_entries: usize = snapshot.json.values().map(BTreeMap::len).sum();
    if kv_entries > cap.kv_max_entries {
        return Err(budget_error(format!(
            "snapshot kv entries {kv_entries} exceed {}",
            cap.kv_max_entries
        )));
    }
    let blob_bytes: usize = snapshot
        .blobs
        .values()
        .flat_map(|m| m.values())
        .map(Vec::len)
        .sum();
    if blob_bytes > cap.blob_max_bytes {
        return Err(budget_error(format!(
            "snapshot blob bytes {blob_bytes} exceed {}",
            cap.blob_max_bytes
        )));
    }
    if cap.event_log_max_items > 0 && snapshot.events.len() > cap.event_log_max_items {
        return Err(budget_error(format!(
            "snapshot event lineage {} exceeds {}",
            snapshot.events.len(),
            cap.event_log_max_items
        )));
    }
    fn check_ns_keys<V>(
        ns: &str,
        rows: &BTreeMap<String, V>,
        cap: StoreCapacityBudget,
    ) -> Result<()> {
        if ns.len() > cap.logical_namespace_max_bytes {
            return Err(budget_error(format!(
                "logical namespace {} exceeds {}",
                ns.len(),
                cap.logical_namespace_max_bytes
            )));
        }
        for key in rows.keys() {
            if key.len() > cap.logical_key_max_bytes {
                return Err(budget_error(format!(
                    "logical key {} exceeds {}",
                    key.len(),
                    cap.logical_key_max_bytes
                )));
            }
        }
        Ok(())
    }
    for (ns, rows) in &snapshot.json {
        check_ns_keys(ns, rows, cap)?;
    }
    for (ns, rows) in &snapshot.blobs {
        check_ns_keys(ns, rows, cap)?;
    }
    for ev in &snapshot.events {
        if ev.record_key.len() > cap.event_record_key_max_bytes {
            return Err(budget_error(format!(
                "event record key {} exceeds {}",
                ev.record_key.len(),
                cap.event_record_key_max_bytes
            )));
        }
    }
    let mut seen_events = BTreeSet::new();
    if snapshot
        .events
        .iter()
        .any(|ev| !seen_events.insert(ev.event_id.as_str()))
    {
        return Err(Error::config_code(STORAGE_TX_STAGE, "duplicate_event_id"));
    }
    Ok(blob_bytes)
}
