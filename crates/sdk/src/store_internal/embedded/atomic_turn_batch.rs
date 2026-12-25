use super::*;
use std::sync::Arc;

type Address = (String, String);

pub(super) struct TurnBatch {
    flash: Option<Arc<EmbeddedFlashStore>>,
    before_json: BTreeMap<Address, Option<Box<[u8]>>>,
    before_blobs: BTreeMap<Address, (Option<usize>, Option<Vec<u8>>)>,
    retained_events: usize,
    removed_events: Vec<(usize, MemoryStoreEvent)>,
    staging_bytes: usize,
    postimage_bytes: usize,
    pub(super) rejected: bool,
    pub(super) admission: Option<StoreTransactionAdmission>,
}

impl TurnBatch {
    fn new(state: &EmbeddedStoreState, flash: Option<Arc<EmbeddedFlashStore>>) -> Self {
        Self {
            flash,
            before_json: BTreeMap::new(),
            before_blobs: BTreeMap::new(),
            retained_events: state.events.len(),
            removed_events: Vec::new(),
            staging_bytes: 0,
            postimage_bytes: 0,
            rejected: false,
            admission: None,
        }
    }

    pub(super) fn remember_changes(
        state: &mut EmbeddedStoreState,
        mutations: &[crate::StoreEngineMutation],
        limit: usize,
    ) -> Result<()> {
        let Some(batch) = &mut state.batch else {
            return Ok(());
        };
        for change in mutations {
            use crate::StoreEngineMutation::*;
            match change {
                PutJson { namespace, key, .. } | DeleteJson { namespace, key } => {
                    let address = (namespace.clone(), key.clone());
                    let before = state.json.get(&address);
                    if batch.before_json.contains_key(&address) {
                        batch.postimage_bytes = batch
                            .postimage_bytes
                            .saturating_sub(before.map_or(0, |b| b.len()));
                    } else {
                        batch.charge(
                            namespace.len() + key.len() + before.map_or(0, |b| b.len()),
                            limit,
                        )?;
                        batch.before_json.insert(address, before.cloned());
                    }
                    if let PutJson { value, .. } = change {
                        batch.postimage_bytes = batch.postimage_bytes.saturating_add(
                            crate::store_internal::transaction::serialized_len(value)?,
                        );
                    }
                }
                PutBlob { namespace, key, .. } | DeleteBlob { namespace, key } => {
                    let address = (namespace.clone(), key.clone());
                    let before = state.volatile_blobs.get(&address);
                    if batch.before_blobs.contains_key(&address) {
                        batch.postimage_bytes = batch
                            .postimage_bytes
                            .saturating_sub(before.map_or(0, Vec::len));
                    } else {
                        batch.charge(
                            namespace.len() + key.len() + before.map_or(0, Vec::len),
                            limit,
                        )?;
                        batch.before_blobs.insert(
                            address.clone(),
                            (state.blob_lengths.get(&address).copied(), before.cloned()),
                        );
                    }
                    if let PutBlob { value, .. } = change {
                        batch.postimage_bytes = batch.postimage_bytes.saturating_add(value.len());
                    }
                }
                AppendEvent { event } => {
                    batch.postimage_bytes = batch
                        .postimage_bytes
                        .saturating_add(crate::store_internal::transaction::serialized_len(event)?);
                }
                DeleteJsonIfPresent { .. } | DeleteBlobIfPresent { .. } => {
                    return Err(Error::config_code(
                        "atomic_turn_batch",
                        "unresolved_mutation",
                    ));
                }
            }
            if batch.staging_bytes.saturating_add(batch.postimage_bytes) > limit {
                return Err(Error::config_code(
                    "store_medium_capacity",
                    "turn_batch_staging_exceeds_budget",
                ));
            }
        }
        Ok(())
    }

    fn charge(&mut self, added: usize, limit: usize) -> Result<()> {
        self.staging_bytes = self
            .staging_bytes
            .saturating_add(added)
            .saturating_add(std::mem::size_of::<Address>());
        if self.staging_bytes > limit {
            return Err(Error::config_code(
                "store_medium_capacity",
                "turn_batch_staging_exceeds_budget",
            ));
        }
        Ok(())
    }

    pub(super) fn record_removed_event(&mut self, position: usize, event: MemoryStoreEvent) {
        if position < self.retained_events {
            self.retained_events -= 1;
            self.removed_events.push((position, event));
        }
    }

    fn wal(&self, state: &EmbeddedStoreState, capacity: StoreCapacityBudget) -> EmbeddedRedoWal {
        let mut records = Vec::new();
        for (namespace, key) in self.before_json.keys() {
            let address = (namespace.clone(), key.clone());
            records.push(match state.json.get(&address) {
                Some(raw) => EmbeddedRedoRecord::PutJson {
                    namespace: address.0,
                    key: address.1,
                    raw_json: raw.to_vec(),
                },
                None => EmbeddedRedoRecord::DeleteJson {
                    namespace: address.0,
                    key: address.1,
                },
            });
        }
        for (namespace, key) in self.before_blobs.keys() {
            let address = (namespace.clone(), key.clone());
            records.push(match state.volatile_blobs.get(&address) {
                Some(bytes) => EmbeddedRedoRecord::PutBlob {
                    namespace: address.0,
                    key: address.1,
                    bytes: bytes.clone(),
                },
                None => EmbeddedRedoRecord::DeleteBlob {
                    namespace: address.0,
                    key: address.1,
                },
            });
        }
        if !self.removed_events.is_empty() {
            records.push(EmbeddedRedoRecord::ReplaceEvents {
                events: state.events.clone(),
            });
        } else if state.events.len() > self.retained_events {
            records.push(EmbeddedRedoRecord::AppendEvents {
                prefix_len: self.retained_events,
                max_items: capacity.event_log_max_items,
                events: state.events[self.retained_events..].to_vec(),
            });
        }
        EmbeddedRedoWal {
            transaction_id: "finalize_turn_batch".into(),
            records,
        }
    }

    fn rollback(self, state: &mut EmbeddedStoreState) {
        for (address, before) in self.before_json {
            restore(&mut state.json, address, before);
        }
        for (address, (length, value)) in self.before_blobs {
            restore(&mut state.blob_lengths, address.clone(), length);
            restore(&mut state.volatile_blobs, address, value);
        }
        for event in state.events.drain(self.retained_events..) {
            state.event_ids.remove(&event.event_id);
        }
        for (pos, old) in self.removed_events.into_iter().rev() {
            state.event_ids.insert(old.event_id.clone());
            state.events.insert(pos, old);
        }
    }
}

fn restore<T>(map: &mut BTreeMap<Address, T>, key: Address, original: Option<T>) {
    match original {
        Some(value) => {
            map.insert(key, value);
        }
        None => {
            map.remove(&key);
        }
    }
}

impl EmbeddedStoreState {
    pub(super) fn batch_flash(&self) -> Option<&EmbeddedFlashStore> {
        self.batch.as_ref()?.flash.as_deref()
    }

    pub(super) fn require_outside_turn_batch(&self) -> Result<()> {
        if self.batch.is_some() {
            return Err(Error::config_code(
                "atomic_turn_batch",
                "operation_outside_turn_transaction",
            ));
        }
        Ok(())
    }
}

struct BatchGuard<'a> {
    original: MutexGuard<'a, EmbeddedStoreState>,
    private: Arc<EmbeddedStoreEngine>,
    committed: bool,
}

impl Drop for BatchGuard<'_> {
    fn drop(&mut self) {
        match self.private.state.lock() {
            Ok(mut state) => {
                if let Some(batch) = state.batch.take() {
                    if !self.committed {
                        batch.rollback(&mut state);
                    } else if batch.flash.is_some() {
                        for key in batch.before_blobs.keys() {
                            state.volatile_blobs.remove(key);
                        }
                    }
                }
                *self.original = std::mem::take(&mut *state);
                state.closed_batch = true;
            }
            Err(_) => {
                // Fail-closed: never copy half-mutated poisoned state back into parent engine.
                self.original.poisoned = true;
            }
        }
    }
}

impl EmbeddedStoreEngine {
    pub(super) fn run_turn_batch(
        &self,
        run: &mut dyn FnMut(Arc<dyn StoreEngine>) -> Result<()>,
    ) -> Result<()> {
        let mut original = self.lock_state()?;
        original.require_outside_turn_batch()?;
        let private = Arc::new(Self::new_with_admission_authority(
            self.capacity,
            self.admission_authority.clone(),
        ));
        let mut private_state = private.state.lock().map_err(|_| {
            Error::config_code("atomic_turn_batch", "store_transaction_lock_poisoned")
        })?;
        let batch = TurnBatch::new(&original, self.flash.clone());
        let mut state = std::mem::take(&mut *original);
        state.batch = Some(Box::new(batch));
        *private_state = state;
        drop(private_state);
        let mut guard = BatchGuard {
            original,
            private,
            committed: false,
        };
        run(guard.private.clone())?;
        {
            let state = guard.private.state.lock().map_err(|_| {
                Error::config_code("atomic_turn_batch", "store_transaction_lock_poisoned")
            })?;
            let batch = state.batch.as_ref().ok_or_else(|| {
                Error::config_code("atomic_turn_batch", "missing_turn_batch_state")
            })?;
            if batch.rejected {
                return Err(Error::config_code(
                    "atomic_turn_batch",
                    "inner_transaction_failed",
                ));
            }
            if let Some(admission) = &batch.admission {
                admission.validate_inside_engine_fence(self.capacity, &self.admission_authority)?;
            }
            if let Some(flash) = &self.flash {
                let wal = batch.wal(&state, self.capacity);
                if !wal.records.is_empty() {
                    flash.commit_redo_wal(&wal)?;
                }
            }
        }
        guard.committed = true;
        Ok(())
    }
}

#[cfg(all(test, feature = "nonproduction-replay-harness"))]
mod tests;
