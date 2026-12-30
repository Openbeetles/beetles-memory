//! Clean `RwLock`-backed in-memory storage backend with exact serialized-byte budgeting.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bm_core::budget::RuntimeBudgetAuthority;
use bm_core::memory::MEMORY_MUTATION_RECEIPT_NAMESPACE;
use bm_core::resource::RuntimeResourceUnavailableReason;
use bm_core::{Error, Result};
use serde_json::Value;

use crate::storage::backend::{
    enforce_commit_budgets, enforce_receipt_quota, evaluate_existing_idempotency, sha256_bytes,
    validate_snapshot_import_envelope, validate_write_batch, StorageBackend, StorageSnapshot,
    STORAGE_TX_STAGE,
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
    MemoryStoreEvent, Mutation, StoreSnapshot, WriteBatch, WriteCommitReport,
};

#[derive(Default)]
struct InMemoryState {
    generation: u64,
    json: BTreeMap<(String, String), (Value, usize)>,
    blobs: BTreeMap<(String, String), (Vec<u8>, [u8; 32])>,
    events: Vec<MemoryStoreEvent>,
    event_bytes: BTreeMap<String, usize>,
    total_json_bytes: usize,
    total_blob_bytes: usize,
    total_event_bytes: usize,
    sample_started_at: Option<Instant>,
    sampled_resident_baseline: usize,
}

impl InMemoryState {
    fn resident_bytes(&self) -> usize {
        self.total_json_bytes
            .saturating_add(self.total_blob_bytes)
            .saturating_add(self.total_event_bytes)
    }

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

    fn budget_report(&self, bytes_before: u64) -> StoreMutationBudgetReport {
        StoreMutationBudgetReport {
            kv_entries_after: self.json.len(),
            blob_bytes_after: self.total_blob_bytes,
            event_rows_after: self.events.len(),
            in_memory: Some(InMemoryMutationCapacity {
                serialized_bytes_before: bytes_before,
                serialized_bytes_after: self.total_json_bytes as u64,
                blob_bytes_after: self.total_blob_bytes as u64,
            }),
            sqlite: None,
        }
    }
}

fn encoded_event_len(ev: &MemoryStoreEvent) -> Result<usize> {
    serde_json::to_vec(ev)
        .map(|v| v.len())
        .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) struct InMemoryBackend {
    capacity: StoreCapacityBudget,
    budget_authority: Arc<RuntimeBudgetAuthority>,
    cap_event_history: bool,
    open_report: StoreOpenReport,
    state: RwLock<InMemoryState>,
}

impl InMemoryBackend {
    fn check_writable(&self) -> Result<()> {
        if self.open_report.mount_mode == StoreMountMode::ReadOnlyCapacity {
            return Err(Error::config_code(
                STORE_MEDIUM_CAPACITY_STAGE,
                "store_mounted_read_only_capacity",
            ));
        }
        Ok(())
    }

    fn check_memory_budgets(
        &self,
        guard: &InMemoryState,
        next_json_bytes: usize,
        next_blob_bytes: usize,
        next_event_bytes: usize,
        has_writes: bool,
    ) -> Result<Option<(Instant, usize)>> {
        if next_json_bytes > self.capacity.snapshot_max_bytes {
            return Err(budget_error(format!(
                "snapshot json bytes {next_json_bytes} exceed {}",
                self.capacity.snapshot_max_bytes
            )));
        }
        let report = self.budget_authority.current_report_shared(now_unix_secs());
        let current_resident = guard.resident_bytes();
        let next_resident = next_json_bytes
            .saturating_add(next_blob_bytes)
            .saturating_add(next_event_bytes);
        match report.volatile_memory_headroom {
            Some(headroom) => {
                let started = self
                    .budget_authority
                    .volatile_sample_started_at(&report.report_id);
                let (baseline, new_sample) = match started {
                    Some(ts) if Some(ts) != guard.sample_started_at => {
                        (current_resident, Some((ts, current_resident)))
                    }
                    _ => (guard.sampled_resident_baseline, None),
                };
                let window_growth = (next_resident as u64).saturating_sub(baseline as u64);
                let batch_growth = (next_resident as u64).saturating_sub(current_resident as u64);
                if (has_writes && headroom.additional_bytes == 0)
                    || window_growth.max(batch_growth) > headroom.additional_bytes
                {
                    return Err(Error::config_code(
                        STORE_MEDIUM_CAPACITY_STAGE,
                        "volatile_memory_headroom_exhausted",
                    ));
                }
                Ok(new_sample)
            }
            None => {
                if !report.resource_snapshot.stale
                    && report.resource_snapshot.unavailable_reason
                        == Some(RuntimeResourceUnavailableReason::ProbeNotConfigured)
                {
                    Ok(None)
                } else {
                    Err(Error::config_code(
                        STORE_MEDIUM_CAPACITY_STAGE,
                        "volatile_memory_headroom_unavailable",
                    ))
                }
            }
        }
    }

    pub(crate) fn open(
        config: &StoreBackendConfig,
        capacity: StoreCapacityBudget,
        mount_mode: StoreMountMode,
        cap_event_history: bool,
        budget_authority: Arc<RuntimeBudgetAuthority>,
    ) -> Result<Self> {
        let open_report = StoreOpenReport {
            backend: config.backend().as_str().to_string(),
            schema_id: STORE_SCHEMA_ID.to_string(),
            schema_version: STORE_SCHEMA_VERSION,
            mount_mode,
            repair: StoreRepairReport::clean(),
            sqlite: None,
        };
        Ok(Self {
            capacity,
            budget_authority,
            cap_event_history,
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
        self.check_writable()?;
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
                    budget: guard.budget_report(bytes_before),
                });
            }
            enforce_receipt_quota(guard.receipt_count(), idem)?;
        }

        // 1b. Verify optional generation guard (prevents TOCTOU races).
        let observational = crate::storage::backend::is_observational_replay_batch(&batch);
        if let Some(expected_gen) = batch.expected_generation {
            if guard.generation != expected_gen {
                return Err(Error::conflict_code(
                    STORAGE_TX_STAGE,
                    "concurrent_generation_conflict",
                ));
            }
        }

        // 2. Verify OCC preconditions.
        crate::storage::backend::verify_preconditions(
            &batch.preconditions,
            |ns, k| guard.json.contains_key(&(ns.to_string(), k.to_string())),
            |ns, k| {
                Ok(guard
                    .json
                    .get(&(ns.to_string(), k.to_string()))
                    .map(|(v, _)| v.clone()))
            },
            |ns, p| guard.count_json_prefix(ns, p),
            |ns, k| guard.blobs.contains_key(&(ns.to_string(), k.to_string())),
            |ns, k| {
                Ok(guard
                    .blobs
                    .get(&(ns.to_string(), k.to_string()))
                    .map(|(_, d)| *d))
            },
        )?;

        // 3. Dry-run budget & event uniqueness checks before mutating state (zero partial commits).
        let mut next_kv_count = guard.json.len() as isize;
        let mut next_json_bytes = guard.total_json_bytes as isize;
        let mut next_blob_bytes = guard.total_blob_bytes as isize;
        let mut next_event_bytes = guard.total_event_bytes as isize;
        let mut prepared_json: Vec<(String, String, Option<(Value, usize)>)> = Vec::new();
        let mut prepared_blobs: Vec<(String, String, Option<(Vec<u8>, [u8; 32])>)> = Vec::new();
        let mut prepared_events: Vec<(MemoryStoreEvent, usize)> = Vec::new();
        let mut deleted_event_ids: BTreeSet<String> = BTreeSet::new();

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
                    if let Some((_, old_len)) = guard.json.get(&(namespace.clone(), key.clone())) {
                        next_json_bytes -= *old_len as isize;
                    } else {
                        next_kv_count += 1;
                    }
                    next_json_bytes += encoded_len as isize;
                    prepared_json.push((namespace, key, Some((value, encoded_len))));
                }
                Mutation::DeleteJson { namespace, key } => {
                    let Some((_, old_len)) = guard.json.get(&(namespace.clone(), key.clone()))
                    else {
                        return Err(Error::config_code(
                            STORAGE_TX_STAGE,
                            "delete_json_target_missing",
                        ));
                    };
                    next_kv_count -= 1;
                    next_json_bytes -= *old_len as isize;
                    prepared_json.push((namespace, key, None));
                }
                Mutation::DeleteJsonIfPresent { namespace, key } => {
                    if let Some((_, old_len)) = guard.json.get(&(namespace.clone(), key.clone())) {
                        next_kv_count -= 1;
                        next_json_bytes -= *old_len as isize;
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
                Mutation::DeleteBlob { namespace, key }
                | Mutation::DeleteBlobIfPresent { namespace, key }
                    if guard.blobs.contains_key(&(namespace.clone(), key.clone())) =>
                {
                    if let Some((old, _)) = guard.blobs.get(&(namespace.clone(), key.clone())) {
                        next_blob_bytes -= old.len() as isize;
                    }
                    prepared_blobs.push((namespace, key, None));
                }
                Mutation::DeleteBlob { .. } => {
                    return Err(Error::config_code(
                        STORAGE_TX_STAGE,
                        "delete_blob_target_missing",
                    ));
                }
                Mutation::DeleteBlobIfPresent { .. } => {}
                Mutation::AppendEvent(ev) => {
                    let ev_len = encoded_event_len(&ev)?;
                    next_event_bytes += ev_len as isize;
                    prepared_events.push((ev, ev_len));
                }
                Mutation::DeleteEventIfPresent { event_id } => {
                    if let Some(old_len) = guard.event_bytes.get(&event_id) {
                        next_event_bytes -= *old_len as isize;
                    }
                    deleted_event_ids.insert(event_id);
                }
            }
        }

        for (ev, _) in &prepared_events {
            if guard.event_bytes.contains_key(&ev.event_id)
                && !deleted_event_ids.contains(&ev.event_id)
            {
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
            next_json_bytes += encoded_len as isize;
            prepared_json.push((
                MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                idem.receipt_storage_key.clone(),
                Some((receipt_val, encoded_len)),
            ));
        }

        enforce_commit_budgets(
            next_kv_count,
            next_blob_bytes,
            &guard.events,
            &deleted_event_ids,
            prepared_events.len(),
            self.capacity,
            self.cap_event_history,
        )?;
        let has_writes = !prepared_json.is_empty()
            || !prepared_blobs.is_empty()
            || !prepared_events.is_empty()
            || !deleted_event_ids.is_empty();
        let new_sample = self.check_memory_budgets(
            &guard,
            next_json_bytes.max(0) as usize,
            next_blob_bytes.max(0) as usize,
            next_event_bytes.max(0) as usize,
            has_writes,
        )?;

        // 4. Apply all mutations infallibly.
        if let Some((ts, baseline)) = new_sample {
            guard.sample_started_at = Some(ts);
            guard.sampled_resident_baseline = baseline;
        }
        let mut applied = prepared_json.len() + prepared_blobs.len() + prepared_events.len();
        if !deleted_event_ids.is_empty() {
            let before = guard.events.len();
            guard
                .events
                .retain(|ev| !deleted_event_ids.contains(&ev.event_id));
            let removed = before.saturating_sub(guard.events.len());
            applied += removed;
            for id in &deleted_event_ids {
                if let Some(old_len) = guard.event_bytes.remove(id) {
                    guard.total_event_bytes = guard.total_event_bytes.saturating_sub(old_len);
                }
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
        for (ev, ev_len) in prepared_events {
            guard.event_bytes.insert(ev.event_id.clone(), ev_len);
            guard.total_event_bytes = guard.total_event_bytes.saturating_add(ev_len);
            guard.events.push(ev);
        }
        if !observational {
            guard.generation = guard.generation.saturating_add(1);
        }

        Ok(WriteCommitReport {
            transaction_id: batch.transaction_id,
            applied_mutations: applied,
            replayed_receipt: None,
            generation: guard.generation,
            budget: guard.budget_report(bytes_before),
        })
    }

    fn replace_snapshot(&self, snapshot: StoreSnapshot) -> Result<()> {
        self.check_writable()?;
        validate_snapshot_import_envelope(&snapshot, self.capacity)?;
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
        for ev in snapshot.events {
            let ev_len = encoded_event_len(&ev)?;
            next.total_event_bytes = next.total_event_bytes.saturating_add(ev_len);
            next.event_bytes.insert(ev.event_id.clone(), ev_len);
            next.events.push(ev);
        }
        let mut guard = write_rwlock(
            &self.state,
            STORAGE_TX_STAGE,
            "in_memory_write_lock_poisoned",
        )?;
        let new_sample = self.check_memory_budgets(
            &guard,
            next.total_json_bytes,
            next.total_blob_bytes,
            next.total_event_bytes,
            true,
        )?;
        if let Some((ts, baseline)) = new_sample {
            next.sample_started_at = Some(ts);
            next.sampled_resident_baseline = baseline;
        } else {
            next.sample_started_at = guard.sample_started_at;
            next.sampled_resident_baseline = guard.sampled_resident_baseline;
        }
        next.generation = guard.generation.saturating_add(1);
        *guard = next;
        Ok(())
    }
}
