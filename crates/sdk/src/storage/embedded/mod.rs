//! Embedded storage backend (`storage_io`, `vfs`, and host/non-ESP `EmbeddedBackend`).

#[cfg(not(feature = "target-esp"))]
pub(crate) mod flash;
pub(crate) mod storage_io;
pub(crate) mod vfs;
#[cfg(not(feature = "target-esp"))]
pub(crate) mod wal;

#[cfg(not(feature = "target-esp"))]
mod backend_impl {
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
    use crate::storage::embedded::flash::EmbeddedFlashStore;
    use crate::storage::embedded::wal::{
        apply_redo_records, EmbeddedRedoRecord, EmbeddedRedoWal, LiveBlobMap,
    };
    use crate::storage::error::{
        read_rwlock, write_rwlock, StoreMountMode, StoreMutationBudgetReport, StoreOpenReport,
        StoreRepairReport, STORE_MEDIUM_CAPACITY_STAGE,
    };
    use crate::storage::schema::{
        MESSAGE_INDEX_NAMESPACE, STORE_SCHEMA_ID, STORE_SCHEMA_VERSION,
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
    };
    use crate::storage::transcript_index::{
        select_catalog_window, select_message_index_window, CatalogWindowQuery,
        MessageIndexWindowHit, MessageIndexWindowQuery,
    };
    use crate::storage::types::{
        MemoryStoreEvent, Mutation, Precondition, StoreSnapshot, WriteBatch, WriteCommitReport,
    };

    fn decode_embedded_json(raw: &[u8]) -> Result<Value> {
        serde_json::from_slice(raw).map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))
    }

    #[derive(Default)]
    struct EmbeddedState {
        generation: u64,
        snapshot_epoch: u64,
        wal_frames: usize,
        wal_bytes: usize,
        json: BTreeMap<(String, String), Box<[u8]>>,
        live_blobs: LiveBlobMap,
        ram_blobs: BTreeMap<(String, String), (Vec<u8>, [u8; 32])>,
        events: Vec<MemoryStoreEvent>,
        event_ids: BTreeSet<String>,
        total_blob_bytes: usize,
    }

    impl EmbeddedState {
        fn get_json_value(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
            let Some(raw) = self.json.get(&(namespace.to_string(), key.to_string())) else {
                return Ok(None);
            };
            serde_json::from_slice(raw)
                .map(Some)
                .map_err(|e| Error::config(STORAGE_TX_STAGE, format!("corrupt embedded json: {e}")))
        }

        fn count_json_prefix(&self, namespace: &str, prefix: &str) -> usize {
            let start = (namespace.to_string(), prefix.to_string());
            self.json
                .range(start..)
                .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
                .count()
        }

        fn receipt_count(&self) -> usize {
            self.count_json_prefix(MEMORY_MUTATION_RECEIPT_NAMESPACE, "")
        }
    }

    pub(crate) struct EmbeddedBackend {
        capacity: StoreCapacityBudget,
        open_report: StoreOpenReport,
        flash: Option<EmbeddedFlashStore>,
        state: RwLock<EmbeddedState>,
    }

    impl EmbeddedBackend {
        pub(crate) fn open(
            config: &StoreBackendConfig,
            capacity: StoreCapacityBudget,
            mount_mode: StoreMountMode,
        ) -> Result<Self> {
            let (flash, state, repair) = if let Some(root) = config.data_path() {
                let io = config.resolve_embedded_storage_io(root);
                let (store, loaded) = EmbeddedFlashStore::open(io, config.fsync(), capacity)?;
                let event_ids = loaded
                    .events
                    .iter()
                    .map(|e| e.event_id.clone())
                    .collect::<BTreeSet<_>>();
                let total_blob_bytes = loaded.live_blobs.values().map(|(_, len)| *len).sum();
                let repair = if loaded.recovered_truncated_tail {
                    StoreRepairReport {
                        checked: true,
                        repaired: true,
                        findings: vec!["recovered_truncated_embedded_wal_tail".to_string()],
                    }
                } else {
                    StoreRepairReport::clean()
                };
                let state = EmbeddedState {
                    generation: 0,
                    snapshot_epoch: loaded.snapshot_epoch,
                    wal_frames: loaded.wal_frames,
                    wal_bytes: loaded.wal_bytes,
                    json: loaded.json,
                    live_blobs: loaded.live_blobs,
                    ram_blobs: BTreeMap::new(),
                    events: loaded.events,
                    event_ids,
                    total_blob_bytes,
                };
                (Some(store), state, repair)
            } else {
                (None, EmbeddedState::default(), StoreRepairReport::clean())
            };

            let open_report = StoreOpenReport {
                backend: config.backend().as_str().to_string(),
                schema_id: STORE_SCHEMA_ID.to_string(),
                schema_version: STORE_SCHEMA_VERSION,
                mount_mode,
                open_event_id: None,
                repair,
                sqlite: None,
            };
            Ok(Self {
                capacity,
                open_report,
                flash,
                state: RwLock::new(state),
            })
        }

        fn read_blob_locked(
            &self,
            guard: &EmbeddedState,
            namespace: &str,
            key: &str,
        ) -> Result<Option<Vec<u8>>> {
            let addr = (namespace.to_string(), key.to_string());
            if let Some(flash) = &self.flash {
                let Some((rel, _)) = guard.live_blobs.get(&addr) else {
                    return Ok(None);
                };
                flash.read_blob(namespace, key, rel)
            } else {
                Ok(guard.ram_blobs.get(&addr).map(|(b, _)| b.clone()))
            }
        }
    }

    struct EmbeddedSnapshot<'a> {
        backend: &'a EmbeddedBackend,
        guard: std::sync::RwLockReadGuard<'a, EmbeddedState>,
    }

    impl StorageSnapshot for EmbeddedSnapshot<'_> {
        fn get_json(&self, namespace: &str, key: &str) -> Result<Option<Value>> {
            self.guard.get_json_value(namespace, key)
        }

        fn list_json_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<(String, Value)>> {
            self.guard
                .json
                .range((namespace.to_string(), prefix.to_string())..)
                .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
                .map(|((_, k), raw)| Ok((k.clone(), decode_embedded_json(raw)?)))
                .collect()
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
            self.guard
                .json
                .range((namespace.to_string(), start_inclusive.to_string())..)
                .take_while(|((ns, k), _)| ns == namespace && k.as_str() <= end_inclusive)
                .map(|((_, k), raw)| Ok((k.clone(), decode_embedded_json(raw)?)))
                .collect()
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
                .map(|((_, k), raw)| Ok((k.clone(), decode_embedded_json(raw)?)));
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
                .map(|((_, k), raw)| Ok((k.clone(), decode_embedded_json(raw)?)));
            select_message_index_window(query, rows)
        }

        fn get_blob(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
            self.backend.read_blob_locked(&self.guard, namespace, key)
        }

        fn list_blob_keys_prefix(&self, namespace: &str, prefix: &str) -> Result<Vec<String>> {
            let start = (namespace.to_string(), prefix.to_string());
            if self.backend.flash.is_some() {
                Ok(self
                    .guard
                    .live_blobs
                    .range(start..)
                    .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
                    .map(|((_, k), _)| k.clone())
                    .collect())
            } else {
                Ok(self
                    .guard
                    .ram_blobs
                    .range(start..)
                    .take_while(|((ns, k), _)| ns == namespace && k.starts_with(prefix))
                    .map(|((_, k), _)| k.clone())
                    .collect())
            }
        }

        fn read_events(&self) -> Result<Vec<MemoryStoreEvent>> {
            Ok(self.guard.events.clone())
        }

        fn export_snapshot(&self) -> Result<StoreSnapshot> {
            let mut json: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
            for ((ns, k), raw) in &self.guard.json {
                let val: Value = serde_json::from_slice(raw)
                    .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                json.entry(ns.clone()).or_default().insert(k.clone(), val);
            }
            let mut blobs: BTreeMap<String, BTreeMap<String, Vec<u8>>> = BTreeMap::new();
            if let Some(flash) = &self.backend.flash {
                for ((ns, k), (rel, _)) in &self.guard.live_blobs {
                    if let Some(bytes) = flash.read_blob(ns, k, rel)? {
                        blobs
                            .entry(ns.clone())
                            .or_default()
                            .insert(k.clone(), bytes);
                    }
                }
            } else {
                for ((ns, k), (bytes, _)) in &self.guard.ram_blobs {
                    blobs
                        .entry(ns.clone())
                        .or_default()
                        .insert(k.clone(), bytes.clone());
                }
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

    impl StorageBackend for EmbeddedBackend {
        fn open_report(&self) -> &StoreOpenReport {
            &self.open_report
        }

        fn capacity(&self) -> StoreCapacityBudget {
            self.capacity
        }

        fn with_snapshot(
            &self,
            f: &mut dyn FnMut(&dyn StorageSnapshot) -> Result<()>,
        ) -> Result<()> {
            let guard = read_rwlock(&self.state, STORAGE_TX_STAGE, "embedded_read_lock_poisoned")?;
            let snap = EmbeddedSnapshot {
                backend: self,
                guard,
            };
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
                "embedded_write_lock_poisoned",
            )?;

            // 1. Idempotency check.
            if let Some(idem) = &batch.idempotency {
                let existing = guard
                    .get_json_value(MEMORY_MUTATION_RECEIPT_NAMESPACE, &idem.receipt_storage_key)?;
                if let Some(replayed) = evaluate_existing_idempotency(existing.as_ref(), idem)? {
                    return Ok(WriteCommitReport {
                        transaction_id: batch.transaction_id,
                        applied_mutations: 0,
                        replayed_receipt: Some(replayed),
                        generation: guard.generation,
                        budget: StoreMutationBudgetReport {
                            kv_entries_after: guard.json.len(),
                            blob_bytes_after: guard.total_blob_bytes,
                            event_rows_after: guard.events.len(),
                            in_memory: None,
                            sqlite: None,
                        },
                    });
                }
                enforce_receipt_quota(guard.receipt_count(), idem)?;
            }

            // 1b. Optional generation guard.
            if let Some(expected_gen) = batch.expected_generation {
                if guard.generation != expected_gen {
                    return Err(Error::conflict_code(
                        STORAGE_TX_STAGE,
                        "concurrent_generation_conflict",
                    ));
                }
            }

            // 2. OCC preconditions.
            let blob_len = |addr: &(String, String)| -> Option<usize> {
                if self.flash.is_some() {
                    guard.live_blobs.get(addr).map(|(_, l)| *l)
                } else {
                    guard.ram_blobs.get(addr).map(|(b, _)| b.len())
                }
            };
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
                        let actual = guard.get_json_value(namespace, key)?;
                        if actual.as_ref() != Some(expected) {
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
                        if blob_len(&(namespace.clone(), key.clone())).is_some() {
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
                        let actual = self
                            .read_blob_locked(&guard, namespace, key)?
                            .map(|b| sha256_bytes(&b));
                        if actual.as_ref() != Some(expected_sha256) {
                            return Err(Error::conflict_code(
                                STORAGE_TX_STAGE,
                                "precondition_blob_digest_mismatch",
                            ));
                        }
                    }
                }
            }

            // 3. Stage redo records & budget check BEFORE writing any flash blob or WAL.
            let mut next_kv = guard.json.len() as isize;
            let mut next_blob_bytes = guard.total_blob_bytes as isize;
            let mut records: Vec<EmbeddedRedoRecord> = Vec::new();
            let mut staged_flash_blobs: Vec<(String, String, Vec<u8>)> = Vec::new();
            let mut ram_blob_ops: Vec<(String, String, Option<(Vec<u8>, [u8; 32])>)> = Vec::new();
            let mut new_events: Vec<MemoryStoreEvent> = Vec::new();
            let mut deleted_event_ids: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();

            for mutation in batch.mutations {
                match mutation {
                    Mutation::PutJson {
                        namespace,
                        key,
                        value,
                    } => {
                        let raw_json = serde_json::to_vec(&value)
                            .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                        if !guard.json.contains_key(&(namespace.clone(), key.clone())) {
                            next_kv += 1;
                        }
                        records.push(EmbeddedRedoRecord::PutJson {
                            namespace,
                            key,
                            raw_json,
                        });
                    }
                    Mutation::DeleteJson { namespace, key } => {
                        if !guard.json.contains_key(&(namespace.clone(), key.clone())) {
                            return Err(Error::config_code(
                                STORAGE_TX_STAGE,
                                "delete_json_target_missing",
                            ));
                        }
                        next_kv -= 1;
                        records.push(EmbeddedRedoRecord::DeleteJson { namespace, key });
                    }
                    Mutation::DeleteJsonIfPresent { namespace, key } => {
                        if guard.json.contains_key(&(namespace.clone(), key.clone())) {
                            next_kv -= 1;
                            records.push(EmbeddedRedoRecord::DeleteJson { namespace, key });
                        }
                    }
                    Mutation::PutBlob {
                        namespace,
                        key,
                        bytes,
                    } => {
                        let addr = (namespace.clone(), key.clone());
                        let old_len = blob_len(&addr).unwrap_or(0);
                        next_blob_bytes = next_blob_bytes - old_len as isize + bytes.len() as isize;
                        if self.flash.is_some() {
                            staged_flash_blobs.push((namespace, key, bytes));
                        } else {
                            let digest = sha256_bytes(&bytes);
                            ram_blob_ops.push((namespace, key, Some((bytes, digest))));
                        }
                    }
                    Mutation::DeleteBlob { namespace, key } => {
                        let addr = (namespace.clone(), key.clone());
                        let Some(old_len) = blob_len(&addr) else {
                            return Err(Error::config_code(
                                STORAGE_TX_STAGE,
                                "delete_blob_target_missing",
                            ));
                        };
                        next_blob_bytes -= old_len as isize;
                        if self.flash.is_some() {
                            records.push(EmbeddedRedoRecord::DeleteBlob { namespace, key });
                        } else {
                            ram_blob_ops.push((namespace, key, None));
                        }
                    }
                    Mutation::DeleteBlobIfPresent { namespace, key } => {
                        let addr = (namespace.clone(), key.clone());
                        if let Some(old_len) = blob_len(&addr) {
                            next_blob_bytes -= old_len as isize;
                            if self.flash.is_some() {
                                records.push(EmbeddedRedoRecord::DeleteBlob { namespace, key });
                            } else {
                                ram_blob_ops.push((namespace, key, None));
                            }
                        }
                    }
                    Mutation::AppendEvent(ev) => new_events.push(ev),
                    Mutation::DeleteEventIfPresent { event_id } => {
                        deleted_event_ids.insert(event_id);
                    }
                }
            }
            for ev in &new_events {
                if guard.event_ids.contains(&ev.event_id)
                    && !deleted_event_ids.contains(&ev.event_id)
                {
                    return Err(Error::config_code(STORAGE_TX_STAGE, "duplicate_event_id"));
                }
            }

            if let Some(idem) = &batch.idempotency {
                let raw_json = serde_json::to_vec(&idem.receipt)
                    .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                next_kv += 1;
                records.push(EmbeddedRedoRecord::PutJson {
                    namespace: MEMORY_MUTATION_RECEIPT_NAMESPACE.to_string(),
                    key: idem.receipt_storage_key.clone(),
                    raw_json,
                });
            }
            if next_kv > self.capacity.kv_max_entries as isize {
                return Err(budget_error(format!(
                    "kv entries {next_kv} exceed {}",
                    self.capacity.kv_max_entries
                )));
            }
            if next_blob_bytes > self.capacity.blob_max_bytes as isize {
                return Err(budget_error(format!(
                    "total blob bytes {next_blob_bytes} exceed {}",
                    self.capacity.blob_max_bytes
                )));
            }

            // All validation and budgets passed: now write flash blobs safely.
            if let Some(flash) = &self.flash {
                for (namespace, key, bytes) in staged_flash_blobs {
                    let byte_len = bytes.len();
                    let (rel_path, _) = flash.write_blob(&namespace, &key, &bytes)?;
                    records.push(EmbeddedRedoRecord::PutBlob {
                        namespace,
                        key,
                        rel_path,
                        byte_len,
                    });
                }
            }

            let mut applied = records.len() + ram_blob_ops.len() + new_events.len();
            if !deleted_event_ids.is_empty() {
                let mut next_events: Vec<MemoryStoreEvent> = guard
                    .events
                    .iter()
                    .filter(|ev| !deleted_event_ids.contains(&ev.event_id))
                    .cloned()
                    .collect();
                applied += guard.events.len().saturating_sub(next_events.len());
                next_events.extend(new_events);
                if self.capacity.event_log_max_items > 0
                    && next_events.len() > self.capacity.event_log_max_items
                {
                    let drop_n = next_events.len() - self.capacity.event_log_max_items;
                    next_events.drain(..drop_n);
                }
                records.push(EmbeddedRedoRecord::ReplaceEvents {
                    events: next_events,
                });
            } else if !new_events.is_empty() {
                records.push(EmbeddedRedoRecord::AppendEvents {
                    prefix_len: guard.events.len(),
                    max_items: self.capacity.event_log_max_items,
                    events: new_events,
                });
            }

            // 4. Persist WAL frame durably BEFORE mutating in-RAM state.
            if let Some(flash) = &self.flash {
                let wal = EmbeddedRedoWal {
                    transaction_id: batch.transaction_id.clone(),
                    records: records.clone(),
                };
                let frame_bytes = flash.append_wal(guard.snapshot_epoch, &wal)?;
                guard.wal_frames += 1;
                guard.wal_bytes += frame_bytes;
            }

            // 5. Apply to RAM state.
            let EmbeddedState {
                ref mut json,
                ref mut live_blobs,
                ref mut events,
                ..
            } = *guard;
            apply_redo_records(json, live_blobs, events, &records);
            for (ns, key, entry) in ram_blob_ops {
                match entry {
                    Some(v) => {
                        guard.ram_blobs.insert((ns, key), v);
                    }
                    None => {
                        guard.ram_blobs.remove(&(ns, key));
                    }
                }
            }
            guard.event_ids = guard.events.iter().map(|e| e.event_id.clone()).collect();
            guard.total_blob_bytes = next_blob_bytes.max(0) as usize;
            guard.generation = guard.generation.saturating_add(1);

            // 6. Optional auto-checkpoint when WAL exceeds threshold.
            // Because step 4 already persisted WAL and step 5 already applied RAM state,
            // never fail `commit()` if optional checkpointing hits a transient error,
            // and ALWAYS advance `snapshot_epoch` immediately once `snap.b` is replaced.
            if let Some(flash) = &self.flash {
                if EmbeddedFlashStore::should_checkpoint(guard.wal_frames, guard.wal_bytes) {
                    let next_epoch = guard.snapshot_epoch.saturating_add(1);
                    if flash
                        .write_snapshot_atomic(
                            next_epoch,
                            &guard.json,
                            &guard.live_blobs,
                            &guard.events,
                        )
                        .is_ok()
                    {
                        guard.snapshot_epoch = next_epoch;
                        guard.wal_frames = 0;
                        guard.wal_bytes = 0;
                        let _ = flash.cleanup_after_snapshot(&guard.live_blobs);
                    }
                }
            }

            Ok(WriteCommitReport {
                transaction_id: batch.transaction_id,
                applied_mutations: applied,
                replayed_receipt: None,
                generation: guard.generation,
                budget: StoreMutationBudgetReport {
                    kv_entries_after: guard.json.len(),
                    blob_bytes_after: guard.total_blob_bytes,
                    event_rows_after: guard.events.len(),
                    in_memory: None,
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
            if snapshot.schema_id != STORE_SCHEMA_ID
                || snapshot.schema_version != STORE_SCHEMA_VERSION
            {
                return Err(Error::config_code(
                    STORAGE_TX_STAGE,
                    "unsupported_store_schema_version",
                ));
            }
            let mut guard = write_rwlock(
                &self.state,
                STORAGE_TX_STAGE,
                "embedded_write_lock_poisoned",
            )?;
            let mut next_json = BTreeMap::new();
            for (ns, entries) in snapshot.json {
                for (k, v) in entries {
                    let raw = serde_json::to_vec(&v)
                        .map_err(|e| Error::config(STORAGE_TX_STAGE, e.to_string()))?;
                    next_json.insert((ns.clone(), k), raw.into_boxed_slice());
                }
            }
            if next_json.len() > self.capacity.kv_max_entries {
                return Err(budget_error(format!(
                    "snapshot kv entries {} exceed {}",
                    next_json.len(),
                    self.capacity.kv_max_entries
                )));
            }
            let total_blob_bytes: usize = snapshot
                .blobs
                .values()
                .flat_map(|m| m.values())
                .map(Vec::len)
                .sum();
            if total_blob_bytes > self.capacity.blob_max_bytes {
                return Err(budget_error(format!(
                    "snapshot blob bytes {} exceed {}",
                    total_blob_bytes, self.capacity.blob_max_bytes
                )));
            }
            let mut next_live_blobs = BTreeMap::new();
            let mut next_ram_blobs = BTreeMap::new();
            for (ns, entries) in snapshot.blobs {
                for (k, bytes) in entries {
                    if let Some(flash) = &self.flash {
                        let (rel, _) = flash.write_blob(&ns, &k, &bytes)?;
                        next_live_blobs.insert((ns.clone(), k), (rel, bytes.len()));
                    } else {
                        let digest = sha256_bytes(&bytes);
                        next_ram_blobs.insert((ns.clone(), k), (bytes, digest));
                    }
                }
            }
            if let Some(flash) = &self.flash {
                let next_epoch = guard.snapshot_epoch.saturating_add(1);
                flash.write_snapshot_atomic(
                    next_epoch,
                    &next_json,
                    &next_live_blobs,
                    &snapshot.events,
                )?;
                guard.snapshot_epoch = next_epoch;
                guard.wal_frames = 0;
                guard.wal_bytes = 0;
                let _ = flash.cleanup_after_snapshot(&next_live_blobs);
            }
            guard.json = next_json;
            guard.live_blobs = next_live_blobs;
            guard.ram_blobs = next_ram_blobs;
            guard.event_ids = snapshot.events.iter().map(|e| e.event_id.clone()).collect();
            guard.events = snapshot.events;
            guard.total_blob_bytes = total_blob_bytes;
            guard.generation = guard.generation.saturating_add(1);
            Ok(())
        }
    }
}

#[cfg(not(feature = "target-esp"))]
pub(crate) use backend_impl::EmbeddedBackend;
