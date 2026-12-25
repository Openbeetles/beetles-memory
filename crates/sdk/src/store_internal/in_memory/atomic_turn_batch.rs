use super::*;
use std::collections::btree_map::Entry;
use std::sync::Arc;

type Address = (String, String);

/// Only first writes need a before-image. Events are append-only during finalize.
pub(super) struct TurnUndo {
    json: BTreeMap<Address, Option<Value>>,
    blobs: BTreeMap<Address, Option<Vec<u8>>>,
    event_count: usize,
    event_capacity: usize,
    ledger: MemoryLedger,
    pub(super) bytes: u64,
}

impl TurnUndo {
    fn new(state: &InMemoryStoreEngineState) -> Self {
        Self {
            json: BTreeMap::new(),
            blobs: BTreeMap::new(),
            event_count: state.events.len(),
            event_capacity: state.events.capacity(),
            ledger: state.ledger.clone(),
            bytes: std::mem::size_of::<Self>() as u64,
        }
    }

    pub(super) fn admit_changes(
        &self,
        state: &InMemoryStoreEngineState,
        mutations: &[crate::StoreEngineMutation],
        memory: &mut MemoryAdmission,
        admission: &StoreTransactionAdmission,
    ) -> Result<()> {
        use crate::StoreEngineMutation::*;
        let mut added = 0u64;
        for mutation in mutations {
            let bytes = match mutation {
                PutJson { namespace, key, .. } | DeleteJson { namespace, key } => {
                    let address = (namespace.clone(), key.clone());
                    if self.json.contains_key(&address) {
                        continue;
                    }
                    json_row(
                        namespace,
                        key,
                        state.json.get(&address).unwrap_or(&Value::Null),
                    )
                }
                PutBlob { namespace, key, .. } | DeleteBlob { namespace, key } => {
                    let address = (namespace.clone(), key.clone());
                    if self.blobs.contains_key(&address) {
                        continue;
                    }
                    blob_row(
                        namespace,
                        key,
                        state.blobs.get(&address).map_or(0, Vec::capacity),
                    )
                }
                AppendEvent { .. } => continue,
                DeleteJsonIfPresent { .. } | DeleteBlobIfPresent { .. } => {
                    return Err(Error::config(
                        "memory_write_transaction",
                        "unresolved conditional batch mutation",
                    ));
                }
            };
            added = added.saturating_add(bytes);
        }
        // Test-only admissions may have no host memory sample. They still have a
        // bounded operation capacity. Production uses the observed working set.
        if admission.memory_sample.is_none()
            && self.bytes.saturating_add(added)
                > admission.operation_capacity().snapshot_max_bytes as u64
        {
            return Err(Error::config(
                "store_medium_capacity",
                "turn batch rollback state exceeds staging capacity",
            ));
        }
        memory.charge(added)
    }

    pub(super) fn remember_json(&mut self, address: Address, original: Option<Value>) {
        if let Entry::Vacant(entry) = self.json.entry(address) {
            let (ns, key) = entry.key();
            self.bytes = self.bytes.saturating_add(json_row(
                ns,
                key,
                original.as_ref().unwrap_or(&Value::Null),
            ));
            entry.insert(original);
        }
    }

    pub(super) fn remember_blob(&mut self, address: Address, original: Option<Vec<u8>>) {
        if let Entry::Vacant(entry) = self.blobs.entry(address) {
            let (ns, key) = entry.key();
            self.bytes = self.bytes.saturating_add(blob_row(
                ns,
                key,
                original.as_ref().map_or(0, Vec::capacity),
            ));
            entry.insert(original);
        }
    }

    fn rollback(self, state: &mut InMemoryStoreEngineState) {
        restore_keys(&mut state.json, self.json);
        restore_keys(&mut state.blobs, self.blobs);
        for event in state.events.drain(self.event_count..) {
            state.event_ids.remove(&event.event_id);
        }
        state.ledger = self.ledger;
        // The vector can retain newly reserved slots even after its tail is gone.
        if state.events.capacity() != self.event_capacity {
            state.note_commit(self.event_capacity);
        }
    }
}

fn restore_keys<T>(current: &mut BTreeMap<Address, T>, originals: BTreeMap<Address, Option<T>>) {
    for (key, original) in originals {
        match original {
            Some(value) => {
                current.insert(key, value);
            }
            None => {
                current.remove(&key);
            }
        }
    }
}

struct BatchGuard<'a> {
    original: MutexGuard<'a, InMemoryStoreEngineState>,
    private: Arc<InMemoryStoreEngine>,
    committed: bool,
}

impl Drop for BatchGuard<'_> {
    fn drop(&mut self) {
        match self.private.state.lock() {
            Ok(mut state) => {
                if let Some(undo) = state.turn_undo.take() {
                    if !self.committed {
                        undo.rollback(&mut state);
                    }
                }
                *self.original = std::mem::take(&mut *state);
            }
            Err(_) => {
                // Fail-closed: never copy half-mutated poisoned state back into parent engine.
                self.original.poisoned = true;
            }
        }
    }
}

impl InMemoryStoreEngine {
    pub(super) fn run_turn_batch(
        &self,
        run: &mut dyn FnMut(Arc<dyn StoreEngine>) -> Result<()>,
    ) -> Result<()> {
        let mut original = self.lock_state("atomic_turn_batch")?;
        original.require_outside_turn_batch()?;
        let private = Arc::new(Self::new_with_admission_authority(
            self.capacity,
            self.admission_authority.clone(),
        ));
        let mut private_state = private.state.lock().map_err(|_| {
            Error::config_code("atomic_turn_batch", "store_transaction_lock_poisoned")
        })?;
        let undo = Box::new(TurnUndo::new(&original));
        let mut state = std::mem::take(&mut *original);
        state.turn_undo = Some(undo);
        *private_state = state;
        drop(private_state);
        let mut guard = BatchGuard {
            original,
            private,
            committed: false,
        };
        run(guard.private.clone())?;
        guard.committed = true;
        Ok(())
    }
}

impl InMemoryStoreEngineState {
    pub(super) fn require_outside_turn_batch(&self) -> Result<()> {
        if self.turn_undo.is_some() {
            return Err(Error::config(
                "atomic_turn_batch",
                "operation is outside the canonical turn transaction",
            ));
        }
        Ok(())
    }
}
