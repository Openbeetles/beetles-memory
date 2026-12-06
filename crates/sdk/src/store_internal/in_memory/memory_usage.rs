use super::*;
use crate::store_internal::event::StorePhysicalOwningScope;
use crate::store_internal::mutation::InMemoryMutationCapacity;
use bm_core::budget::StoreWorkingSetBudget;
use std::mem::size_of;
use std::time::Instant;

#[derive(Clone, Copy)]
pub(in crate::store_internal) struct MemoryWriteSample {
    pub(in crate::store_internal) started_at: Option<Instant>,
    pub(in crate::store_internal) additional_bytes: Option<u64>,
    pub(in crate::store_internal) working_set: StoreWorkingSetBudget,
    #[cfg(feature = "nonproduction-replay-harness")]
    pub(in crate::store_internal) explicit_count_limits: bool,
}

pub(super) fn count_whole_store(sample: Option<MemoryWriteSample>) -> bool {
    #[cfg(feature = "nonproduction-replay-harness")]
    if sample.is_some_and(|sample| sample.explicit_count_limits) {
        return true;
    }
    sample.is_none()
}

// Rust's B-tree uses eleven K/V slots and at most twelve child pointers.
// Charge one complete internal node per entry (even for a sparsely filled root)
// plus alignment/allocator margin. A map or set with no entries may retain one
// empty leaf. Counters bound Store-owned allocation requests, not process RSS.
fn tree_node<K, V>() -> u64 {
    let bytes = 11 * (size_of::<K>() + size_of::<V>()) + 16 * size_of::<usize>();
    allocation(bytes)
}

// alloc::collections::btree guarantees at least five entries per non-root
// node. An internal root and its two children require at least eleven entries.
// A JSON object owns one BTreeMap, not one tree for each of its fields.
fn tree_storage<K, V>(entries: usize) -> u64 {
    if entries < 11 {
        let leaf = 11 * (size_of::<K>() + size_of::<V>()) + 3 * size_of::<usize>();
        return allocation(leaf);
    }
    let nodes = 1 + (entries - 1) / 5;
    tree_node::<K, V>().saturating_mul(nodes as u64)
}

fn allocation(bytes: usize) -> u64 {
    if bytes == 0 {
        return 0;
    }
    (bytes as u64).checked_add(47).map_or(u64::MAX, |n| n & !15)
}

// An insertion may split the path to the root and allocate a new root. A
// non-leaf root has at least two children; each non-root internal node has
// at least six. The row already pays for one node. Bound additional nodes
// using the live tree size, without walking or cloning the index.
fn split_allowance<K, V>(entries: usize) -> u64 {
    let mut levels = 0u64;
    let mut minimum = 11usize;
    while entries >= minimum {
        levels += 1;
        let Some(next) = minimum.checked_mul(6).and_then(|n| n.checked_add(5)) else {
            break;
        };
        minimum = next;
    }
    tree_node::<K, V>().saturating_mul(if levels == 0 { 0 } else { levels + 1 })
}

fn strings<'a>(values: impl IntoIterator<Item = &'a String>) -> u64 {
    values
        .into_iter()
        .fold(0u64, |sum, s| sum.saturating_add(allocation(s.capacity())))
}

pub(super) fn address(namespace: &str, key: &str) -> u64 {
    allocation(namespace.len()).saturating_add(allocation(key.len()))
}

fn json_heap(value: &Value) -> u64 {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(s) => allocation(s.capacity()),
        Value::Array(values) => values.iter().fold(
            allocation(values.capacity().saturating_mul(size_of::<Value>())),
            |sum, child| sum.saturating_add(json_heap(child)),
        ),
        Value::Object(fields) => fields.iter().fold(
            tree_storage::<String, Value>(fields.len()),
            |sum, (key, child)| {
                sum.saturating_add(allocation(key.capacity()))
                    .saturating_add(json_heap(child))
            },
        ),
    }
}

// Only known live buffer capacities and occupied B-tree slots are credited
// on release. A row's conservative node allowance is never free RAM.
fn guaranteed_json_heap(value: &Value) -> u64 {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(s) => s.capacity() as u64,
        Value::Array(items) => items.iter().fold(
            items.capacity().saturating_mul(size_of::<Value>()) as u64,
            |sum, child| sum.saturating_add(guaranteed_json_heap(child)),
        ),
        Value::Object(fields) => fields.iter().fold(
            (fields.len().div_ceil(11) as u64)
                .saturating_mul(11 * (size_of::<String>() + size_of::<Value>()) as u64),
            |sum, (key, child)| {
                sum.saturating_add(key.capacity() as u64)
                    .saturating_add(guaranteed_json_heap(child))
            },
        ),
    }
}

pub(super) fn json_row(namespace: &str, key: &str, value: &Value) -> u64 {
    tree_node::<(String, String), Value>()
        .saturating_add(address(namespace, key))
        .saturating_add(json_heap(value))
}

pub(super) fn blob_row(namespace: &str, key: &str, bytes: usize) -> u64 {
    tree_node::<(String, String), Vec<u8>>()
        .saturating_add(address(namespace, key))
        .saturating_add(allocation(bytes))
}

fn scope_bytes(scope: &crate::StoreEventScope) -> u64 {
    strings([
        &scope.agent_id,
        &scope.owner_id,
        &scope.channel,
        &scope.chat_id,
        &scope.memory_space_id,
        &scope.subject_id,
    ])
    .saturating_add(strings(scope.conversation_id.iter()))
    .saturating_add(match &scope.physical_owning_scope {
        StorePhysicalOwningScope::Subject { mounted_subject_id } => {
            allocation(mounted_subject_id.capacity())
        }
        StorePhysicalOwningScope::SharedProgram => 0,
    })
}

fn payload_bytes(payload: &BTreeMap<String, String>) -> u64 {
    payload.iter().fold(
        tree_storage::<String, String>(payload.len()),
        |sum, (key, value)| sum.saturating_add(strings([key, value])),
    )
}

pub(super) fn event_row(event: &MemoryStoreEvent) -> u64 {
    scope_bytes(&event.scope)
        .saturating_add(payload_bytes(&event.payload))
        .saturating_add(strings([
            &event.event_id,
            &event.kind_name,
            &event.plane,
            &event.record_key,
            &event.content_hash,
        ]))
        .saturating_add(tree_node::<String, ()>())
        .saturating_add(allocation(event.event_id.len()))
}

pub(super) fn event_slots(capacity: usize) -> u64 {
    allocation(capacity.saturating_mul(size_of::<MemoryStoreEvent>()))
}

#[derive(Clone, Default)]
pub(super) struct MemoryLedger {
    pub(super) rows: u64,
    pub(super) blob_bytes: usize,
    last_commit: Option<Instant>,
    window: Option<Instant>,
    growth: u64,
    added: u64,
    released: u64,
}

impl MemoryLedger {
    fn record(&mut self, added: u64, released: u64) {
        self.added = self.added.saturating_add(added);
        self.released = self.released.saturating_add(released);
    }
}

impl InMemoryStoreEngineState {
    pub(super) fn resident_bytes(&self) -> u64 {
        self.ledger
            .rows
            .saturating_add(event_slots(self.events.capacity()))
            .saturating_add(tree_node::<(String, String), Value>())
            .saturating_add(tree_node::<(String, String), Vec<u8>>())
            .saturating_add(tree_node::<String, ()>())
    }

    pub(super) fn put_json(&mut self, address: (String, String), value: Value) {
        let charge = json_row(&address.0, &address.1, &value);
        let old = match self.json.get(&address) {
            Some(previous) => {
                if previous == &value {
                    return;
                }
                match (&value, previous) {
                    (Value::String(new), Value::String(old)) => self
                        .ledger
                        .record(new.capacity() as u64, old.capacity() as u64),
                    _ => self
                        .ledger
                        .record(json_heap(&value), guaranteed_json_heap(previous)),
                }
                json_row(&address.0, &address.1, previous)
            }
            None => {
                self.ledger.record(
                    charge.saturating_add(split_allowance::<(String, String), Value>(
                        self.json.len(),
                    )),
                    0,
                );
                0
            }
        };
        self.ledger.rows = self.ledger.rows.saturating_sub(old).saturating_add(charge);
        if let Some(undo) = self.turn_undo.as_mut() {
            let previous = self.json.insert(address.clone(), value);
            undo.remember_json(address, previous);
        } else {
            self.json.insert(address, value);
        }
    }

    pub(super) fn delete_json(&mut self, address: &(String, String)) -> bool {
        let Some((stored_key, old)) = self.json.remove_entry(address) else {
            return false;
        };
        self.ledger.rows = self
            .ledger
            .rows
            .saturating_sub(json_row(&address.0, &address.1, &old));
        self.ledger.record(
            0,
            guaranteed_json_heap(&old)
                .saturating_add(address.0.len() as u64)
                .saturating_add(address.1.len() as u64),
        );
        if let Some(undo) = self.turn_undo.as_mut() {
            undo.remember_json(stored_key, Some(old));
        }
        true
    }

    pub(super) fn put_blob_record(&mut self, address: (String, String), value: Vec<u8>) {
        let old = self.blobs.get(&address);
        self.ledger.blob_bytes = self
            .ledger
            .blob_bytes
            .saturating_sub(old.map_or(0, Vec::len))
            .saturating_add(value.len());
        let removed = old.map_or(0, |bytes| {
            blob_row(&address.0, &address.1, bytes.capacity())
        });
        match old {
            Some(bytes) => self
                .ledger
                .record(value.capacity() as u64, bytes.capacity() as u64),
            None => self.ledger.record(
                blob_row(&address.0, &address.1, value.capacity()).saturating_add(
                    split_allowance::<(String, String), Vec<u8>>(self.blobs.len()),
                ),
                0,
            ),
        }
        self.ledger.rows = self
            .ledger
            .rows
            .saturating_sub(removed)
            .saturating_add(blob_row(&address.0, &address.1, value.capacity()));
        if let Some(undo) = self.turn_undo.as_mut() {
            let previous = self.blobs.insert(address.clone(), value);
            undo.remember_blob(address, previous);
        } else {
            self.blobs.insert(address, value);
        }
    }

    pub(super) fn delete_blob_record(&mut self, address: &(String, String)) -> bool {
        let Some((stored_key, old)) = self.blobs.remove_entry(address) else {
            return false;
        };
        self.ledger.rows =
            self.ledger
                .rows
                .saturating_sub(blob_row(&address.0, &address.1, old.capacity()));
        self.ledger.blob_bytes -= old.len();
        self.ledger.record(
            0,
            (old.capacity() as u64)
                .saturating_add(address.0.len() as u64)
                .saturating_add(address.1.len() as u64),
        );
        if let Some(undo) = self.turn_undo.as_mut() {
            undo.remember_blob(stored_key, Some(old));
        }
        true
    }

    pub(super) fn push_event(&mut self, event: MemoryStoreEvent) {
        let bytes = event_row(&event);
        self.ledger.record(
            bytes.saturating_add(split_allowance::<String, ()>(self.event_ids.len())),
            0,
        );
        self.ledger.rows = self.ledger.rows.saturating_add(bytes);
        self.event_ids.insert(event.event_id.clone());
        self.events.push(event);
    }

    pub(super) fn note_commit(&mut self, old_event_capacity: usize) {
        let new_slots = self.events.capacity().saturating_sub(old_event_capacity);
        let event_growth = (new_slots as u64).saturating_mul(size_of::<MemoryStoreEvent>() as u64);
        self.ledger.growth = self
            .ledger
            .growth
            .saturating_add(self.ledger.added)
            .saturating_add(event_growth)
            .saturating_sub(self.ledger.released);
        self.ledger.added = 0;
        self.ledger.released = 0;
        self.ledger.last_commit = Some(Instant::now());
    }
}

pub(super) struct MemoryAdmission {
    before: u64,
    old_event_capacity: usize,
    peak: u64,
    scratch_high: u64,
    limit: u64,
    available: u64,
    sample: Option<Instant>,
}

impl MemoryAdmission {
    pub(super) fn begin(
        state: &InMemoryStoreEngineState,
        sample: Option<MemoryWriteSample>,
    ) -> Result<Self> {
        let before = state.resident_bytes();
        let Some(sample) = sample else {
            return Ok(Self {
                before,
                old_event_capacity: state.events.capacity(),
                peak: 0,
                scratch_high: 0,
                limit: u64::MAX,
                available: u64::MAX,
                sample: None,
            });
        };
        let (Some(start), Some(available)) = (sample.started_at, sample.additional_bytes) else {
            return Err(memory_error("volatile memory observation unavailable"));
        };
        // Both timestamps use std::time::Instant. An old writer may finish while
        // the OS probe runs. Its growth stays charged until a later clean sample.
        let carry = if state.ledger.window != Some(start)
            && state.ledger.last_commit.is_none_or(|commit| commit < start)
        {
            0
        } else {
            state.ledger.growth
        };
        let available = available.saturating_sub(carry);
        Ok(Self {
            before,
            old_event_capacity: state.events.capacity(),
            peak: 0,
            scratch_high: 0,
            limit: available.min(sample.working_set.max_staging_bytes),
            available,
            sample: Some(start),
        })
    }

    pub(super) fn charge(&mut self, bytes: u64) -> Result<()> {
        self.peak = self.checked_peak(bytes)?;
        Ok(())
    }

    pub(super) fn check_scratch(&mut self, bytes: u64) -> Result<()> {
        let live = self.checked_peak(bytes)?;
        self.scratch_high = self.scratch_high.max(live);
        Ok(())
    }

    fn checked_peak(&self, bytes: u64) -> Result<u64> {
        self.peak.checked_add(bytes).filter(|needed| *needed <= self.limit).ok_or_else(|| {
            Error::config("store_medium_capacity", format!("Store transaction exceeds available staging memory: {} + {bytes} bytes, limit {} (available {})", self.peak, self.limit, self.available))
        })
    }

    pub(super) fn charge_scope_metadata(
        &mut self,
        request: &crate::StoreScopedProjectionReplaceRequest,
    ) -> Result<()> {
        let namespaces = request.json_namespaces.iter().fold(0u64, |bytes, name| {
            bytes
                .saturating_add(allocation(name.capacity()))
                .saturating_add(tree_node::<&str, ()>())
        });
        let subject = request
            .scope
            .mounted_subject_id()
            .map_or(0, |id| allocation(id.len()));
        self.charge(
            4096u64
                .saturating_add(namespaces)
                .saturating_add(allocation(request.scope.memory_space_id.capacity()))
                .saturating_add(subject),
        )
    }

    pub(super) fn charge_scoped_row(
        &mut self,
        row: u64,
        encoded: &impl serde::Serialize,
    ) -> Result<()> {
        self.charge_read(row)?;
        // Projection digests materialize JSON. Count escaped control characters
        // without allocating and allow both old and new Vecs during growth.
        let bytes = crate::store_internal::transaction::serialized_len(encoded)?;
        self.charge((bytes as u64).saturating_mul(3))
    }

    pub(super) fn charge_read(&mut self, record: u64) -> Result<()> {
        // Touched image, proposed image, typed governance/deserialization and
        // serializer scratch can coexist until the transaction plan is accepted.
        self.charge(record.saturating_mul(4))
    }

    pub(super) fn charge_index_splits(
        &mut self,
        state: &InMemoryStoreEngineState,
        json: usize,
        blobs: usize,
        events: usize,
    ) -> Result<()> {
        let split = |bytes: u64, count: usize| bytes.saturating_mul(count as u64);
        self.charge(
            split(
                split_allowance::<(String, String), Value>(state.json.len().saturating_add(json)),
                json,
            )
            .saturating_add(split(
                split_allowance::<(String, String), Vec<u8>>(
                    state.blobs.len().saturating_add(blobs),
                ),
                blobs,
            ))
            .saturating_add(split(
                split_allowance::<String, ()>(state.event_ids.len().saturating_add(events)),
                events,
            )),
        )
    }

    pub(super) fn charge_request(&mut self, request: &StoreTransactionRequest) -> Result<()> {
        if self.sample.is_none() {
            return Ok(());
        }
        use crate::StoreEngineMutation::*;
        // The request, effective mutation, changed-address sets, post-image and
        // installed clone can overlap. Include metadata even for empty values.
        self.charge(4096u64.saturating_add(allocation(request.transaction_id.capacity())))?;
        for (namespace, key) in request
            .read_set()
            .json
            .iter()
            .chain(&request.read_set().json_prefixes)
            .chain(&request.read_set().blobs)
        {
            self.charge_read(
                tree_node::<(String, String), ()>().saturating_add(address(namespace, key)),
            )?;
        }
        for condition in &request.preconditions {
            let bytes = match condition {
                crate::StoreJsonPrecondition::Exact {
                    namespace,
                    key,
                    value,
                } => json_row(namespace, key, value),
                crate::StoreJsonPrecondition::Absent { namespace, key } => address(namespace, key),
                crate::StoreJsonPrecondition::PrefixCount {
                    namespace, prefix, ..
                } => address(namespace, prefix),
            };
            self.charge_read(
                bytes.saturating_add(size_of::<crate::StoreJsonPrecondition>() as u64),
            )?;
        }
        for condition in &request.blob_preconditions {
            let bytes = match condition {
                crate::StoreBlobPrecondition::Absent { namespace, key } => address(namespace, key),
                crate::StoreBlobPrecondition::ExactDigest {
                    namespace,
                    key,
                    content_digest,
                } => address(namespace, key).saturating_add(allocation(content_digest.capacity())),
            };
            self.charge_read(
                bytes.saturating_add(size_of::<crate::StoreBlobPrecondition>() as u64),
            )?;
        }
        for mutation in &request.mutations {
            let row = match mutation {
                PutJson {
                    namespace,
                    key,
                    value,
                } => json_row(namespace, key, value),
                PutBlob {
                    namespace,
                    key,
                    value,
                } => blob_row(namespace, key, value.capacity()),
                DeleteJson { namespace, key } | DeleteBlob { namespace, key } => {
                    address(namespace, key)
                }
                AppendEvent { event } => {
                    event_row(event).saturating_add(size_of::<MemoryStoreEvent>() as u64)
                }
                DeleteJsonIfPresent {
                    namespace,
                    key,
                    event_template,
                }
                | DeleteBlobIfPresent {
                    namespace,
                    key,
                    event_template,
                } => {
                    let (scope, payload, fields) = event_template.memory_input_parts();
                    address(namespace, key)
                        .saturating_add(scope_bytes(scope))
                        .saturating_add(payload_bytes(payload))
                        .saturating_add(strings(fields))
                        .saturating_add(1024)
                }
            };
            self.charge(
                row.saturating_add(size_of::<crate::StoreEngineMutation>() as u64)
                    .saturating_mul(6),
            )?;
        }
        if let Some(batch) = &request.governed_batch {
            self.charge(
                scope_bytes(&batch.scope)
                    .saturating_add(strings([&batch.transaction_id, &batch.operation])),
            )?;
            for mutation in &batch.mutations {
                use crate::StoreMutation::*;
                let bytes = match mutation {
                    PutJson {
                        namespace,
                        key,
                        value,
                        plane,
                        record_key,
                        ..
                    } => {
                        json_row(namespace, key, value).saturating_add(strings([plane, record_key]))
                    }
                    PutBlob {
                        namespace,
                        key,
                        value,
                        plane,
                        record_key,
                        ..
                    } => blob_row(namespace, key, value.capacity())
                        .saturating_add(strings([plane, record_key])),
                    DeleteJson {
                        namespace,
                        key,
                        plane,
                        record_key,
                        ..
                    }
                    | DeleteBlob {
                        namespace,
                        key,
                        plane,
                        record_key,
                        ..
                    } => strings([namespace, key, plane, record_key]),
                    AppendEvent { event } => {
                        event_row(event).saturating_add(size_of::<MemoryStoreEvent>() as u64)
                    }
                };
                self.charge_read(bytes)?;
            }
        }
        Ok(())
    }

    pub(super) fn reserve_events(
        &mut self,
        state: &mut InMemoryStoreEngineState,
        final_len: usize,
    ) -> Result<()> {
        if final_len <= state.events.capacity() {
            return Ok(());
        }
        // Allocation may move the entire contiguous vector before releasing its old buffer.
        let geometric = state
            .events
            .capacity()
            .saturating_mul(2)
            .max(4)
            .max(final_len);
        let capacity = if event_slots(geometric) <= self.limit.saturating_sub(self.peak) {
            geometric
        } else {
            final_len
        };
        self.charge(event_slots(capacity))?;
        state
            .events
            .try_reserve_exact(capacity.saturating_sub(state.events.len()))
            .map_err(|_| memory_error("unable to reserve event vector"))?;
        Ok(())
    }

    pub(super) fn finish(
        self,
        state: &mut InMemoryStoreEngineState,
    ) -> Option<InMemoryMutationCapacity> {
        if let Some(start) = self.sample {
            if state.ledger.window != Some(start)
                && state.ledger.last_commit.is_none_or(|commit| commit < start)
            {
                state.ledger.growth = 0;
            }
            state.ledger.window = Some(start);
        }
        state.note_commit(self.old_event_capacity);
        self.sample.map(|_| InMemoryMutationCapacity {
            resident_bytes_before: self.before,
            resident_bytes_after: state.resident_bytes(),
            staging_peak_bytes: self.peak.max(self.scratch_high),
            available_additional_bytes: self.available,
        })
    }
}

fn memory_error(message: &'static str) -> Error {
    Error::config("store_medium_capacity", message)
}
