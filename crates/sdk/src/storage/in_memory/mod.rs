//! Clean `RwLock`-backed in-memory storage backend with exact serialized-byte budgeting.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;

use bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::backend::{
    enforce_receipt_quota, evaluate_existing_idempotency, sha256_bytes, validate_write_batch,
    StorageBackend, StorageSnapshot, STORAGE_TX_STAGE,
};
use crate::storage::config::{budget_error, StoreBackendConfig, StoreCapacityBudget};
use crate::storage::error::{
    read_rwlock, write_rwlock, InMemoryMutationCapacity, StoreMountMode, StoreMutationBudgetReport,
    StoreOpenReport, StoreRepairReport, STORE_MEDIUM_CAPACITY_STAGE,
};
use crate::storage::schema::{
    MESSAGE_INDEX_NAMESPACE, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
    TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
};
use crate::storage::transcript_index::{
    select_catalog_window, select_message_index_window, CatalogWindowQuery, MessageIndexWindowHit,
    MessageIndexWindowQuery,
};
use crate::storage::types::{
    MemoryStoreEvent, Mutation, Precondition, StoreSnapshot, WriteBatch, WriteCommitReport,
};

#[derive(Default)]
struct InMemoryState {
    generation: u64,
    json: BTreeMap<(String, String), (Value, usize)>,
    blobs: BTreeMap<(String, String), (Vec<u8>, [u8; 32])>,
    events: Vec<MemoryStoreEvent>,
    event_ids: BTreeSet<String>,
    total_json_bytes: usize,
    total_blob_bytes: usize,
}

impl InMemoryState {
    fn receipt_count(&self) -> usize {
        self.count_json_prefix(MEMORY_MUTATION_RECEIPT_NAMESPACE, "")
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> usize {
        let start = (namespace.to_string(), prefix.to_string());
        self.json
            .range(start..)
            .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
            .count()
    }
}

pub(crate) struct InMemoryBackend {
    capacity: StoreCapacityBudget,
    open_report: StoreOpenReport,
    state: RwLock<InMemoryState>,
}

impl InMemoryBackend {
    pub(crate) fn open(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        mount_mode: StoreMountMode,
    ) -> Result<Self> {
        let open_report = StoreOpenReport {
            backend: config.backend().as_str().to_string(),
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            mount_mode,
            open_event_id: None,
            repair: StoreRepairReport::clean(),
            sqlite: None,
        };
        Ok(Self {
            capacity,
            open_report,
            state: RwLock::new(InMemoryState::default()),
        })
    }
}

struct InMemorySnapshot<'a> {
    guard: std::sync::RwLockReadGuard<'a, InMemoryState>,
}

impl StorageSnapshot for InMemorySnapshot<'_> {
    fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
        Ok(self
            .guard
            .json
            .get(&(namespace.to_string(), key.to_string()))
            .map(|(v, _)| v.clone()))
    }

    fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
        let start = (namespace.to_string(), prefix.to_string());
        Ok(self
            .guard
            .json
            .range(start..)
            .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
            .map(|((_, k), (v, _))| (k.clone(), v.clone()))
            .collect())
    }

    fn list_json_range(
        &self,
        namespace: &str,
        start_inclusive: &str,
        end_inclusive: &str,
    ) -> Result<Vec<(String, Value)>> {
        if start_inclusive > end_inclusive {
            return Ok(Vec::new());
        }
        let start = (namespace.to_string(), start_inclusive.to_string());
        Ok(self
            .guard
            .json
            .range(start..)
            .take_while(|((ns, k), _)| ns == namespace && k.as_str() <= end_inclusive)
            .map(|((_, k), (v, _))| (k.clone(), v.clone()))
            .collect())
    }

    fn list_json_keys_prefix_window(
        &self,
        namespace: &str,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let start_key = match after_key {
            Some(after) if after >= prefix => after.to_string(),
            _ => prefix.to_string(),
        };
        Ok(self
            .guard
            .json
            .range((namespace.to_string(), start_key)..)
            .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
            .filter(|((_, k), _)| after_key.is_none_or(|a| k.as_str() > a))
            .take(limit)
            .map(|((_, k), _)| k.clone())
            .collect())
    }

    fn count_json_prefix(&self, namespace: &str, prefix: &str) -> Result<usize> {
        Ok(self.guard.count_json_prefix(namespace, prefix))
    }

    fn query_catalog_window(
        &self,
        query: &CatalogWindowQuery<'_>,
    ) -> Result<Vec<(String, bm_core::memory::ConversationCatalogHead)>> {
        let ns = TRANSCRIPT_CATALOG_HEAD_NAMESPACE.to_string();
        let rows = self
            .guard
            .json
            .range((ns.clone(), String::new())..)
            .take_while(move |((n, _), _)| n == &ns)
            .map(|((_, k), (v, _))| Ok((k.clone(), v.clone())));
        select_catalog_window(query, rows)
    }

    fn query_message_index_window(
        &self,
        query: &MessageIndexWindowQuery<'_>,
    ) -> Result<Vec<MessageIndexWindowHit>> {
        let ns = MESSAGE_INDEX_NAMESPACE.to_string();
        let start_key = if query.terms.is_empty() {
            String::new()
        } else {
            query.after_key.unwrap_or("").to_string()
        };
        let rows = self
            .guard
            .json
            .range((ns.clone(), start_key)..)
            .take_while(move |((n, _), _)| n == &ns)
            .map(|((_, k), (v, _))| Ok((k.clone(), v.clone())));
        select_message_index_window(query, rows)
    }

    fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .guard
            .blobs
            .get(&(namespace.to_string(), key.to_string()))
            .map(|(b, _)| b.clone()))
    }

    fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
        let start = (namespace.to_string(), prefix.to_string());
        Ok(self
            .guard
            .blobs
            .range(start..)
            .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
            .map(|((_, k), _)| k.clone())
            .collect())
    }

    fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
        Ok(self.guard.events.clone())
    }

    fn export_snapshot(&self) -> Result<StoreSnapshot> {
        let mut json: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
        for ((ns, k), (v, _)) in &self.guard.json {
            json.entry(ns.clone())
                .or_default()
                .insert(k.clone(), v.clone());
        }
        let mut blobs: BTreeMap<String, BTreeMap<String, Vec<u8>>> = BTreeMap::new();
        for ((ns, k), (b, _)) in &self.guard.blobs {
            blobs
                .entry(ns.clone())
                .or_default()
                .insert(k.clone(), b.clone());
        }
        Ok(StoreSnapshot {
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            json,
            blobs,
            events: self.guard.events.clone(),
        })
    }

    fn generation(&self) -> Result<u64> {
        Ok(self.guard.generation)
    }
}

impl StorageBackend for InMemoryBackend {
    fn open_report(&self) -> &StoreOpenReport {
        &self.open_report
    }

    fn capacity(&self) -> StoreCapacityBudget {
        self.capacity
    }

    fn with_snapshot(&self, f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>) -> Result<()> {
        let guard = read_rwlock(
            &self.state,
            STORAGE_TX_STAGE,
            "in_memory_read_lock_poisoned",
        )?;
        let snap = InMemorySnapshot { guard };
        f(&snap)
    }

    fn commit(&self, batch: WriteBatch) -> Result<WriteCommitReport> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        validate_write_batch(&batch, self.capacity)?;

        let mut guard = write_rwlock(
            &self.state,
            STORAGE_TX_STAGE,
            "in_memory_write_lock_poisoned",
        )?;
        let bytes_before = guard.total_json_bytes as u64;

        // 1. Check idempotency before preconditions so exact retries succeed even after state advanced.
        if let Some(idem) = &batch.idempotency {
            let existing = guard
                .json
                .get(&(
                    MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    idem.receipt_storage_key.clone(),
                ))
                .map(|(v, _)| v);
            if let Some(replayed) = evaluate_existing_idempotency(existing, idem)? {
                return Ok(WriteCommitReport {
                    transaction_id: batch.transaction_id,
                    applied_mutations: 0,
                    replayed_receipt: Some(replayed),
                    generation: guard.generation,
                    budget: StoreMutationBudgetReport {
                        kv_entries_after: guard.json.len(),
                        blob_bytes_after: guard.total_blob_bytes,
                        event_rows_after: guard.events.len(),
                        in_memory: Some(InMemoryMutationCapacity {
                            serialized_bytes_before: bytes_before,
                            serialized_bytes_after: bytes_before,
                            blob_bytes_after: guard.total_blob_bytes as u64,
                        }),
                        sqlite: None,
                    },
                });
            }
            enforce_receipt_quota(guard.receipt_count(), idem)?;
        }

        // 1b. Verify optional generation guard (prevents TOCTOU races).
        if let Some(expected_gen) = batch.expected_generation {
            if guard.generation != expected_gen {
                return Err(Error::conflict_code(
                    STORAGE_TX_STAGE,
                    "concurrent_generation_conflict",
                ));
            }
        }

        // 2. Verify OCC preconditions.
        for pre in &batch.preconditions {
            match pre {
                Precondition::JsonAbsent { namespace, key } => {
                    if guard.json.contains_key(&(namespace.clone(), key.clone())) {
                        return Err(Error::conflict_code(
                            STORAGE_TX_STAGE,
                            "precondition_json_not_absent",
                        ));
                    }
                }
                Precondition::JsonExact {
                    namespace,
                    key,
                    expected,
                } => {
                    let actual = guard
                        .json
                        .get(&(namespace.clone(), key.clone()))
                        .map(|(v, _)| v);
                    if actual != Some(expected) {
                        return Err(Error::conflict_code(
                            STORAGE_TX_STAGE,
                            "precondition_json_mismatch",
                        ));
                    }
                }
                Precondition::JsonPrefixCount {
                    namespace,
                    prefix,
                    expected_count,
                } => {
                    if guard.count_json_prefix(namespace, prefix) != *expected_count {
                        return Err(Error::conflict_code(
                            STORAGE_TX_STAGE,
                            "precondition_prefix_count_mismatch",
                        ));
                    }
                }
                Precondition::BlobAbsent { namespace, key } => {
                    if guard.blobs.contains_key(&(namespace.clone(), key.clone())) {
                        return Err(Error::conflict_code(
                            STORAGE_TX_STAGE,
                            "precondition_blob_not_absent",
                        ));
                    }
                }
                Precondition::BlobExactSha256 {
                    namespace,
                    key,
                    expected_sha256,
                } => {
                    let actual = guard
                        .blobs
                        .get(&(namespace.clone(), key.clone()))
                        .map(|(_, digest)| digest);
                    if actual != Some(expected_sha256) {
                        return Err(Error::conflict_code(
                            STORAGE_TX_STAGE,
                            "precondition_blob_digest_mismatch",
                        ));
                    }
                }
            }
        }

        // 3. Dry-run budget & event uniqueness checks before mutating state (zero partial commits).
        let mut next_kv_count = guard.json.len() as isize;
        let mut next_blob_bytes = guard.total_blob_bytes as isize;
        let mut prepared_json: Vec<(String, String, Option<(Value, usize)>)> = Vec::new();
        let mut prepared_blobs: Vec<(String, String, Option<(Vec<u8>, [u8; 32])>)> = Vec::new();
        let mut prepared_events: Vec<MemoryStoreEvent> = Vec::new();
        let mut deleted_event_ids: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();

        for mutation in batch.mutations {
            match mutation {
                Mutation::PutJson {
                    namespace,
                    key,
                    value,
                } => {
                    let encoded_len = serde_json::to_vec(&value)
                        .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?
                        .len();
                    if !guard.json.contains_key(&(namespace.clone(), key.clone())) {
                        next_kv_count += 1;
                    }
                    prepared_json.push((namespace, key, Some((value, encoded_len))));
                }
                Mutation::DeleteJson { namespace, key } => {
                    if !guard.json.contains_key(&(namespace.clone(), key.clone())) {
                        return Err(Error::config_code(
                            STORAGE_TX_STAGE,
                            "delete_json_target_missing",
                        ));
                    }
                    next_kv_count -= 1;
                    prepared_json.push((namespace, key, None));
                }
                Mutation::DeleteJsonIfPresent { namespace, key } => {
                    if guard.json.contains_key(&(namespace.clone(), key.clone())) {
                        next_kv_count -= 1;
                        prepared_json.push((namespace, key, None));
                    }
                }
                Mutation::PutBlob {
                    namespace,
                    key,
                    bytes,
                } => {
                    if let Some((old, _)) = guard.blobs.get(&(namespace.clone(), key.clone())) {
                        next_blob_bytes -= old.len() as isize;
                    }
                    next_blob_bytes += bytes.len() as isize;
                    let digest = sha256_bytes(&bytes);
                    prepared_blobs.push((namespace, key, Some((bytes, digest))));
                }
                Mutation::DeleteBlob { namespace, key } => {
                    let Some((old, _)) = guard.blobs.get(&(namespace.clone(), key.clone())) else {
                        return Err(Error::config_code(
                            STORAGE_TX_STAGE,
                            "delete_blob_target_missing",
                        ));
                    };
                    next_blob_bytes -= old.len() as isize;
                    prepared_blobs.push((namespace, key, None));
                }
                Mutation::DeleteBlobIfPresent { namespace, key } => {
                    if let Some((old, _)) = guard.blobs.get(&(namespace.clone(), key.clone())) {
                        next_blob_bytes -= old.len() as isize;
                        prepared_blobs.push((namespace, key, None));
                    }
                }
                Mutation::AppendEvent(ev) => {
                    prepared_events.push(ev);
                }
                Mutation::DeleteEventIfPresent { event_id } => {
                    deleted_event_ids.insert(event_id);
                }
            }
        }

        for ev in &prepared_events {
            if guard.event_ids.contains(&ev.event_id) && !deleted_event_ids.contains(&ev.event_id) {
                return Err(Error::config_code(STORAGE_TX_STAGE, "duplicate_event_id"));
            }
        }

        if let Some(idem) = &batch.idempotency {
            let receipt_val = serde_json::to_value(&idem.receipt)
                .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
            let encoded_len = serde_json::to_vec(&receipt_val)
                .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?
                .len();
            next_kv_count += 1;
            prepared_json.push((
                MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                idem.receipt_storage_key.clone(),
                Some((receipt_val, encoded_len)),
            ));
        }

        if next_kv_count > self.capacity.kv_max_entries as isize {
            return Err(budget_error(format!(
                "kv entries {} exceed {}",
                next_kv_count, self.capacity.kv_max_entries
            )));
        }
        if next_blob_bytes > self.capacity.blob_max_bytes as isize {
            return Err(budget_error(format!(
                "total blob bytes {} exceed {}",
                next_blob_bytes, self.capacity.blob_max_bytes
            )));
        }

        // 4. Apply all mutations infallibly.
        let mut applied = prepared_json.len() + prepared_blobs.len() + prepared_events.len();
        if !deleted_event_ids.is_empty() {
            let before = guard.events.len();
            guard
                .events
                .retain(|ev| !deleted_event_ids.contains(&ev.event_id));
            let removed = before.saturating_sub(guard.events.len());
            applied += removed;
            for id in &deleted_event_ids {
                guard.event_ids.remove(id);
            }
        }
        for (ns, key, entry) in prepared_json {
            match entry {
                Some((val, len)) => {
                    if let Some((_, old_len)) = guard.json.insert((ns, key), (val, len)) {
                        guard.total_json_bytes = guard.total_json_bytes.saturating_sub(old_len);
                    }
                    guard.total_json_bytes = guard.total_json_bytes.saturating_add(len);
                }
                None => {
                    if let Some((_, old_len)) = guard.json.remove(&(ns, key)) {
                        guard.total_json_bytes = guard.total_json_bytes.saturating_sub(old_len);
                    }
                }
            }
        }
        for (ns, key, entry) in prepared_blobs {
            match entry {
                Some((bytes, digest)) => {
                    let len = bytes.len();
                    if let Some((old, _)) = guard.blobs.insert((ns, key), (bytes, digest)) {
                        guard.total_blob_bytes = guard.total_blob_bytes.saturating_sub(old.len());
                    }
                    guard.total_blob_bytes = guard.total_blob_bytes.saturating_add(len);
                }
                None => {
                    if let Some((old, _)) = guard.blobs.remove(&(ns, key)) {
                        guard.total_blob_bytes = guard.total_blob_bytes.saturating_sub(old.len());
                    }
                }
            }
        }
        for ev in prepared_events {
            guard.event_ids.insert(ev.event_id.clone());
            guard.events.push(ev);
        }
        if self.capacity.event_log_max_items > 0
            && guard.events.len() > self.capacity.event_log_max_items
        {
            let overflow = guard.events.len() - self.capacity.event_log_max_items;
            let state = &mut *guard;
            for dropped in state.events.drain(..overflow) {
                state.event_ids.remove(&dropped.event_id);
            }
        }
        guard.generation = guard.generation.saturating_add(1);

        Ok(WriteCommitReport {
            transaction_id: batch.transaction_id,
            applied_mutations: applied,
            replayed_receipt: None,
            generation: guard.generation,
            budget: StoreMutationBudgetReport {
                kv_entries_after: guard.json.len(),
                blob_bytes_after: guard.total_blob_bytes,
                event_rows_after: guard.events.len(),
                in_memory: Some(InMemoryMutationCapacity {
                    serialized_bytes_before: bytes_before,
                    serialized_bytes_after: guard.total_json_bytes as u64,
                    blob_bytes_after: guard.total_blob_bytes as u64,
                }),
                sqlite: None,
            },
        })
    }

    fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        if snapshot.schema_id != STORE_SCHEMA_ID || snapshot.schema_version != STORE_SCHEMA_VERSION
        {
            return Err(Error::config_code(
                STORAGE_TX_STAGE,
                "unsupported_store_schema_version",
            ));
        }
        let mut next = InMemoryState::default();
        for (ns, entries) in snapshot.json {
            for (k, v) in entries {
                let len = serde_json::to_vec(&v)
                    .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?
                    .len();
                next.total_json_bytes = next.total_json_bytes.saturating_add(len);
                next.json.insert((ns.clone(), k), (v, len));
            }
        }
        for (ns, entries) in snapshot.blobs {
            for (k, b) in entries {
                next.total_blob_bytes = next.total_blob_bytes.saturating_add(b.len());
                let digest = sha256_bytes(&b);
                next.blobs.insert((ns.clone(), k), (b, digest));
            }
        }
        if next.json.len() > self.capacity.kv_max_entries {
            return Err(budget_error(format!(
                "snapshot kv entries {} exceed {}",
                next.json.len(),
                self.capacity.kv_max_entries
            )));
        }
        if next.total_blob_bytes > self.capacity.blob_max_bytes {
            return Err(budget_error(format!(
                "snapshot blob bytes {} exceed {}",
                next.total_blob_bytes, self.capacity.blob_max_bytes
            )));
        }
        for ev in snapshot.events {
            next.event_ids.insert(ev.event_id.clone());
            next.events.push(ev);
        }
        let mut guard = write_rwlock(
            &self.state,
            STORAGE_TX_STAGE,
            "in_memory_write_lock_poisoned",
        )?;
        next.generation = guard.generation.saturating_add(1);
        *guard = next;
        Ok(())
    }
}
